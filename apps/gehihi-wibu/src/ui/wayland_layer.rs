use std::io::{Read, Write};
use std::ptr::NonNull;
use std::sync::Arc;
use std::time::Instant;

use anyhow::Context as _;
use raw_window_handle::{
    RawDisplayHandle, RawWindowHandle, WaylandDisplayHandle, WaylandWindowHandle,
};
use smithay_client_toolkit::compositor::{
    CompositorHandler, CompositorState, FrameCallbackData, Region,
};
use smithay_client_toolkit::data_device_manager::data_device::{DataDevice, DataDeviceHandler};
use smithay_client_toolkit::data_device_manager::data_offer::{DataOfferHandler, DragOffer};
use smithay_client_toolkit::data_device_manager::data_source::{CopyPasteSource, DataSourceHandler};
use smithay_client_toolkit::data_device_manager::{DataDeviceManagerState, WritePipe};
use smithay_client_toolkit::delegate_registry;
use smithay_client_toolkit::dispatch2::Dispatch2;
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::reexports::calloop::channel as calloop_channel;
use smithay_client_toolkit::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay_client_toolkit::reexports::calloop::{EventLoop, LoopHandle};
use smithay_client_toolkit::reexports::calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::reexports::protocols::wp::text_input::zv3::client::zwp_text_input_manager_v3::ZwpTextInputManagerV3;
use smithay_client_toolkit::reexports::protocols::wp::text_input::zv3::client::zwp_text_input_v3::{
    ContentHint, ContentPurpose, Event as TextInputEvent, ZwpTextInputV3,
};
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::registry_handlers;
use smithay_client_toolkit::seat::keyboard::{
    KeyEvent, KeyboardHandler, Keysym, Modifiers, RawModifiers,
};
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
use wayland_client::protocol::wl_data_device_manager::DndAction;
use wayland_client::protocol::{
    wl_data_device, wl_data_source, wl_keyboard, wl_output, wl_pointer, wl_registry, wl_seat,
    wl_surface,
};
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
const MAX_CLIPBOARD_PASTE_BYTES: usize = 1024 * 1024;

struct TextInputManagerData;
struct TextInputData;

/// Pure state machine translating `zwp_text_input_v3` double-buffered events into `egui::Event`s.
///
/// Respects `egui 0.33`'s `TextEdit` IME invariant where `ImeEvent::Commit` requires an active
/// `ImeEvent::Enabled` state beforehand or else the commit is silently dropped.
#[derive(Debug, Default)]
struct WaylandImeState {
    surface_entered: bool,
    protocol_enabled: bool,
    last_cursor_rect: Option<(i32, i32, i32, i32)>,
    egui_ime_enabled: bool,
    active_preedit: bool,
    pending_preedit: Option<String>,
    pending_commit: Option<String>,
}

impl WaylandImeState {
    fn is_preedit_active(&self) -> bool {
        self.active_preedit
    }

    fn on_enter(&mut self) {
        self.surface_entered = true;
        self.protocol_enabled = false;
        self.last_cursor_rect = None;
        self.pending_preedit = None;
        self.pending_commit = None;
    }

    fn on_leave(&mut self, out: &mut Vec<egui::Event>) {
        self.surface_entered = false;
        self.protocol_enabled = false;
        self.last_cursor_rect = None;
        self.pending_preedit = None;
        self.pending_commit = None;
        if self.active_preedit {
            out.push(egui::Event::Ime(egui::ImeEvent::Preedit(String::new())));
        }
        if self.egui_ime_enabled || self.active_preedit {
            out.push(egui::Event::Ime(egui::ImeEvent::Disabled));
        }
        self.egui_ime_enabled = false;
        self.active_preedit = false;
    }

    fn on_preedit_string(&mut self, text: Option<String>) {
        self.pending_preedit = Some(text.unwrap_or_default());
    }

    fn on_commit_string(&mut self, text: Option<String>) {
        self.pending_commit = text;
    }

