#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "windows")]
mod windows;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use tokio::sync::watch;

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct NormalizedGaze {
    pub x: f32,
    pub y: f32,
    pub active: bool,
}

pub(crate) const CURSOR_POLL_INTERVAL: Duration = Duration::from_millis(33);
pub const DEFAULT_EYE_VIEWPORT_UV: (f32, f32) = (0.5, 0.42);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AvatarAnchor {
    #[default]
    TopRight,
    BottomRight,
    BottomLeft,
    TopLeft,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CursorCoordinateSpace {
    /// Coordinates and screen dimensions are in OS logical pixels (e.g., Hyprland IPC).
    #[default]
    Logical,
    /// Coordinates and screen dimensions are in physical pixels (e.g., Win32, PipeWire).
    Physical,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WindowScreenRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GlobalCursorSample {
    pub x: f32,
    pub y: f32,
    pub screen_width: f32,
    pub screen_height: f32,
    pub coord_space: CursorCoordinateSpace,
    pub window_rect: Option<WindowScreenRect>,
}

/// Builds a physical-pixel `GlobalCursorSample` relative to `monitor_rect` `(left, top, right, bottom)`.
pub fn build_physical_cursor_sample(
    cursor_x: i32,
    cursor_y: i32,
    monitor_rect: (i32, i32, i32, i32),
    window_rect: Option<(i32, i32, i32, i32)>,
) -> Option<GlobalCursorSample> {
    let (left, top, right, bottom) = monitor_rect;
    let mon_w = i64::from(right) - i64::from(left);
    let mon_h = i64::from(bottom) - i64::from(top);
    if mon_w <= 0 || mon_h <= 0 {
        return None;
    }

    let x = (i64::from(cursor_x) - i64::from(left)) as f32;
    let y = (i64::from(cursor_y) - i64::from(top)) as f32;

    let window_rect = window_rect.and_then(|(w_left, w_top, w_right, w_bottom)| {
        if w_right > w_left && w_bottom > w_top {
            Some(WindowScreenRect {
                x: (i64::from(w_left) - i64::from(left)) as f32,
                y: (i64::from(w_top) - i64::from(top)) as f32,
                width: (i64::from(w_right) - i64::from(w_left)) as f32,
                height: (i64::from(w_bottom) - i64::from(w_top)) as f32,
            })
        } else {
            None
        }
    });

    Some(GlobalCursorSample {
        x,
        y,
        screen_width: mon_w as f32,
        screen_height: mon_h as f32,
        coord_space: CursorCoordinateSpace::Physical,
        window_rect,
    })
}

/// Converts a global screen cursor sample into normalized avatar gaze coordinates using
/// an explicit display scale and projected eye viewport UV.
///
/// Coordinate convention matches `AvatarAnimator`:
/// - `NormalizedGaze.x`: `-1.0` = screen LEFT, `+1.0` = screen RIGHT.
/// - `NormalizedGaze.y`: `-1.0` = screen DOWN, `+1.0` = screen UP.
pub fn cursor_to_gaze_with_eye_uv(
    sample: GlobalCursorSample,
    anchor: AvatarAnchor,
    window_width: f32,
    window_height: f32,
    display_scale: f32,
    eye_uv: (f32, f32),
) -> NormalizedGaze {
    if !sample.x.is_finite()
        || !sample.y.is_finite()
        || !sample.screen_width.is_finite()
        || !sample.screen_height.is_finite()
        || sample.screen_width <= 0.0
        || sample.screen_height <= 0.0
    {
        return NormalizedGaze::default();
    }

    let eye_u = if eye_uv.0.is_finite() {
        eye_uv.0.clamp(0.1, 0.9)
    } else {
        DEFAULT_EYE_VIEWPORT_UV.0
    };
    let eye_v = if eye_uv.1.is_finite() {
        eye_uv.1.clamp(0.05, 0.85)
    } else {
        DEFAULT_EYE_VIEWPORT_UV.1
    };
    let safe_scale = if display_scale.is_finite() && display_scale > 0.0 {
        display_scale.clamp(0.5, 4.0)
    } else {
        1.0
    };
    let unit_scale = match sample.coord_space {
        CursorCoordinateSpace::Logical => 1.0,
        CursorCoordinateSpace::Physical => safe_scale,
    };

    let (ax, ay) = if let Some(rect) = sample.window_rect
        && rect.x.is_finite()
        && rect.y.is_finite()
        && rect.width.is_finite()
        && rect.height.is_finite()
        && rect.width > 0.0
        && rect.height > 0.0
    {
        (rect.x + rect.width * eye_u, rect.y + rect.height * eye_v)
    } else {
        if !window_width.is_finite() || !window_height.is_finite() {
            return NormalizedGaze::default();
        }
        let margin = 10.0 * unit_scale;
        let w = (window_width * unit_scale).max(64.0 * unit_scale);
        let h = (window_height * unit_scale).max(64.0 * unit_scale);

        match anchor {
            AvatarAnchor::TopRight => (
                sample.screen_width - margin - w * (1.0 - eye_u),
                margin + h * eye_v,
            ),
            AvatarAnchor::BottomRight => (
                sample.screen_width - margin - w * (1.0 - eye_u),
                sample.screen_height - margin - h * (1.0 - eye_v),
            ),
            AvatarAnchor::BottomLeft => (
                margin + w * eye_u,
                sample.screen_height - margin - h * (1.0 - eye_v),
            ),
            AvatarAnchor::TopLeft => (margin + w * eye_u, margin + h * eye_v),
        }
    };

    let dx = sample.x - ax;
    let dy_up = ay - sample.y;
    let scale_x = (sample.screen_width * 0.36).max(260.0 * unit_scale);
    let scale_y = (sample.screen_height * 0.36).max(200.0 * unit_scale);

    let x = ((dx / scale_x) * 1.25).tanh().clamp(-1.0, 1.0);
    let y = ((dy_up / scale_y) * 1.25).tanh().clamp(-1.0, 1.0);

    NormalizedGaze { x, y, active: true }
}

/// Returns `true` if `next` differs meaningfully from `prev` (filtering `< 2px` jitter).
pub fn cursor_sample_changed(
    prev: Option<GlobalCursorSample>,
    next: GlobalCursorSample,
) -> bool {
    let Some(p) = prev else {
        return true;
    };
    if p.coord_space != next.coord_space {
        return true;
    }
    let window_rect_changed = match (p.window_rect, next.window_rect) {
        (None, None) => false,
        (Some(a), Some(b)) => {
            (b.x - a.x).abs() >= 2.0
                || (b.y - a.y).abs() >= 2.0
                || (b.width - a.width).abs() >= 2.0
                || (b.height - a.height).abs() >= 2.0
        }
        _ => true,
    };
    window_rect_changed
        || (next.x - p.x).abs() >= 2.0
        || (next.y - p.y).abs() >= 2.0
        || (next.screen_width - p.screen_width).abs() >= 1.0
        || (next.screen_height - p.screen_height).abs() >= 1.0
}

pub struct GlobalCursorTracker {
    tx: watch::Sender<Option<GlobalCursorSample>>,
    has_native_poller: bool,
    running: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl GlobalCursorTracker {
    /// Starts the cross-platform global cursor tracker.
    ///
    /// On platforms/sessions without a native global poller (e.g., non-Hyprland Wayland),
    /// `has_native_global_poller()` returns `false` and callers can feed samples via
    /// `external_sender()`.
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
        linux::start_native_poller(tx, running)
    }
    #[cfg(target_os = "windows")]
    {
        windows::start_native_poller(tx, running)
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        let _ = (tx, running);
        None
    }
}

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

#[cfg(target_os = "linux")]
use linux::PlatformPointerProbe;
#[cfg(target_os = "windows")]
use windows::PlatformPointerProbe;

/// Lightweight on-demand physical pointer coordinate probe (Win32 `GetCursorPos`; unsupported on native Wayland).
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
    use super::*;

    fn sample(x: f32, y: f32) -> GlobalCursorSample {
        GlobalCursorSample {
            x,
            y,
            screen_width: 1920.0,
            screen_height: 1080.0,
            coord_space: CursorCoordinateSpace::Logical,
            window_rect: None,
        }
    }

    #[test]
    fn cursor_to_gaze_handles_all_four_anchors() {
        let win_w = 240.0;
        let win_h = 300.0;

        // TopRight: avatar center is near (1920 - 10 - 120, 10 + 126) = (1790, 136)
        let left_below = cursor_to_gaze_with_eye_uv(
            sample(200.0, 900.0),
            AvatarAnchor::TopRight,
            win_w,
            win_h,
            1.0,
            DEFAULT_EYE_VIEWPORT_UV,
        );
        assert!(left_below.active);
        assert!(left_below.x < 0.0, "expected x < 0, got {}", left_below.x);
        assert!(left_below.y < 0.0, "expected y < 0, got {}", left_below.y);

        let over_top_right = cursor_to_gaze_with_eye_uv(
            sample(1790.0, 136.0),
            AvatarAnchor::TopRight,
            win_w,
            win_h,
            1.0,
            DEFAULT_EYE_VIEWPORT_UV,
        );
        assert!(over_top_right.active);
        assert!(over_top_right.x.abs() < 0.01);
        assert!(over_top_right.y.abs() < 0.01);

        // BottomRight: avatar center is near (1790, 1080 - 10 - 174) = (1790, 896)
        let left_above = cursor_to_gaze_with_eye_uv(
            sample(300.0, 200.0),
            AvatarAnchor::BottomRight,
            win_w,
            win_h,
            1.0,
            DEFAULT_EYE_VIEWPORT_UV,
        );
        assert!(left_above.active);
        assert!(left_above.x < 0.0);
        assert!(left_above.y > 0.0);

        // BottomLeft: avatar center is near (10 + 120, 896) = (130, 896)
        let right_above = cursor_to_gaze_with_eye_uv(
            sample(1500.0, 200.0),
            AvatarAnchor::BottomLeft,
            win_w,
            win_h,
            1.0,
            DEFAULT_EYE_VIEWPORT_UV,
        );
        assert!(right_above.active);
        assert!(right_above.x > 0.0, "expected x > 0, got {}", right_above.x);
        assert!(right_above.y > 0.0, "expected y > 0, got {}", right_above.y);

        // TopLeft: avatar center is near (130, 136)
        let right_below = cursor_to_gaze_with_eye_uv(
            sample(1500.0, 900.0),
            AvatarAnchor::TopLeft,
            win_w,
            win_h,
            1.0,
            DEFAULT_EYE_VIEWPORT_UV,
        );
        assert!(right_below.active);
        assert!(right_below.x > 0.0);
        assert!(right_below.y < 0.0);
    }

    #[test]
    fn cursor_to_gaze_rejects_non_finite_and_non_positive_screens() {
        let invalid_cases = [
            GlobalCursorSample {
                x: f32::NAN,
                y: 100.0,
                screen_width: 1920.0,
                screen_height: 1080.0,
                coord_space: CursorCoordinateSpace::Logical,
                window_rect: None,
            },
            GlobalCursorSample {
                x: 100.0,
                y: f32::INFINITY,
                screen_width: 1920.0,
                screen_height: 1080.0,
                coord_space: CursorCoordinateSpace::Logical,
                window_rect: None,
            },
            GlobalCursorSample {
                x: 100.0,
                y: 100.0,
                screen_width: 0.0,
                screen_height: 1080.0,
                coord_space: CursorCoordinateSpace::Logical,
                window_rect: None,
            },
            GlobalCursorSample {
                x: 100.0,
                y: 100.0,
                screen_width: 1920.0,
                screen_height: -10.0,
                coord_space: CursorCoordinateSpace::Logical,
                window_rect: None,
            },
        ];

        for s in invalid_cases {
            let gaze = cursor_to_gaze_with_eye_uv(
                s,
                AvatarAnchor::TopRight,
                240.0,
                300.0,
                1.0,
                DEFAULT_EYE_VIEWPORT_UV,
            );
            assert_eq!(gaze, NormalizedGaze::default());
            assert!(!gaze.active);
        }

        let bad_win = cursor_to_gaze_with_eye_uv(
            sample(500.0, 500.0),
            AvatarAnchor::TopRight,
            f32::NAN,
            300.0,
            1.0,
            DEFAULT_EYE_VIEWPORT_UV,
        );
        assert_eq!(bad_win, NormalizedGaze::default());
    }

    #[test]
    fn cursor_sample_changed_filters_jitter_and_detects_movement_or_resize() {
        let base = sample(500.0, 500.0);
        assert!(cursor_sample_changed(None, base));

        // < 2px jitter ignored
        assert!(!cursor_sample_changed(Some(base), sample(501.9, 498.5)));

        // >= 2px movement detected
        assert!(cursor_sample_changed(Some(base), sample(502.0, 500.0)));
        assert!(cursor_sample_changed(Some(base), sample(500.0, 498.0)));

        // Screen dimension change >= 1px detected
        assert!(cursor_sample_changed(
            Some(base),
            GlobalCursorSample {
                x: 500.0,
                y: 500.0,
                screen_width: 2560.0,
                screen_height: 1080.0,
                coord_space: CursorCoordinateSpace::Logical,
                window_rect: None,
            }
        ));
    }

    #[test]
    fn cursor_to_gaze_with_eye_uv_uses_window_rect_when_present() {
        let rect = WindowScreenRect {
            x: 760.0,
            y: 340.0,
            width: 400.0,
            height: 500.0,
        };
        let eye_uv = (0.5, 0.2);
        // Projected eye point = (760 + 200, 340 + 100) = (960, 440)
        let make_sample = |x: f32, y: f32| GlobalCursorSample {
            x,
            y,
            screen_width: 1920.0,
            screen_height: 1080.0,
            coord_space: CursorCoordinateSpace::Physical,
            window_rect: Some(rect),
        };

        // Cursor directly on projected eye point -> (0, 0) regardless of anchor
        for anchor in [
            AvatarAnchor::TopLeft,
            AvatarAnchor::TopRight,
            AvatarAnchor::BottomLeft,
            AvatarAnchor::BottomRight,
        ] {
            let center_gaze = cursor_to_gaze_with_eye_uv(
                make_sample(960.0, 440.0),
                anchor,
                260.0,
                320.0,
                1.5,
                eye_uv,
            );
            assert!(center_gaze.active);
            assert!(center_gaze.x.abs() < 1e-4, "expected x ~ 0, got {}", center_gaze.x);
            assert!(center_gaze.y.abs() < 1e-4, "expected y ~ 0, got {}", center_gaze.y);
        }

        // Symmetric left/right and above/below
        let left = cursor_to_gaze_with_eye_uv(
            make_sample(760.0, 440.0),
            AvatarAnchor::TopRight,
            260.0,
            320.0,
            1.5,
            eye_uv,
        );
        let right = cursor_to_gaze_with_eye_uv(
            make_sample(1160.0, 440.0),
            AvatarAnchor::TopRight,
            260.0,
            320.0,
            1.5,
            eye_uv,
        );
        assert!(left.x < 0.0 && right.x > 0.0);
        assert!((left.x + right.x).abs() < 1e-4);

        let above = cursor_to_gaze_with_eye_uv(
            make_sample(960.0, 240.0),
            AvatarAnchor::TopRight,
            260.0,
            320.0,
            1.5,
            eye_uv,
        );
        let below = cursor_to_gaze_with_eye_uv(
            make_sample(960.0, 640.0),
            AvatarAnchor::TopRight,
            260.0,
            320.0,
            1.5,
            eye_uv,
        );
        assert!(above.y > 0.0 && below.y < 0.0);
        assert!((above.y + below.y).abs() < 1e-4);
    }

    #[test]
    fn cursor_to_gaze_with_eye_uv_handles_physical_dpi_scale_and_2x_preset() {
        // 2x preset: 520x640 logical, display_scale = 1.5 -> 780x960 physical, margin = 15px
        // VRM eye_uv = (0.5, 0.14)
        let eye_uv = (0.5, 0.14);
        let scale = 1.5;
        let win_w = 520.0;
        let win_h = 640.0;
        let screen_w = 2560.0;
        let screen_h = 1440.0;

        // TopRight physical eye point:
        // ax = 2560 - 15 - 780 * 0.5 = 2155.0
        // ay = 15 + 960 * 0.14 = 149.4
        let top_right_gaze = cursor_to_gaze_with_eye_uv(
            GlobalCursorSample {
                x: 2155.0,
                y: 149.4,
                screen_width: screen_w,
                screen_height: screen_h,
                coord_space: CursorCoordinateSpace::Physical,
                window_rect: None,
            },
            AvatarAnchor::TopRight,
            win_w,
            win_h,
            scale,
            eye_uv,
        );
        assert!(top_right_gaze.active);
        assert!(top_right_gaze.x.abs() < 1e-4);
        assert!(top_right_gaze.y.abs() < 1e-4);

        // BottomRight physical eye point:
        // ax = 2155.0
        // ay = 1440 - 15 - 960 * (1.0 - 0.14) = 1425 - 825.6 = 599.4
        let bottom_right_gaze = cursor_to_gaze_with_eye_uv(
            GlobalCursorSample {
                x: 2155.0,
                y: 599.4,
                screen_width: screen_w,
                screen_height: screen_h,
                coord_space: CursorCoordinateSpace::Physical,
                window_rect: None,
            },
            AvatarAnchor::BottomRight,
            win_w,
            win_h,
            scale,
            eye_uv,
        );
        assert!(bottom_right_gaze.active);
        assert!(bottom_right_gaze.x.abs() < 1e-4);
        assert!(bottom_right_gaze.y.abs() < 1e-4);
    }

    #[test]
    fn build_physical_cursor_sample_handles_negative_multi_monitor_coords() {
        let monitor_rect = (-1920, 0, 0, 1080);
        let window_rect = Some((-1400, 200, -1010, 680));

        // Cursor on same left monitor
        let s1 = build_physical_cursor_sample(-960, 540, monitor_rect, window_rect)
            .expect("valid monitor rect");
        assert_eq!(s1.coord_space, CursorCoordinateSpace::Physical);
        assert_eq!(s1.screen_width, 1920.0);
        assert_eq!(s1.screen_height, 1080.0);
        assert_eq!(s1.x, 960.0);
        assert_eq!(s1.y, 540.0);
        assert_eq!(
            s1.window_rect,
            Some(WindowScreenRect {
                x: 520.0,
                y: 200.0,
                width: 390.0,
                height: 480.0,
            })
        );

        // Cursor on right monitor (500, 540) -> x = 2420.0 (> screen_width)
        let s2 = build_physical_cursor_sample(500, 540, monitor_rect, window_rect)
            .expect("cross-monitor cursor should still produce sample");
        assert_eq!(s2.x, 2420.0);
        assert_eq!(s2.y, 540.0);
        let gaze = cursor_to_gaze_with_eye_uv(
            s2,
            AvatarAnchor::TopRight,
            390.0,
            480.0,
            1.0,
            DEFAULT_EYE_VIEWPORT_UV,
        );
        assert!(gaze.active);
        assert!(gaze.x > 0.5, "expected avatar to look right toward other monitor, got {}", gaze.x);
    }

    #[test]
    fn cursor_sample_changed_detects_window_rect_transitions_and_movement() {
        let base = GlobalCursorSample {
            x: 500.0,
            y: 500.0,
            screen_width: 1920.0,
            screen_height: 1080.0,
            coord_space: CursorCoordinateSpace::Physical,
            window_rect: None,
        };
        let with_rect = GlobalCursorSample {
            window_rect: Some(WindowScreenRect {
                x: 100.0,
                y: 100.0,
                width: 260.0,
                height: 320.0,
            }),
            ..base
        };

        // None <-> Some transitions
        assert!(cursor_sample_changed(Some(base), with_rect));
        assert!(cursor_sample_changed(Some(with_rect), base));

        // < 2px rect jitter ignored
        let jitter_rect = GlobalCursorSample {
            window_rect: Some(WindowScreenRect {
                x: 101.5,
                y: 98.5,
                width: 261.0,
                height: 319.0,
            }),
            ..with_rect
        };
        assert!(!cursor_sample_changed(Some(with_rect), jitter_rect));

        // >= 2px movement or resize detected
        let moved_rect = GlobalCursorSample {
            window_rect: Some(WindowScreenRect {
                x: 102.0,
                y: 100.0,
                width: 260.0,
                height: 320.0,
            }),
            ..with_rect
        };
        let resized_rect = GlobalCursorSample {
            window_rect: Some(WindowScreenRect {
                x: 100.0,
                y: 100.0,
                width: 260.0,
                height: 322.0,
            }),
            ..with_rect
        };
        assert!(cursor_sample_changed(Some(with_rect), moved_rect));
        assert!(cursor_sample_changed(Some(with_rect), resized_rect));
    }
}
