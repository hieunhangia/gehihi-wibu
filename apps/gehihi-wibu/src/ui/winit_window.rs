use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Context as _;
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::window::{Window, WindowId, WindowLevel};

use desktop_io::cursor::GlobalPointerProbe;

use crate::ui::app_state::AvatarAppState;
use crate::ui::controller::{RuntimeBridge, RuntimeConfig, WakeCallback};
use crate::ui::hud::{
    HudAction, HudOutput, click_through_from_env, configure_hud_fonts, draw_hud,
    point_in_interactive_rects,
};
use crate::ui::renderer::NativeRenderer;
use crate::ui::theme;

pub const HIDE_FROM_CAPTURE_ENV: &str = "GEHIHI_HIDE_FROM_CAPTURE";

/// Parse `GEHIHI_HIDE_FROM_CAPTURE` using a custom lookup function.
/// Defaults to `false` when unset, empty, or invalid (logging a warning on invalid values).
pub fn parse_hide_from_capture_with<F>(lookup: F) -> bool
where
    F: Fn(&str) -> Option<String>,
{
    crate::config::parse_bool_env_or_default(HIDE_FROM_CAPTURE_ENV, false, lookup)
}

pub fn hide_from_capture_from_env() -> bool {
    parse_hide_from_capture_with(|k| std::env::var(k).ok())
}

#[cfg(target_os = "windows")]
fn apply_windows_capture_exclusion(window: &Window) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE,
    };

    let handle = match window.window_handle() {
        Ok(handle) => handle,
        Err(err) => {
            tracing::warn!(
                error = %err,
                "Failed to retrieve Win32 window handle for GEHIHI_HIDE_FROM_CAPTURE"
            );
            return;
        }
    };

    let RawWindowHandle::Win32(win32_handle) = handle.as_raw() else {
        tracing::warn!("Unexpected non-Win32 raw window handle; skipping GEHIHI_HIDE_FROM_CAPTURE");
        return;
    };

    let hwnd = win32_handle.hwnd.get() as HWND;
    // SAFETY: `hwnd` is a valid Win32 window handle owned by `window` on the creating UI thread.
    let ok = unsafe { SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) };
    if ok != 0 {
        tracing::info!("Enabled Windows screen-capture exclusion (WDA_EXCLUDEFROMCAPTURE)");
    } else {
        let os_err = std::io::Error::last_os_error();
        tracing::warn!(
            error = %os_err,
            "SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE) failed (requires Windows 10 2004+ / Windows 11); window will remain visible in captures"
        );
    }
}

#[cfg(target_os = "windows")]
fn set_windows_no_activate(window: &Window, no_activate: bool) -> bool {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GetWindowLongPtrW, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
        SWP_NOZORDER, SetWindowLongPtrW, SetWindowPos, WS_EX_NOACTIVATE,
    };

    let handle = match window.window_handle() {
        Ok(handle) => handle,
        Err(err) => {
            tracing::warn!(
                error = %err,
                "Failed to retrieve Win32 window handle for WS_EX_NOACTIVATE"
            );
            return false;
        }
    };

    let RawWindowHandle::Win32(win32_handle) = handle.as_raw() else {
        tracing::warn!("Unexpected non-Win32 raw window handle; skipping WS_EX_NOACTIVATE");
        return false;
    };

    let hwnd = win32_handle.hwnd.get() as HWND;
    // SAFETY: `hwnd` is a valid Win32 window handle owned by `window` on the creating UI thread.
    let current_style = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) };
    let no_activate_bit = WS_EX_NOACTIVATE as isize;
    let new_style = if no_activate {
        current_style | no_activate_bit
    } else {
        current_style & !no_activate_bit
    };

    // SAFETY: `hwnd` is valid on the UI thread; updating `GWL_EXSTYLE` with `new_style`.
    let prev = unsafe { SetWindowLongPtrW(hwnd, GWL_EXSTYLE, new_style) };
    if prev == 0 {
        let os_err = std::io::Error::last_os_error();
        if os_err.raw_os_error().unwrap_or(0) != 0 {
            tracing::warn!(
                error = %os_err,
                no_activate,
                "SetWindowLongPtrW(GWL_EXSTYLE) failed"
            );
            return false;
        }
    }

    // SAFETY: `hwnd` is valid on the UI thread; null `hWndInsertAfter` is ignored with `SWP_NOZORDER`.
    let ok = unsafe {
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        )
    };
    if ok == 0 {
        let os_err = std::io::Error::last_os_error();
        tracing::warn!(
            error = %os_err,
            no_activate,
            "SetWindowPos(SWP_FRAMECHANGED) failed after updating WS_EX_NOACTIVATE"
        );
        return false;
    }

    true
}

