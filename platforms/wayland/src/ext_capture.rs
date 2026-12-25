//! Direct one-shot Wayland output snapshot capture via
//! `ext-image-copy-capture-v1` + `ext-image-capture-source-v1` + `wl_shm`.
//!
//! Strictly safe Rust (zero `unsafe`): pixel bytes are read directly from the
//! `memfd`-backed `std::fs::File` after `ext_image_copy_capture_frame_v1::ready`.

use std::fs::File;
use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::os::fd::AsFd;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::{MemfdFlags, memfd_create};
use rustix::io::Errno;
use wayland_client::backend::WaylandError;
use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_output::{self, WlOutput};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_shm::{self, WlShm};
use wayland_client::protocol::wl_shm_pool::WlShmPool;
use wayland_client::{Connection, Dispatch, EventQueue, Proxy as _, QueueHandle};
use wayland_protocols::ext::image_capture_source::v1::client::ext_image_capture_source_v1::ExtImageCaptureSourceV1;
use wayland_protocols::ext::image_capture_source::v1::client::ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1;
use wayland_protocols::ext::image_copy_capture::v1::client::ext_image_copy_capture_frame_v1::{
    self, ExtImageCopyCaptureFrameV1, FailureReason,
};
use wayland_protocols::ext::image_copy_capture::v1::client::ext_image_copy_capture_manager_v1::{
    ExtImageCopyCaptureManagerV1, Options,
};
use wayland_protocols::ext::image_copy_capture::v1::client::ext_image_copy_capture_session_v1::{
    self, ExtImageCopyCaptureSessionV1,
};

use platform_desktop_common::screen_frame::{PixelFormat, RawFrame};

/// Maps a little-endian `wl_shm::Format` to our 4-byte-per-pixel [`PixelFormat`].
pub(crate) fn shm_format_to_pixel_format(fmt: wl_shm::Format) -> Option<PixelFormat> {
    match fmt {
        wl_shm::Format::Xrgb8888 => Some(PixelFormat::Bgrx),
        wl_shm::Format::Argb8888 => Some(PixelFormat::Bgra),
        wl_shm::Format::Xbgr8888 => Some(PixelFormat::Rgbx),
        wl_shm::Format::Abgr8888 => Some(PixelFormat::Rgba),
        _ => None,
    }
}

/// Normalizes a 4-bpp `RawFrame` into upright orientation according to Wayland's
/// `wl_output::Transform` (which specifies the counter-clockwise rotation and
/// optional horizontal flip that the compositor applied to the buffer contents).
pub(crate) fn apply_buffer_transform(frame: RawFrame, transform: wl_output::Transform) -> RawFrame {
    if transform == wl_output::Transform::Normal {
        return frame;
    }

    let bw = frame.width as usize;
    let bh = frame.height as usize;
    let Some(row_bytes) = bw.checked_mul(4) else {
        return frame;
    };
    if bw == 0 || bh == 0 || frame.stride < row_bytes {
        return frame;
    }
    let Some(required_len) = (bh - 1)
        .checked_mul(frame.stride)
        .and_then(|o| o.checked_add(row_bytes))
    else {
        return frame;
    };
    if frame.data.len() < required_len {
        return frame;
    }

    let (out_w, out_h) = match transform {
        wl_output::Transform::_90
        | wl_output::Transform::_270
        | wl_output::Transform::Flipped90
        | wl_output::Transform::Flipped270 => (bh, bw),
        _ => (bw, bh),
    };
    let out_stride = out_w * 4;
    let mut out = vec![0u8; out_stride * out_h];

    for oy in 0..out_h {
        let dst_row_start = oy * out_stride;
        for ox in 0..out_w {
            let (sx, sy) = match transform {
                wl_output::Transform::Normal => (ox, oy),
                wl_output::Transform::_90 => (oy, bh - 1 - ox),
                wl_output::Transform::_180 => (bw - 1 - ox, bh - 1 - oy),
                wl_output::Transform::_270 => (bw - 1 - oy, ox),
                wl_output::Transform::Flipped => (bw - 1 - ox, oy),
                wl_output::Transform::Flipped90 => (oy, ox),
                wl_output::Transform::Flipped180 => (ox, bh - 1 - oy),
                wl_output::Transform::Flipped270 => (bw - 1 - oy, bh - 1 - ox),
                _ => (ox, oy),
            };
            let src_off = sy * frame.stride + sx * 4;
            let dst_off = dst_row_start + ox * 4;
            out[dst_off..dst_off + 4].copy_from_slice(&frame.data[src_off..src_off + 4]);
        }
    }

    RawFrame {
        width: out_w as u32,
        height: out_h as u32,
        stride: out_stride,
        format: frame.format,
        data: out,
    }
}

