use std::ptr::NonNull;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Context as _;
use raw_window_handle::{
    RawDisplayHandle, RawWindowHandle, WaylandDisplayHandle, WaylandWindowHandle,
};
use smithay_client_toolkit::compositor::{
    CompositorHandler, CompositorState, FrameCallbackData, Region,
};
use smithay_client_toolkit::delegate_registry;
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::reexports::calloop::channel as calloop_channel;
use smithay_client_toolkit::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay_client_toolkit::reexports::calloop::EventLoop;
use smithay_client_toolkit::reexports::calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::registry_handlers;
use smithay_client_toolkit::seat::pointer::{
    BTN_LEFT, BTN_MIDDLE, BTN_RIGHT, PointerEvent, PointerEventKind, PointerHandler,
};
use smithay_client_toolkit::seat::{Capability, SeatHandler, SeatState};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
    LayerSurfaceConfigure,
};
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_output, wl_pointer, wl_registry, wl_seat, wl_surface};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle};

use desktop_io::cursor::AvatarAnchor;
use crate::ui::app_state::AvatarAppState;
use crate::ui::controller::{RuntimeBridge, RuntimeConfig, WakeCallback};
use crate::ui::hud::{
    HudAction, HudOutput, click_through_from_env, compute_input_region_rects,
    configure_hud_fonts, draw_hud,
};
use crate::ui::renderer::NativeRenderer;
use crate::ui::theme;

const LAYER_NAMESPACE: &str = "gehihi-wibu";
const LAYER_MARGIN: i32 = 10;
const FRAME_INTERVAL: Duration = Duration::from_millis(16);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayCorner {
    TopRight,
    BottomRight,
    BottomLeft,
    TopLeft,
}

impl OverlayCorner {
    pub fn next(self) -> Self {
        match self {
            Self::TopRight => Self::BottomRight,
            Self::BottomRight => Self::BottomLeft,
            Self::BottomLeft => Self::TopLeft,
            Self::TopLeft => Self::TopRight,
        }
    }

    pub fn to_anchor(self) -> Anchor {
        match self {
            Self::TopRight => Anchor::TOP | Anchor::RIGHT,
            Self::BottomRight => Anchor::BOTTOM | Anchor::RIGHT,
            Self::BottomLeft => Anchor::BOTTOM | Anchor::LEFT,
            Self::TopLeft => Anchor::TOP | Anchor::LEFT,
        }
    }

    pub fn to_avatar_anchor(self) -> AvatarAnchor {
        match self {
            Self::TopRight => AvatarAnchor::TopRight,
            Self::BottomRight => AvatarAnchor::BottomRight,
            Self::BottomLeft => AvatarAnchor::BottomLeft,
            Self::TopLeft => AvatarAnchor::TopLeft,
        }
    }
}

#[derive(Default)]
struct RegistryProbeState {
    has_wlr_layer_shell: bool,
}

impl Dispatch<wl_registry::WlRegistry, ()> for RegistryProbeState {
    fn event(
        state: &mut Self,
        _proxy: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global { interface, .. } = event
            && interface == "zwlr_layer_shell_v1"
        {
            state.has_wlr_layer_shell = true;
        }
    }
}

/// Probe the active Wayland compositor registry for `zwlr_layer_shell_v1`.
///
/// Returns `false` cleanly on any connection or roundtrip error (never panics).
pub fn probe_wlr_layer_shell() -> bool {
    let Ok(conn) = Connection::connect_to_env() else {
        return false;
    };
    let display = conn.display();
    let mut event_queue = conn.new_event_queue::<RegistryProbeState>();
    let qh = event_queue.handle();
    let _registry = display.get_registry(&qh, ());
    let mut state = RegistryProbeState::default();
    if event_queue.roundtrip(&mut state).is_err() {
        return false;
    }
    state.has_wlr_layer_shell
}

struct WaylandLayerRunner {
    // Drop renderer strictly before `layer_surface` and `conn`.
    renderer: Option<NativeRenderer>,
    layer_surface: LayerSurface,
    compositor: CompositorState,
    pointer: Option<wl_pointer::WlPointer>,
    registry_state: RegistryState,
    seat_state: SeatState,
    output_state: OutputState,
    conn: Connection,
    qh: QueueHandle<Self>,

