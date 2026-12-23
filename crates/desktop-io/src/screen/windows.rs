use std::time::Duration;

#[cfg(target_os = "windows")]
use std::sync::Arc;
#[cfg(target_os = "windows")]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(target_os = "windows")]
use std::sync::mpsc::TryRecvError;
#[cfg(target_os = "windows")]
use std::thread::{self, JoinHandle};

#[cfg(target_os = "windows")]
use anyhow::{Context, Result, bail};
#[cfg(target_os = "windows")]
use tokio::sync::mpsc;
#[cfg(target_os = "windows")]
use xcap::{Frame as XcapFrame, FrameReceiver, Monitor, VideoRecorder, VideoRecorderOptions};

#[cfg(target_os = "windows")]
use crate::screen::frame::{FrameDeduplicator, PixelFormat, RawFrame};
#[cfg(target_os = "windows")]
use crate::screen::{
    ScreenCaptureConfig, ScreenEvent, format_screen_error_vietnamese, process_and_emit_frame,
    wait_for_next_capture,
};

pub(crate) const ERROR_THRESHOLD: u32 = 3;
pub(crate) const RECOVERY_BACKOFF_BASE: Duration = Duration::from_secs(1);
pub(crate) const RECOVERY_BACKOFF_MAX: Duration = Duration::from_secs(5);

#[derive(Debug, Default)]
pub(crate) struct CaptureRecoveryState {
    consecutive_errors: u32,
    degraded: bool,
}

impl CaptureRecoveryState {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Resets the consecutive error counter. If previously degraded, clears the
    /// degraded flag and returns `true` so the caller emits `StateChanged { active: true }`.
    pub(crate) fn on_success(&mut self) -> bool {
        self.consecutive_errors = 0;
        if self.degraded {
            self.degraded = false;
            true
        } else {
            false
        }
    }

    /// Records a capture error, returning `(entered_degraded, backoff)`.
    /// `entered_degraded` is `true` only on the transition into degraded state
    /// (`consecutive_errors >= ERROR_THRESHOLD`).
    pub(crate) fn on_error(&mut self) -> (bool, Duration) {
        self.consecutive_errors = self.consecutive_errors.saturating_add(1);
        let shift = self.consecutive_errors.saturating_sub(1).min(31);
        let multiplier = 1u32 << shift;
        let backoff = RECOVERY_BACKOFF_BASE
            .saturating_mul(multiplier)
            .min(RECOVERY_BACKOFF_MAX);

        let entered_degraded = self.consecutive_errors >= ERROR_THRESHOLD && !self.degraded;
        if entered_degraded {
            self.degraded = true;
        }
        (entered_degraded, backoff)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RecorderDrainOutcome {
    Fresh,
    StaticReuse,
    FallbackToImage,
}

pub(crate) fn classify_recorder_drain(
    received_any: bool,
    has_latest: bool,
    has_last_frame: bool,
) -> RecorderDrainOutcome {
    if has_latest {
        RecorderDrainOutcome::Fresh
    } else if received_any {
        RecorderDrainOutcome::FallbackToImage
    } else if has_last_frame {
        RecorderDrainOutcome::StaticReuse
    } else {
        RecorderDrainOutcome::FallbackToImage
    }
}

#[cfg(target_os = "windows")]
struct CaptureSession {
    monitor: Monitor,
    recorder: Option<(VideoRecorder, FrameReceiver)>,
    last_frame: Option<RawFrame>,
}

#[cfg(target_os = "windows")]
impl CaptureSession {
    fn open(target_fps: u32) -> Result<Self> {
        let monitor = find_primary_monitor()?;
        let options = VideoRecorderOptions::default()
            .fps(target_fps)
            .channel_capacity(1);

        let recorder = match monitor.video_recorder_with_options(options) {
            Ok((rec, rx)) => match rec.start() {
                Ok(()) => Some((rec, rx)),
                Err(err) => {
                    tracing::warn!(
                        error = %err,
                        "DXGI video recorder failed to start; falling back to capture_image"
                    );
                    let _ = rec.stop();
                    None
                }
            },
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    "DXGI video recorder unavailable; falling back to capture_image"
                );
                None
            }
        };

        Ok(Self {
            monitor,
            recorder,
            last_frame: None,
        })
    }

    fn stop_recorder(&mut self) {
        if let Some((recorder, _rx)) = self.recorder.take() {
            let _ = recorder.stop();
        }
    }