    fn on_done(&mut self, out: &mut Vec<egui::Event>) {
        if !self.surface_entered {
            self.pending_preedit = None;
            self.pending_commit = None;
            return;
        }
        let commit = self.pending_commit.take();
        let preedit = self.pending_preedit.take();

        if let Some(commit_text) = commit
            && !commit_text.is_empty()
        {
            if !self.egui_ime_enabled {
                out.push(egui::Event::Ime(egui::ImeEvent::Enabled));
            }
            out.push(egui::Event::Ime(egui::ImeEvent::Commit(commit_text)));
            self.egui_ime_enabled = false;
            self.active_preedit = false;

            if let Some(p) = preedit
                && !p.is_empty()
            {
                out.push(egui::Event::Ime(egui::ImeEvent::Enabled));
                out.push(egui::Event::Ime(egui::ImeEvent::Preedit(p)));
                self.egui_ime_enabled = true;
                self.active_preedit = true;
            } else {
                out.push(egui::Event::Ime(egui::ImeEvent::Disabled));
            }
            return;
        }

        if let Some(p) = preedit
            && !p.is_empty()
        {
            if !self.egui_ime_enabled {
                out.push(egui::Event::Ime(egui::ImeEvent::Enabled));
                self.egui_ime_enabled = true;
            }
            out.push(egui::Event::Ime(egui::ImeEvent::Preedit(p)));
            self.active_preedit = true;
            return;
        }

        if self.active_preedit {
            out.push(egui::Event::Ime(egui::ImeEvent::Preedit(String::new())));
            self.active_preedit = false;
        }
        if self.egui_ime_enabled {
            out.push(egui::Event::Ime(egui::ImeEvent::Disabled));
            self.egui_ime_enabled = false;
        }
    }
}

fn is_printable_char(chr: char) -> bool {
    let is_in_private_use_area = ('\u{e000}'..='\u{f8ff}').contains(&chr)
        || ('\u{f0000}'..='\u{ffffd}').contains(&chr)
        || ('\u{100000}'..='\u{10fffd}').contains(&chr);
    !is_in_private_use_area && !chr.is_ascii_control()
}

fn map_keysym_to_egui_key(keysym: Keysym) -> Option<egui::Key> {
    use egui::Key;
    match keysym {
        Keysym::Return | Keysym::KP_Enter => Some(Key::Enter),
        Keysym::BackSpace => Some(Key::Backspace),
        Keysym::Delete | Keysym::KP_Delete => Some(Key::Delete),
        Keysym::Tab | Keysym::ISO_Left_Tab => Some(Key::Tab),
        Keysym::Escape => Some(Key::Escape),
        Keysym::Left | Keysym::KP_Left => Some(Key::ArrowLeft),
        Keysym::Right | Keysym::KP_Right => Some(Key::ArrowRight),
        Keysym::Up | Keysym::KP_Up => Some(Key::ArrowUp),
        Keysym::Down | Keysym::KP_Down => Some(Key::ArrowDown),
        Keysym::Home | Keysym::KP_Home => Some(Key::Home),
        Keysym::End | Keysym::KP_End => Some(Key::End),
        Keysym::Page_Up | Keysym::KP_Page_Up => Some(Key::PageUp),
        Keysym::Page_Down | Keysym::KP_Page_Down => Some(Key::PageDown),
        Keysym::Insert | Keysym::KP_Insert => Some(Key::Insert),
        Keysym::space | Keysym::KP_Space => Some(Key::Space),
        Keysym::XF86_Copy => Some(Key::Copy),
        Keysym::XF86_Cut => Some(Key::Cut),
        Keysym::XF86_Paste => Some(Key::Paste),
        Keysym::a | Keysym::A => Some(Key::A),
        Keysym::b | Keysym::B => Some(Key::B),
        Keysym::c | Keysym::C => Some(Key::C),
        Keysym::d | Keysym::D => Some(Key::D),
        Keysym::e | Keysym::E => Some(Key::E),
        Keysym::f | Keysym::F => Some(Key::F),
        Keysym::g | Keysym::G => Some(Key::G),
        Keysym::h | Keysym::H => Some(Key::H),
        Keysym::i | Keysym::I => Some(Key::I),
        Keysym::j | Keysym::J => Some(Key::J),
        Keysym::k | Keysym::K => Some(Key::K),
        Keysym::l | Keysym::L => Some(Key::L),
        Keysym::m | Keysym::M => Some(Key::M),
        Keysym::n | Keysym::N => Some(Key::N),
        Keysym::o | Keysym::O => Some(Key::O),
        Keysym::p | Keysym::P => Some(Key::P),
        Keysym::q | Keysym::Q => Some(Key::Q),
        Keysym::r | Keysym::R => Some(Key::R),
        Keysym::s | Keysym::S => Some(Key::S),
        Keysym::t | Keysym::T => Some(Key::T),
        Keysym::u | Keysym::U => Some(Key::U),
        Keysym::v | Keysym::V => Some(Key::V),
        Keysym::w | Keysym::W => Some(Key::W),
        Keysym::x | Keysym::X => Some(Key::X),
        Keysym::y | Keysym::Y => Some(Key::Y),
        Keysym::z | Keysym::Z => Some(Key::Z),
        Keysym::_0 | Keysym::KP_0 => Some(Key::Num0),
        Keysym::_1 | Keysym::KP_1 => Some(Key::Num1),
        Keysym::_2 | Keysym::KP_2 => Some(Key::Num2),
        Keysym::_3 | Keysym::KP_3 => Some(Key::Num3),
        Keysym::_4 | Keysym::KP_4 => Some(Key::Num4),
        Keysym::_5 | Keysym::KP_5 => Some(Key::Num5),
        Keysym::_6 | Keysym::KP_6 => Some(Key::Num6),
        Keysym::_7 | Keysym::KP_7 => Some(Key::Num7),
        Keysym::_8 | Keysym::KP_8 => Some(Key::Num8),
        Keysym::_9 | Keysym::KP_9 => Some(Key::Num9),
        _ => None,
    }
}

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
    keyboard: Option<wl_keyboard::WlKeyboard>,
    text_input_manager: Option<ZwpTextInputManagerV3>,
    text_input: Option<ZwpTextInputV3>,
    data_device_manager: Option<DataDeviceManagerState>,
    data_device: Option<DataDevice>,
    copy_paste_source: Option<CopyPasteSource>,
    local_clipboard_text: String,
    owns_selection: bool,
    paste_tx: calloop_channel::Sender<String>,
    loop_handle: LoopHandle<'static, WaylandLayerRunner>,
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
    keyboard_focused: bool,
    modifiers: egui::Modifiers,
    last_input_serial: u32,
    ime: WaylandImeState,
    desired_ime_rect: Option<(i32, i32, i32, i32)>,
    frame_callback_pending: bool,
    last_render_at: Option<Instant>,
    click_through: bool,
    last_input_rects: Option<Vec<(i32, i32, i32, i32)>>,
    urgent_redraw: bool,
    self_window_region: desktop_io::control::SelfWindowRegion,
    needs_redraw: bool,
    should_exit: bool,
    fatal_error: Option<anyhow::Error>,
}