    state: AvatarAppState,
    bridge: RuntimeBridge,
    egui_ctx: egui::Context,
    corner: OverlayCorner,
    logical_width: u32,
    logical_height: u32,
    scale_factor: i32,
    started_at: Instant,
    pending_egui_events: Vec<egui::Event>,
    pointer_pos: Option<egui::Pos2>,
    frame_callback_pending: bool,
    last_render_at: Option<Instant>,
    click_through: bool,
    last_input_rects: Option<Vec<(i32, i32, i32, i32)>>,
    urgent_redraw: bool,
    needs_redraw: bool,
    should_exit: bool,
    fatal_error: Option<anyhow::Error>,
}

impl WaylandLayerRunner {
    fn drain_runtime_events(&mut self) {
        for ev in self.bridge.drain_events() {
            self.state.handle_runtime_event(ev);
        }
    }

    fn sync_input_region(&mut self, hud_rects: &[egui::Rect]) {
        if !self.click_through {
            if self.last_input_rects.take().is_some() {
                self.layer_surface.wl_surface().set_input_region(None);
            }
            return;
        }

        let region_rects =
            compute_input_region_rects(hud_rects, self.logical_width, self.logical_height, 2.0);
        if region_rects.is_empty() {
            return;
        }
        if self.last_input_rects.as_deref() == Some(region_rects.as_slice()) {
            return;
        }

        match Region::new(&self.compositor) {
            Ok(region) => {
                for &(x, y, w, h) in &region_rects {
                    region.add(x, y, w, h);
                }
                self.layer_surface
                    .wl_surface()
                    .set_input_region(Some(region.wl_region()));
                self.last_input_rects = Some(region_rects);
            }
            Err(err) => {
                tracing::debug!(error = %err, "Failed to allocate wl_region for HUD click-through");
            }
        }
    }

    fn render_if_ready(&mut self) {
        if self.should_exit || self.renderer.is_none() {
            return;
        }
        if self.frame_callback_pending && !self.urgent_redraw {
            return;
        }
        if !self.urgent_redraw
            && self
                .last_render_at
                .is_some_and(|t| t.elapsed() < self.state.target_frame_interval())
        {
            return;
        }

        self.drain_runtime_events();
        self.state.tick(Instant::now());

        let scale = self.scale_factor.max(1) as f32;
        let mut raw_input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::Vec2::new(self.logical_width as f32, self.logical_height as f32),
            )),
            time: Some(self.started_at.elapsed().as_secs_f64()),
            events: std::mem::take(&mut self.pending_egui_events),
            ..Default::default()
        };
        raw_input
            .viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .native_pixels_per_point = Some(scale);

        let mut hud_output = HudOutput::default();
        let full_output = self.egui_ctx.run(raw_input, |ctx| {
            hud_output = draw_hud(ctx, &self.state.hud_view_state(true));
        });

        for action in hud_output.actions {
            match action {
                HudAction::ToggleSession => self.state.toggle_session(),
                HudAction::ToggleMic => self.state.toggle_mic(),
                HudAction::DismissNotice => self.state.dismiss_notice(),
                HudAction::CycleCorner => {
                    self.corner = self.corner.next();
                    self.state.set_avatar_anchor(self.corner.to_avatar_anchor());
                    self.layer_surface.set_anchor(self.corner.to_anchor());
                    let (w, h) = self.state.window_scale().window_size_px();
                    self.layer_surface.set_size(w, h);
                    self.layer_surface.commit();
                }
                HudAction::CycleWindowScale => {
                    let next_scale = self.state.cycle_window_scale();
                    let (w, h) = next_scale.window_size_px();
                    self.layer_surface.set_size(w, h);
                    self.layer_surface.commit();
                }
                HudAction::CloseWindow => {
                    self.state.request_stop_if_active();
                    self.should_exit = true;
                    return;
                }
            }
        }

        self.needs_redraw = false;
        self.sync_input_region(&hud_output.interactive_rects);

        let Some(renderer) = self.renderer.as_mut() else {
            return;
        };

        if !self.frame_callback_pending {
            let wl_surf = self.layer_surface.wl_surface();
            wl_surf.frame(&self.qh, FrameCallbackData(wl_surf.clone()));
            self.frame_callback_pending = true;
        }

        match renderer.render_frame(
            self.state.render_input(),
            &self.egui_ctx,
            full_output,
            scale,
        ) {
            Ok(()) => {
                self.last_render_at = Some(Instant::now());
                self.urgent_redraw = false;
                let cached_id = renderer.cached_avatar_model_id();
                self.state.release_cpu_assets_if_uploaded(cached_id);
            }
            Err(wgpu::SurfaceError::Lost | wgpu::SurfaceError::Outdated) => {
                renderer.reconfigure();
                self.frame_callback_pending = false;
                self.needs_redraw = true;
            }
            Err(wgpu::SurfaceError::Timeout) => {
                self.frame_callback_pending = false;
                tracing::debug!("wayland wgpu surface acquire timed out");
            }
            Err(wgpu::SurfaceError::OutOfMemory) => {
                self.frame_callback_pending = false;
                tracing::error!("wayland wgpu surface out of memory; shutting down");
                self.state.request_stop_if_active();
                self.should_exit = true;
            }
            Err(wgpu::SurfaceError::Other) => {
                self.frame_callback_pending = false;
                tracing::warn!("wayland wgpu surface error: Other");
            }
        }
    }
}