    fn next_frame(&mut self) -> Result<&RawFrame> {
        if let Some((_, receiver)) = &self.recorder {
            let mut received_any = false;
            let mut latest: Option<RawFrame> = None;
            let mut disconnected = false;
            loop {
                match receiver.try_recv() {
                    Ok(frame) => {
                        received_any = true;
                        if let Some(raw) = xcap_frame_to_raw(frame) {
                            latest = Some(raw);
                        }
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }

            if disconnected {
                self.stop_recorder();
                bail!("DXGI video recorder disconnected");
            }

            match classify_recorder_drain(received_any, latest.is_some(), self.last_frame.is_some())
            {
                RecorderDrainOutcome::Fresh => {
                    self.last_frame = latest;
                }
                RecorderDrainOutcome::StaticReuse => {}
                RecorderDrainOutcome::FallbackToImage => {
                    if received_any {
                        tracing::warn!(
                            "DXGI video recorder emitted unusable frames; switching session to capture_image fallback"
                        );
                        self.stop_recorder();
                    }
                    let raw = capture_monitor_frame(&self.monitor)?;
                    self.last_frame = Some(raw);
                }
            }
        } else {
            let raw = capture_monitor_frame(&self.monitor)?;
            self.last_frame = Some(raw);
        }

        Ok(self.last_frame.as_ref().expect("last_frame initialized above"))
    }
}

#[cfg(target_os = "windows")]
impl Drop for CaptureSession {
    fn drop(&mut self) {
        self.stop_recorder();
    }
}

#[cfg(target_os = "windows")]
fn target_fps_from_interval(interval: Duration) -> u32 {
    let secs = interval.as_secs_f64();
    if secs <= 0.0 {
        return 30;
    }
    (1.0 / secs).ceil().clamp(1.0, 30.0) as u32
}

#[cfg(target_os = "windows")]
fn wait_for_retry_backoff(running: &AtomicBool, backoff: Duration) -> bool {
    const SLICE: Duration = Duration::from_millis(50);
    let deadline = std::time::Instant::now() + backoff;

    while running.load(Ordering::Acquire) {
        let now = std::time::Instant::now();
        if now >= deadline {
            return true;
        }
        let remaining = deadline.saturating_duration_since(now);
        thread::sleep(remaining.min(SLICE));
    }

    false
}

#[cfg(target_os = "windows")]
fn xcap_frame_to_raw(frame: XcapFrame) -> Option<RawFrame> {
    if frame.width == 0 || frame.height == 0 || frame.raw.is_empty() {
        return None;
    }
    let stride = (frame.width as usize).checked_mul(4)?;
    let expected_len = stride.checked_mul(frame.height as usize)?;
    if frame.raw.len() < expected_len {
        return None;
    }
    Some(RawFrame {
        width: frame.width,
        height: frame.height,
        stride,
        format: PixelFormat::Rgba,
        data: frame.raw,
    })
}

#[cfg(target_os = "windows")]
pub(crate) struct WindowsCaptureHandle {
    running: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

#[cfg(target_os = "windows")]
impl WindowsCaptureHandle {
    pub(crate) fn start(
        config: ScreenCaptureConfig,
        event_tx: mpsc::Sender<ScreenEvent>,
        running: Arc<AtomicBool>,
        immediate_flag: Arc<AtomicBool>,
    ) -> Result<Self> {
        crate::init_windows_dpi_awareness();
        let _initial_monitor = find_primary_monitor()?;

        let thread_running = Arc::clone(&running);
        let thread = thread::Builder::new()
            .name("screen-win".to_string())
            .spawn(move || {
                let mut dedup = FrameDeduplicator::new(config.static_heartbeat);
                let mut recovery = CaptureRecoveryState::new();
                let mut session: Option<CaptureSession> = None;
                let target_fps = target_fps_from_interval(config.capture_interval);
                let _ = event_tx.try_send(ScreenEvent::StateChanged { active: true });

                while thread_running.load(Ordering::Acquire) {
                    let frame_result = (|| -> Result<()> {
                        if session.is_none() {
                            session = Some(CaptureSession::open(target_fps)?);
                        }
                        let active_session = session.as_mut().expect("session initialized above");
                        let frame = active_session.next_frame()?;
                        if recovery.on_success() {
                            let _ = event_tx.try_send(ScreenEvent::StateChanged { active: true });
                        }
                        process_and_emit_frame(
                            frame,
                            &config,
                            &mut dedup,
                            &immediate_flag,
                            &event_tx,
                        );
                        Ok(())
                    })();

                    let continue_loop = match frame_result {
                        Ok(()) => wait_for_next_capture(
                            &thread_running,
                            &immediate_flag,
                            config.capture_interval,
                        ),
                        Err(err) => {
                            session = None;
                            let (entered_degraded, backoff) = recovery.on_error();
                            tracing::warn!(
                                error = %err,
                                backoff_secs = backoff.as_secs_f32(),
                                entered_degraded,
                                "Windows screen capture failed; will retry"
                            );
                            if entered_degraded {
                                let msg = format_screen_error_vietnamese(&err.to_string());
                                let _ = event_tx.try_send(ScreenEvent::Error(msg));
                                let _ = event_tx
                                    .try_send(ScreenEvent::StateChanged { active: false });
                            }
                            wait_for_retry_backoff(&thread_running, backoff)
                        }
                    };

                    if !continue_loop {
                        break;
                    }
                }

                drop(session);
            })
            .context("failed to spawn Windows capture thread")?;

        Ok(Self {
            running,
            thread: Some(thread),
        })
    }

    pub(crate) fn stop(&mut self) {
        self.running.store(false, Ordering::Release);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(target_os = "windows")]
pub(crate) fn find_primary_monitor() -> Result<Monitor> {
    crate::init_windows_dpi_awareness();
    let monitors = Monitor::all().context("failed to enumerate Windows monitors")?;
    let mut iter = monitors.into_iter();
    let first = iter.next().context("no Windows monitor available")?;
    if first.is_primary().unwrap_or(false) {
        return Ok(first);
    }
    Ok(iter
        .find(|m| m.is_primary().unwrap_or(false))
        .unwrap_or(first))
}

#[cfg(target_os = "windows")]
pub(crate) fn capture_monitor_frame(monitor: &Monitor) -> Result<RawFrame> {
    let image = monitor
        .capture_image()
        .context("failed to capture Windows monitor image")?;
    let width = image.width();
    let height = image.height();
    let stride = width as usize * 4;

    Ok(RawFrame {
        width,
        height,
        stride,
        format: PixelFormat::Rgba,
        data: image.into_raw(),
    })
}

#[cfg(all(target_os = "windows", feature = "control"))]
pub(crate) fn capture_primary_monitor() -> Result<RawFrame> {
    let monitor = find_primary_monitor()?;
    capture_monitor_frame(&monitor)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_state_transitions_and_backoff_cap() {
        let mut state = CaptureRecoveryState::new();

        assert_eq!(ERROR_THRESHOLD, 3);
        assert_eq!(RECOVERY_BACKOFF_BASE, Duration::from_secs(1));
        assert_eq!(RECOVERY_BACKOFF_MAX, Duration::from_secs(5));

        assert_eq!(state.on_error(), (false, Duration::from_secs(1)));
        assert_eq!(state.on_error(), (false, Duration::from_secs(2)));
        assert_eq!(state.on_error(), (true, Duration::from_secs(4)));
        assert_eq!(state.on_error(), (false, Duration::from_secs(5)));
        assert_eq!(state.on_error(), (false, Duration::from_secs(5)));

        assert!(state.on_success(), "must signal recovery from degraded state");
        assert!(!state.on_success(), "subsequent success must not re-signal");
        assert_eq!(state.on_error(), (false, Duration::from_secs(1)));
    }

    #[test]
    fn recovery_state_resets_after_transient_errors() {
        let mut state = CaptureRecoveryState::new();

        assert_eq!(state.on_error(), (false, Duration::from_secs(1)));
        assert_eq!(state.on_error(), (false, Duration::from_secs(2)));
        assert!(
            !state.on_success(),
            "recovering before degraded threshold must return false"
        );
        assert_eq!(
            state.on_error(),
            (false, Duration::from_secs(1)),
            "backoff must reset to base after transient recovery"
        );
    }

    #[test]
    fn classify_recorder_drain_covers_all_combinations() {
        assert_eq!(
            classify_recorder_drain(true, true, false),
            RecorderDrainOutcome::Fresh
        );
        assert_eq!(
            classify_recorder_drain(true, true, true),
            RecorderDrainOutcome::Fresh
        );
        assert_eq!(
            classify_recorder_drain(true, false, false),
            RecorderDrainOutcome::FallbackToImage
        );
        assert_eq!(
            classify_recorder_drain(true, false, true),
            RecorderDrainOutcome::FallbackToImage
        );
        assert_eq!(
            classify_recorder_drain(false, false, true),
            RecorderDrainOutcome::StaticReuse
        );
        assert_eq!(
            classify_recorder_drain(false, false, false),
            RecorderDrainOutcome::FallbackToImage
        );
    }
}
