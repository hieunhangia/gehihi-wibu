#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "windows")]
mod windows;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use tokio::sync::watch;

use crate::avatar::GazeTarget;

pub(crate) const CURSOR_POLL_INTERVAL: Duration = Duration::from_millis(33);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AvatarAnchor {
    #[default]
    TopRight,
    BottomRight,
    BottomLeft,
    TopLeft,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GlobalCursorSample {
    pub x: f32,
    pub y: f32,
    pub screen_width: f32,
    pub screen_height: f32,
}

/// Converts a global screen cursor sample into normalized avatar gaze coordinates.
///
/// Coordinate convention matches `AvatarAnimator`:
/// - `GazeTarget.x`: `-1.0` = screen LEFT, `+1.0` = screen RIGHT.
/// - `GazeTarget.y`: `-1.0` = screen DOWN, `+1.0` = screen UP.
pub fn cursor_to_gaze(
    sample: GlobalCursorSample,
    anchor: AvatarAnchor,
    window_width: f32,
    window_height: f32,
) -> GazeTarget {
    if !sample.x.is_finite()
        || !sample.y.is_finite()
        || !sample.screen_width.is_finite()
        || !sample.screen_height.is_finite()
        || !window_width.is_finite()
        || !window_height.is_finite()
        || sample.screen_width <= 0.0
        || sample.screen_height <= 0.0
    {
        return GazeTarget::default();
    }

    let margin = 10.0;
    let w = window_width.max(64.0);
    let h = window_height.max(64.0);

    let (ax, ay) = match anchor {
        AvatarAnchor::TopRight => (sample.screen_width - margin - w * 0.5, margin + h * 0.42),
        AvatarAnchor::BottomRight => (
            sample.screen_width - margin - w * 0.5,
            sample.screen_height - margin - h * 0.58,
        ),
        AvatarAnchor::BottomLeft => (margin + w * 0.5, sample.screen_height - margin - h * 0.58),
        AvatarAnchor::TopLeft => (margin + w * 0.5, margin + h * 0.42),
    };

    let dx = sample.x - ax;
    let dy_up = ay - sample.y;
    let scale_x = (sample.screen_width * 0.45).max(320.0);
    let scale_y = (sample.screen_height * 0.45).max(240.0);

    let x = ((dx / scale_x) * 1.15).tanh().clamp(-1.0, 1.0);
    let y = ((dy_up / scale_y) * 1.15).tanh().clamp(-1.0, 1.0);

    GazeTarget { x, y, active: true }
}

/// Returns `true` if `next` differs meaningfully from `prev` (filtering `< 2px` jitter).
pub fn cursor_sample_changed(
    prev: Option<GlobalCursorSample>,
    next: GlobalCursorSample,
) -> bool {
    let Some(p) = prev else {
        return true;
    };
    (next.x - p.x).abs() >= 2.0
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

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(x: f32, y: f32) -> GlobalCursorSample {
        GlobalCursorSample {
            x,
            y,
            screen_width: 1920.0,
            screen_height: 1080.0,
        }
    }

    #[test]
    fn cursor_to_gaze_handles_all_four_anchors() {
        let win_w = 240.0;
        let win_h = 300.0;

        // TopRight: avatar center is near (1920 - 10 - 120, 10 + 126) = (1790, 136)
        let left_below = cursor_to_gaze(sample(200.0, 900.0), AvatarAnchor::TopRight, win_w, win_h);
        assert!(left_below.active);
        assert!(left_below.x < 0.0, "expected x < 0, got {}", left_below.x);
        assert!(left_below.y < 0.0, "expected y < 0, got {}", left_below.y);

        let over_top_right =
            cursor_to_gaze(sample(1790.0, 136.0), AvatarAnchor::TopRight, win_w, win_h);
        assert!(over_top_right.active);
        assert!(over_top_right.x.abs() < 0.01);
        assert!(over_top_right.y.abs() < 0.01);

        // BottomRight: avatar center is near (1790, 1080 - 10 - 174) = (1790, 896)
        let left_above =
            cursor_to_gaze(sample(300.0, 200.0), AvatarAnchor::BottomRight, win_w, win_h);
        assert!(left_above.active);
        assert!(left_above.x < 0.0);
        assert!(left_above.y > 0.0);

        // BottomLeft: avatar center is near (10 + 120, 896) = (130, 896)
        let right_above =
            cursor_to_gaze(sample(1500.0, 200.0), AvatarAnchor::BottomLeft, win_w, win_h);
        assert!(right_above.active);
        assert!(right_above.x > 0.0, "expected x > 0, got {}", right_above.x);
        assert!(right_above.y > 0.0, "expected y > 0, got {}", right_above.y);

        // TopLeft: avatar center is near (130, 136)
        let right_below =
            cursor_to_gaze(sample(1500.0, 900.0), AvatarAnchor::TopLeft, win_w, win_h);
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
            },
            GlobalCursorSample {
                x: 100.0,
                y: f32::INFINITY,
                screen_width: 1920.0,
                screen_height: 1080.0,
            },
            GlobalCursorSample {
                x: 100.0,
                y: 100.0,
                screen_width: 0.0,
                screen_height: 1080.0,
            },
            GlobalCursorSample {
                x: 100.0,
                y: 100.0,
                screen_width: 1920.0,
                screen_height: -10.0,
            },
        ];

        for s in invalid_cases {
            let gaze = cursor_to_gaze(s, AvatarAnchor::TopRight, 240.0, 300.0);
            assert_eq!(gaze, GazeTarget::default());
            assert!(!gaze.active);
        }

        let bad_win = cursor_to_gaze(sample(500.0, 500.0), AvatarAnchor::TopRight, f32::NAN, 300.0);
        assert_eq!(bad_win, GazeTarget::default());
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
            }
        ));
    }
}