impl WaylandLayerRunner {
    fn sync_self_window_region(&self) {
        let output_dims = self.output_state.outputs().find_map(|out| {
            let info = self.output_state.info(&out)?;
            let (w, h) = info.logical_size?;
            (w > 0 && h > 0).then_some((w as f64, h as f64))
        });
        let Some((ow, oh)) = output_dims else {
            return;
        };
        let (ww, wh) = self.state.window_scale().window_size_px();
        let ww = ww as f64;
        let wh = wh as f64;
        let m = LAYER_MARGIN as f64;
        let (x, y) = match self.corner {
            OverlayCorner::TopLeft => (m, m),
            OverlayCorner::TopRight => ((ow - ww - m).max(0.0), m),
            OverlayCorner::BottomLeft => (m, (oh - wh - m).max(0.0)),
            OverlayCorner::BottomRight => ((ow - ww - m).max(0.0), (oh - wh - m).max(0.0)),
        };
        if let Ok(mut guard) = self.self_window_region.write() {
            *guard = Some(desktop_io::control::NormalizedRect {
                x: x / ow,
                y: y / oh,
                width: ww / ow,
                height: wh / oh,
            });
        }
    }

    fn drain_runtime_events(&mut self) {
        for ev in self.bridge.drain_events() {
            self.state.handle_runtime_event(ev);
        }
    }

    fn ensure_seat_bound(&mut self, seat: &wl_seat::WlSeat, qh: &QueueHandle<Self>) {
        if self.text_input.is_none()
            && let Some(mgr) = self.text_input_manager.as_ref()
        {
            self.text_input = Some(mgr.get_text_input(seat, qh, TextInputData));
        }
        if self.data_device.is_none()
            && let Some(ddm) = self.data_device_manager.as_ref()
        {
            self.data_device = Some(ddm.get_data_device(qh, seat));
        }
    }

    fn sync_text_input(&mut self, want_ime: Option<egui::output::IMEOutput>) {
        let desired_rect = want_ime.map(|ime| {
            (
                ime.cursor_rect.min.x.floor() as i32,
                ime.cursor_rect.min.y.floor() as i32,
                ime.cursor_rect.width().ceil().max(1.0) as i32,
                ime.cursor_rect.height().ceil().max(1.0) as i32,
            )
        });
        self.desired_ime_rect = desired_rect;
        self.apply_desired_text_input_state();
    }

    fn apply_desired_text_input_state(&mut self) {
        let Some(text_input) = self.text_input.as_ref() else {
            return;
        };
        if !self.ime.surface_entered {
            return;
        }
        if let Some((x, y, w, h)) = self.desired_ime_rect {
            if !self.ime.protocol_enabled {
                text_input.enable();
                text_input.set_content_type(ContentHint::Multiline, ContentPurpose::Normal);
                text_input.set_cursor_rectangle(x, y, w, h);
                text_input.commit();
                self.ime.protocol_enabled = true;
                self.ime.last_cursor_rect = Some((x, y, w, h));
            } else if self.ime.last_cursor_rect != Some((x, y, w, h)) {
                text_input.set_cursor_rectangle(x, y, w, h);
                text_input.commit();
                self.ime.last_cursor_rect = Some((x, y, w, h));
            }
        } else if self.ime.protocol_enabled {
            text_input.disable();
            text_input.commit();
            self.ime.protocol_enabled = false;
            self.ime.last_cursor_rect = None;
            self.ime.active_preedit = false;
            self.ime.egui_ime_enabled = false;
            self.ime.pending_preedit = None;
            self.ime.pending_commit = None;
        }
    }