/// Error marker indicating that the compositor does not advertise the required
/// `ext-image-copy-capture-v1` globals so callers can fall back to ScreenCast.
#[derive(Debug)]
pub(crate) struct ExtCaptureUnsupportedError(pub(crate) String);

impl std::fmt::Display for ExtCaptureUnsupportedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ExtCaptureUnsupportedError {}

struct CaptureOutput {
    global_name: u32,
    proxy: WlOutput,
    name: Option<String>,
}

enum FrameStatus {
    Pending,
    Ready,
    Failed(Option<FailureReason>),
}

struct CaptureState {
    shm: Option<WlShm>,
    copy_mgr: Option<ExtImageCopyCaptureManagerV1>,
    source_mgr: Option<ExtOutputImageCaptureSourceManagerV1>,
    outputs: Vec<CaptureOutput>,

    buffer_size: Option<(u32, u32)>,
    shm_formats: Vec<wl_shm::Format>,
    constraints_done: bool,
    session_stopped: bool,

    frame_transform: wl_output::Transform,
    frame_status: FrameStatus,
}

impl CaptureState {
    fn new() -> Self {
        Self {
            shm: None,
            copy_mgr: None,
            source_mgr: None,
            outputs: Vec::new(),
            buffer_size: None,
            shm_formats: Vec::new(),
            constraints_done: false,
            session_stopped: false,
            frame_transform: wl_output::Transform::Normal,
            frame_status: FrameStatus::Pending,
        }
    }

    fn reset_constraints(&mut self) {
        self.buffer_size = None;
        self.shm_formats.clear();
        self.constraints_done = false;
        self.session_stopped = false;
        self.frame_transform = wl_output::Transform::Normal;
        self.frame_status = FrameStatus::Pending;
    }

    fn release_outputs(&mut self) {
        for out in self.outputs.drain(..) {
            if out.proxy.version() >= 3 {
                out.proxy.release();
            }
        }
    }
}

