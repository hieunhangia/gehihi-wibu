pub mod frame;
pub use crate::token_store;

#[cfg(target_os = "linux")]
mod linux_wayland;
#[cfg(target_os = "linux")]
mod linux_x11;
#[cfg(target_os = "windows")]
pub(crate) mod windows;

use std::env;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use tokio::sync::{mpsc, watch};

use crate::cursor::GlobalCursorSample;
use crate::screen::frame::{
    DEFAULT_CAPTURE_INTERVAL, DEFAULT_JPEG_QUALITY, DEFAULT_MAX_DIMENSION,
    DEFAULT_STATIC_HEARTBEAT, EncodedFrame, FrameDeduplicator, RawFrame, encode_frame_jpeg,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisplayServer {
    Wayland,
    X11,
    Windows,
    Unknown,
}

pub fn detect_display_server_from_env<F: Fn(&str) -> Option<String>>(lookup: F) -> DisplayServer {
    #[cfg(target_os = "windows")]
    {
        let _ = lookup;
        DisplayServer::Windows
    }

    #[cfg(not(target_os = "windows"))]
    {
        let has_wayland_display = lookup("WAYLAND_DISPLAY")
            .is_some_and(|v| !v.trim().is_empty());
        let is_wayland_session = lookup("XDG_SESSION_TYPE")
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("wayland"));
        if has_wayland_display || is_wayland_session {
            return DisplayServer::Wayland;
        }

        let has_x11_display = lookup("DISPLAY").is_some_and(|v| !v.trim().is_empty());
        let is_x11_session = lookup("XDG_SESSION_TYPE")
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("x11"));
        if has_x11_display || is_x11_session {
            return DisplayServer::X11;
        }

        DisplayServer::Unknown
    }
}

