use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};

use anyhow::{Context, Result};
use tokio::sync::mpsc;
use xcap::Monitor;

use crate::screen::frame::{FrameDeduplicator, PixelFormat, RawFrame};
use crate::screen::{
    ScreenCaptureConfig, ScreenEvent, format_screen_error_vietnamese, process_and_emit_frame,
    wait_for_next_capture,
};

pub(crate) struct WindowsCaptureHandle {
    running: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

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
                let mut consecutive_errors: u8 = 0;
                let mut cached_monitor: Option<Monitor> = None;
                let _ = event_tx.try_send(ScreenEvent::StateChanged { active: true });

                while thread_running.load(Ordering::Acquire) {
                    let frame_result = (|| -> Result<RawFrame> {
                        if cached_monitor.is_none() {
                            cached_monitor = Some(find_primary_monitor()?);
                        }
                        let monitor = cached_monitor
                            .as_ref()
                            .expect("cached monitor initialized above");
                        match capture_monitor_frame(monitor) {
                            Ok(frame) => Ok(frame),
                            Err(_err) => {
                                cached_monitor = None;
                                let refreshed = find_primary_monitor()?;
                                let frame = capture_monitor_frame(&refreshed)?;
                                cached_monitor = Some(refreshed);
                                Ok(frame)
                            }
                        }
                    })();

                    match frame_result {
                        Ok(frame) => {
                            consecutive_errors = 0;
                            process_and_emit_frame(
                                &frame,
                                &config,
                                &mut dedup,
                                &immediate_flag,
                                &event_tx,
                            );
                        }
                        Err(err) => {
                            consecutive_errors = consecutive_errors.saturating_add(1);
                            tracing::warn!(
                                error = %err,
                                consecutive_errors,
                                "Windows screen capture failed"
                            );
                            if consecutive_errors >= 3 {
                                let msg = format_screen_error_vietnamese(&err.to_string());
                                let _ = event_tx.try_send(ScreenEvent::Error(msg));
                                let _ = event_tx
                                    .try_send(ScreenEvent::StateChanged { active: false });
                                break;
                            }
                        }
                    }

                    if !wait_for_next_capture(
                        &thread_running,
                        &immediate_flag,
                        config.capture_interval,
                    ) {
                        break;
                    }
                }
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

pub(crate) fn capture_primary_monitor() -> Result<RawFrame> {
    let monitor = find_primary_monitor()?;
    capture_monitor_frame(&monitor)
}
