//! Thin desktop platform dispatch uniting `platform-desktop-common`, `platform-wayland`, and `platform-windows`.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

use anyhow::{Result, bail};
use tokio::sync::{mpsc, watch};

pub use platform_desktop_common::control::DesktopControlPorts;
pub use platform_desktop_common::cursor::{
    AvatarAnchor, CursorCoordinateSpace, DEFAULT_EYE_VIEWPORT_UV, GlobalCursorSample,
    NormalizedGaze, WindowScreenRect, cursor_to_gaze_with_eye_uv,
};
pub use platform_desktop_common::screen::{
    DisplayServer, ScreenCaptureConfig, ScreenEvent, detect_display_server,
    format_screen_error_vietnamese,
};
pub use platform_desktop_common::screen_frame::{
    MAX_VIDEO_FRAME_BYTES, create_screen_off_sentinel_jpeg,
};
use platform_ports::SystemControlPort;

pub fn init_dpi_awareness() {
    #[cfg(target_os = "windows")]
    platform_windows::init_windows_dpi_awareness();
}

pub fn create_control_ports() -> DesktopControlPorts {
    #[cfg(target_os = "linux")]
    {
        platform_wayland::create_control_ports()
    }
    #[cfg(target_os = "windows")]
    {
        platform_windows::create_control_ports()
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        panic!("Desktop control ports are only supported on Linux Wayland and Windows")
    }
}

pub fn create_system_control() -> Arc<dyn SystemControlPort> {
    #[cfg(target_os = "linux")]
    {
        platform_wayland::create_system_control()
    }
    #[cfg(target_os = "windows")]
    {
        platform_windows::create_system_control()
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        panic!("Desktop system control is only supported on Linux Wayland and Windows")
    }
}

#[cfg(any(target_os = "linux", target_os = "windows"))]
enum CaptureBackendHandle {
    #[cfg(target_os = "linux")]
    Wayland(platform_wayland::WaylandCaptureHandle),
    #[cfg(target_os = "windows")]
    Windows(platform_windows::WindowsCaptureHandle),
}

pub struct ScreenCaptureEngine {
    running: Arc<AtomicBool>,
    event_tx: mpsc::Sender<ScreenEvent>,
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    backend: Option<CaptureBackendHandle>,
}

impl ScreenCaptureEngine {
    pub fn start(config: ScreenCaptureConfig, event_tx: mpsc::Sender<ScreenEvent>) -> Result<Self> {
        Self::start_cancellable(config, event_tx, None)
    }

    pub fn start_cancellable(
        config: ScreenCaptureConfig,
        event_tx: mpsc::Sender<ScreenEvent>,
        cancel_rx: Option<watch::Receiver<bool>>,
    ) -> Result<Self> {
        if cancel_rx.as_ref().is_some_and(|rx| *rx.borrow()) {
            bail!("screen capture startup cancelled");
        }

        let running = Arc::new(AtomicBool::new(true));
        let display_server = detect_display_server();

        #[cfg(any(target_os = "linux", target_os = "windows"))]
        let backend = match display_server {
            #[cfg(target_os = "linux")]
            DisplayServer::Wayland => {
                let handle = platform_wayland::WaylandCaptureHandle::start(
                    config,
                    event_tx.clone(),
                    Arc::clone(&running),
                    cancel_rx,
                )
                .map_err(|err| anyhow::anyhow!(format_screen_error_vietnamese(&err.to_string())))?;
                CaptureBackendHandle::Wayland(handle)
            }
            #[cfg(target_os = "windows")]
            DisplayServer::Windows => {
                let handle = platform_windows::WindowsCaptureHandle::start(
                    config,
                    event_tx.clone(),
                    Arc::clone(&running),
                )
                .map_err(|err| anyhow::anyhow!(format_screen_error_vietnamese(&err.to_string())))?;
                CaptureBackendHandle::Windows(handle)
            }
            #[allow(unreachable_patterns)]
            _ => {
                bail!("{}", format_screen_error_vietnamese("unsupported display server"));
            }
        };

        #[cfg(not(any(target_os = "linux", target_os = "windows")))]
        {
            let _ = (config, event_tx, running, display_server);
            bail!("{}", format_screen_error_vietnamese("unsupported display server"));
        }

        #[cfg(any(target_os = "linux", target_os = "windows"))]
        Ok(Self {
            running,
            event_tx,
            backend: Some(backend),
        })
    }

