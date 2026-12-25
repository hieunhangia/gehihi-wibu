//! OS-independent screen capture types, display server detection, error formatting, and pacing helpers.

use std::env;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use tokio::sync::{mpsc, watch};

use crate::cursor::GlobalCursorSample;
use crate::screen_frame::{
    DEFAULT_CAPTURE_INTERVAL, DEFAULT_JPEG_QUALITY, DEFAULT_MAX_DIMENSION, EncodedFrame, RawFrame,
    encode_frame_jpeg,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisplayServer {
    Wayland,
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
    pub cursor_sink: Option<watch::Sender<Option<GlobalCursorSample>>>,
}

impl Default for ScreenCaptureConfig {
    fn default() -> Self {
        Self {
            max_dimension: DEFAULT_MAX_DIMENSION,
            jpeg_quality: DEFAULT_JPEG_QUALITY,
            capture_interval: DEFAULT_CAPTURE_INTERVAL,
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

pub fn encode_and_emit_frame(
    frame: &RawFrame,
    config: &ScreenCaptureConfig,
    event_tx: &mpsc::Sender<ScreenEvent>,
) -> Option<EncodedFrame> {
    match encode_frame_jpeg(frame, config.max_dimension, config.jpeg_quality) {
        Ok(encoded) => {
            let _ = event_tx.try_send(ScreenEvent::Frame(encoded.clone()));
            Some(encoded)
        }
        Err(err) => {
            tracing::warn!(error = %err, "failed to encode captured screen frame");
            None
        }
    }
}

pub fn wait_for_next_capture(running: &AtomicBool, interval: Duration) -> bool {
    const SLICE: Duration = Duration::from_millis(50);
    let deadline = Instant::now() + interval;

    while running.load(Ordering::Acquire) {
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

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn detect_display_server_from_env_covers_wayland_and_unknown() {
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
        assert_eq!(x11_display, DisplayServer::Unknown);

        let x11_xdg = detect_display_server_from_env(|k| match k {
            "XDG_SESSION_TYPE" => Some("x11".to_string()),
            _ => None,
        });
        assert_eq!(x11_xdg, DisplayServer::Unknown);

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
}