impl CompositorHandler for WaylandLayerRunner {
    fn scale_factor_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        new_factor: i32,
    ) {
        if *surface == *self.layer_surface.wl_surface() {
            let factor = new_factor.max(1);
            if self.scale_factor != factor {
                self.scale_factor = factor;
                self.layer_surface.wl_surface().set_buffer_scale(factor);
                self.state.set_display_scale(factor as f32);
                if let Some(renderer) = self.renderer.as_mut() {
                    let phys_w = self.logical_width.saturating_mul(factor as u32).max(1);
                    let phys_h = self.logical_height.saturating_mul(factor as u32).max(1);
                    renderer.resize(phys_w, phys_h);
                }
                self.needs_redraw = true;
            }
        }
    }

    fn transform_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _new_transform: wl_output::Transform,
    ) {
    }

    fn frame(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        _time: u32,
    ) {
        if *surface == *self.layer_surface.wl_surface() {
            self.frame_callback_pending = false;
            self.needs_redraw = true;
        }
    }

    fn surface_enter(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _output: &wl_output::WlOutput,
    ) {
    }

    fn surface_leave(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _output: &wl_output::WlOutput,
    ) {
    }
}

impl OutputHandler for WaylandLayerRunner {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }

    fn new_output(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _output: wl_output::WlOutput,
    ) {
    }

    fn update_output(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _output: wl_output::WlOutput,
    ) {
    }

    fn output_destroyed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _output: wl_output::WlOutput,
    ) {
    }
}

impl LayerShellHandler for WaylandLayerRunner {
    fn closed(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _layer: &LayerSurface) {
        self.state.request_stop_if_active();
        self.should_exit = true;
    }

    fn configure(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _layer: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _serial: u32,
    ) {
        let (target_w, target_h) = self.state.window_scale().window_size_px();
        self.logical_width = if configure.new_size.0 > 0 {
            configure.new_size.0
        } else {
            target_w
        };
        self.logical_height = if configure.new_size.1 > 0 {
            configure.new_size.1
        } else {
            target_h
        };

        let scale = self.scale_factor.max(1) as u32;
        let phys_w = self.logical_width.saturating_mul(scale).max(1);
        let phys_h = self.logical_height.saturating_mul(scale).max(1);

        if let Some(renderer) = self.renderer.as_mut() {
            renderer.resize(phys_w, phys_h);
        } else {
            let Some(display_ptr) = NonNull::new(self.conn.backend().display_ptr() as *mut _)
            else {
                self.fatal_error = Some(anyhow::anyhow!("Wayland display pointer is null"));
                self.should_exit = true;
                return;
            };
            let Some(surface_ptr) =
                NonNull::new(self.layer_surface.wl_surface().id().as_ptr() as *mut _)
            else {
                self.fatal_error = Some(anyhow::anyhow!("Wayland surface pointer is null"));
                self.should_exit = true;
                return;
            };

            let raw_display_handle =
                RawDisplayHandle::Wayland(WaylandDisplayHandle::new(display_ptr));
            let raw_window_handle =
                RawWindowHandle::Wayland(WaylandWindowHandle::new(surface_ptr));

            // SAFETY: `self.renderer` is explicitly dropped before `self.layer_surface` and `self.conn`.
            match unsafe {
                NativeRenderer::new_unsafe(
                    wgpu::SurfaceTargetUnsafe::RawHandle {
                        raw_display_handle,
                        raw_window_handle,
                    },
                    phys_w,
                    phys_h,
                )
            } {
                Ok(renderer) => {
                    self.renderer = Some(renderer);
                }
                Err(err) => {
                    self.fatal_error = Some(err.context("failed to initialize NativeRenderer"));
                    self.should_exit = true;
                    return;
                }
            }
        }

        self.state.set_display_scale(scale as f32);
        self.last_input_rects = None;
        self.frame_callback_pending = false;
        self.urgent_redraw = true;
        self.needs_redraw = true;
        self.render_if_ready();
    }
}

