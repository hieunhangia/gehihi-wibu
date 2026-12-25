use std::cell::RefCell;
use std::os::fd::OwnedFd;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self as std_mpsc, RecvTimeoutError, TrySendError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use ashpd::desktop::screencast::{
    CursorMode, OpenPipeWireRemoteOptions, Screencast, SelectSourcesOptions, SourceType,
};
use ashpd::desktop::{PersistMode, ResponseError, Session};
use pipewire as pw;
use pw::properties::properties;
use pw::spa::pod::Pod;
use pw::spa::pod::serialize::PodSerializer;
use tokio::sync::{mpsc, oneshot, watch};

use platform_desktop_common::cursor::{CursorCoordinateSpace, GlobalCursorSample, cursor_sample_changed};
use platform_desktop_common::screen_frame::{EncodedFrame, RawFrame, draw_cursor_marker};
use crate::pipewire_common::{
    StreamVideoFormat, build_buffers_param_pod, build_enum_format_pod, extract_raw_frame,
    parse_raw_video_format,
};
use platform_desktop_common::token_store::{
    clear_restore_token, default_restore_token_path, load_restore_token, save_restore_token,
};
use platform_desktop_common::screen::{
    ScreenCaptureConfig, ScreenEvent, encode_and_emit_frame, format_screen_error_vietnamese,
};

const PORTAL_RPC_TIMEOUT: Duration = Duration::from_secs(10);
const PORTAL_START_TIMEOUT: Duration = Duration::from_secs(60);
const PORTAL_CLOSE_TIMEOUT: Duration = Duration::from_secs(2);
const PIPEWIRE_READY_TIMEOUT: Duration = Duration::from_secs(5);