    fn set_wayland_clipboard(&mut self, text: String) {
        self.local_clipboard_text = text;
        let (Some(ddm), Some(device)) = (self.data_device_manager.as_ref(), self.data_device.as_ref())
        else {
            self.owns_selection = true;
            return;
        };
        let source = ddm.create_copy_paste_source(
            &self.qh,
            ["text/plain;charset=utf-8", "text/plain"],
        );
        source.set_selection(device, self.last_input_serial);
        self.copy_paste_source = Some(source);
        self.owns_selection = true;
    }

    fn request_clipboard_paste(&mut self) {
        if self.owns_selection {
            let text = self.local_clipboard_text.replace("\r\n", "\n");
            if !text.is_empty() {
                self.pending_egui_events.push(egui::Event::Paste(text));
                self.urgent_redraw = true;
                self.needs_redraw = true;
            }
            return;
        }

        let Some(device) = self.data_device.as_ref() else {
            return;
        };
        let Some(offer) = device.data().selection_offer() else {
            return;
        };
        let mime = offer.with_mime_types(|mimes| {
            ["text/plain;charset=utf-8", "text/plain"]
                .into_iter()
                .find(|candidate| mimes.iter().any(|m| m == candidate))
                .map(str::to_string)
        });
        let Some(mime) = mime else {
            return;
        };
        match offer.receive(mime) {
            Ok(mut pipe) => {
                let tx = self.paste_tx.clone();
                std::thread::spawn(move || {
                    let mut buf = Vec::new();
                    let _ = (&mut pipe)
                        .take(MAX_CLIPBOARD_PASTE_BYTES as u64)
                        .read_to_end(&mut buf);
                    if let Ok(text) = String::from_utf8(buf)
                        && !text.is_empty()
                    {
                        let _ = tx.send(text);
                    }
                });
            }
            Err(err) => {
                tracing::debug!(error = %err, "Failed to read Wayland clipboard selection");
            }
        }
    }

    fn handle_key_event(&mut self, event: KeyEvent, pressed: bool, repeat: bool) {
        if !self.keyboard_focused {
            return;
        }
        let mapped_key = map_keysym_to_egui_key(event.keysym);

        if pressed && let Some(key) = mapped_key {
            let cmd_only = self.modifiers.command && !self.modifiers.alt;
            if key == egui::Key::Copy || (cmd_only && key == egui::Key::C) {
                self.pending_egui_events.push(egui::Event::Copy);
                self.urgent_redraw = true;
                self.needs_redraw = true;
                return;
            }
            if key == egui::Key::Cut || (cmd_only && key == egui::Key::X) {
                self.pending_egui_events.push(egui::Event::Cut);
                self.urgent_redraw = true;
                self.needs_redraw = true;
                return;
            }
            if key == egui::Key::Paste || (cmd_only && key == egui::Key::V) {
                self.request_clipboard_paste();
                return;
            }
        }

        if let Some(key) = mapped_key {
            self.pending_egui_events.push(egui::Event::Key {
                key,
                physical_key: Some(key),
                pressed,
                repeat,
                modifiers: self.modifiers,
            });
        }

        if pressed
            && !self.modifiers.ctrl
            && !self.modifiers.command
            && !self.modifiers.alt
            && let Some(text) = event.utf8
            && !text.is_empty()
            && text.chars().all(is_printable_char)
        {
            self.pending_egui_events.push(egui::Event::Text(text));
        }

        self.urgent_redraw = true;
        self.needs_redraw = true;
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
            focused: self.keyboard_focused,
            modifiers: self.modifiers,
            events: std::mem::take(&mut self.pending_egui_events),
            ..Default::default()
        };
        raw_input
            .viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .native_pixels_per_point = Some(scale);

        let focus_requested = self.state.take_focus_text_input_request();
        let ime_preedit_active = self.ime.is_preedit_active();
        let mut hud_output = HudOutput::default();
        let full_output = self.egui_ctx.run(raw_input, |ctx| {
            let (hud_state, draft) =
                self.state
                    .hud_view_state_and_draft_mut(true, focus_requested, ime_preedit_active);
            hud_output = draw_hud(ctx, &hud_state, draft);
        });

        for cmd in &full_output.platform_output.commands {
            if let egui::OutputCommand::CopyText(text) = cmd {
                self.set_wayland_clipboard(text.clone());
            }
        }
        self.sync_text_input(full_output.platform_output.ime);

