use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};

use anyhow::{Context, Result, bail};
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
        let monitors = Monitor::all().context("failed to enumerate Windows monitors")?;
        if monitors.is_empty() {
            bail!("no Windows monitor found");
        }

        let thread_running = Arc::clone(&running);
        let thread = thread::Builder::new()
            .name("screen-win".to_string())
            .spawn(move || {
                let mut dedup = FrameDeduplicator::new(config.static_heartbeat);
                let mut consecutive_errors: u8 = 0;
                let _ = event_tx.try_send(ScreenEvent::StateChanged { active: true });

                while thread_running.load(Ordering::Acquire) {
                    match capture_primary_monitor() {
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

fn capture_primary_monitor() -> Result<RawFrame> {
    let monitors = Monitor::all().context("failed to enumerate Windows monitors")?;
    let monitor = monitors
        .iter()
        .find(|m| m.is_primary().unwrap_or(false))
        .or_else(|| monitors.first())
        .context("no Windows monitor available")?;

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