pub struct WaylandCaptureHandle {
    running: Arc<AtomicBool>,
    stop_tx: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl WaylandCaptureHandle {
    pub fn start(
        config: ScreenCaptureConfig,
        event_tx: mpsc::Sender<ScreenEvent>,
        running: Arc<AtomicBool>,
        cancel_rx: Option<watch::Receiver<bool>>,
    ) -> Result<Self> {
        if cancel_rx.as_ref().is_some_and(|rx| *rx.borrow()) {
            bail!("Wayland screen capture startup cancelled");
        }

        let (ready_tx, ready_rx) = std_mpsc::sync_channel::<Result<()>>(1);
        let (stop_tx, stop_rx) = oneshot::channel::<()>();

        let thread_running = Arc::clone(&running);
        let thread = thread::Builder::new()
            .name("screen-wayland".to_string())
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(err) => {
                        let _ = ready_tx.send(Err(anyhow!("failed to build Tokio runtime: {err}")));
                        return;
                    }
                };

                runtime.block_on(async move {
                    if let Err(err) = run_wayland_session(
                        config,
                        event_tx.clone(),
                        thread_running,
                        ready_tx,
                        stop_rx,
                        cancel_rx,
                    )
                    .await
                    {
                        let msg = format_screen_error_vietnamese(&err.to_string());
                        let _ = event_tx.try_send(ScreenEvent::Error(msg));
                    }
                });
            })
            .context("failed to spawn Wayland capture thread")?;

        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                running,
                stop_tx: Some(stop_tx),
                thread: Some(thread),
            }),
            Ok(Err(err)) => {
                running.store(false, Ordering::Release);
                let _ = thread.join();
                Err(err)
            }
            Err(_) => {
                running.store(false, Ordering::Release);
                let _ = thread.join();
                bail!("Wayland capture worker exited before becoming ready");
            }
        }
    }

    pub fn stop(&mut self) {
        self.running.store(false, Ordering::Release);
        if let Some(tx) = self.stop_tx.take() {
            let _ = tx.send(());
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

async fn wait_for_cancel(cancel_rx: &mut Option<watch::Receiver<bool>>) {
    match cancel_rx.as_mut() {
        Some(rx) => {
            if *rx.borrow() {
                return;
            }
            if rx.wait_for(|cancelled| *cancelled).await.is_err() {
                std::future::pending::<()>().await;
            }
        }
        None => std::future::pending().await,
    }
}

async fn close_portal_session(session: &Session<Screencast>) {
    if tokio::time::timeout(PORTAL_CLOSE_TIMEOUT, session.close())
        .await
        .is_err()
    {
        tracing::warn!("timed out closing Wayland Screencast portal session");
    }
}

async fn run_wayland_session(
    config: ScreenCaptureConfig,
    event_tx: mpsc::Sender<ScreenEvent>,
    running: Arc<AtomicBool>,
    ready_tx: std_mpsc::SyncSender<Result<()>>,
    stop_rx: oneshot::Receiver<()>,
    mut cancel_rx: Option<watch::Receiver<bool>>,
) -> Result<()> {
    if cancel_rx.as_ref().is_some_and(|rx| *rx.borrow()) {
        tracing::debug!("negotiate_portal: cancelled before starting");
        let _ = ready_tx.send(Err(anyhow!("Wayland screen capture startup cancelled")));
        return Ok(());
    }

    let cursor_sink = config.cursor_sink.clone();
    let has_cursor_sink = cursor_sink.is_some();

    let portal = tokio::select! {
        biased;
        _ = wait_for_cancel(&mut cancel_rx) => {
            tracing::debug!("negotiate_portal: cancelled during portal negotiation");
            let _ = ready_tx.send(Err(anyhow!("Wayland screen capture startup cancelled")));
            return Ok(());
        }
        res = negotiate_portal(has_cursor_sink) => match res {
            Ok(res) => res,
            Err(err) => {
                let _ = ready_tx.send(Err(anyhow!("{err:#}")));
                return Ok(());
            }
        }
    };

    let (pw_quit_tx, pw_quit_rx) = pw::channel::channel::<()>();
    let (frame_tx, frame_rx) = std_mpsc::sync_channel::<RawFrame>(1);

    let enc_running = Arc::clone(&running);
    let enc_event_tx = event_tx.clone();
    let enc_config = config.clone();
    let enc_thread = thread::Builder::new()
        .name("screen-pw-enc".to_string())
        .spawn(move || {
            let interval = enc_config.capture_interval;
            let mut pending_raw: Option<RawFrame> = None;
            let mut last_encoded: Option<EncodedFrame> = None;
            let mut next_emit_at: Option<Instant> = None;

            while enc_running.load(Ordering::Acquire) {
                let Some(deadline) = next_emit_at else {
                    match frame_rx.recv() {
                        Ok(frame) => {
                            if !enc_running.load(Ordering::Acquire) {
                                break;
                            }
                            last_encoded = encode_and_emit_frame(&frame, &enc_config, &enc_event_tx);
                            next_emit_at = Some(Instant::now() + interval);
                        }
                        Err(_) => break,
                    }
                    continue;
                };

                let wait = deadline.saturating_duration_since(Instant::now());
                match frame_rx.recv_timeout(wait) {
                    Ok(frame) => {
                        pending_raw = Some(frame);
                    }
                    Err(RecvTimeoutError::Timeout) => {
                        if !enc_running.load(Ordering::Acquire) {
                            break;
                        }
                        if let Some(frame) = pending_raw.take() {
                            if let Some(encoded) =
                                encode_and_emit_frame(&frame, &enc_config, &enc_event_tx)
                            {
                                last_encoded = Some(encoded);
                            }
                        } else if let Some(encoded) = &last_encoded {
                            let _ = enc_event_tx.try_send(ScreenEvent::Frame(encoded.clone()));
                        }
                        next_emit_at = Some(Instant::now() + interval);
                    }
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
        })
        .context("failed to spawn PipeWire encoder thread")?;

    let pw_running = Arc::clone(&running);
    let pw_interval = (config.capture_interval / 2).max(Duration::from_millis(100));
    let pw_node_id = portal.node_id;
    let pw_fd = portal.fd;
    let pw_using_metadata_cursor = portal.using_metadata_cursor;
    let pw_event_tx = event_tx.clone();
    let (pw_ready_tx, pw_ready_rx) = oneshot::channel::<Result<()>>();
    let (pw_exited_tx, pw_exited_rx) = oneshot::channel::<()>();

    let pw_thread = match thread::Builder::new()
        .name("screen-pw".to_string())
        .spawn(move || {
            let ready_tx = Rc::new(RefCell::new(Some(pw_ready_tx)));
            if let Err(err) = run_pipewire_loop(
                pw_fd,
                pw_node_id,
                pw_interval,
                pw_running,
                pw_using_metadata_cursor,
                cursor_sink,
                frame_tx,
                pw_quit_rx,
                pw_event_tx.clone(),
                Rc::clone(&ready_tx),
            ) {
                if let Some(tx) = ready_tx.borrow_mut().take() {
                    let _ = tx.send(Err(err));
                } else {
                    let msg = format_screen_error_vietnamese(&err.to_string());
                    let _ = pw_event_tx.try_send(ScreenEvent::Error(msg));
                }
            }
            let _ = pw_exited_tx.send(());
        }) {
        Ok(handle) => handle,
        Err(err) => {
            running.store(false, Ordering::Release);
            let _ = enc_thread.join();
            close_portal_session(&portal.session).await;
            let _ = ready_tx.send(Err(anyhow!(
                "failed to spawn PipeWire main loop thread: {err}"
            )));
            return Ok(());
        }
    };

    let pw_ready_outcome = tokio::select! {
        biased;
        _ = wait_for_cancel(&mut cancel_rx) => {
            tracing::debug!("run_wayland_session: cancelled while waiting for PipeWire readiness");
            Err(anyhow!("Wayland screen capture startup cancelled"))
        }
        res = tokio::time::timeout(PIPEWIRE_READY_TIMEOUT, pw_ready_rx) => match res {
            Ok(Ok(Ok(()))) => Ok(()),
            Ok(Ok(Err(err))) => Err(err),
            Ok(Err(_)) => Err(anyhow!("PipeWire thread exited before becoming ready")),
            Err(_) => Err(anyhow!("timed out waiting for PipeWire stream startup")),
        },
    };

    match pw_ready_outcome {
        Ok(()) => {
            let _ = ready_tx.send(Ok(()));
            let _ = event_tx.try_send(ScreenEvent::StateChanged { active: true });
        }
        Err(err) => {
            running.store(false, Ordering::Release);
            let _ = pw_quit_tx.send(());
            let _ = pw_thread.join();
            let _ = enc_thread.join();
            close_portal_session(&portal.session).await;
            let _ = ready_tx.send(Err(err));
            return Ok(());
        }
    }

    tokio::select! {
        _ = stop_rx => {}
        _ = pw_exited_rx => {}
    }
    running.store(false, Ordering::Release);
    let _ = pw_quit_tx.send(());
    let _ = pw_thread.join();
    let _ = enc_thread.join();
    close_portal_session(&portal.session).await;

    Ok(())
}

struct PortalNegotiation {
    session: Session<Screencast>,
    node_id: u32,
    fd: OwnedFd,
    using_metadata_cursor: bool,
}

async fn negotiate_portal(want_metadata_cursor: bool) -> Result<PortalNegotiation> {
    tracing::debug!("negotiate_portal: start");
    let token_path = default_restore_token_path();
    let saved_token = token_path.as_deref().and_then(load_restore_token);

    let connection = tokio::time::timeout(
        PORTAL_RPC_TIMEOUT,
        ashpd::zbus::Connection::session(),
    )
    .await
    .context("timed out connecting to session D-Bus for Screencast")?
    .context("failed to connect to session D-Bus for Screencast")?;

    let proxy = tokio::time::timeout(
        PORTAL_RPC_TIMEOUT,
        Screencast::with_connection(connection),
    )
    .await
    .context("timed out creating Screencast portal proxy")?
    .context("failed to connect to xdg-desktop-portal Screencast")?;

    let cursor_mode = if want_metadata_cursor {
        match tokio::time::timeout(PORTAL_RPC_TIMEOUT, proxy.available_cursor_modes()).await {
            Ok(Ok(modes)) if modes.contains(CursorMode::METADATA) => CursorMode::METADATA,
            Ok(Ok(_)) => {
                tracing::debug!("Screencast portal does not support CursorMode::METADATA; falling back to EMBEDDED");
                CursorMode::EMBEDDED
            }
            Ok(Err(err)) => {
                tracing::debug!(error = %err, "Failed to query available_cursor_modes; falling back to EMBEDDED");
                CursorMode::EMBEDDED
            }
            Err(_) => {
                tracing::debug!("Timed out querying available_cursor_modes; falling back to EMBEDDED");
                CursorMode::EMBEDDED
            }
        }
    } else {
        CursorMode::EMBEDDED
    };
    let using_metadata_cursor = cursor_mode == CursorMode::METADATA;

    match try_portal_handshake(&proxy, saved_token.as_deref(), cursor_mode).await {
        Ok((session, node_id, fd, new_token)) => {
            if let (Some(path), Some(token)) = (token_path.as_deref(), new_token.as_deref())
                && let Err(err) = save_restore_token(path, token)
            {
                tracing::warn!(error = %err, "failed to persist Wayland restore token");
            }
            tracing::debug!(node_id, using_metadata_cursor, "negotiate_portal: done");
            Ok(PortalNegotiation {
                session,
                node_id,
                fd,
                using_metadata_cursor,
            })
        }
        Err(err) => {
            if is_portal_cancelled(&err) {
                return Err(err);
            }

            if saved_token.is_some() {
                tracing::warn!(
                    error = %err,
                    "Wayland screencast handshake with restore token failed; clearing token and retrying once"
                );
                if let Some(path) = token_path.as_deref() {
                    clear_restore_token(path);
                }

                let (session, node_id, fd, new_token) =
                    try_portal_handshake(&proxy, None, cursor_mode).await?;
                if let (Some(path), Some(token)) = (token_path.as_deref(), new_token.as_deref())
                    && let Err(save_err) = save_restore_token(path, token)
                {
                    tracing::warn!(error = %save_err, "failed to persist new Wayland restore token");
                }
                tracing::debug!(node_id, using_metadata_cursor, "negotiate_portal: done after retry");
                Ok(PortalNegotiation {
                    session,
                    node_id,
                    fd,
                    using_metadata_cursor,
                })
            } else {
                Err(err)
            }
        }
    }
}

fn is_portal_cancelled(err: &anyhow::Error) -> bool {
    err.chain().any(|cause| {
        matches!(
            cause.downcast_ref::<ashpd::Error>(),
            Some(ashpd::Error::Response(ResponseError::Cancelled))
        )
    })
}

async fn try_portal_handshake(
    proxy: &Screencast,
    restore_token: Option<&str>,
    cursor_mode: CursorMode,
) -> Result<(Session<Screencast>, u32, OwnedFd, Option<String>)> {
    let session = tokio::time::timeout(
        PORTAL_RPC_TIMEOUT,
        proxy.create_session(Default::default()),
    )
    .await
    .context("timed out creating Screencast portal session")?
    .context("failed to create Screencast portal session")?;

    let select_res = tokio::time::timeout(
        PORTAL_RPC_TIMEOUT,
        proxy.select_sources(
            &session,
            SelectSourcesOptions::default()
                .set_sources(SourceType::MONITOR)
                .set_cursor_mode(cursor_mode)
                .set_multiple(false)
                .set_persist_mode(PersistMode::ExplicitlyRevoked)
                .set_restore_token(restore_token),
        ),
    )
    .await;

    match select_res {
        Ok(Ok(_)) => {}
        Ok(Err(err)) => {
            close_portal_session(&session).await;
            return Err(err).context("Screencast select_sources failed");
        }
        Err(_) => {
            close_portal_session(&session).await;
            bail!("timed out during Screencast select_sources");
        }
    }

    let start_req = match tokio::time::timeout(
        PORTAL_START_TIMEOUT,
        proxy.start(&session, None, Default::default()),
    )
    .await
    {
        Ok(Ok(req)) => req,
        Ok(Err(err)) => {
            close_portal_session(&session).await;
            return Err(err).context("Screencast start request failed");
        }
        Err(_) => {
            close_portal_session(&session).await;
            bail!("timed out waiting for Screencast portal dialog");
        }
    };

    let response = match start_req.response() {
        Ok(resp) => resp,
        Err(err) => {
            close_portal_session(&session).await;
            return Err(err).context("Screencast start response failed");
        }
    };

    let node_id = match response.streams().first() {
        Some(stream) => stream.pipe_wire_node_id(),
        None => {
            close_portal_session(&session).await;
            bail!("Screencast portal returned no PipeWire streams");
        }
    };

    let new_token = response.restore_token().map(str::to_string);

    let fd = match tokio::time::timeout(
        PORTAL_RPC_TIMEOUT,
        proxy.open_pipe_wire_remote(&session, OpenPipeWireRemoteOptions::default()),
    )
    .await
    {
        Ok(Ok(fd)) => fd,
        Ok(Err(err)) => {
            close_portal_session(&session).await;
            return Err(err).context("failed to open PipeWire remote fd");
        }
        Err(_) => {
            close_portal_session(&session).await;
            bail!("timed out opening PipeWire remote fd");
        }
    };

    Ok((session, node_id, fd, new_token))
}

fn extract_pipewire_cursor_pos(buffer: &pw::buffer::Buffer) -> Option<(i32, i32)> {
    let cursor = buffer.find_meta::<pw::spa::buffer::meta::MetaCursor>()?;
    if cursor.is_valid() {
        let pos = cursor.position();
        Some((pos.x, pos.y))
    } else {
        None
    }
}

#[allow(clippy::too_many_arguments)]
fn run_pipewire_loop(
    fd: OwnedFd,
    node_id: u32,
    capture_interval: std::time::Duration,
    running: Arc<AtomicBool>,
    using_metadata_cursor: bool,
    cursor_sink: Option<watch::Sender<Option<GlobalCursorSample>>>,
    frame_tx: std_mpsc::SyncSender<RawFrame>,
    quit_rx: pw::channel::Receiver<()>,
    event_tx: mpsc::Sender<ScreenEvent>,
    ready_tx: Rc<RefCell<Option<oneshot::Sender<Result<()>>>>>,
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
        "gehihi-screen-capture",
        properties! {
            *pw::keys::MEDIA_TYPE => "Video",
            *pw::keys::MEDIA_CATEGORY => "Capture",
            *pw::keys::MEDIA_ROLE => "Screen",
        },
    )
    .context("failed to create PipeWire stream")?;

    struct StreamUserData {
        video_format: Option<StreamVideoFormat>,
        last_capture: Option<Instant>,
        last_cursor: Option<(i32, i32)>,
        last_cursor_emit: Option<Instant>,
        last_cursor_sample: Option<GlobalCursorSample>,
        logged_cursor_meta_status: bool,
    }

    let user_data = StreamUserData {
        video_format: None,
        last_capture: None,
        last_cursor: None,
        last_cursor_emit: None,
        last_cursor_sample: None,
        logged_cursor_meta_status: false,
    };

    let state_mainloop_weak = mainloop.downgrade();
    let state_running = Arc::clone(&running);
    let state_event_tx = event_tx;
    let state_ready_tx = Rc::clone(&ready_tx);
    let param_ready_tx = Rc::clone(&ready_tx);

    let _listener = stream
        .add_local_listener_with_user_data(user_data)
        .state_changed(move |_stream, _user_data, old, new| match new {
            pw::stream::StreamState::Streaming => {
                if let Some(tx) = state_ready_tx.borrow_mut().take() {
                    let _ = tx.send(Ok(()));
                }
            }
            pw::stream::StreamState::Error(msg) => {
                if let Some(tx) = state_ready_tx.borrow_mut().take() {
                    let _ = tx.send(Err(anyhow!("PipeWire stream error: {msg}")));
                    state_running.store(false, Ordering::Release);
                    if let Some(ml) = state_mainloop_weak.upgrade() {
                        ml.quit();
                    }
                } else if state_running.load(Ordering::Acquire) {
                    tracing::warn!(error = %msg, "PipeWire stream error");
                    let formatted =
                        format_screen_error_vietnamese(&format!("PipeWire stream error: {msg}"));
                    let _ = state_event_tx.try_send(ScreenEvent::Error(formatted));
                    let _ = state_event_tx.try_send(ScreenEvent::StateChanged { active: false });
                    state_running.store(false, Ordering::Release);
                    if let Some(ml) = state_mainloop_weak.upgrade() {
                        ml.quit();
                    }
                }
            }
            pw::stream::StreamState::Unconnected => {
                if let Some(tx) = state_ready_tx.borrow_mut().take() {
                    let _ = tx.send(Err(anyhow!(
                        "PipeWire stream disconnected before becoming ready"
                    )));
                    state_running.store(false, Ordering::Release);
                    if let Some(ml) = state_mainloop_weak.upgrade() {
                        ml.quit();
                    }
                } else if matches!(
                    old,
                    pw::stream::StreamState::Streaming | pw::stream::StreamState::Paused
                ) && state_running.load(Ordering::Acquire)
                {
                    tracing::info!("PipeWire screencast stream stopped externally");
                    let _ = state_event_tx.try_send(ScreenEvent::StateChanged { active: false });
                    state_running.store(false, Ordering::Release);
                    if let Some(ml) = state_mainloop_weak.upgrade() {
                        ml.quit();
                    }
                }
            }
            _ => {}
        })
        .param_changed(move |stream, user_data, id, param| {
            let Some(param) = param else {
                return;
            };
            if id != pw::spa::param::ParamType::Format.as_raw() {
                return;
            }
            let Some(fmt) = parse_raw_video_format(param) else {
                return;
            };

            user_data.video_format = Some(fmt);
            if let Some(tx) = param_ready_tx.borrow_mut().take() {
                let _ = tx.send(Ok(()));
            }

            let mut buffers_buf = Vec::new();
            let buffers_pod = match build_buffers_param_pod(&mut buffers_buf) {
                Ok(pod) => Some(pod),
                Err(err) => {
                    tracing::warn!(
                        error = %err,
                        "Failed to build PipeWire SPA_PARAM_Buffers pod"
                    );
                    None
                }
            };

            let mut meta_buf = Vec::new();
            let meta_pod = if using_metadata_cursor {
                match build_cursor_meta_pod(&mut meta_buf) {
                    Ok(pod) => Some(pod),
                    Err(err) => {
                        tracing::warn!(
                            error = %err,
                            "Failed to build PipeWire SPA_META_Cursor pod; continuing without cursor metadata"
                        );
                        None
                    }
                }
            } else {
                None
            };

            match (buffers_pod, meta_pod) {
                (Some(buffers_pod), Some(meta_pod)) => {
                    match stream.update_params(&mut [buffers_pod, meta_pod]) {
                        Ok(()) => {
                            tracing::info!(
                                "Negotiated PipeWire SPA_PARAM_Buffers and SPA_PARAM_Meta (SPA_META_Cursor)"
                            );
                        }
                        Err(err) => {
                            tracing::warn!(
                                error = %err,
                                "Failed to negotiate PipeWire SPA_PARAM_Buffers/SPA_META_Cursor via update_params"
                            );
                        }
                    }
                }
                (Some(buffers_pod), None) => match stream.update_params(&mut [buffers_pod]) {
                    Ok(()) => {
                        tracing::debug!("Negotiated PipeWire SPA_PARAM_Buffers");
                    }
                    Err(err) => {
                        tracing::warn!(
                            error = %err,
                            "Failed to negotiate PipeWire SPA_PARAM_Buffers via update_params"
                        );
                    }
                },
                (None, Some(meta_pod)) => match stream.update_params(&mut [meta_pod]) {
                    Ok(()) => {
                        tracing::info!("Negotiated PipeWire SPA_PARAM_Meta (SPA_META_Cursor)");
                    }
                    Err(err) => {
                        tracing::warn!(
                            error = %err,
                            "Failed to negotiate PipeWire SPA_META_Cursor via update_params; continuing without cursor metadata"
                        );
                    }
                },
                (None, None) => {}
            }
        })
        .process(move |stream, user_data| {
            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };

            if !running.load(Ordering::Acquire) {
                return;
            }

            let Some(fmt) = user_data.video_format else {
                return;
            };

            let now = Instant::now();

            if using_metadata_cursor && !user_data.logged_cursor_meta_status {
                match buffer.find_meta::<pw::spa::buffer::meta::MetaCursor>() {
                    None => {
                        tracing::info!(
                            width = fmt.width,
                            height = fmt.height,
                            "PipeWire buffer has no SPA_META_Cursor metadata"
                        );
                    }
                    Some(cursor) if !cursor.is_valid() => {
                        tracing::info!(
                            width = fmt.width,
                            height = fmt.height,
                            "PipeWire buffer has invalid SPA_META_Cursor metadata"
                        );
                    }
                    Some(cursor) => {
                        let pos = cursor.position();
                        tracing::info!(
                            cx = pos.x,
                            cy = pos.y,
                            width = fmt.width,
                            height = fmt.height,
                            "PipeWire buffer has valid SPA_META_Cursor metadata"
                        );
                    }
                }
                user_data.logged_cursor_meta_status = true;
            }

            if using_metadata_cursor
                && let Some(ref sink) = cursor_sink
                && let Some((cx, cy)) = extract_pipewire_cursor_pos(&buffer)
            {
                if user_data.last_cursor.is_none() {
                    tracing::info!(cx, cy, "Received first PipeWire MetaCursor position");
                }
                user_data.last_cursor = Some((cx, cy));
                let sample = GlobalCursorSample {
                    x: cx as f32,
                    y: cy as f32,
                    screen_width: fmt.width as f32,
                    screen_height: fmt.height as f32,
                    coord_space: CursorCoordinateSpace::Physical,
                    window_rect: None,
                };
                let emit_due = user_data
                    .last_cursor_emit
                    .is_none_or(|prev| now.saturating_duration_since(prev) >= Duration::from_millis(33));
                if emit_due && cursor_sample_changed(user_data.last_cursor_sample, sample) {
                    user_data.last_cursor_emit = Some(now);
                    user_data.last_cursor_sample = Some(sample);
                    sink.send_replace(Some(sample));
                }
            }

            let due = match user_data.last_capture {
                None => true,
                Some(prev) => now.saturating_duration_since(prev) >= capture_interval,
            };
            if !due {
                return;
            }

            let Some(mut frame) = extract_raw_frame(&mut buffer, fmt) else {
                return;
            };

            if using_metadata_cursor && let Some((cx, cy)) = user_data.last_cursor {
                draw_cursor_marker(&mut frame, cx, cy);
            }

            match frame_tx.try_send(frame) {
                Ok(()) => {
                    user_data.last_capture = Some(now);
                }
                Err(TrySendError::Full(_)) => {
                    // Encoder is still busy; drop this frame rather than stalling PipeWire.
                }
                Err(TrySendError::Disconnected(_)) => {}
            }
        })
        .register()
        .context("failed to register PipeWire stream listener")?;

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
        .context("failed to connect PipeWire stream")?;

    mainloop.run();

    Ok(())
}

fn cursor_meta_size(width: usize, height: usize) -> i32 {
    let total = std::mem::size_of::<pw::spa::sys::spa_meta_cursor>()
        .saturating_add(std::mem::size_of::<pw::spa::sys::spa_meta_bitmap>())
        .saturating_add(width.saturating_mul(height).saturating_mul(4));
    i32::try_from(total).unwrap_or(i32::MAX)
}

fn build_cursor_meta_pod(buf: &mut Vec<u8>) -> Result<&Pod> {
    let min = i32::try_from(std::mem::size_of::<pw::spa::sys::spa_meta_cursor>())
        .context("spa_meta_cursor size exceeds i32")?;
    let default = cursor_meta_size(64, 64);
    let max = cursor_meta_size(384, 384);
    let obj = pw::spa::pod::Object {
        type_: pw::spa::utils::SpaTypes::ObjectParamMeta.as_raw(),
        id: pw::spa::param::ParamType::Meta.as_raw(),
        properties: vec![
            pw::spa::pod::Property::new(
                pw::spa::sys::SPA_PARAM_META_type,
                pw::spa::pod::Value::Id(pw::spa::utils::Id(pw::spa::sys::SPA_META_Cursor)),
            ),
            pw::spa::pod::Property::new(
                pw::spa::sys::SPA_PARAM_META_size,
                pw::spa::pod::Value::Choice(pw::spa::pod::ChoiceValue::Int(
                    pw::spa::utils::Choice(
                        pw::spa::utils::ChoiceFlags::empty(),
                        pw::spa::utils::ChoiceEnum::Range { default, min, max },
                    ),
                )),
            ),
        ],
    };

    let cursor = std::io::Cursor::new(buf);
    let (cursor, _) = PodSerializer::serialize(cursor, &pw::spa::pod::Value::Object(obj))
        .map_err(|err| anyhow!("failed to serialize PipeWire Meta pod: {err:?}"))?;
    let bytes = cursor.into_inner();
    Pod::from_bytes(bytes).context("serialized PipeWire Meta pod is invalid")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn wait_for_cancel_handles_pre_cancelled_triggered_and_none() {
        let (_tx_true, rx_true) = watch::channel(true);
        let mut opt_true = Some(rx_true);
        tokio::time::timeout(Duration::from_millis(50), wait_for_cancel(&mut opt_true))
            .await
            .expect("pre-cancelled watch should resolve immediately");

        let (tx_false, rx_false) = watch::channel(false);
        let mut opt_false = Some(rx_false);
        let pending =
            tokio::time::timeout(Duration::from_millis(20), wait_for_cancel(&mut opt_false)).await;
        assert!(pending.is_err(), "false watch should remain pending");

        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(10)).await;
            let _ = tx_false.send(true);
        });
        tokio::time::timeout(Duration::from_millis(200), wait_for_cancel(&mut opt_false))
            .await
            .expect("watch switched to true should resolve promptly");

        let mut opt_none: Option<watch::Receiver<bool>> = None;
        let none_res =
            tokio::time::timeout(Duration::from_millis(20), wait_for_cancel(&mut opt_none)).await;
        assert!(none_res.is_err(), "None cancel_rx should stay pending");
    }

    #[tokio::test]
    async fn wait_for_cancel_stays_pending_when_sender_dropped_false() {
        let (tx, rx) = watch::channel(false);
        drop(tx);
        let mut opt = Some(rx);
        let res = tokio::time::timeout(Duration::from_millis(20), wait_for_cancel(&mut opt)).await;
        assert!(
            res.is_err(),
            "dropping watch::Sender with false must not trigger cancellation"
        );
    }

    #[test]
    fn start_with_pre_cancelled_watch_returns_err_immediately() {
        let (_tx, rx) = watch::channel(true);
        let (event_tx, mut event_rx) = mpsc::channel(4);
        let running = Arc::new(AtomicBool::new(true));

        let started = Instant::now();
        let res = WaylandCaptureHandle::start(
            ScreenCaptureConfig::default(),
            event_tx,
            running,
            Some(rx),
        );
        let elapsed = started.elapsed();

        assert!(res.is_err(), "pre-cancelled start must return Err");
        assert!(
            elapsed < Duration::from_millis(500),
            "pre-cancelled start took too long: {elapsed:?}"
        );
        assert!(
            event_rx.try_recv().is_err(),
            "pre-cancelled start must not emit spurious ScreenEvent"
        );
    }

    #[test]
    fn build_cursor_meta_pod_serializes_valid_pod() {
        assert!(
            cursor_meta_size(64, 64) > std::mem::size_of::<pw::spa::sys::spa_meta_cursor>() as i32
        );
        assert!(cursor_meta_size(384, 384) > cursor_meta_size(64, 64));

        let mut buf = Vec::new();
        let pod = build_cursor_meta_pod(&mut buf).expect("cursor meta pod should serialize");
        assert!(!pod.as_bytes().is_empty());
    }
}