        let mut follow_up_redraw = false;
        for action in hud_output.actions {
            match action {
                HudAction::ToggleSession => self.state.toggle_session(),
                HudAction::ToggleMic => self.state.toggle_mic(),
                HudAction::ToggleTextInput => {
                    self.state.toggle_text_input();
                    follow_up_redraw = true;
                }
                HudAction::CloseTextInput => {
                    self.state.close_text_input();
                    follow_up_redraw = true;
                }
                HudAction::SendText => {
                    self.state.submit_text_draft();
                    follow_up_redraw = true;
                }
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
                HudAction::ApproveTool(request_id) => {
                    self.state.approve_pending(request_id);
                    follow_up_redraw = true;
                }
                HudAction::DenyTool(request_id) => {
                    self.state.deny_pending(request_id);
                    follow_up_redraw = true;
                }
                HudAction::CancelActiveTools => {
                    self.state.cancel_active_tools();
                    follow_up_redraw = true;
                }
                HudAction::CloseWindow => {
                    self.state.request_stop_if_active();
                    self.should_exit = true;
                    return;
                }
            }
        }

        self.sync_self_window_region();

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
                self.urgent_redraw = follow_up_redraw;
                if follow_up_redraw {
                    self.needs_redraw = true;
                }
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

    fn new_seat(&mut self, _conn: &Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat) {
        self.ensure_seat_bound(&seat, qh);
    }

    fn new_capability(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        self.ensure_seat_bound(&seat, qh);
        if capability == Capability::Pointer && self.pointer.is_none() {
            match self.seat_state.get_pointer(qh, &seat) {
                Ok(pointer) => self.pointer = Some(pointer),
                Err(err) => tracing::warn!(error = %err, "Failed to bind Wayland pointer"),
            }
        }
        if capability == Capability::Keyboard && self.keyboard.is_none() {
            // wl_seat v10+ emits native `KeyState::Repeated` events; avoid duplicate calloop timers.
            let kbd_res = if seat.version() >= 10 {
                self.seat_state.get_keyboard(qh, &seat, None)
            } else {
                self.seat_state.get_keyboard_with_repeat(
                    qh,
                    &seat,
                    None,
                    self.loop_handle.clone(),
                    Box::new(|runner, _kbd, event| {
                        runner.handle_key_event(event, true, true);
                    }),
                )
            };
            match kbd_res {
                Ok(keyboard) => self.keyboard = Some(keyboard),
                Err(err) => tracing::warn!(error = %err, "Failed to bind Wayland keyboard"),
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
        if capability == Capability::Keyboard
            && let Some(keyboard) = self.keyboard.take()
        {
            keyboard.release();
        }
    }

    fn remove_seat(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _seat: wl_seat::WlSeat) {
    }
}

impl KeyboardHandler for WaylandLayerRunner {
    fn enter(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        surface: &wl_surface::WlSurface,
        serial: u32,
        _raw: &[u32],
        _keysyms: &[Keysym],
    ) {
        if *surface == *self.layer_surface.wl_surface() {
            self.keyboard_focused = true;
            self.last_input_serial = serial;
            self.pending_egui_events
                .push(egui::Event::WindowFocused(true));
            self.urgent_redraw = true;
            self.needs_redraw = true;
        }
    }

    fn leave(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        surface: &wl_surface::WlSurface,
        _serial: u32,
    ) {
        if *surface == *self.layer_surface.wl_surface() {
            self.keyboard_focused = false;
            self.modifiers = egui::Modifiers::NONE;
            self.pending_egui_events
                .push(egui::Event::WindowFocused(false));
            self.urgent_redraw = true;
            self.needs_redraw = true;
        }
    }

    fn press_key(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        serial: u32,
        event: KeyEvent,
    ) {
        self.last_input_serial = serial;
        self.handle_key_event(event, true, false);
    }

    fn repeat_key(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _serial: u32,
        event: KeyEvent,
    ) {
        self.handle_key_event(event, true, true);
    }

    fn release_key(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _serial: u32,
        event: KeyEvent,
    ) {
        self.handle_key_event(event, false, false);
    }

    fn update_modifiers(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _serial: u32,
        modifiers: Modifiers,
        _raw_modifiers: RawModifiers,
        _layout: u32,
    ) {
        self.modifiers = egui::Modifiers {
            alt: modifiers.alt,
            ctrl: modifiers.ctrl,
            shift: modifiers.shift,
            mac_cmd: false,
            command: modifiers.ctrl,
        };
    }
}

impl DataDeviceHandler for WaylandLayerRunner {
    fn enter(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _data_device: &wl_data_device::WlDataDevice,
        _x: f64,
        _y: f64,
        _wl_surface: &wl_surface::WlSurface,
    ) {
    }

    fn leave(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _data_device: &wl_data_device::WlDataDevice,
    ) {
    }

    fn motion(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _data_device: &wl_data_device::WlDataDevice,
        _x: f64,
        _y: f64,
    ) {
    }

    fn selection(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _data_device: &wl_data_device::WlDataDevice,
    ) {
        if self.copy_paste_source.is_none() {
            self.owns_selection = false;
        }
    }

    fn drop_performed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _data_device: &wl_data_device::WlDataDevice,
    ) {
    }
}

impl DataOfferHandler for WaylandLayerRunner {
    fn source_actions(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _offer: &mut DragOffer,
        _actions: DndAction,
    ) {
    }

