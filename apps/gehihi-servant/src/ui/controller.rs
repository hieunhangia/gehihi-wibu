use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;
use bytes::Bytes;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::config::AppConfig;
use crate::platform::{
    ScreenCaptureConfig, ScreenCaptureEngine, ScreenEvent, create_screen_off_sentinel_jpeg,
};
use live_session::ToolRegistry;
use live_session::runner::{SessionEvent, SessionHandle, StartSessionOptions, spawn_session};
use live_session::state::{ServerActivity, ServerActivityState};
use voice_audio::engine::{AudioEngineConfig, AudioEvent, CaptureEvent, VoiceAudioEngine};
use voice_audio::voice_fx::VoiceFxConfig;

const _: () = assert!(
    crate::platform::MAX_VIDEO_FRAME_BYTES == live_session::runner::MAX_VIDEO_FRAME_BYTES
);
const MEDIA_CHANNEL_CAPACITY: usize = 64;
const SESSION_JOIN_TIMEOUT: Duration = Duration::from_secs(3);
const MEDIA_STOP_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeKind {
    Info,
    Warning,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoticeBanner {
    pub kind: NoticeKind,
    pub message: String,
}

#[derive(Debug, Clone)]
pub enum ControllerCommand {
    Start { run_id: u64, mic_muted: bool },
    Stop { run_id: u64 },
    SetMicMuted(bool),
    SendText { run_id: u64, text: String },
    CancelActiveTools { run_id: u64 },
}

#[derive(Debug, Clone)]
pub enum UiRuntimeEvent {
    SessionReady {
        run_id: u64,
    },
    Activity {
        run_id: u64,
        activity: ServerActivity,
    },
    Interrupted {
        run_id: u64,
    },
    TurnComplete {
        run_id: u64,
    },
    PlaybackChanged {
        run_id: u64,
        playing: bool,
    },
    BargeInChanged {
        run_id: u64,
        active: bool,
    },
    ScreenStateChanged {
        run_id: u64,
        active: bool,
    },
    Notice {
        run_id: Option<u64>,
        notice: NoticeBanner,
    },
    Stopped {
        run_id: u64,
    },
}

#[derive(Clone)]
pub struct RuntimeConfig {
    pub app_config: Option<AppConfig>,
    pub voice_fx_config: VoiceFxConfig,
    pub startup_error: Option<String>,
    pub tools: Arc<ToolRegistry>,
}

/// Format a concise Vietnamese notice when Gemini sends a `GoAway` pre-refresh warning.
pub fn format_go_away_notice(time_left: Option<&str>) -> String {
    match time_left.map(str::trim).filter(|t| !t.is_empty()) {
        Some(t) => format!("Phiên kết nối sắp tự làm mới... (còn {t})"),
        None => "Phiên kết nối sắp tự làm mới...".to_string(),
    }
}

pub type WakeCallback = Arc<dyn Fn() + Send + Sync>;

/// Framework-agnostic handle owning the background Tokio runtime and controller loop.
pub struct RuntimeBridge {
    runtime: Option<tokio::runtime::Runtime>,
    cmd_tx: Option<mpsc::UnboundedSender<ControllerCommand>>,
    event_rx: mpsc::UnboundedReceiver<UiRuntimeEvent>,
    join: Option<JoinHandle<()>>,
}

impl RuntimeBridge {
    /// Starts the background Tokio runtime and spawns `run_controller_loop`.
    pub fn start(runtime_cfg: RuntimeConfig, wake: Option<WakeCallback>) -> anyhow::Result<Self> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_name("gehihi-runtime")
            .build()
            .context("failed to start background Tokio runtime")?;
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel::<ControllerCommand>();
        let (event_tx, event_rx) = mpsc::unbounded_channel::<UiRuntimeEvent>();
        let join = runtime.spawn(run_controller_loop(runtime_cfg, cmd_rx, event_tx, wake));
        Ok(Self {
            runtime: Some(runtime),
            cmd_tx: Some(cmd_tx),
            event_rx,
            join: Some(join),
        })
    }

    pub fn command_sender(&self) -> Option<mpsc::UnboundedSender<ControllerCommand>> {
        self.cmd_tx.clone()
    }

    pub fn drain_events(&mut self) -> Vec<UiRuntimeEvent> {
        let mut events = Vec::new();
        while let Ok(ev) = self.event_rx.try_recv() {
            events.push(ev);
        }
        events
    }

    pub fn shutdown(&mut self) {
        drop(self.cmd_tx.take());
        if let (Some(rt), Some(join)) = (self.runtime.take(), self.join.take()) {
            let _ = rt.block_on(async { tokio::time::timeout(Duration::from_secs(6), join).await });
            rt.shutdown_timeout(Duration::from_secs(2));
        } else if let Some(rt) = self.runtime.take() {
            rt.shutdown_timeout(Duration::from_secs(2));
        }
    }
}

