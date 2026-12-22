//! Lightweight persistent PipeWire frame receiver for on-demand Wayland snapshots.

use std::os::fd::OwnedFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use pipewire as pw;
use pw::properties::properties;
use pw::spa::param::format::{FormatProperties, MediaSubtype, MediaType};
use pw::spa::param::format_utils::parse_format;
use pw::spa::param::video::{VideoFormat, VideoInfoRaw};
use pw::spa::pod::Pod;
use pw::spa::pod::serialize::PodSerializer;

use crate::screen::frame::{PixelFormat, RawFrame};

const REFRESH_INTERVAL: Duration = Duration::from_millis(150);
const FRESH_FRAME_WAIT: Duration = Duration::from_millis(200);

#[derive(Default)]
struct SnapshotState {
    frame: Option<RawFrame>,
    stream_size: Option<(u32, u32)>,
    seq: u64,
    error: Option<String>,
}

#[derive(Debug, Clone, Copy)]
struct StreamVideoFormat {
    width: u32,
    height: u32,
    pixel_format: PixelFormat,
}

pub(crate) struct PipeWireSnapshotReceiver {
    state: Arc<(Mutex<SnapshotState>, Condvar)>,
    running: Arc<AtomicBool>,
    immediate_flag: Arc<AtomicBool>,
    quit_tx: pw::channel::Sender<()>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl PipeWireSnapshotReceiver {
    pub(crate) fn start(fd: OwnedFd, node_id: u32) -> Result<Self> {
        let state = Arc::new((Mutex::new(SnapshotState::default()), Condvar::new()));
        let running = Arc::new(AtomicBool::new(true));
        let immediate_flag = Arc::new(AtomicBool::new(false));
        let (quit_tx, quit_rx) = pw::channel::channel::<()>();

        let thread_state = Arc::clone(&state);
        let thread_running = Arc::clone(&running);
        let thread_immediate = Arc::clone(&immediate_flag);

        let handle = thread::Builder::new()
            .name("wayland-ctrl-pw".to_string())
            .spawn(move || {
                if let Err(err) = run_snapshot_pw_loop(
                    fd,
                    node_id,
                    thread_running,
                    thread_immediate,
                    quit_rx,
                    Arc::clone(&thread_state),
                ) {
                    let (lock, cvar) = &*thread_state;
                    if let Ok(mut guard) = lock.lock() {
                        guard.error = Some(err.to_string());
                    }
                    cvar.notify_all();
                }
            })
            .context("failed to spawn wayland-ctrl-pw thread")?;

        Ok(Self {
            state,
            running,
            immediate_flag,
            quit_tx,
            thread: Mutex::new(Some(handle)),
        })
    }

    pub(crate) fn capture_frame(&self, timeout: Duration) -> Result<RawFrame> {
        self.immediate_flag.store(true, Ordering::Release);

        let (lock, cvar) = &*self.state;
        let mut guard = lock
            .lock()
            .map_err(|_| anyhow!("PipeWire snapshot state mutex poisoned"))?;

        if let Some(ref err) = guard.error {
            bail!("PipeWire snapshot stream error: {err}");
        }

        if guard.frame.is_none() {
            let deadline = Instant::now() + timeout;
            while guard.frame.is_none() && guard.error.is_none() {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    bail!("timed out waiting for first PipeWire snapshot frame");
                }
                let (next_guard, wait_res) = cvar
                    .wait_timeout(guard, remaining)
                    .map_err(|_| anyhow!("PipeWire snapshot condvar wait poisoned"))?;
                guard = next_guard;
                if wait_res.timed_out() && guard.frame.is_none() && guard.error.is_none() {
                    bail!("timed out waiting for first PipeWire snapshot frame");
                }
            }
        } else {
            let start_seq = guard.seq;
            let deadline = Instant::now() + timeout.min(FRESH_FRAME_WAIT);
            while guard.seq == start_seq && guard.error.is_none() {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    break;
                }
                let (next_guard, wait_res) = cvar
                    .wait_timeout(guard, remaining)
                    .map_err(|_| anyhow!("PipeWire snapshot condvar wait poisoned"))?;
                guard = next_guard;
                if wait_res.timed_out() {
                    break;
                }
            }
        }

        if let Some(ref err) = guard.error {
            bail!("PipeWire snapshot stream error: {err}");
        }