    fn selected_action(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _offer: &mut DragOffer,
        _actions: DndAction,
    ) {
    }
}

impl DataSourceHandler for WaylandLayerRunner {
    fn accept_mime(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _source: &wl_data_source::WlDataSource,
        _mime: Option<String>,
    ) {
    }

    fn send_request(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _source: &wl_data_source::WlDataSource,
        _mime: String,
        mut fd: WritePipe,
    ) {
        let _ = fd.write_all(self.local_clipboard_text.as_bytes());
    }

    fn cancelled(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        source: &wl_data_source::WlDataSource,
    ) {
        if self
            .copy_paste_source
            .as_ref()
            .is_some_and(|s| s.inner() == source)
        {
            self.copy_paste_source = None;
            self.owns_selection = false;
        }
    }

    fn dnd_dropped(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _source: &wl_data_source::WlDataSource,
    ) {
    }

    fn dnd_finished(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _source: &wl_data_source::WlDataSource,
    ) {
    }

    fn action(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _source: &wl_data_source::WlDataSource,
        _action: DndAction,
    ) {
    }
}

impl Dispatch2<ZwpTextInputManagerV3, WaylandLayerRunner> for TextInputManagerData {
    fn event(
        &self,
        _state: &mut WaylandLayerRunner,
        _proxy: &ZwpTextInputManagerV3,
        _event: <ZwpTextInputManagerV3 as Proxy>::Event,
        _conn: &Connection,
        _qh: &QueueHandle<WaylandLayerRunner>,
    ) {
    }
}

impl Dispatch2<ZwpTextInputV3, WaylandLayerRunner> for TextInputData {
    fn event(
        &self,
        state: &mut WaylandLayerRunner,
        _proxy: &ZwpTextInputV3,
        event: <ZwpTextInputV3 as Proxy>::Event,
        _conn: &Connection,
        _qh: &QueueHandle<WaylandLayerRunner>,
    ) {
        match event {
            TextInputEvent::Enter { surface } => {
                if surface == *state.layer_surface.wl_surface() {
                    state.ime.on_enter();
                    state.apply_desired_text_input_state();
                }
            }
            TextInputEvent::Leave { surface } => {
                _proxy.disable();
                _proxy.commit();
                if surface == *state.layer_surface.wl_surface() || state.ime.surface_entered {
                    state.ime.on_leave(&mut state.pending_egui_events);
                    state.urgent_redraw = true;
                    state.needs_redraw = true;
                }
            }
            TextInputEvent::PreeditString { text, .. } => {
                state.ime.on_preedit_string(text);
            }
            TextInputEvent::CommitString { text } => {
                state.ime.on_commit_string(text);
            }
            TextInputEvent::Done { .. } => {
                state.ime.on_done(&mut state.pending_egui_events);
                state.urgent_redraw = true;
                state.needs_redraw = true;
            }
            TextInputEvent::DeleteSurroundingText { .. } => {}
            _ => {}
        }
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
                    self.pending_egui_events.push(egui::Event::PointerMoved(pos));
                    if !self.egui_ctx.is_pointer_over_area() {
                        self.state.on_local_cursor_moved(pos.x, pos.y);
                    }
                    self.urgent_redraw = true;
                    self.needs_redraw = true;
                }
                PointerEventKind::Motion { .. } => {
                    self.pending_egui_events.push(egui::Event::PointerMoved(pos));
                    if !self.egui_ctx.is_pointer_over_area() {
                        self.state.on_local_cursor_moved(pos.x, pos.y);
                    }
                    self.needs_redraw = true;
                }
                PointerEventKind::Leave { .. } => {
                    self.pending_egui_events.push(egui::Event::PointerGone);
                    self.urgent_redraw = true;
                    self.needs_redraw = true;
                }
                PointerEventKind::Press { button, serial, .. } => {
                    self.last_input_serial = serial;
                    if let Some(egui_button) = map_pointer_button(button) {
                        self.pending_egui_events.push(egui::Event::PointerButton {
                            pos,
                            button: egui_button,
                            pressed: true,
                            modifiers: self.modifiers,
                        });
                        self.urgent_redraw = true;
                        self.needs_redraw = true;
                    }
                }
                PointerEventKind::Release { button, serial, .. } => {
                    self.last_input_serial = serial;
                    if let Some(egui_button) = map_pointer_button(button) {
                        self.pending_egui_events.push(egui::Event::PointerButton {
                            pos,
                            button: egui_button,
                            pressed: false,
                            modifiers: self.modifiers,
                        });
                        self.urgent_redraw = true;
                        self.needs_redraw = true;
                    }
                }
                PointerEventKind::Axis {
                    horizontal,
                    vertical,
                    ..
                } => {
                    let dx = if horizontal.discrete != 0 {
                        -(horizontal.discrete as f32) * 24.0
                    } else {
                        -(horizontal.absolute as f32)
                    };
                    let dy = if vertical.discrete != 0 {
                        -(vertical.discrete as f32) * 24.0
                    } else {
                        -(vertical.absolute as f32)
                    };
                    if dx != 0.0 || dy != 0.0 {
                        self.pending_egui_events.push(egui::Event::MouseWheel {
                            unit: egui::MouseWheelUnit::Point,
                            delta: egui::vec2(dx, dy),
                            modifiers: self.modifiers,
                        });
                        self.needs_redraw = true;
                    }
                }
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
    let text_input_manager = globals
        .bind::<ZwpTextInputManagerV3, _, _>(&qh, 1..=1, TextInputManagerData)
        .ok();
    let data_device_manager = DataDeviceManagerState::bind(&globals, &qh).ok();
    if text_input_manager.is_none() {
        tracing::info!(
            "Compositor does not advertise zwp_text_input_manager_v3; Wayland IME preedit will be unavailable"
        );
    }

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