#[cfg(target_os = "windows")]
mod win_clipboard {
    use std::mem::size_of;
    use std::ptr;
    use std::slice;

    use windows_sys::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable,
        OpenClipboard, SetClipboardData,
    };
    use windows_sys::Win32::System::Memory::{
        GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
    };
    use windows_sys::Win32::System::Ole::CF_UNICODETEXT;

    const MAX_CLIPBOARD_UTF8_BYTES: usize = 1024 * 1024;

    struct OpenGuard;
    impl Drop for OpenGuard {
        fn drop(&mut self) {
            // SAFETY: Constructed only after OpenClipboard succeeds.
            unsafe {
                let _ = CloseClipboard();
            }
        }
    }

    struct AllocGuard {
        handle: HGLOBAL,
        armed: bool,
    }
    impl Drop for AllocGuard {
        fn drop(&mut self) {
            if self.armed && !self.handle.is_null() {
                // SAFETY: Handle was not transferred to the clipboard.
                unsafe {
                    let _ = GlobalFree(self.handle);
                }
            }
        }
    }

    struct LockGuard {
        handle: HGLOBAL,
        ptr: *mut u8,
    }
    impl LockGuard {
        fn lock(handle: HGLOBAL) -> Option<Self> {
            // SAFETY: Caller supplies a valid HGLOBAL.
            let ptr = unsafe { GlobalLock(handle) } as *mut u8;
            if ptr.is_null() {
                None
            } else {
                Some(Self { handle, ptr })
            }
        }
    }
    impl Drop for LockGuard {
        fn drop(&mut self) {
            // SAFETY: Paired with successful GlobalLock.
            unsafe {
                let _ = GlobalUnlock(self.handle);
            }
        }
    }

    fn open_clipboard() -> Option<OpenGuard> {
        for _ in 0..5 {
            // SAFETY: Null hwnd associates the open clipboard with the current task.
            if unsafe { OpenClipboard(ptr::null_mut()) } != 0 {
                return Some(OpenGuard);
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        None
    }

    pub fn read_text() -> Option<String> {
        let _open = open_clipboard()?;
        // SAFETY: Clipboard is open on the current thread.
        if unsafe { IsClipboardFormatAvailable(CF_UNICODETEXT as u32) } == 0 {
            return None;
        }
        // SAFETY: Format verified above.
        let handle = unsafe { GetClipboardData(CF_UNICODETEXT as u32) } as HGLOBAL;
        if handle.is_null() {
            return None;
        }
        // SAFETY: Handle returned by GetClipboardData while clipboard is open.
        let size_bytes = unsafe { GlobalSize(handle) };
        if size_bytes < size_of::<u16>() {
            return None;
        }
        let max_bytes = (MAX_CLIPBOARD_UTF8_BYTES + 1).saturating_mul(4);
        let bounded_bytes = size_bytes.min(max_bytes);
        let unit_count = bounded_bytes / size_of::<u16>();
        let lock = LockGuard::lock(handle)?;
        // SAFETY: Locked memory region is valid for at least `unit_count * 2` bytes.
        let units = unsafe { slice::from_raw_parts(lock.ptr as *const u16, unit_count) };
        let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
        let text = String::from_utf16_lossy(&units[..end]);
        (text.len() <= MAX_CLIPBOARD_UTF8_BYTES).then_some(text)
    }

    pub fn write_text(text: &str) {
        if text.contains('\0') {
            return;
        }
        let mut encoded: Vec<u16> = text.encode_utf16().collect();
        encoded.push(0);
        let byte_len = encoded.len().saturating_mul(size_of::<u16>());

        // SAFETY: Allocating movable memory for SetClipboardData.
        let handle = unsafe { GlobalAlloc(GMEM_MOVEABLE, byte_len) };
        if handle.is_null() {
            return;
        }
        let mut alloc_guard = AllocGuard {
            handle,
            armed: true,
        };
        {
            let Some(lock) = LockGuard::lock(handle) else {
                return;
            };
            // SAFETY: Allocated `byte_len` bytes, copying `byte_len` bytes.
            unsafe {
                ptr::copy_nonoverlapping(encoded.as_ptr() as *const u8, lock.ptr, byte_len);
            }
        }
        let Some(_open) = open_clipboard() else {
            return;
        };
        // SAFETY: Clipboard is open on the current thread.
        if unsafe { EmptyClipboard() } == 0 {
            return;
        }
        // SAFETY: Ownership of `handle` transfers to OS on non-null return.
        if !unsafe { SetClipboardData(CF_UNICODETEXT as u32, handle as HANDLE) }.is_null() {
            alloc_guard.armed = false;
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum UserEvent {
    RuntimeWake,
}

struct WinitDesktopRunner {
    state: AvatarAppState,
    bridge: RuntimeBridge,
    window: Option<Arc<Window>>,
    egui_ctx: Option<egui::Context>,
    egui_state: Option<egui_winit::State>,
    renderer: Option<NativeRenderer>,
    next_frame_at: Instant,
    minimized: bool,
    click_through: bool,
    pointer_probe: GlobalPointerProbe,
    cursor_hittest: bool,
    hud_interactive_rects: Vec<egui::Rect>,
    hud_drag_handle_rect: Option<egui::Rect>,
    last_cursor_logical: Option<egui::Pos2>,
    last_hittest_poll: Instant,
    ime_preedit_active: bool,
    #[cfg(target_os = "windows")]
    windows_no_activate: bool,
    startup_error: Option<anyhow::Error>,
}

impl WinitDesktopRunner {
    fn drain_runtime_events(&mut self) {
        for ev in self.bridge.drain_events() {
            self.state.handle_runtime_event(ev);
        }
    }

    fn sync_window_activation(&mut self, window: &Window) {
        #[cfg(target_os = "windows")]
        {
            let want_no_activate = !self.state.is_text_input_open();
            if want_no_activate != self.windows_no_activate
                && set_windows_no_activate(window, want_no_activate)
            {
                self.windows_no_activate = want_no_activate;
                if !want_no_activate {
                    window.focus_window();
                }
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = (self, window);
        }
    }

    fn sync_cursor_hittest(&mut self, window: &Window) {
        if !self.click_through
            || !self.pointer_probe.is_supported()
            || self.hud_interactive_rects.is_empty()
        {
            if !self.cursor_hittest && window.set_cursor_hittest(true).is_ok() {
                self.cursor_hittest = true;
            }
            return;
        }

        let want_hittest = match (
            self.pointer_probe.query_physical(),
            window.inner_position().ok(),
        ) {
            (Some((px, py)), Some(win_pos)) => {
                let sf = window.scale_factor() as f32;
                let safe_sf = if sf.is_finite() && sf > 0.0 { sf } else { 1.0 };
                let lx = (px - win_pos.x) as f32 / safe_sf;
                let ly = (py - win_pos.y) as f32 / safe_sf;
                point_in_interactive_rects(
                    egui::Pos2::new(lx, ly),
                    &self.hud_interactive_rects,
                    4.0,
                )
            }
            // Fail-safe: never lock out HUD controls if global pointer or window pos is unavailable.
            _ => true,
        };

        if want_hittest != self.cursor_hittest && window.set_cursor_hittest(want_hittest).is_ok() {
            self.cursor_hittest = want_hittest;
        }
    }
}

impl ApplicationHandler<UserEvent> for WinitDesktopRunner {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }

        #[allow(unused_mut)]
        let mut attrs = Window::default_attributes()
            .with_title("Trợ lý màn hình")
            .with_inner_size(LogicalSize::new(
                theme::WINDOW_WIDTH as f64,
                theme::WINDOW_HEIGHT as f64,
            ))
            .with_min_inner_size(LogicalSize::new(
                theme::WINDOW_MIN_WIDTH as f64,
                theme::WINDOW_MIN_HEIGHT as f64,
            ))
            .with_transparent(true)
            .with_decorations(false)
            .with_resizable(false)
            .with_active(false)
            .with_window_level(WindowLevel::AlwaysOnTop);

        #[cfg(target_os = "windows")]
        {
            use winit::platform::windows::WindowAttributesExtWindows;
            attrs = attrs
                .with_drag_and_drop(false)
                .with_no_redirection_bitmap(true)
                .with_undecorated_shadow(false);
        }

        let window = match event_loop.create_window(attrs) {
            Ok(win) => Arc::new(win),
            Err(err) => {
                self.startup_error = Some(anyhow::Error::new(err).context("failed to create window"));
                event_loop.exit();
                return;
            }
        };

        #[cfg(target_os = "windows")]
        {
            self.windows_no_activate = set_windows_no_activate(&window, true);
        }

        if hide_from_capture_from_env() {
            #[cfg(target_os = "windows")]
            {
                apply_windows_capture_exclusion(&window);
            }
            #[cfg(not(target_os = "windows"))]
            {
                tracing::info!(
                    env = HIDE_FROM_CAPTURE_ENV,
                    "GEHIHI_HIDE_FROM_CAPTURE=true is only supported on Windows; ignoring on this platform"
                );
            }
        }

        let egui_ctx = egui::Context::default();
        configure_hud_fonts(&egui_ctx);

        let scale_factor = window.scale_factor() as f32;
        let egui_state = egui_winit::State::new(
            egui_ctx.clone(),
            egui::ViewportId::ROOT,
            event_loop,
            Some(scale_factor),
            window.theme(),
            None,
        );

        let phys = window.inner_size();
        let renderer = match NativeRenderer::new(Arc::clone(&window), phys.width, phys.height) {
            Ok(r) => r,
            Err(err) => {
                self.startup_error = Some(err.context("failed to initialize NativeRenderer"));
                event_loop.exit();
                return;
            }
        };

        self.state.set_display_scale(scale_factor);
        window.request_redraw();

        tracing::info!(
            click_through = self.click_through,
            pointer_probe_supported = self.pointer_probe.is_supported(),
            "Winit overlay window initialized"
        );

        self.window = Some(window);
        self.egui_ctx = Some(egui_ctx);
        self.egui_state = Some(egui_state);
        self.renderer = Some(renderer);
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, event: UserEvent) {
        match event {
            UserEvent::RuntimeWake => {
                self.drain_runtime_events();
            }
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        let Some(window) = self.window.as_ref().map(Arc::clone) else {
            return;
        };
        if window_id != window.id() {
            return;
        }
        // Pre-sync IME state and Windows Unicode clipboard BEFORE egui_winit consumes the event.
        match &event {
            WindowEvent::Ime(ime) => match ime {
                winit::event::Ime::Preedit(text, Some(_)) => {
                    self.ime_preedit_active = !text.is_empty();
                }
                winit::event::Ime::Commit(_) => {
                    if !self.ime_preedit_active
                        && let Some(egui_state) = self.egui_state.as_mut()
                    {
                        egui_state.ime_event_enable();
                    }
                    self.ime_preedit_active = false;
                }
                winit::event::Ime::Preedit(_, None) | winit::event::Ime::Disabled => {
                    self.ime_preedit_active = false;
                }
                winit::event::Ime::Enabled => {}
            },
            WindowEvent::Focused(false) => {
                self.ime_preedit_active = false;
            }
            #[cfg(target_os = "windows")]
            WindowEvent::KeyboardInput {
                event: key_ev,
                is_synthetic: false,
                ..
            } if key_ev.state == ElementState::Pressed => {
                if let Some(egui_state) = self.egui_state.as_mut() {
                    let mods = egui_state.egui_input().modifiers;
                    let is_paste = matches!(
                        key_ev.physical_key,
                        winit::keyboard::PhysicalKey::Code(winit::keyboard::KeyCode::KeyV)
                    ) && (mods.ctrl || mods.command)
                        && !mods.alt
                        || matches!(
                            key_ev.physical_key,
                            winit::keyboard::PhysicalKey::Code(winit::keyboard::KeyCode::Insert)
                        ) && mods.shift;
                    if is_paste {
                        // Always overwrite fallback clipboard so an empty OS clipboard never pastes stale text.
                        egui_state.set_clipboard_text(win_clipboard::read_text().unwrap_or_default());
                    }
                }
            }
            _ => {}
        }

        let Some(egui_resp) = self
            .egui_state
            .as_mut()
            .map(|egui_state| egui_state.on_window_event(&window, &event))
        else {
            return;
        };

        match event {
            WindowEvent::CloseRequested => {
                window.set_visible(false);
                self.state.request_stop_if_active();
                self.bridge.shutdown();
                event_loop.exit();
            }
            WindowEvent::Resized(size) => {
                self.minimized = size.width == 0 || size.height == 0;
                if let Some(renderer) = self.renderer.as_mut() {
                    renderer.resize(size.width, size.height);
                }
                if !self.minimized {
                    window.request_redraw();
                }
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                self.state.set_display_scale(scale_factor as f32);
                window.request_redraw();
            }
            WindowEvent::CursorMoved { position, .. } => {
                let sf = window.scale_factor() as f32;
                let safe_sf = if sf.is_finite() && sf > 0.0 { sf } else { 1.0 };
                let lx = position.x as f32 / safe_sf;
                let ly = position.y as f32 / safe_sf;
                self.last_cursor_logical = Some(egui::Pos2::new(lx, ly));
                let pointer_over_area = self
                    .egui_ctx
                    .as_ref()
                    .is_some_and(|ctx| ctx.is_pointer_over_area());
                if !egui_resp.consumed && !pointer_over_area {
                    self.state.on_local_cursor_moved(lx, ly);
                }
            }
            WindowEvent::CursorLeft { .. } => {
                self.last_cursor_logical = None;
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } => {
                let on_drag_handle = self
                    .last_cursor_logical
                    .zip(self.hud_drag_handle_rect)
                    .is_some_and(|(pos, rect)| rect.expand(2.0).contains(pos));
                let in_interactive_rect = self.last_cursor_logical.is_some_and(|pos| {
                    point_in_interactive_rects(pos, &self.hud_interactive_rects, 2.0)
                });
                let egui_wants_pointer = self
                    .egui_ctx
                    .as_ref()
                    .is_some_and(|ctx| ctx.is_pointer_over_area() || ctx.wants_pointer_input());
                if on_drag_handle
                    || (!egui_resp.consumed && !egui_wants_pointer && !in_interactive_rect)
                {
                    let _ = window.drag_window();
                }
            }
            WindowEvent::RedrawRequested => {
                self.drain_runtime_events();
                let phys_size = window.inner_size();
                let is_minimized = window.is_minimized().unwrap_or(false)
                    || phys_size.width == 0
                    || phys_size.height == 0;
                self.minimized = is_minimized;
                if is_minimized {
                    self.next_frame_at = Instant::now() + Duration::from_millis(250);
                    return;
                }

                let sf = window.scale_factor() as f32;
                self.state.set_display_scale(sf);
                self.state.tick(Instant::now());
                self.next_frame_at = Instant::now() + self.state.target_frame_interval();

                let (Some(egui_ctx), Some(egui_state), Some(renderer)) = (
                    self.egui_ctx.as_ref(),
                    self.egui_state.as_mut(),
                    self.renderer.as_mut(),
                ) else {
                    return;
                };

                let raw_input = egui_state.take_egui_input(&window);
                let focus_requested = self.state.take_focus_text_input_request();
                let ime_preedit_active = self.ime_preedit_active;
                let mut hud_output = HudOutput::default();
                let mut full_output = egui_ctx.run(raw_input, |ctx| {
                    let (hud_state, draft) = self.state.hud_view_state_and_draft_mut(
                        false,
                        focus_requested,
                        ime_preedit_active,
                    );
                    hud_output = draw_hud(ctx, &hud_state, draft);
                });

                self.hud_interactive_rects = hud_output.interactive_rects;
                self.hud_drag_handle_rect = hud_output.drag_handle_rect;
                if full_output.platform_output.ime.is_none() {
                    self.ime_preedit_active = false;
                }

                #[cfg(target_os = "windows")]
                for cmd in &full_output.platform_output.commands {
                    if let egui::OutputCommand::CopyText(text) = cmd {
                        win_clipboard::write_text(text);
                    }
                }

                egui_state.handle_platform_output(
                    &window,
                    std::mem::take(&mut full_output.platform_output),
                );

                for action in hud_output.actions {
                    match action {
                        HudAction::ToggleSession => self.state.toggle_session(),
                        HudAction::ToggleMic => self.state.toggle_mic(),
                        HudAction::ToggleTextInput => {
                            self.state.toggle_text_input();
                            window.request_redraw();
                        }
                        HudAction::CloseTextInput => {
                            self.state.close_text_input();
                            window.request_redraw();
                        }
                        HudAction::SendText => {
                            self.state.submit_text_draft();
                            window.request_redraw();
                        }
                        HudAction::DismissNotice => self.state.dismiss_notice(),
                        HudAction::CycleWindowScale => {
                            self.state.cycle_window_scale();
                            let (w, h) = self.state.window_size_logical();
                            let _ = window.request_inner_size(LogicalSize::new(w as f64, h as f64));
                        }
                        HudAction::CloseWindow => {
                            window.set_visible(false);
                            self.state.request_stop_if_active();
                            self.bridge.shutdown();
                            event_loop.exit();
                            return;
                        }
                        HudAction::CancelActiveTools => {
                            self.state.cancel_active_tools();
                            window.request_redraw();
                        }
                        HudAction::CycleCorner => {}
                    }
                }

                match renderer.render_frame(self.state.render_input(), egui_ctx, full_output, sf) {
                    Ok(()) => {
                        let cached_id = renderer.cached_avatar_model_id();
                        self.state.release_cpu_assets_if_uploaded(cached_id);
                    }
                    Err(wgpu::SurfaceError::Lost | wgpu::SurfaceError::Outdated) => {
                        renderer.reconfigure();
                    }
                    Err(wgpu::SurfaceError::Timeout) => {
                        tracing::debug!("wgpu surface acquire timed out");
                    }
                    Err(wgpu::SurfaceError::OutOfMemory) => {
                        tracing::error!("wgpu surface out of memory; shutting down");
                        self.state.request_stop_if_active();
                        self.bridge.shutdown();
                        event_loop.exit();
                    }
                    Err(wgpu::SurfaceError::Other) => {
                        tracing::warn!("wgpu surface error: Other");
                    }
                }
                self.sync_window_activation(&window);
                self.sync_cursor_hittest(&window);
            }
            _ => {
                if egui_resp.repaint {
                    window.request_redraw();
                }
            }
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        self.drain_runtime_events();
        let now = Instant::now();
        if self.minimized {
            event_loop.set_control_flow(ControlFlow::WaitUntil(now + Duration::from_millis(250)));
            return;
        }
        if self.click_through
            && self.pointer_probe.is_supported()
            && now.duration_since(self.last_hittest_poll) >= Duration::from_millis(33)
            && let Some(window) = self.window.as_ref().map(Arc::clone)
        {
            self.last_hittest_poll = now;
            self.sync_cursor_hittest(&window);
        }
        if now >= self.next_frame_at {
            self.next_frame_at = now + self.state.target_frame_interval();
            if let Some(window) = &self.window {
                window.request_redraw();
            }
        }
        event_loop.set_control_flow(ControlFlow::WaitUntil(self.next_frame_at));
    }
}

pub fn run_winit_window(runtime_cfg: RuntimeConfig) -> anyhow::Result<()> {
    let event_loop = EventLoop::<UserEvent>::with_user_event()
        .build()
        .context("failed to create winit event loop")?;

    let proxy = event_loop.create_proxy();
    let wake: WakeCallback = Arc::new(move || {
        let _ = proxy.send_event(UserEvent::RuntimeWake);
    });

    let bridge = RuntimeBridge::start(runtime_cfg.clone(), Some(wake))?;
    let mut state = AvatarAppState::new(runtime_cfg);
    if let Some(tx) = bridge.command_sender() {
        state.set_controller_sender(tx);
    }

    let initial_frame_interval = state.target_frame_interval();
    let mut runner = WinitDesktopRunner {
        state,
        bridge,
        window: None,
        egui_ctx: None,
        egui_state: None,
        renderer: None,
        next_frame_at: Instant::now() + initial_frame_interval,
        minimized: false,
        click_through: click_through_from_env(),
        pointer_probe: GlobalPointerProbe::new(),
        cursor_hittest: true,
        hud_interactive_rects: Vec::new(),
        hud_drag_handle_rect: None,
        last_cursor_logical: None,
        last_hittest_poll: Instant::now(),
        ime_preedit_active: false,
        #[cfg(target_os = "windows")]
        windows_no_activate: false,
        startup_error: None,
    };

    let run_result = event_loop.run_app(&mut runner);
    runner.bridge.shutdown();

    if let Some(err) = runner.startup_error.take() {
        return Err(err);
    }

    run_result.context("winit event loop exited with error")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_hide_from_capture_defaults_to_false_when_unset_or_blank() {
        assert!(!parse_hide_from_capture_with(|_| None));
        assert!(!parse_hide_from_capture_with(|_| Some(String::new())));
        assert!(!parse_hide_from_capture_with(|_| Some("   ".to_string())));
    }

    #[test]
    fn parse_hide_from_capture_accepts_truthy_variants() {
        for val in ["true", "TRUE", " 1 ", "yes", "On"] {
            assert!(
                parse_hide_from_capture_with(|_| Some(val.to_string())),
                "expected {val:?} to parse as true"
            );
        }
    }

    #[test]
    fn parse_hide_from_capture_accepts_falsy_variants() {
        for val in ["false", "FALSE", "0", "no", "Off"] {
            assert!(
                !parse_hide_from_capture_with(|_| Some(val.to_string())),
                "expected {val:?} to parse as false"
            );
        }
    }

    #[test]
    fn parse_hide_from_capture_falls_back_to_false_on_invalid_values() {
        for val in ["maybe", "2", "enabled"] {
            assert!(
                !parse_hide_from_capture_with(|_| Some(val.to_string())),
                "expected invalid value {val:?} to fall back to false"
            );
        }
    }
}