pub fn detect_display_server() -> DisplayServer {
    detect_display_server_from_env(|key| env::var(key).ok())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScreenEvent {
    Frame(EncodedFrame),
    StateChanged { active: bool },
    Error(String),
}

#[derive(Debug, Clone)]
pub struct ScreenCaptureConfig {
    pub max_dimension: u32,
    pub jpeg_quality: u8,
    pub capture_interval: Duration,
    pub static_heartbeat: Duration,
    pub cursor_sink: Option<watch::Sender<Option<GlobalCursorSample>>>,
}

impl Default for ScreenCaptureConfig {
    fn default() -> Self {
        Self {
            max_dimension: DEFAULT_MAX_DIMENSION,
            jpeg_quality: DEFAULT_JPEG_QUALITY,
            capture_interval: DEFAULT_CAPTURE_INTERVAL,
            static_heartbeat: DEFAULT_STATIC_HEARTBEAT,
            cursor_sink: None,
        }
    }
}

pub fn format_screen_error_vietnamese(err: &str) -> String {
    let lower = err.to_ascii_lowercase();

    if lower.contains("cancelled") || lower.contains("canceled") || lower.contains("dismissed") {
        return "Bạn đã hủy hộp thoại chia sẻ màn hình. Bạn có thể bấm \"Bắt đầu\" lại bất cứ lúc nào để cấp quyền nhé.".to_string();
    }

    if lower.contains("permission")
        || lower.contains("denied")
        || lower.contains("not allowed")
        || lower.contains("unauthorized")
    {
        return "Ứng dụng chưa được cấp quyền chia sẻ màn hình. Bạn vui lòng cho phép quyền ghi màn hình trong cài đặt hệ thống rồi thử lại nhé.".to_string();
    }

    if lower.contains("xdg-desktop-portal")
        || lower.contains("screencast")
        || lower.contains("pipewire")
        || lower.contains("dbus")
        || lower.contains("portal")
    {
        return "Không thể kết nối dịch vụ chia sẻ màn hình của hệ thống (Portal/PipeWire). Bạn vui lòng kiểm tra lại dịch vụ màn hình và thử lại nhé.".to_string();
    }

    if lower.contains("no windows monitor")
        || lower.contains("no monitor")
        || lower.contains("no display")
        || lower.contains("display server")
        || lower.contains("unsupported")
        || lower.contains("unknown")
    {
        return "Không tìm thấy màn hình hoặc máy chủ hiển thị phù hợp để chia sẻ. Bạn vui lòng kiểm tra lại kết nối màn hình nhé.".to_string();
    }

    "Đã xảy ra sự cố khi chụp màn hình. Bạn vui lòng thử bật lại chia sẻ màn hình nhé.".to_string()
}

enum BackendHandle {
    #[cfg(target_os = "linux")]
    Wayland(linux_wayland::WaylandCaptureHandle),
    #[cfg(target_os = "linux")]
    X11(linux_x11::X11CaptureHandle),
    #[cfg(target_os = "windows")]
    Windows(windows::WindowsCaptureHandle),
}

pub struct ScreenCaptureEngine {
    running: Arc<AtomicBool>,
    immediate_flag: Arc<AtomicBool>,
    event_tx: mpsc::Sender<ScreenEvent>,
    backend: Option<BackendHandle>,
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
        let immediate_flag = Arc::new(AtomicBool::new(false));
        let display_server = detect_display_server();

        let backend = match display_server {
            #[cfg(target_os = "linux")]
            DisplayServer::Wayland => {
                let handle = linux_wayland::WaylandCaptureHandle::start(
                    config,
                    event_tx.clone(),
                    Arc::clone(&running),
                    Arc::clone(&immediate_flag),
                    cancel_rx,
                )
                .map_err(|err| anyhow::anyhow!(format_screen_error_vietnamese(&err.to_string())))?;
                BackendHandle::Wayland(handle)
            }
            #[cfg(target_os = "linux")]
            DisplayServer::X11 => {
                let handle = linux_x11::X11CaptureHandle::start(
                    config,
                    event_tx.clone(),
                    Arc::clone(&running),
                    Arc::clone(&immediate_flag),
                )
                .map_err(|err| anyhow::anyhow!(format_screen_error_vietnamese(&err.to_string())))?;
                BackendHandle::X11(handle)
            }
            #[cfg(target_os = "windows")]
            DisplayServer::Windows => {
                let handle = windows::WindowsCaptureHandle::start(
                    config,
                    event_tx.clone(),
                    Arc::clone(&running),
                    Arc::clone(&immediate_flag),
                )
                .map_err(|err| anyhow::anyhow!(format_screen_error_vietnamese(&err.to_string())))?;
                BackendHandle::Windows(handle)
            }
            #[allow(unreachable_patterns)]
            _ => {
                bail!("{}", format_screen_error_vietnamese("unsupported display server"));
            }
        };

        Ok(Self {
            running,
            immediate_flag,
            event_tx,
            backend: Some(backend),
        })
    }

    pub fn request_immediate_frame(&self) {
        self.immediate_flag.store(true, Ordering::Release);
    }

    pub fn stop(mut self) {
        self.shutdown_inner();
    }

    fn shutdown_inner(&mut self) {
        self.running.store(false, Ordering::Release);
        if let Some(mut backend) = self.backend.take() {
            match &mut backend {
                #[cfg(target_os = "linux")]
                BackendHandle::Wayland(h) => h.stop(),
                #[cfg(target_os = "linux")]
                BackendHandle::X11(h) => h.stop(),
                #[cfg(target_os = "windows")]
                BackendHandle::Windows(h) => h.stop(),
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

pub(crate) fn process_and_emit_frame(
    frame: &RawFrame,
    config: &ScreenCaptureConfig,
    dedup: &mut FrameDeduplicator,
    immediate_flag: &AtomicBool,
    event_tx: &mpsc::Sender<ScreenEvent>,
) {
    let force = immediate_flag.swap(false, Ordering::AcqRel);
    let fingerprint = FrameDeduplicator::compute_fingerprint(frame);
    if !dedup.should_send(fingerprint, Instant::now(), force) {
        return;
    }

    match encode_frame_jpeg(frame, config.max_dimension, config.jpeg_quality) {
        Ok(encoded) => {
            let _ = event_tx.try_send(ScreenEvent::Frame(encoded));
        }
        Err(err) => {
            tracing::warn!(error = %err, "failed to encode captured screen frame");
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "windows"))]
pub(crate) fn wait_for_next_capture(
    running: &AtomicBool,
    immediate_flag: &AtomicBool,
    interval: Duration,
) -> bool {
    const SLICE: Duration = Duration::from_millis(50);
    let deadline = Instant::now() + interval;

    while running.load(Ordering::Acquire) {
        if immediate_flag.load(Ordering::Acquire) {
            return true;
        }
        let now = Instant::now();
        if now >= deadline {
            return true;
        }
        let remaining = deadline.saturating_duration_since(now);
        thread::sleep(remaining.min(SLICE));
    }

    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_send<T: Send>() {}

    #[test]
    fn screen_capture_engine_is_send() {
        assert_send::<ScreenCaptureEngine>();
    }

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn detect_display_server_from_env_covers_wayland_x11_and_unknown() {
        let wayland_display = detect_display_server_from_env(|k| match k {
            "WAYLAND_DISPLAY" => Some("wayland-0".to_string()),
            _ => None,
        });
        assert_eq!(wayland_display, DisplayServer::Wayland);

        let wayland_xdg = detect_display_server_from_env(|k| match k {
            "XDG_SESSION_TYPE" => Some("Wayland".to_string()),
            _ => None,
        });
        assert_eq!(wayland_xdg, DisplayServer::Wayland);

        let x11_display = detect_display_server_from_env(|k| match k {
            "DISPLAY" => Some(":0".to_string()),
            _ => None,
        });
        assert_eq!(x11_display, DisplayServer::X11);

        let x11_xdg = detect_display_server_from_env(|k| match k {
            "XDG_SESSION_TYPE" => Some("x11".to_string()),
            _ => None,
        });
        assert_eq!(x11_xdg, DisplayServer::X11);

        let unknown = detect_display_server_from_env(|_| None);
        assert_eq!(unknown, DisplayServer::Unknown);
    }

    #[test]
    fn format_screen_error_vietnamese_maps_categories_politely() {
        let cancel = format_screen_error_vietnamese("Portal response cancelled by user");
        assert!(cancel.contains("bạn") || cancel.contains("Bạn"));
        assert!(cancel.contains("hủy"));

        let perm = format_screen_error_vietnamese("Permission denied for screencast");
        assert!(perm.contains("bạn") || perm.contains("Bạn"));
        assert!(perm.contains("quyền"));

        let portal = format_screen_error_vietnamese("xdg-desktop-portal PipeWire error");
        assert!(portal.contains("bạn") || portal.contains("Bạn"));
        assert!(portal.contains("PipeWire"));

        let monitor = format_screen_error_vietnamese("No monitor found");
        assert!(monitor.contains("bạn") || monitor.contains("Bạn"));
        assert!(monitor.contains("màn hình"));

        let generic = format_screen_error_vietnamese("unexpected internal failure 123");
        assert!(generic.contains("bạn") || generic.contains("Bạn"));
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