impl SeatHandler for WaylandLayerRunner {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }

    fn new_seat(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _seat: wl_seat::WlSeat) {}

    fn new_capability(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Pointer && self.pointer.is_none() {
            match self.seat_state.get_pointer(qh, &seat) {
                Ok(pointer) => self.pointer = Some(pointer),
                Err(err) => tracing::warn!(error = %err, "Failed to bind Wayland pointer"),
            }
        }
    }

    fn remove_capability(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Pointer
            && let Some(pointer) = self.pointer.take()
        {
            pointer.release();
        }
    }

    fn remove_seat(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _seat: wl_seat::WlSeat) {
    }
}

impl PointerHandler for WaylandLayerRunner {
    fn pointer_frame(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _pointer: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        for event in events {
            if event.surface != *self.layer_surface.wl_surface() {
                continue;
            }
            let pos = egui::Pos2::new(event.position.0 as f32, event.position.1 as f32);
            match event.kind {
                PointerEventKind::Enter { .. } => {
                    self.pointer_pos = Some(pos);
                    self.pending_egui_events.push(egui::Event::PointerMoved(pos));
                    if !self.egui_ctx.is_pointer_over_area() {
                        self.state.on_local_cursor_moved(pos.x, pos.y);
                    }
                    self.urgent_redraw = true;
                    self.needs_redraw = true;
                }
                PointerEventKind::Motion { .. } => {
                    self.pointer_pos = Some(pos);
                    self.pending_egui_events.push(egui::Event::PointerMoved(pos));
                    if !self.egui_ctx.is_pointer_over_area() {
                        self.state.on_local_cursor_moved(pos.x, pos.y);
                    }
                    self.needs_redraw = true;
                }
                PointerEventKind::Leave { .. } => {
                    self.pointer_pos = None;
                    self.pending_egui_events.push(egui::Event::PointerGone);
                    self.urgent_redraw = true;
                    self.needs_redraw = true;
                }
                PointerEventKind::Press { button, .. } => {
                    self.pointer_pos = Some(pos);
                    if let Some(egui_button) = map_pointer_button(button) {
                        self.pending_egui_events.push(egui::Event::PointerButton {
                            pos,
                            button: egui_button,
                            pressed: true,
                            modifiers: egui::Modifiers::NONE,
                        });
                        self.urgent_redraw = true;
                        self.needs_redraw = true;
                    }
                }
                PointerEventKind::Release { button, .. } => {
                    self.pointer_pos = Some(pos);
                    if let Some(egui_button) = map_pointer_button(button) {
                        self.pending_egui_events.push(egui::Event::PointerButton {
                            pos,
                            button: egui_button,
                            pressed: false,
                            modifiers: egui::Modifiers::NONE,
                        });
                        self.urgent_redraw = true;
                        self.needs_redraw = true;
                    }
                }
                PointerEventKind::Axis { .. } => {}
            }
        }
    }
}