impl Drop for RuntimeBridge {
    fn drop(&mut self) {
        self.shutdown();
    }
}

pub async fn run_controller_loop(
    runtime_cfg: RuntimeConfig,
    mut cmd_rx: mpsc::UnboundedReceiver<ControllerCommand>,
    event_tx: mpsc::UnboundedSender<UiRuntimeEvent>,
    wake: Option<WakeCallback>,
) {
    let mut active: Option<ActiveRuntime> = None;
    let mut pending_start: Option<(u64, bool)> = None;

    loop {
        if let Some((run_id, mic_muted)) = pending_start.take() {
            if let Some(prev) = active.take() {
                teardown_active(prev).await;
            }
            match start_runtime(
                &runtime_cfg,
                &mut cmd_rx,
                &event_tx,
                wake.as_ref(),
                run_id,
                mic_muted,
            )
            .await
            {
                StartOutcome::Started(rt) => active = Some(*rt),
                StartOutcome::Restart(next_id, next_muted) => {
                    pending_start = Some((next_id, next_muted));
                }
                StartOutcome::Done => {}
                StartOutcome::ChannelClosed => break,
            }
            continue;
        }

        let Some(rt) = active.as_mut() else {
            match cmd_rx.recv().await {
                None => break,
                Some(ControllerCommand::Start { run_id, mic_muted }) => {
                    pending_start = Some((run_id, mic_muted));
                }
                Some(ControllerCommand::Stop { run_id }) => {
                    if matches!(
                        emit_ui_event(&event_tx, wake.as_ref(), UiRuntimeEvent::Stopped { run_id }),
                        RuntimeStep::Exit
                    ) {
                        break;
                    }
                }
                Some(ControllerCommand::SetMicMuted(_))
                | Some(ControllerCommand::SendText { .. })
                | Some(ControllerCommand::CancelActiveTools { .. }) => {}
            }
            continue;
        };

        let step = tokio::select! {
            cmd = cmd_rx.recv() => match cmd {
                None => RuntimeStep::Exit,
                Some(ControllerCommand::Stop { run_id: stop_id }) => {
                    if stop_id == rt.run_id {
                        RuntimeStep::StopCurrent
                    } else {
                        RuntimeStep::Continue
                    }
                }
                Some(ControllerCommand::SetMicMuted(muted)) => {
                    rt.audio.set_mic_muted(muted);
                    RuntimeStep::Continue
                }
                Some(ControllerCommand::SendText { run_id, text }) => {
                    if run_id != rt.run_id {
                        RuntimeStep::Continue
                    } else {
                        let trimmed = text.trim();
                        if trimmed.is_empty() {
                            RuntimeStep::Continue
                        } else if rt.ready && !rt.is_reconnecting {
                            if let Err(err) = rt.session.send_text(trimmed.to_string()).await {
                                tracing::warn!(
                                    error = %err,
                                    run_id,
                                    "Failed to send text command to Gemini session"
                                );
                                emit_ui_event(
                                    &event_tx,
                                    wake.as_ref(),
                                    UiRuntimeEvent::Notice {
                                        run_id: Some(rt.run_id),
                                        notice: NoticeBanner {
                                            kind: NoticeKind::Error,
                                            message: "Không thể gửi tin nhắn tới trợ lý. Vui lòng thử lại.".to_string(),
                                        },
                                    },
                                )
                            } else {
                                RuntimeStep::Continue
                            }
                        } else {
                            emit_ui_event(
                                &event_tx,
                                wake.as_ref(),
                                UiRuntimeEvent::Notice {
                                    run_id: Some(rt.run_id),
                                    notice: NoticeBanner {
                                        kind: NoticeKind::Info,
                                        message: "Đang kết nối tới trợ lý, vui lòng chờ giây lát rồi gửi lại.".to_string(),
                                    },
                                },
                            )
                        }
                    }
                }
                Some(ControllerCommand::Start { run_id, mic_muted }) => {
                    RuntimeStep::Restart(run_id, mic_muted)
                }
                Some(ControllerCommand::CancelActiveTools { run_id }) => {
                    if run_id == rt.run_id {
                        let _ = rt.session.cancel_active_tools().await;
                    }
                    RuntimeStep::Continue
                }
            },
            capture_ev = recv_opt(&mut rt.capture_rx) => match capture_ev {
                Some(CaptureEvent::Chunk(pcm)) => {
                    if rt.ready && !rt.is_reconnecting {
                        rt.session.try_send_audio_pcm(pcm);
                    }
                    RuntimeStep::Continue
                }
                Some(CaptureEvent::StreamEnded) => {
                    if rt.ready && !rt.is_reconnecting {
                        let _ = rt.session.send_audio_stream_end().await;
                    }
                    RuntimeStep::Continue
                }
                None => {
                    rt.capture_rx = None;
                    RuntimeStep::Continue
                }
            },
            audio_ev = recv_opt(&mut rt.audio_rx) => match audio_ev {
                Some(AudioEvent::PlaybackReferenceChunk { .. }) => RuntimeStep::Continue,
                Some(AudioEvent::PlaybackStateChanged(playing)) => {
                    emit_ui_event(
                        &event_tx,
                        wake.as_ref(),
                        UiRuntimeEvent::PlaybackChanged {
                            run_id: rt.run_id,
                            playing,
                        },
                    )
                }
                Some(AudioEvent::BargeInStateChanged(active_barge)) => {
                    emit_ui_event(
                        &event_tx,
                        wake.as_ref(),
                        UiRuntimeEvent::BargeInChanged {
                            run_id: rt.run_id,
                            active: active_barge,
                        },
                    )
                }
                Some(AudioEvent::Error(msg)) => {
                    emit_ui_event(
                        &event_tx,
                        wake.as_ref(),
                        UiRuntimeEvent::Notice {
                            run_id: Some(rt.run_id),
                            notice: NoticeBanner {
                                kind: NoticeKind::Error,
                                message: msg,
                            },
                        },
                    )
                }
                None => {
                    rt.audio_rx = None;
                    RuntimeStep::Continue
                }
            },
            screen_ev = recv_opt(&mut rt.screen_rx) => match screen_ev {
                Some(ScreenEvent::Frame(frame)) => {
                    if rt.ready && !rt.is_reconnecting {
                        rt.session.try_send_video_frame(frame.mime_type, frame.data);
                    }
                    RuntimeStep::Continue
                }
                Some(ScreenEvent::StateChanged { active: screen_active }) => {
                    let step = emit_ui_event(
                        &event_tx,
                        wake.as_ref(),
                        UiRuntimeEvent::ScreenStateChanged {
                            run_id: rt.run_id,
                            active: screen_active,
                        },
                    );
                    if matches!(step, RuntimeStep::Exit) {
                        step
                    } else {
                        if rt.ready {
                            let _ = rt.session.send_screen_state(screen_active).await;
                        }
                        if !screen_active && rt.ready && !rt.is_reconnecting {
                            if rt.screen_off_sentinel.is_none()
                                && let Ok(sentinel) = create_screen_off_sentinel_jpeg()
                            {
                                rt.screen_off_sentinel = Some(sentinel);
                            }
                            if let Some(sentinel) = rt.screen_off_sentinel.clone() {
                                rt.session.try_send_video_frame("image/jpeg", sentinel);
                            }
                        }
                        RuntimeStep::Continue
                    }
                }
                Some(ScreenEvent::Error(msg)) => {
                    emit_ui_event(
                        &event_tx,
                        wake.as_ref(),
                        UiRuntimeEvent::Notice {
                            run_id: Some(rt.run_id),
                            notice: NoticeBanner {
                                kind: NoticeKind::Warning,
                                message: msg,
                            },
                        },
                    )
                }
                None => {
                    rt.screen_rx = None;
                    RuntimeStep::Continue
                }
            },
            session_ev = rt.session_rx.recv() => match session_ev {
                Some(SessionEvent::Ready { .. }) => {
                    rt.ready = true;
                    emit_ui_event(
                        &event_tx,
                        wake.as_ref(),
                        UiRuntimeEvent::SessionReady { run_id: rt.run_id },
                    )
                }
                Some(SessionEvent::AudioOutput { pcm_data, .. }) => {
                    rt.audio.enqueue_pcm24k(&pcm_data);
                    RuntimeStep::Continue
                }
                Some(SessionEvent::Activity(activity)) => {
                    rt.is_reconnecting = activity.state == ServerActivityState::Reconnecting;
                    emit_ui_event(
                        &event_tx,
                        wake.as_ref(),
                        UiRuntimeEvent::Activity {
                            run_id: rt.run_id,
                            activity,
                        },
                    )
                }
                Some(SessionEvent::ToolError { message, .. }) => {
                    emit_ui_event(
                        &event_tx,
                        wake.as_ref(),
                        UiRuntimeEvent::Notice {
                            run_id: Some(rt.run_id),
                            notice: NoticeBanner {
                                kind: NoticeKind::Warning,
                                message,
                            },
                        },
                    )
                }
                Some(SessionEvent::Interrupted) => {
                    rt.audio.interrupt_playback();
                    emit_ui_event(
                        &event_tx,
                        wake.as_ref(),
                        UiRuntimeEvent::Interrupted { run_id: rt.run_id },
                    )
                }
                Some(SessionEvent::TurnComplete) => {
                    rt.audio.flush_playback_fx();
                    emit_ui_event(
                        &event_tx,
                        wake.as_ref(),
                        UiRuntimeEvent::TurnComplete { run_id: rt.run_id },
                    )
                }
                Some(SessionEvent::GoAway { time_left }) => {
                    emit_ui_event(
                        &event_tx,
                        wake.as_ref(),
                        UiRuntimeEvent::Notice {
                            run_id: Some(rt.run_id),
                            notice: NoticeBanner {
                                kind: NoticeKind::Warning,
                                message: format_go_away_notice(time_left.as_deref()),
                            },
                        },
                    )
                }
                Some(SessionEvent::Error { message }) => {
                    emit_ui_event(
                        &event_tx,
                        wake.as_ref(),
                        UiRuntimeEvent::Notice {
                            run_id: Some(rt.run_id),
                            notice: NoticeBanner {
                                kind: NoticeKind::Error,
                                message,
                            },
                        },
                    )
                }
                Some(SessionEvent::Stopped) | None => RuntimeStep::StopCurrent,
            },
        };

        match step {
            RuntimeStep::Continue => {}
            RuntimeStep::StopCurrent => {
                if let Some(prev) = active.take() {
                    let stopped_id = prev.run_id;
                    teardown_active(prev).await;
                    if matches!(
                        emit_ui_event(
                            &event_tx,
                            wake.as_ref(),
                            UiRuntimeEvent::Stopped { run_id: stopped_id },
                        ),
                        RuntimeStep::Exit
                    ) {
                        break;
                    }
                }
            }
            RuntimeStep::Restart(next_id, next_muted) => {
                pending_start = Some((next_id, next_muted));
            }
            RuntimeStep::Exit => {
                if let Some(prev) = active.take() {
                    teardown_active(prev).await;
                }
                break;
            }
        }
    }
}