impl Dispatch<WlRegistry, ()> for CaptureState {
    fn event(
        state: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        _data: &(),
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            match interface.as_str() {
                "wl_shm" if state.shm.is_none() => {
                    state.shm = Some(registry.bind::<WlShm, _, _>(name, version.min(1), qh, ()));
                }
                "ext_image_copy_capture_manager_v1" if state.copy_mgr.is_none() => {
                    state.copy_mgr = Some(registry.bind::<ExtImageCopyCaptureManagerV1, _, _>(
                        name,
                        version.min(1),
                        qh,
                        (),
                    ));
                }
                "ext_output_image_capture_source_manager_v1" if state.source_mgr.is_none() => {
                    state.source_mgr = Some(
                        registry.bind::<ExtOutputImageCaptureSourceManagerV1, _, _>(
                            name,
                            version.min(1),
                            qh,
                            (),
                        ),
                    );
                }
                "wl_output" if !state.outputs.iter().any(|o| o.global_name == name) => {
                    let proxy = registry.bind::<WlOutput, _, _>(name, version.min(4), qh, name);
                    state.outputs.push(CaptureOutput {
                        global_name: name,
                        proxy,
                        name: None,
                    });
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<WlOutput, u32> for CaptureState {
    fn event(
        state: &mut Self,
        _proxy: &WlOutput,
        event: wl_output::Event,
        global_name: &u32,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Name { name } = event
            && let Some(out) = state
                .outputs
                .iter_mut()
                .find(|o| o.global_name == *global_name)
        {
            out.name = Some(name);
        }
    }
}

wayland_client::delegate_noop!(CaptureState: ignore WlShm);
wayland_client::delegate_noop!(CaptureState: ignore WlShmPool);
wayland_client::delegate_noop!(CaptureState: ignore WlBuffer);
wayland_client::delegate_noop!(CaptureState: ignore ExtImageCaptureSourceV1);
wayland_client::delegate_noop!(CaptureState: ignore ExtOutputImageCaptureSourceManagerV1);
wayland_client::delegate_noop!(CaptureState: ignore ExtImageCopyCaptureManagerV1);

impl Dispatch<ExtImageCopyCaptureSessionV1, ()> for CaptureState {
    fn event(
        state: &mut Self,
        _proxy: &ExtImageCopyCaptureSessionV1,
        event: ext_image_copy_capture_session_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            ext_image_copy_capture_session_v1::Event::BufferSize { width, height } => {
                state.buffer_size = Some((width, height));
            }
            ext_image_copy_capture_session_v1::Event::ShmFormat { format } => {
                if let Ok(fmt) = format.into_result() {
                    state.shm_formats.push(fmt);
                }
            }
            ext_image_copy_capture_session_v1::Event::Done => {
                state.constraints_done = true;
            }
            ext_image_copy_capture_session_v1::Event::Stopped => {
                state.session_stopped = true;
            }
            _ => {}
        }
    }
}

impl Dispatch<ExtImageCopyCaptureFrameV1, ()> for CaptureState {
    fn event(
        state: &mut Self,
        _proxy: &ExtImageCopyCaptureFrameV1,
        event: ext_image_copy_capture_frame_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            ext_image_copy_capture_frame_v1::Event::Transform { transform } => {
                if let Ok(t) = transform.into_result() {
                    state.frame_transform = t;
                }
            }
            ext_image_copy_capture_frame_v1::Event::Ready => {
                state.frame_status = FrameStatus::Ready;
            }
            ext_image_copy_capture_frame_v1::Event::Failed { reason } => {
                state.frame_status = FrameStatus::Failed(reason.into_result().ok());
            }
            _ => {}
        }
    }
}

fn flush_ignore_wouldblock(conn: &Connection) -> Result<()> {
    match conn.flush() {
        Ok(()) => Ok(()),
        Err(WaylandError::Io(err)) if err.kind() == ErrorKind::WouldBlock => Ok(()),
        Err(err) => Err(err).context("failed to flush Wayland capture connection"),
    }
}

fn poll_fd_readable(fd: impl AsFd, deadline: Instant) -> Result<bool> {
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(false);
        }
        let ts = Timespec::try_from(remaining).ok();
        let mut fds = [PollFd::new(&fd, PollFlags::IN)];
        match poll(&mut fds, ts.as_ref()) {
            Ok(0) => return Ok(false),
            Ok(_) => {
                let revents = fds[0].revents();
                if revents.intersects(
                    PollFlags::IN | PollFlags::ERR | PollFlags::HUP | PollFlags::NVAL,
                ) {
                    return Ok(true);
                }
            }
            Err(Errno::INTR) => continue,
            Err(err) => return Err(err).context("poll failed"),
        }
    }
}

fn wait_for_events(
    conn: &Connection,
    event_queue: &mut EventQueue<CaptureState>,
    state: &mut CaptureState,
    deadline: Instant,
    mut done: impl FnMut(&CaptureState) -> bool,
) -> Result<()> {
    loop {
        event_queue
            .dispatch_pending(state)
            .context("Wayland capture dispatch_pending failed")?;
        flush_ignore_wouldblock(conn)?;
        if done(state) {
            return Ok(());
        }

        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            bail!("timed out waiting for ext-image-copy-capture-v1 events");
        }

        let Some(guard) = conn.prepare_read() else {
            continue;
        };

        let poll_res = poll_fd_readable(guard.connection_fd(), deadline);
        match poll_res {
            Err(err) => {
                drop(guard);
                return Err(err);
            }
            Ok(false) => {
                drop(guard);
                bail!("timed out waiting for ext-image-copy-capture-v1 events");
            }
            Ok(true) => match guard.read() {
                Ok(_) => {
                    event_queue
                        .dispatch_pending(state)
                        .context("Wayland capture dispatch_pending failed after read")?;
                }
                Err(WaylandError::Io(err)) if err.kind() == ErrorKind::WouldBlock => {}
                Err(err) => {
                    return Err(err).context("Wayland capture socket read failed");
                }
            },
        }
    }
}

struct CaptureContext<'a> {
    conn: &'a Connection,
    qh: &'a QueueHandle<CaptureState>,
    shm: &'a WlShm,
    copy_mgr: &'a ExtImageCopyCaptureManagerV1,
    source_mgr: &'a ExtOutputImageCaptureSourceManagerV1,
    output: &'a WlOutput,
    deadline: Instant,
}