    let self_window_region = Arc::clone(&runtime_cfg.self_window_region);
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
        .insert_source(
            Timer::from_duration(state.target_frame_interval()),
            |_, _, runner| {
                if runner.renderer.is_some() && !runner.frame_callback_pending {
                    runner.needs_redraw = true;
                }
                TimeoutAction::ToDuration(runner.state.target_frame_interval())
            },
        )
        .map_err(|err| anyhow::anyhow!("failed to insert frame timer into calloop: {err}"))?;

    let (paste_tx, paste_rx) = calloop_channel::channel::<String>();
    loop_handle
        .insert_source(paste_rx, |event, _, runner| {
            if let calloop_channel::Event::Msg(text) = event {
                let normalized = text.replace("\r\n", "\n");
                if !normalized.is_empty() {
                    runner
                        .pending_egui_events
                        .push(egui::Event::Paste(normalized));
                    runner.urgent_redraw = true;
                    runner.needs_redraw = true;
                }
            }
        })
        .map_err(|err| anyhow::anyhow!("failed to insert paste channel into calloop: {err}"))?;

    let click_through = click_through_from_env();
    tracing::info!(
        click_through,
        text_input_v3 = text_input_manager.is_some(),
        data_device = data_device_manager.is_some(),
        "Wayland layer-shell HUD-only click-through configured"
    );

    let mut runner = WaylandLayerRunner {
        renderer: None,
        layer_surface,
        compositor,
        pointer: None,
        keyboard: None,
        text_input_manager,
        text_input: None,
        data_device_manager,
        data_device: None,
        copy_paste_source: None,
        local_clipboard_text: String::new(),
        owns_selection: false,
        paste_tx,
        loop_handle: loop_handle.clone(),
        registry_state,
        seat_state,
        output_state,
        conn,
        qh: qh.clone(),
        state,
        bridge,
        egui_ctx,
        corner,
        logical_width: init_w,
        logical_height: init_h,
        scale_factor: 1,
        started_at: Instant::now(),
        pending_egui_events: Vec::new(),
        keyboard_focused: false,
        modifiers: egui::Modifiers::NONE,
        last_input_serial: 0,
        ime: WaylandImeState::default(),
        desired_ime_rect: None,
        frame_callback_pending: false,
        last_render_at: None,
        click_through,
        last_input_rects: None,
        urgent_redraw: false,
        self_window_region,
        needs_redraw: false,
        should_exit: false,
        fatal_error: None,
    };

    let existing_seats: Vec<wl_seat::WlSeat> = runner.seat_state.seats().collect();
    for seat in existing_seats {
        runner.ensure_seat_bound(&seat, &qh);
    }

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
    if let Some(ti) = runner.text_input.take() {
        ti.destroy();
    }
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
            self_window_region: desktop_io::control::new_self_window_region(),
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