async fn recv_opt<T>(rx: &mut Option<mpsc::Receiver<T>>) -> Option<T> {
    match rx {
        Some(receiver) => receiver.recv().await,
        None => std::future::pending().await,
    }
}

fn emit_ui_event(
    event_tx: &mpsc::UnboundedSender<UiRuntimeEvent>,
    wake: Option<&WakeCallback>,
    ev: UiRuntimeEvent,
) -> RuntimeStep {
    if event_tx.send(ev).is_ok() {
        if let Some(cb) = wake {
            cb();
        }
        RuntimeStep::Continue
    } else {
        RuntimeStep::Exit
    }
}

enum RuntimeStep {
    Continue,
    StopCurrent,
    Restart(u64, bool),
    Exit,
}

enum StartOutcome {
    Started(Box<ActiveRuntime>),
    Restart(u64, bool),
    Done,
    ChannelClosed,
}

struct ActiveRuntime {
    run_id: u64,
    ready: bool,
    is_reconnecting: bool,
    session: SessionHandle,
    session_rx: mpsc::Receiver<SessionEvent>,
    session_join: JoinHandle<()>,
    audio: VoiceAudioEngine,
    capture_rx: Option<mpsc::Receiver<CaptureEvent>>,
    audio_rx: Option<mpsc::Receiver<AudioEvent>>,
    screen: Option<ScreenCaptureEngine>,
    screen_rx: Option<mpsc::Receiver<ScreenEvent>>,
    screen_off_sentinel: Option<Bytes>,
}