        guard
            .frame
            .clone()
            .context("PipeWire snapshot frame unavailable")
    }

    pub(crate) fn stream_size(&self) -> Option<(u32, u32)> {
        let (lock, _) = &*self.state;
        lock.lock().ok().and_then(|g| g.stream_size)
    }

    pub(crate) fn stop(&self) {
        self.running.store(false, Ordering::Release);
        let _ = self.quit_tx.send(());
        let (_, cvar) = &*self.state;
        cvar.notify_all();
        if let Ok(mut guard) = self.thread.lock()
            && let Some(handle) = guard.take()
        {
            let _ = handle.join();
        }
    }
}

impl Drop for PipeWireSnapshotReceiver {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run_snapshot_pw_loop(
    fd: OwnedFd,
    node_id: u32,
    running: Arc<AtomicBool>,
    immediate_flag: Arc<AtomicBool>,
    quit_rx: pw::channel::Receiver<()>,
    state: Arc<(Mutex<SnapshotState>, Condvar)>,
) -> Result<()> {
    pw::init();

    let mainloop = pw::main_loop::MainLoopRc::new(None)
        .context("failed to create PipeWire main loop")?;
    let context = pw::context::ContextBox::new(mainloop.loop_(), None)
        .context("failed to create PipeWire context")?;
    let core = context
        .connect_fd(fd, None)
        .context("failed to connect PipeWire context to portal fd")?;

    let mainloop_weak = mainloop.downgrade();
    let _quit_listener = quit_rx.attach(mainloop.loop_(), move |_| {
        if let Some(ml) = mainloop_weak.upgrade() {
            ml.quit();
        }
    });

    let stream = pw::stream::StreamBox::new(
        &core,
        "gehihi-control-snapshot",
        properties! {
            *pw::keys::MEDIA_TYPE => "Video",
            *pw::keys::MEDIA_CATEGORY => "Capture",
            *pw::keys::MEDIA_ROLE => "Screen",
        },
    )
    .context("failed to create PipeWire snapshot stream")?;

    struct StreamUserData {
        video_format: Option<StreamVideoFormat>,
        last_copy: Option<Instant>,
    }

    let user_data = StreamUserData {
        video_format: None,
        last_copy: None,
    };

    let state_changed_weak = mainloop.downgrade();
    let state_changed_running = Arc::clone(&running);
    let state_changed_store = Arc::clone(&state);

    let param_state = Arc::clone(&state);
    let proc_running = Arc::clone(&running);
    let proc_immediate = Arc::clone(&immediate_flag);
    let proc_state = Arc::clone(&state);

    let _listener = stream
        .add_local_listener_with_user_data(user_data)
        .state_changed(move |_stream, _user_data, old, new| match new {
            pw::stream::StreamState::Error(msg) => {
                if state_changed_running.load(Ordering::Acquire) {
                    let (lock, cvar) = &*state_changed_store;
                    if let Ok(mut guard) = lock.lock() {
                        guard.error = Some(msg.to_string());
                    }
                    cvar.notify_all();
                    state_changed_running.store(false, Ordering::Release);
                    if let Some(ml) = state_changed_weak.upgrade() {
                        ml.quit();
                    }
                }
            }
            pw::stream::StreamState::Unconnected
                if matches!(
                    old,
                    pw::stream::StreamState::Streaming | pw::stream::StreamState::Paused
                ) && state_changed_running.load(Ordering::Acquire) =>
            {
                let (lock, cvar) = &*state_changed_store;
                if let Ok(mut guard) = lock.lock() {
                    guard.error = Some("PipeWire stream disconnected".to_string());
                }
                cvar.notify_all();
                state_changed_running.store(false, Ordering::Release);
                if let Some(ml) = state_changed_weak.upgrade() {
                    ml.quit();
                }
            }
            _ => {}
        })
        .param_changed(move |_stream, user_data, id, param| {
            let Some(param) = param else {
                return;
            };
            if id != pw::spa::param::ParamType::Format.as_raw() {
                return;
            }
            let Ok((media_type, media_subtype)) = parse_format(param) else {
                return;
            };
            if media_type != MediaType::Video || media_subtype != MediaSubtype::Raw {
                return;
            }

            let mut info = VideoInfoRaw::new();
            if info.parse(param).is_err() {
                return;
            }

            let pixel_format = match info.format() {
                VideoFormat::BGRx => PixelFormat::Bgrx,
                VideoFormat::BGRA => PixelFormat::Bgra,
                VideoFormat::RGBx => PixelFormat::Rgbx,
                VideoFormat::RGBA => PixelFormat::Rgba,
                _ => return,
            };

            let size = info.size();
            user_data.video_format = Some(StreamVideoFormat {
                width: size.width,
                height: size.height,
                pixel_format,
            });
            let (lock, _) = &*param_state;
            if let Ok(mut guard) = lock.lock() {
                guard.stream_size = Some((size.width, size.height));
            }
        })
        .process(move |stream, user_data| {
            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };
            if !proc_running.load(Ordering::Acquire) {
                return;
            }
            let Some(fmt) = user_data.video_format else {
                return;
            };

            let now = Instant::now();
            let needs_first = {
                let (lock, _) = &*proc_state;
                lock.lock().map(|g| g.frame.is_none()).unwrap_or(false)
            };
            let forced = proc_immediate.swap(false, Ordering::AcqRel);
            let due = needs_first
                || forced
                || user_data
                    .last_copy
                    .is_none_or(|prev| now.saturating_duration_since(prev) >= REFRESH_INTERVAL);
            if !due {
                return;
            }

            let datas = buffer.datas_mut();
            let Some(plane) = datas.first_mut() else {
                return;
            };
            let chunk = plane.chunk();
            let offset = chunk.offset() as usize;
            let size = chunk.size() as usize;
            let chunk_stride = chunk.stride();

            let Some(raw_bytes) = plane.data() else {
                return;
            };
            let Some(end) = offset.checked_add(size) else {
                return;
            };
            if end > raw_bytes.len() || size == 0 {
                return;
            }

            let stride = if chunk_stride > 0 {
                chunk_stride as usize
            } else {
                fmt.width as usize * 4
            };

            let frame = RawFrame {
                width: fmt.width,
                height: fmt.height,
                stride,
                format: fmt.pixel_format,
                data: raw_bytes[offset..end].to_vec(),
            };

            let (lock, cvar) = &*proc_state;
            if let Ok(mut guard) = lock.lock() {
                guard.frame = Some(frame);
                guard.seq = guard.seq.wrapping_add(1);
                user_data.last_copy = Some(now);
            }
            cvar.notify_all();
        })
        .register()
        .context("failed to register PipeWire snapshot stream listener")?;