    pub fn stop(mut self) {
        self.shutdown_inner();
    }

    fn shutdown_inner(&mut self) {
        self.running.store(false, Ordering::Release);
        #[cfg(any(target_os = "linux", target_os = "windows"))]
        if let Some(mut backend) = self.backend.take() {
            match &mut backend {
                #[cfg(target_os = "linux")]
                CaptureBackendHandle::Wayland(h) => h.stop(),
                #[cfg(target_os = "windows")]
                CaptureBackendHandle::Windows(h) => h.stop(),
            }
            let _ = self.event_tx.try_send(ScreenEvent::StateChanged { active: false });
        }
    }
}

impl Drop for ScreenCaptureEngine {
    fn drop(&mut self) {
        self.shutdown_inner();
    }
}

pub struct GlobalCursorTracker {
    tx: watch::Sender<Option<GlobalCursorSample>>,
    has_native_poller: bool,
    running: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl GlobalCursorTracker {
    pub fn start() -> Self {
        let (tx, _rx) = watch::channel(None);
        let running = Arc::new(AtomicBool::new(true));

        let thread = start_platform_poller(tx.clone(), Arc::clone(&running));
        let has_native_poller = thread.is_some();

        Self {
            tx,
            has_native_poller,
            running,
            thread,
        }
    }

    pub fn subscribe(&self) -> watch::Receiver<Option<GlobalCursorSample>> {
        self.tx.subscribe()
    }

    pub fn external_sender(&self) -> watch::Sender<Option<GlobalCursorSample>> {
        self.tx.clone()
    }

    pub fn has_native_global_poller(&self) -> bool {
        self.has_native_poller
    }

    pub fn stop(mut self) {
        self.shutdown_inner();
    }

    fn shutdown_inner(&mut self) {
        self.running.store(false, Ordering::Release);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for GlobalCursorTracker {
    fn drop(&mut self) {
        self.shutdown_inner();
    }
}

fn start_platform_poller(
    tx: watch::Sender<Option<GlobalCursorSample>>,
    running: Arc<AtomicBool>,
) -> Option<JoinHandle<()>> {
    #[cfg(target_os = "linux")]
    {
        platform_wayland::start_native_poller(tx, running)
    }
    #[cfg(target_os = "windows")]
    {
        platform_windows::start_native_poller(tx, running)
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        let _ = (tx, running);
        None
    }
}

#[cfg(target_os = "linux")]
use platform_wayland::PlatformPointerProbe;
#[cfg(target_os = "windows")]
use platform_windows::PlatformPointerProbe;

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
struct PlatformPointerProbe;
#[cfg(not(any(target_os = "linux", target_os = "windows")))]
impl PlatformPointerProbe {
    fn new() -> Self {
        Self
    }
    fn is_supported(&self) -> bool {
        false
    }
    fn query_physical(&self) -> Option<(i32, i32)> {
        None
    }
}

pub struct GlobalPointerProbe {
    inner: PlatformPointerProbe,
}

impl Default for GlobalPointerProbe {
    fn default() -> Self {
        Self::new()
    }
}

impl GlobalPointerProbe {
    pub fn new() -> Self {
        Self {
            inner: PlatformPointerProbe::new(),
        }
    }

    pub fn is_supported(&self) -> bool {
        self.inner.is_supported()
    }

    pub fn query_physical(&self) -> Option<(i32, i32)> {
        self.inner.query_physical()
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    fn assert_send<T: Send>() {}

    #[test]
    fn screen_capture_engine_is_send() {
        assert_send::<ScreenCaptureEngine>();
    }

    #[test]
    fn start_cancellable_with_pre_cancelled_watch_returns_err_immediately() {
        let (_tx, rx) = watch::channel(true);
        let (event_tx, mut event_rx) = mpsc::channel(4);
        let started = Instant::now();
        let res = ScreenCaptureEngine::start_cancellable(
            ScreenCaptureConfig::default(),
            event_tx,
            Some(rx),
        );
        let elapsed = started.elapsed();

        assert!(res.is_err(), "pre-cancelled start_cancellable must return Err");
        assert!(
            elapsed < Duration::from_millis(500),
            "pre-cancelled start_cancellable took too long: {elapsed:?}"
        );
        assert!(
            event_rx.try_recv().is_err(),
            "pre-cancelled start_cancellable must not emit spurious events"
        );
    }
}