fn capture_single_attempt(
    ctx: &CaptureContext<'_>,
    event_queue: &mut EventQueue<CaptureState>,
    state: &mut CaptureState,
) -> Result<std::result::Result<RawFrame, FailureReason>> {
    state.reset_constraints();

    let source = ctx.source_mgr.create_source(ctx.output, ctx.qh, ());
    let session = ctx
        .copy_mgr
        .create_session(&source, Options::PaintCursors, ctx.qh, ());

    let setup_res = wait_for_events(
        ctx.conn,
        event_queue,
        state,
        ctx.deadline,
        |s| s.constraints_done || s.session_stopped,
    );

    if let Err(err) = setup_res {
        session.destroy();
        source.destroy();
        let _ = flush_ignore_wouldblock(ctx.conn);
        return Err(err);
    }

    if state.session_stopped {
        session.destroy();
        source.destroy();
        let _ = flush_ignore_wouldblock(ctx.conn);
        return Ok(Err(FailureReason::Stopped));
    }

    let (width, height) = match state.buffer_size {
        Some((w, h)) if w > 0 && h > 0 => (w, h),
        other => {
            session.destroy();
            source.destroy();
            let _ = flush_ignore_wouldblock(ctx.conn);
            bail!("ext-image-copy-capture-v1 reported invalid buffer_size: {other:?}");
        }
    };

    let Some((shm_format, pixel_format)) = state
        .shm_formats
        .iter()
        .copied()
        .find_map(|fmt| shm_format_to_pixel_format(fmt).map(|pf| (fmt, pf)))
    else {
        session.destroy();
        source.destroy();
        let _ = flush_ignore_wouldblock(ctx.conn);
        bail!(
            "ext-image-copy-capture-v1 did not advertise a supported 4-bpp wl_shm format (got {:?})",
            state.shm_formats
        );
    };

    let size_res = (|| -> Result<(usize, i32, i32, i32, i32)> {
        let size = (width as usize)
            .checked_mul(4)
            .and_then(|row| row.checked_mul(height as usize))
            .context("capture buffer byte size overflow")?;
        let size_i32 = i32::try_from(size).context("capture buffer size exceeds i32::MAX")?;
        let width_i32 = i32::try_from(width).context("capture width exceeds i32::MAX")?;
        let height_i32 = i32::try_from(height).context("capture height exceeds i32::MAX")?;
        let stride_i32 =
            i32::try_from(width as usize * 4).context("capture stride exceeds i32::MAX")?;
        Ok((size, size_i32, width_i32, height_i32, stride_i32))
    })();

    let (size, size_i32, width_i32, height_i32, stride_i32) = match size_res {
        Ok(v) => v,
        Err(err) => {
            session.destroy();
            source.destroy();
            let _ = flush_ignore_wouldblock(ctx.conn);
            return Err(err);
        }
    };

    let memfd_res = memfd_create(c"gehihi-ext-capture", MemfdFlags::CLOEXEC)
        .context("memfd_create failed for ext-image-copy-capture buffer")
        .and_then(|fd| {
            let mut file = File::from(fd);
            file.set_len(size as u64)
                .context("failed to size ext-image-copy-capture memfd")?;
            file.seek(SeekFrom::Start(0))
                .context("failed to rewind ext-image-copy-capture memfd")?;
            Ok(file)
        });

    let mut file = match memfd_res {
        Ok(f) => f,
        Err(err) => {
            session.destroy();
            source.destroy();
            let _ = flush_ignore_wouldblock(ctx.conn);
            return Err(err);
        }
    };

    let pool = ctx.shm.create_pool(file.as_fd(), size_i32, ctx.qh, ());
    let buffer = pool.create_buffer(0, width_i32, height_i32, stride_i32, shm_format, ctx.qh, ());
    let frame = session.create_frame(ctx.qh, ());
    frame.attach_buffer(&buffer);
    frame.damage_buffer(0, 0, width_i32, height_i32);
    frame.capture();

    let wait_res = wait_for_events(
        ctx.conn,
        event_queue,
        state,
        ctx.deadline,
        |s| !matches!(s.frame_status, FrameStatus::Pending) || s.session_stopped,
    );

    let read_res = match wait_res {
        Err(err) => Err(err),
        Ok(()) => match state.frame_status {
            FrameStatus::Ready => {
                let mut data = vec![0u8; size];
                file.seek(SeekFrom::Start(0))
                    .context("failed to rewind captured memfd")
                    .and_then(|_| {
                        file.read_exact(&mut data)
                            .context("failed to read captured pixels from memfd")
                    })
                    .map(|()| {
                        let raw = RawFrame {
                            width,
                            height,
                            stride: width as usize * 4,
                            format: pixel_format,
                            data,
                        };
                        Ok(apply_buffer_transform(raw, state.frame_transform))
                    })
            }
            FrameStatus::Failed(reason) => Ok(Err(reason.unwrap_or(FailureReason::Unknown))),
            FrameStatus::Pending if state.session_stopped => Ok(Err(FailureReason::Stopped)),
            FrameStatus::Pending => Err(anyhow!("ext-image-copy-capture frame remained pending")),
        },
    };

    frame.destroy();
    buffer.destroy();
    pool.destroy();
    session.destroy();
    source.destroy();
    let _ = flush_ignore_wouldblock(ctx.conn);

    read_res
}