    let mut format_pod_buf = Vec::new();
    let format_pod = build_enum_format_pod(&mut format_pod_buf)?;
    let mut params = [format_pod];

    stream
        .connect(
            pw::spa::utils::Direction::Input,
            Some(node_id),
            pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS,
            &mut params,
        )
        .context("failed to connect PipeWire snapshot stream")?;

    mainloop.run();
    Ok(())
}

fn build_enum_format_pod(buf: &mut Vec<u8>) -> Result<&Pod> {
    let obj = pw::spa::pod::object!(
        pw::spa::utils::SpaTypes::ObjectParamFormat,
        pw::spa::param::ParamType::EnumFormat,
        pw::spa::pod::property!(FormatProperties::MediaType, Id, MediaType::Video),
        pw::spa::pod::property!(FormatProperties::MediaSubtype, Id, MediaSubtype::Raw),
        pw::spa::pod::property!(
            FormatProperties::VideoFormat,
            Choice,
            Enum,
            Id,
            VideoFormat::BGRx,
            VideoFormat::BGRx,
            VideoFormat::BGRA,
            VideoFormat::RGBx,
            VideoFormat::RGBA
        ),
        pw::spa::pod::property!(
            FormatProperties::VideoSize,
            Choice,
            Range,
            Rectangle,
            pw::spa::utils::Rectangle {
                width: 1920,
                height: 1080,
            },
            pw::spa::utils::Rectangle {
                width: 1,
                height: 1,
            },
            pw::spa::utils::Rectangle {
                width: 8192,
                height: 8192,
            }
        ),
        pw::spa::pod::property!(
            FormatProperties::VideoFramerate,
            Choice,
            Range,
            Fraction,
            pw::spa::utils::Fraction { num: 15, denom: 1 },
            pw::spa::utils::Fraction { num: 0, denom: 1 },
            pw::spa::utils::Fraction { num: 60, denom: 1 }
        ),
    );

    let cursor = std::io::Cursor::new(buf);
    let (cursor, _) = PodSerializer::serialize(cursor, &pw::spa::pod::Value::Object(obj))
        .map_err(|err| anyhow!("failed to serialize PipeWire EnumFormat pod: {err:?}"))?;
    let bytes = cursor.into_inner();
    Pod::from_bytes(bytes).context("serialized PipeWire EnumFormat pod is invalid")
}