fn spawn_stop_pending_audio(audio_join: JoinHandle<anyhow::Result<VoiceAudioEngine>>) {
    tokio::spawn(async move {
        if let Ok(Ok(engine)) = audio_join.await {
            let _ = tokio::task::spawn_blocking(move || engine.stop()).await;
        }
    });
}

fn emit_startup_error_and_stopped(
    event_tx: &mpsc::UnboundedSender<UiRuntimeEvent>,
    wake: Option<&WakeCallback>,
    run_id: u64,
    message: String,
) -> StartOutcome {
    if matches!(
        emit_ui_event(
            event_tx,
            wake,
            UiRuntimeEvent::Notice {
                run_id: Some(run_id),
                notice: NoticeBanner {
                    kind: NoticeKind::Error,
                    message,
                },
            },
        ),
        RuntimeStep::Exit
    ) {
        return StartOutcome::ChannelClosed;
    }
    if matches!(
        emit_ui_event(event_tx, wake, UiRuntimeEvent::Stopped { run_id }),
        RuntimeStep::Exit
    ) {
        return StartOutcome::ChannelClosed;
    }
    StartOutcome::Done
}

async fn start_runtime(
    runtime_cfg: &RuntimeConfig,
    cmd_rx: &mut mpsc::UnboundedReceiver<ControllerCommand>,
    event_tx: &mpsc::UnboundedSender<UiRuntimeEvent>,
    wake: Option<&WakeCallback>,
    run_id: u64,
    mut mic_muted: bool,
) -> StartOutcome {
    tracing::debug!(run_id, "start_runtime: start");
    let Some(app_cfg) = runtime_cfg.app_config.as_ref() else {
        let message = runtime_cfg.startup_error.clone().unwrap_or_else(|| {
            "Chưa tìm thấy cấu hình kết nối. Vui lòng kiểm tra lại tệp .env trước khi bấm Bắt đầu."
                .to_string()
        });
        return emit_startup_error_and_stopped(event_tx, wake, run_id, message);
    };

    let (capture_tx, capture_rx) = mpsc::channel::<CaptureEvent>(MEDIA_CHANNEL_CAPACITY);
    let (audio_tx, audio_rx) = mpsc::channel::<AudioEvent>(MEDIA_CHANNEL_CAPACITY);
    let voice_fx = runtime_cfg.voice_fx_config.clone();
    let mut audio_join = tokio::task::spawn_blocking(move || {
        VoiceAudioEngine::start(
            AudioEngineConfig {
                voice_fx,
                ..Default::default()
            },
            capture_tx,
            audio_tx,
        )
    });

    let audio = loop {
        tokio::select! {
            res = &mut audio_join => {
                match res {
                    Ok(Ok(engine)) => break engine,
                    Ok(Err(err)) => {
                        return emit_startup_error_and_stopped(
                            event_tx,
                            wake,
                            run_id,
                            err.to_string(),
                        );
                    }
                    Err(join_err) => {
                        return emit_startup_error_and_stopped(
                            event_tx,
                            wake,
                            run_id,
                            format!("Không thể khởi tạo thiết bị âm thanh: {join_err}"),
                        );
                    }
                }
            }
            cmd = cmd_rx.recv() => match cmd {
                None => {
                    spawn_stop_pending_audio(audio_join);
                    return StartOutcome::ChannelClosed;
                }
                Some(ControllerCommand::SetMicMuted(m)) => {
                    mic_muted = m;
                }
                Some(ControllerCommand::Stop { run_id: stop_id }) if stop_id == run_id => {
                    spawn_stop_pending_audio(audio_join);
                    if matches!(
                        emit_ui_event(event_tx, wake, UiRuntimeEvent::Stopped { run_id }),
                        RuntimeStep::Exit
                    ) {
                        return StartOutcome::ChannelClosed;
                    }
                    return StartOutcome::Done;
                }
                Some(ControllerCommand::Start { run_id: new_id, mic_muted: new_muted }) => {
                    spawn_stop_pending_audio(audio_join);
                    if matches!(
                        emit_ui_event(event_tx, wake, UiRuntimeEvent::Stopped { run_id }),
                        RuntimeStep::Exit
                    ) {
                        return StartOutcome::ChannelClosed;
                    }
                    return StartOutcome::Restart(new_id, new_muted);
                }
                Some(_) => {}
            }
        }
    };

    audio.set_mic_muted(mic_muted);
    tracing::debug!(run_id, "start_runtime: audio ready");

    let (screen_cancel_tx, screen_cancel_rx) = tokio::sync::watch::channel(false);
    let (screen_tx, screen_rx) = mpsc::channel::<ScreenEvent>(MEDIA_CHANNEL_CAPACITY);
    let screen_cfg = ScreenCaptureConfig::default();
    let mut screen_join = tokio::task::spawn_blocking(move || {
        ScreenCaptureEngine::start_cancellable(screen_cfg, screen_tx, Some(screen_cancel_rx))
    });

    let screen_result = loop {
        tokio::select! {
            res = &mut screen_join => break res,
            cmd = cmd_rx.recv() => match cmd {
                None => {
                    stop_pending_screen_and_audio(audio, screen_cancel_tx, screen_join).await;
                    return StartOutcome::ChannelClosed;
                }
                Some(ControllerCommand::SetMicMuted(m)) => {
                    audio.set_mic_muted(m);
                }
                Some(ControllerCommand::Stop { run_id: stop_id }) if stop_id == run_id => {
                    stop_pending_screen_and_audio(audio, screen_cancel_tx, screen_join).await;
                    if matches!(
                        emit_ui_event(event_tx, wake, UiRuntimeEvent::Stopped { run_id }),
                        RuntimeStep::Exit
                    ) {
                        return StartOutcome::ChannelClosed;
                    }
                    return StartOutcome::Done;
                }
                Some(ControllerCommand::Start { run_id: new_id, mic_muted: new_muted }) => {
                    stop_pending_screen_and_audio(audio, screen_cancel_tx, screen_join).await;
                    if matches!(
                        emit_ui_event(event_tx, wake, UiRuntimeEvent::Stopped { run_id }),
                        RuntimeStep::Exit
                    ) {
                        return StartOutcome::ChannelClosed;
                    }
                    return StartOutcome::Restart(new_id, new_muted);
                }
                Some(_) => {}
            }
        }
    };

    let (screen, initial_screen_active) = match screen_result {
        Ok(Ok(engine)) => {
            if matches!(
                emit_ui_event(
                    event_tx,
                    wake,
                    UiRuntimeEvent::ScreenStateChanged {
                        run_id,
                        active: true,
                    },
                ),
                RuntimeStep::Exit
            ) {
                let _ = tokio::time::timeout(
                    MEDIA_STOP_TIMEOUT,
                    tokio::task::spawn_blocking(move || {
                        engine.stop();
                        audio.stop();
                    }),
                )
                .await;
                return StartOutcome::ChannelClosed;
            }
            (Some(engine), true)
        }
        err_res => {
            let message = match err_res {
                Ok(Err(err)) => err.to_string(),
                Err(join_err) => format!("Chưa bật được chia sẻ màn hình: {join_err}"),
                Ok(Ok(_)) => unreachable!(),
            };
            let notice_step = emit_ui_event(
                event_tx,
                wake,
                UiRuntimeEvent::Notice {
                    run_id: Some(run_id),
                    notice: NoticeBanner {
                        kind: NoticeKind::Warning,
                        message,
                    },
                },
            );
            let screen_step = if matches!(notice_step, RuntimeStep::Exit) {
                RuntimeStep::Exit
            } else {
                emit_ui_event(
                    event_tx,
                    wake,
                    UiRuntimeEvent::ScreenStateChanged {
                        run_id,
                        active: false,
                    },
                )
            };
            if matches!(screen_step, RuntimeStep::Exit) {
                let _ = tokio::time::timeout(
                    MEDIA_STOP_TIMEOUT,
                    tokio::task::spawn_blocking(move || {
                        audio.stop();
                    }),
                )
                .await;
                return StartOutcome::ChannelClosed;
            }
            (None, false)
        }
    };

    tracing::debug!(run_id, initial_screen_active, "start_runtime: screen ready");

    let tool_policy: Arc<dyn live_session::ToolPolicy> =
        Arc::new(crate::tools::policy::DesktopToolPolicy::new());
    let (session, session_rx, session_join) = spawn_session(
        gemini_live::client::GeminiSessionConfig::from(app_cfg),
        Arc::clone(&runtime_cfg.tools),
        StartSessionOptions {
            voice_override: None,
            initial_screen_active,
            greet_on_connect: true,
            guard_config: app_cfg.session_guard,
            tool_policy: Some(tool_policy),
            prompt_profile: None,
        },
    );
    tracing::debug!(run_id, "start_runtime: session spawned");

    let screen_rx_opt = if screen.is_some() {
        Some(screen_rx)
    } else {
        None
    };

    StartOutcome::Started(Box::new(ActiveRuntime {
        run_id,
        ready: false,
        is_reconnecting: false,
        session,
        session_rx,
        session_join,
        audio,
        capture_rx: Some(capture_rx),
        audio_rx: Some(audio_rx),
        screen,
        screen_rx: screen_rx_opt,
        screen_off_sentinel: None,
    }))
}