/// Captures a single frame of `preferred_output_name` (or the first output if
/// omitted/unmatched) via `ext-image-copy-capture-v1`.
///
/// Returns `(RawFrame, matched_output_name)`.
pub(crate) fn capture_output_snapshot(
    preferred_output_name: Option<&str>,
    timeout: Duration,
) -> Result<(RawFrame, Option<String>)> {
    let deadline = Instant::now() + timeout;
    let conn = Connection::connect_to_env()
        .context("failed to connect to Wayland display for ext-image-copy-capture")?;
    let display = conn.display();
    let mut event_queue = conn.new_event_queue::<CaptureState>();
    let qh = event_queue.handle();

    let mut state = CaptureState::new();
    let _registry = display.get_registry(&qh, ());
    event_queue
        .roundtrip(&mut state)
        .context("initial Wayland roundtrip failed for ext-image-copy-capture")?;
    // Second roundtrip populates wl_output::Name events.
    event_queue
        .roundtrip(&mut state)
        .context("wl_output metadata roundtrip failed for ext-image-copy-capture")?;

    let (Some(shm), Some(copy_mgr), Some(source_mgr)) = (
        state.shm.clone(),
        state.copy_mgr.clone(),
        state.source_mgr.clone(),
    ) else {
        state.release_outputs();
        let _ = flush_ignore_wouldblock(&conn);
        return Err(ExtCaptureUnsupportedError(
            "compositor missing wl_shm, ext_image_copy_capture_manager_v1, or ext_output_image_capture_source_manager_v1"
                .to_string(),
        )
        .into());
    };

    if state.outputs.is_empty() {
        let _ = flush_ignore_wouldblock(&conn);
        bail!("Wayland compositor did not advertise any wl_output for ext-image-copy-capture");
    }

    let target_idx = preferred_output_name
        .and_then(|wanted| {
            state
                .outputs
                .iter()
                .position(|o| o.name.as_deref() == Some(wanted))
        })
        .unwrap_or(0);
    let target_output = state.outputs[target_idx].proxy.clone();
    let matched_name = state.outputs[target_idx].name.clone();

    let ctx = CaptureContext {
        conn: &conn,
        qh: &qh,
        shm: &shm,
        copy_mgr: &copy_mgr,
        source_mgr: &source_mgr,
        output: &target_output,
        deadline,
    };

    let capture_res = match capture_single_attempt(&ctx, &mut event_queue, &mut state) {
        Ok(Ok(frame)) => Ok(frame),
        Ok(Err(FailureReason::BufferConstraints)) => {
            // Retry once with a fresh session if buffer constraints changed mid-flight.
            match capture_single_attempt(&ctx, &mut event_queue, &mut state) {
                Ok(Ok(frame)) => Ok(frame),
                Ok(Err(reason)) => {
                    Err(anyhow!("ext-image-copy-capture failed on retry: {reason:?}"))
                }
                Err(err) => Err(err),
            }
        }
        Ok(Err(reason)) => Err(anyhow!("ext-image-copy-capture failed: {reason:?}")),
        Err(err) => Err(err),
    };

    state.release_outputs();
    copy_mgr.destroy();
    source_mgr.destroy();
    let _ = flush_ignore_wouldblock(&conn);

    capture_res.map(|frame| (frame, matched_name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shm_format_to_pixel_format_maps_supported_and_rejects_others() {
        assert_eq!(
            shm_format_to_pixel_format(wl_shm::Format::Xrgb8888),
            Some(PixelFormat::Bgrx)
        );
        assert_eq!(
            shm_format_to_pixel_format(wl_shm::Format::Argb8888),
            Some(PixelFormat::Bgra)
        );
        assert_eq!(
            shm_format_to_pixel_format(wl_shm::Format::Xbgr8888),
            Some(PixelFormat::Rgbx)
        );
        assert_eq!(
            shm_format_to_pixel_format(wl_shm::Format::Abgr8888),
            Some(PixelFormat::Rgba)
        );
        assert_eq!(shm_format_to_pixel_format(wl_shm::Format::Rgb565), None);
    }

    fn px(r: u8) -> [u8; 4] {
        [r, 0, 0, 255]
    }

    fn make_2x3_rgba() -> RawFrame {
        // 2x3 buffer with distinct red channel values 1..=6:
        // row 0: [1, 2]
        // row 1: [3, 4]
        // row 2: [5, 6]
        let mut data = Vec::with_capacity(2 * 3 * 4);
        for v in 1u8..=6 {
            data.extend_from_slice(&px(v));
        }
        RawFrame {
            width: 2,
            height: 3,
            stride: 8,
            format: PixelFormat::Rgba,
            data,
        }
    }

    fn reds(frame: &RawFrame) -> Vec<u8> {
        let mut out = Vec::with_capacity((frame.width * frame.height) as usize);
        for y in 0..frame.height as usize {
            for x in 0..frame.width as usize {
                out.push(frame.data[y * frame.stride + x * 4]);
            }
        }
        out
    }

    #[test]
    fn apply_buffer_transform_covers_all_eight_variants() {
        let src = make_2x3_rgba();

        let normal = apply_buffer_transform(src.clone(), wl_output::Transform::Normal);
        assert_eq!((normal.width, normal.height, normal.stride), (2, 3, 8));
        assert_eq!(reds(&normal), vec![1, 2, 3, 4, 5, 6]);

        // _90: buffer is 90 CCW; inverse rotates 90 CW -> 3x2
        let r90 = apply_buffer_transform(src.clone(), wl_output::Transform::_90);
        assert_eq!((r90.width, r90.height, r90.stride), (3, 2, 12));
        assert_eq!(reds(&r90), vec![5, 3, 1, 6, 4, 2]);

        // _180: -> 2x3
        let r180 = apply_buffer_transform(src.clone(), wl_output::Transform::_180);
        assert_eq!((r180.width, r180.height, r180.stride), (2, 3, 8));
        assert_eq!(reds(&r180), vec![6, 5, 4, 3, 2, 1]);

        // _270: buffer is 270 CCW (90 CW); inverse rotates 90 CCW -> 3x2
        let r270 = apply_buffer_transform(src.clone(), wl_output::Transform::_270);
        assert_eq!((r270.width, r270.height, r270.stride), (3, 2, 12));
        assert_eq!(reds(&r270), vec![2, 4, 6, 1, 3, 5]);

        // Flipped: horizontal mirror -> 2x3
        let fl = apply_buffer_transform(src.clone(), wl_output::Transform::Flipped);
        assert_eq!((fl.width, fl.height, fl.stride), (2, 3, 8));
        assert_eq!(reds(&fl), vec![2, 1, 4, 3, 6, 5]);

        // Flipped90: transpose -> 3x2
        let fl90 = apply_buffer_transform(src.clone(), wl_output::Transform::Flipped90);
        assert_eq!((fl90.width, fl90.height, fl90.stride), (3, 2, 12));
        assert_eq!(reds(&fl90), vec![1, 3, 5, 2, 4, 6]);

        // Flipped180: vertical flip -> 2x3
        let fl180 = apply_buffer_transform(src.clone(), wl_output::Transform::Flipped180);
        assert_eq!((fl180.width, fl180.height, fl180.stride), (2, 3, 8));
        assert_eq!(reds(&fl180), vec![5, 6, 3, 4, 1, 2]);

        // Flipped270: anti-transpose -> 3x2
        let fl270 = apply_buffer_transform(src, wl_output::Transform::Flipped270);
        assert_eq!((fl270.width, fl270.height, fl270.stride), (3, 2, 12));
        assert_eq!(reds(&fl270), vec![6, 4, 2, 5, 3, 1]);
    }

    #[tokio::test]
    async fn poll_fd_readable_runs_inside_tokio_runtime_without_panicking() {
        use std::io::Write;

        let (reader, mut writer) = std::io::pipe().expect("pipe creation should succeed");

        let timed_out = poll_fd_readable(&reader, Instant::now() + Duration::from_millis(25))
            .expect("poll timeout should not error");
        assert!(!timed_out);

        writer.write_all(b"x").expect("pipe write should succeed");
        let ready = poll_fd_readable(&reader, Instant::now() + Duration::from_secs(1))
            .expect("poll ready should not error");
        assert!(ready);
    }
}