fn map_pointer_button(button: u32) -> Option<egui::PointerButton> {
    match button {
        BTN_LEFT => Some(egui::PointerButton::Primary),
        BTN_RIGHT => Some(egui::PointerButton::Secondary),
        BTN_MIDDLE => Some(egui::PointerButton::Middle),
        _ => None,
    }
}

delegate_registry!(WaylandLayerRunner);

impl ProvidesRegistryState for WaylandLayerRunner {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }

    registry_handlers![OutputState, SeatState];
}

smithay_client_toolkit::delegate_dispatch2!(WaylandLayerRunner);

/// Launch the desktop application inside a floating `wlr-layer-shell` surface.
pub fn run_wayland_layer_shell(runtime_cfg: RuntimeConfig) -> anyhow::Result<()> {
    let conn = Connection::connect_to_env().context("failed to connect to Wayland display")?;
    let (globals, event_queue) =
        registry_queue_init::<WaylandLayerRunner>(&conn).context("failed to initialize Wayland registry")?;
    let qh = event_queue.handle();

    let compositor = CompositorState::bind(&globals, &qh)
        .context("wl_compositor is not available on Wayland display")?;
    let layer_shell = LayerShell::bind(&globals, &qh)
        .context("zwlr_layer_shell_v1 is not available on Wayland display")?;
    let output_state = OutputState::new(&globals, &qh);
    let seat_state = SeatState::new(&globals, &qh);
    let registry_state = RegistryState::new(&globals);

    let wl_surface = compositor.create_surface(&qh);
    let layer_surface = layer_shell.create_layer_surface(
        &qh,
        wl_surface,
        Layer::Top,
        Some(LAYER_NAMESPACE),
        None,
    );

    let corner = OverlayCorner::TopRight;
    let (init_w, init_h) = theme::WindowScalePreset::OneX.window_size_px();
    layer_surface.set_anchor(corner.to_anchor());
    layer_surface.set_exclusive_zone(0);
    layer_surface.set_keyboard_interactivity(KeyboardInteractivity::OnDemand);
    layer_surface.set_margin(LAYER_MARGIN, LAYER_MARGIN, LAYER_MARGIN, LAYER_MARGIN);
    layer_surface.set_size(init_w, init_h);
    layer_surface.commit();

    let mut event_loop: EventLoop<WaylandLayerRunner> =
        EventLoop::try_new().context("failed to create calloop event loop")?;
    let loop_handle = event_loop.handle();

    WaylandSource::new(conn.clone(), event_queue)
        .insert(loop_handle.clone())
        .map_err(|err| anyhow::anyhow!("failed to insert WaylandSource into calloop: {err}"))?;

    let (wake_tx, wake_rx) = calloop_channel::channel::<()>();
    let wake: WakeCallback = Arc::new(move || {
        let _ = wake_tx.send(());
    });

    let bridge = RuntimeBridge::start(runtime_cfg.clone(), Some(wake))?;
    let mut state = AvatarAppState::new(runtime_cfg);
    if let Some(tx) = bridge.command_sender() {
        state.set_controller_sender(tx);
    }
    state.set_avatar_anchor(corner.to_avatar_anchor());

    let egui_ctx = egui::Context::default();
    configure_hud_fonts(&egui_ctx);

    loop_handle
        .insert_source(wake_rx, |event, _, runner| {
            if matches!(event, calloop_channel::Event::Msg(())) {
                runner.drain_runtime_events();
                runner.needs_redraw = true;
            }
        })
        .map_err(|err| anyhow::anyhow!("failed to insert wake channel into calloop: {err}"))?;

    loop_handle
        .insert_source(Timer::from_duration(FRAME_INTERVAL), |_, _, runner| {
            if runner.renderer.is_some() && !runner.frame_callback_pending {
                runner.needs_redraw = true;
            }
            TimeoutAction::ToDuration(FRAME_INTERVAL)
        })
        .map_err(|err| anyhow::anyhow!("failed to insert frame timer into calloop: {err}"))?;

    let click_through = click_through_from_env();
    tracing::info!(
        click_through,
        "Wayland layer-shell HUD-only click-through configured"
    );

    let mut runner = WaylandLayerRunner {
        renderer: None,
        layer_surface,
        compositor,
        pointer: None,
        registry_state,
        seat_state,
        output_state,
        conn,
        qh,
        state,
        bridge,
        egui_ctx,
        corner,
        logical_width: init_w,
        logical_height: init_h,
        scale_factor: 1,
        started_at: Instant::now(),
        pending_egui_events: Vec::new(),
        pointer_pos: None,
        frame_callback_pending: false,
        last_render_at: None,
        click_through,
        last_input_rects: None,
        urgent_redraw: false,
        needs_redraw: false,
        should_exit: false,
        fatal_error: None,
    };

    while !runner.should_exit {
        event_loop
            .dispatch(None, &mut runner)
            .context("calloop dispatch failed")?;
        if runner.needs_redraw && !runner.should_exit {
            runner.render_if_ready();
        }
    }

    // CRITICAL: Drop `NativeRenderer` (`wgpu::Surface`) strictly BEFORE `layer_surface` and `conn`.
    drop(runner.renderer.take());
    runner.bridge.shutdown();

    if let Some(err) = runner.fatal_error.take() {
        return Err(err);
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlay_corner_cycles_through_all_four_corners_and_wraps() {
        let start = OverlayCorner::TopRight;
        let second = start.next();
        let third = second.next();
        let fourth = third.next();
        let wrapped = fourth.next();

        assert_eq!(second, OverlayCorner::BottomRight);
        assert_eq!(third, OverlayCorner::BottomLeft);
        assert_eq!(fourth, OverlayCorner::TopLeft);
        assert_eq!(wrapped, OverlayCorner::TopRight);
    }

    #[test]
    fn overlay_corner_maps_to_avatar_anchor() {
        assert_eq!(
            OverlayCorner::TopRight.to_avatar_anchor(),
            AvatarAnchor::TopRight
        );
        assert_eq!(
            OverlayCorner::BottomRight.to_avatar_anchor(),
            AvatarAnchor::BottomRight
        );
        assert_eq!(
            OverlayCorner::BottomLeft.to_avatar_anchor(),
            AvatarAnchor::BottomLeft
        );
        assert_eq!(
            OverlayCorner::TopLeft.to_avatar_anchor(),
            AvatarAnchor::TopLeft
        );
    }

    #[test]
    fn overlay_corner_maps_to_expected_sctk_anchor() {
        assert_eq!(
            OverlayCorner::TopRight.to_anchor(),
            Anchor::TOP | Anchor::RIGHT
        );
        assert_eq!(
            OverlayCorner::BottomRight.to_anchor(),
            Anchor::BOTTOM | Anchor::RIGHT
        );
        assert_eq!(
            OverlayCorner::BottomLeft.to_anchor(),
            Anchor::BOTTOM | Anchor::LEFT
        );
        assert_eq!(
            OverlayCorner::TopLeft.to_anchor(),
            Anchor::TOP | Anchor::LEFT
        );
    }

    #[test]
    fn avatar_app_state_preserves_window_scale_across_anchor_transitions() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let temp_dir = std::env::temp_dir().join(format!(
            "gehihi_wl_test_{}_{}",
            std::process::id(),
            unique
        ));
        std::fs::create_dir_all(&temp_dir).unwrap();

        let runtime_cfg = RuntimeConfig {
            app_config: None,
            avatar_config: crate::avatar::AvatarConfig {
                avatar_dir: temp_dir.clone(),
                avatar_model: None,
            },
            voice_fx_config: voice_audio::voice_fx::VoiceFxConfig::default(),
            startup_error: None,
            tools: std::sync::Arc::new(live_session::ToolRegistry::new()),
            avatar_state_tx: None,
            preloaded_vrma: None,
        };

        let mut state = AvatarAppState::new(runtime_cfg);
        assert_eq!(state.window_scale(), theme::WindowScalePreset::OneX);

        let next = state.cycle_window_scale();
        assert_eq!(next, theme::WindowScalePreset::OnePointThreeX);

        let corner = OverlayCorner::TopRight.next();
        state.set_avatar_anchor(corner.to_avatar_anchor());
        assert_eq!(corner, OverlayCorner::BottomRight);
        assert_eq!(
            state.window_scale(),
            theme::WindowScalePreset::OnePointThreeX
        );

        let _ = std::fs::remove_dir_all(&temp_dir);
    }
}