    #[test]
    fn wayland_ime_state_handles_vietnamese_preedit_commit_and_cancel() {
        let mut ime = WaylandImeState::default();
        let mut events = Vec::new();

        // Preedit before enter is ignored
        ime.on_preedit_string(Some("tie".to_string()));
        ime.on_done(&mut events);
        assert!(events.is_empty());

        // Enter -> Telex preedit sequence -> commit
        ime.on_enter();
        ime.on_preedit_string(Some("tie".to_string()));
        ime.on_done(&mut events);
        assert_eq!(
            events,
            vec![
                egui::Event::Ime(egui::ImeEvent::Enabled),
                egui::Event::Ime(egui::ImeEvent::Preedit("tie".to_string())),
            ]
        );
        assert!(ime.is_preedit_active());
        events.clear();

        // Preedit update keeps Enabled without duplicating it
        ime.on_preedit_string(Some("tiế".to_string()));
        ime.on_done(&mut events);
        assert_eq!(
            events,
            vec![egui::Event::Ime(egui::ImeEvent::Preedit("tiế".to_string()))]
        );
        events.clear();

        // Commit clears preedit and disables IME
        ime.on_commit_string(Some("tiếng".to_string()));
        ime.on_done(&mut events);
        assert_eq!(
            events,
            vec![
                egui::Event::Ime(egui::ImeEvent::Commit("tiếng".to_string())),
                egui::Event::Ime(egui::ImeEvent::Disabled),
            ]
        );
        assert!(!ime.is_preedit_active());
        events.clear();

        // Commit WITHOUT prior preedit emits Enabled -> Commit -> Disabled
        ime.on_commit_string(Some("việt".to_string()));
        ime.on_done(&mut events);
        assert_eq!(
            events,
            vec![
                egui::Event::Ime(egui::ImeEvent::Enabled),
                egui::Event::Ime(egui::ImeEvent::Commit("việt".to_string())),
                egui::Event::Ime(egui::ImeEvent::Disabled),
            ]
        );
        events.clear();

        // Commit + immediate new preedit in the same Done
        ime.on_commit_string(Some("nam ".to_string()));
        ime.on_preedit_string(Some("ơ".to_string()));
        ime.on_done(&mut events);
        assert_eq!(
            events,
            vec![
                egui::Event::Ime(egui::ImeEvent::Enabled),
                egui::Event::Ime(egui::ImeEvent::Commit("nam ".to_string())),
                egui::Event::Ime(egui::ImeEvent::Enabled),
                egui::Event::Ime(egui::ImeEvent::Preedit("ơ".to_string())),
            ]
        );
        assert!(ime.is_preedit_active());
        events.clear();

        // Cancelled preedit (empty string) clears and disables
        ime.on_preedit_string(Some(String::new()));
        ime.on_done(&mut events);
        assert_eq!(
            events,
            vec![
                egui::Event::Ime(egui::ImeEvent::Preedit(String::new())),
                egui::Event::Ime(egui::ImeEvent::Disabled),
            ]
        );
        assert!(!ime.is_preedit_active());
        events.clear();

        // Leave during active preedit clears and disables
        ime.on_preedit_string(Some("đ".to_string()));
        ime.on_done(&mut events);
        events.clear();
        ime.on_leave(&mut events);
        assert_eq!(
            events,
            vec![
                egui::Event::Ime(egui::ImeEvent::Preedit(String::new())),
                egui::Event::Ime(egui::ImeEvent::Disabled),
            ]
        );
        assert!(!ime.is_preedit_active());
    }

    #[test]
    fn map_keysym_to_egui_key_covers_editing_navigation_and_shortcuts() {
        assert_eq!(map_keysym_to_egui_key(Keysym::Return), Some(egui::Key::Enter));
        assert_eq!(
            map_keysym_to_egui_key(Keysym::KP_Enter),
            Some(egui::Key::Enter)
        );
        assert_eq!(
            map_keysym_to_egui_key(Keysym::BackSpace),
            Some(egui::Key::Backspace)
        );
        assert_eq!(
            map_keysym_to_egui_key(Keysym::Delete),
            Some(egui::Key::Delete)
        );
        assert_eq!(map_keysym_to_egui_key(Keysym::Escape), Some(egui::Key::Escape));
        assert_eq!(map_keysym_to_egui_key(Keysym::Tab), Some(egui::Key::Tab));
        assert_eq!(
            map_keysym_to_egui_key(Keysym::Left),
            Some(egui::Key::ArrowLeft)
        );
        assert_eq!(
            map_keysym_to_egui_key(Keysym::Right),
            Some(egui::Key::ArrowRight)
        );
        assert_eq!(map_keysym_to_egui_key(Keysym::Up), Some(egui::Key::ArrowUp));
        assert_eq!(
            map_keysym_to_egui_key(Keysym::Down),
            Some(egui::Key::ArrowDown)
        );
        assert_eq!(map_keysym_to_egui_key(Keysym::c), Some(egui::Key::C));
        assert_eq!(map_keysym_to_egui_key(Keysym::V), Some(egui::Key::V));
        assert_eq!(map_keysym_to_egui_key(Keysym::XF86_Paste), Some(egui::Key::Paste));
        assert_eq!(map_keysym_to_egui_key(Keysym::_5), Some(egui::Key::Num5));
    }
}
