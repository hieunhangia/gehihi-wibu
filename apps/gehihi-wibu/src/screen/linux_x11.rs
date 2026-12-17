use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};

use anyhow::{Context, Result, bail};
use tokio::sync::mpsc;
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{ConnectionExt, ImageFormat};

use crate::screen::frame::{FrameDeduplicator, PixelFormat, RawFrame};
use crate::screen::{
    ScreenCaptureConfig, ScreenEvent, format_screen_error_vietnamese, process_and_emit_frame,
    wait_for_next_capture,
};

pub(crate) struct X11CaptureHandle {
    running: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl X11CaptureHandle {
    pub(crate) fn start(
        config: ScreenCaptureConfig,
        event_tx: mpsc::Sender<ScreenEvent>,
        running: Arc<AtomicBool>,
        immediate_flag: Arc<AtomicBool>,
    ) -> Result<Self> {
        let (conn, screen_num) =
            x11rb::connect(None).context("failed to connect to X11 display server")?;
        let root = conn
            .setup()
            .roots
            .get(screen_num)
            .context("missing X11 root screen")?
            .root;

        let thread_running = Arc::clone(&running);
        let thread = thread::Builder::new()
            .name("screen-x11".to_string())
            .spawn(move || {
                let mut dedup = FrameDeduplicator::new(config.static_heartbeat);
                let mut consecutive_errors: u8 = 0;
                let _ = event_tx.try_send(ScreenEvent::StateChanged { active: true });

                while thread_running.load(Ordering::Acquire) {
                    match capture_root_frame(&conn, root) {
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
                                "X11 screen capture failed"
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
            .context("failed to spawn X11 capture thread")?;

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

fn capture_root_frame<C: Connection>(conn: &C, root: u32) -> Result<RawFrame> {
    let geom = conn
        .get_geometry(root)
        .context("failed to request X11 root geometry")?
        .reply()
        .context("failed to read X11 root geometry")?;

    let width = u32::from(geom.width);
    let height = u32::from(geom.height);
    if width == 0 || height == 0 {
        bail!("X11 root window has zero dimensions");
    }

    let reply = conn
        .get_image(
            ImageFormat::Z_PIXMAP,
            root,
            0,
            0,
            geom.width,
            geom.height,
            !0,
        )
        .context("failed to request X11 root image")?
        .reply()
        .context("failed to read X11 root image")?;

    if reply.depth != 24 && reply.depth != 32 {
        bail!("unsupported X11 color depth: {}", reply.depth);
    }

    let stride = width as usize * 4;
    let required_len = stride
        .checked_mul(height as usize)
        .context("X11 frame buffer size overflow")?;
    if reply.data.len() < required_len {
        bail!(
            "X11 image buffer truncated: got {} bytes, expected {}",
            reply.data.len(),
            required_len
        );
    }

    Ok(RawFrame {
        width,
        height,
        stride,
        format: PixelFormat::Bgrx,
        data: reply.data,
    })
}