async fn stop_pending_screen_and_audio(
    audio: VoiceAudioEngine,
    screen_cancel_tx: tokio::sync::watch::Sender<bool>,
    screen_join: JoinHandle<anyhow::Result<ScreenCaptureEngine>>,
) {
    let _ = screen_cancel_tx.send(true);
    let cleanup = async move {
        let _ = tokio::task::spawn_blocking(move || {
            audio.stop();
        })
        .await;
        if let Ok(Ok(screen)) = screen_join.await {
            let _ = tokio::task::spawn_blocking(move || screen.stop()).await;
        }
    };
    if tokio::time::timeout(MEDIA_STOP_TIMEOUT, cleanup)
        .await
        .is_err()
    {
        tracing::warn!("timed out stopping pending screen/audio during startup abort");
    }
}

async fn teardown_active(rt: ActiveRuntime) {
    let run_id = rt.run_id;
    tracing::debug!(run_id, "teardown_active: start");
    rt.session.request_stop();

    let screen = rt.screen;
    let audio = rt.audio;
    let media_stop = tokio::task::spawn_blocking(move || {
        if let Some(screen) = screen {
            screen.stop();
        }
        audio.stop();
    });

    let _ = tokio::time::timeout(SESSION_JOIN_TIMEOUT, rt.session_join).await;
    if tokio::time::timeout(MEDIA_STOP_TIMEOUT, media_stop)
        .await
        .is_err()
    {
        tracing::warn!(run_id, "teardown_active: timed out waiting for media stop");
    }
    tracing::debug!(run_id, "teardown_active: done");
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    #[test]
    fn format_go_away_notice_handles_some_and_none() {
        assert_eq!(
            format_go_away_notice(Some("30s")),
            "Phiên kết nối sắp tự làm mới... (còn 30s)"
        );
        assert_eq!(
            format_go_away_notice(Some("  ")),
            "Phiên kết nối sắp tự làm mới..."
        );
        assert_eq!(
            format_go_away_notice(None),
            "Phiên kết nối sắp tự làm mới..."
        );
    }

    #[tokio::test]
    async fn recv_opt_stays_pending_when_none_and_receives_until_closed() {
        let mut none_rx: Option<mpsc::Receiver<u32>> = None;
        let timed = tokio::time::timeout(Duration::from_millis(20), recv_opt(&mut none_rx)).await;
        assert!(timed.is_err(), "recv_opt(&mut None) must stay pending");

        let (tx, rx) = mpsc::channel::<u32>(4);
        let mut some_rx = Some(rx);
        tx.send(42).await.unwrap();
        assert_eq!(recv_opt(&mut some_rx).await, Some(42));
        drop(tx);
        assert_eq!(recv_opt(&mut some_rx).await, None);
    }

    #[test]
    fn runtime_bridge_handles_missing_config_emits_notice_stopped_and_wakes() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let wake_count = Arc::new(AtomicUsize::new(0));
        let wake_clone = Arc::clone(&wake_count);
        let wake: WakeCallback = Arc::new(move || {
            wake_clone.fetch_add(1, Ordering::Relaxed);
        });

        let runtime_cfg = RuntimeConfig {
            app_config: None,
            voice_fx_config: VoiceFxConfig::default(),
            startup_error: Some("missing config".to_string()),
            tools: Arc::new(ToolRegistry::new()),
        };

        let mut bridge = RuntimeBridge::start(runtime_cfg, Some(wake)).expect("start bridge");
        let cmd_tx = bridge.command_sender().expect("command sender");
        cmd_tx
            .send(ControllerCommand::Start {
                run_id: 1,
                mic_muted: false,
            })
            .expect("send start");

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut saw_notice = false;
        let mut saw_stopped = false;
        while Instant::now() < deadline && !(saw_notice && saw_stopped) {
            for ev in bridge.drain_events() {
                match ev {
                    UiRuntimeEvent::Notice {
                        run_id: Some(1),
                        notice,
                    } if notice.kind == NoticeKind::Error => {
                        saw_notice = true;
                    }
                    UiRuntimeEvent::Stopped { run_id: 1 } => {
                        saw_stopped = true;
                    }
                    _ => {}
                }
            }
            if !(saw_notice && saw_stopped) {
                std::thread::sleep(Duration::from_millis(10));
            }
        }

        assert!(saw_notice, "expected error Notice event for run_id 1");
        assert!(saw_stopped, "expected Stopped event for run_id 1");
        assert!(
            wake_count.load(Ordering::Relaxed) >= 2,
            "expected at least 2 wakeups"
        );

        bridge.shutdown();
    }

    #[test]
    fn runtime_bridge_stop_while_idle_emits_stopped() {
        let runtime_cfg = RuntimeConfig {
            app_config: None,
            voice_fx_config: VoiceFxConfig::default(),
            startup_error: None,
            tools: Arc::new(ToolRegistry::new()),
        };

        let mut bridge = RuntimeBridge::start(runtime_cfg, None).expect("start bridge");
        let cmd_tx = bridge.command_sender().expect("command sender");
        cmd_tx
            .send(ControllerCommand::Stop { run_id: 7 })
            .expect("send stop");

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut saw_stopped = false;
        while Instant::now() < deadline && !saw_stopped {
            for ev in bridge.drain_events() {
                if matches!(ev, UiRuntimeEvent::Stopped { run_id: 7 }) {
                    saw_stopped = true;
                }
            }
            if !saw_stopped {
                std::thread::sleep(Duration::from_millis(10));
            }
        }

        assert!(saw_stopped, "expected Stopped event for idle run_id 7");
        bridge.shutdown();
    }
}
