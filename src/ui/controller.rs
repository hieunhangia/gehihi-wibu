use std::hash::{Hash, Hasher};
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use futures_util::{SinkExt, Stream};
use iced::futures::channel::mpsc as futures_mpsc;
use tokio::sync::{broadcast, mpsc, watch};
use tokio::task::JoinHandle;

use crate::audio::engine::{AudioEngineConfig, AudioEvent, VoiceAudioEngine};
use crate::audio::voice_fx::VoiceFxConfig;
use crate::avatar::{AvatarConfig, AvatarStateCommand, LipSyncSample};
use crate::config::AppConfig;
use crate::cursor::{GlobalCursorSample, GlobalCursorTracker};
use crate::screen::frame::create_screen_off_sentinel_jpeg;
use crate::screen::{ScreenCaptureConfig, ScreenCaptureEngine, ScreenEvent};
use crate::session::runner::{SessionEvent, SessionHandle, StartSessionOptions, spawn_session};
use crate::session::state::{ServerActivity, ServerActivityState};
use crate::tools::ToolRegistry;

const INPUT_LEVEL_THROTTLE: Duration = Duration::from_millis(50);
const INPUT_LEVEL_DELTA_THRESHOLD: f32 = 0.015;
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
}

#[derive(Debug, Clone)]
pub enum UiRuntimeEvent {
    ControllerReady(mpsc::UnboundedSender<ControllerCommand>),
    SessionReady {
        run_id: u64,
        model: String,
        voice: String,
        web_search_enabled: bool,
    },
    Activity {
        run_id: u64,
        activity: ServerActivity,
    },
    OutputTranscript {
        run_id: u64,
        text: String,
    },
    TextDelta {
        run_id: u64,
        text: String,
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
    InputLevel {
        run_id: u64,
        level: f32,
    },
    OutputLipSync {
        run_id: u64,
        sample: LipSyncSample,
    },
    AvatarCommand {
        run_id: u64,
        command: AvatarStateCommand,
    },
    CursorSample(GlobalCursorSample),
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

impl PartialEq for UiRuntimeEvent {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::ControllerReady(a), Self::ControllerReady(b)) => a.same_channel(b),
            (
                Self::SessionReady {
                    run_id: r1,
                    model: m1,
                    voice: v1,
                    web_search_enabled: w1,
                },
                Self::SessionReady {
                    run_id: r2,
                    model: m2,
                    voice: v2,
                    web_search_enabled: w2,
                },
            ) => r1 == r2 && m1 == m2 && v1 == v2 && w1 == w2,
            (
                Self::Activity {
                    run_id: r1,
                    activity: a1,
                },
                Self::Activity {
                    run_id: r2,
                    activity: a2,
                },
            ) => r1 == r2 && a1 == a2,
            (
                Self::OutputTranscript {
                    run_id: r1,
                    text: t1,
                },
                Self::OutputTranscript {
                    run_id: r2,
                    text: t2,
                },
            ) => r1 == r2 && t1 == t2,
            (
                Self::TextDelta {
                    run_id: r1,
                    text: t1,
                },
                Self::TextDelta {
                    run_id: r2,
                    text: t2,
                },
            ) => r1 == r2 && t1 == t2,
            (Self::Interrupted { run_id: r1 }, Self::Interrupted { run_id: r2 }) => r1 == r2,
            (Self::TurnComplete { run_id: r1 }, Self::TurnComplete { run_id: r2 }) => r1 == r2,
            (
                Self::PlaybackChanged {
                    run_id: r1,
                    playing: p1,
                },
                Self::PlaybackChanged {
                    run_id: r2,
                    playing: p2,
                },
            ) => r1 == r2 && p1 == p2,
            (
                Self::BargeInChanged {
                    run_id: r1,
                    active: a1,
                },
                Self::BargeInChanged {
                    run_id: r2,
                    active: a2,
                },
            ) => r1 == r2 && a1 == a2,
            (
                Self::InputLevel {
                    run_id: r1,
                    level: l1,
                },
                Self::InputLevel {
                    run_id: r2,
                    level: l2,
                },
            ) => r1 == r2 && l1 == l2,
            (
                Self::OutputLipSync {
                    run_id: r1,
                    sample: s1,
                },
                Self::OutputLipSync {
                    run_id: r2,
                    sample: s2,
                },
            ) => r1 == r2 && s1 == s2,
            (
                Self::AvatarCommand {
                    run_id: r1,
                    command: c1,
                },
                Self::AvatarCommand {
                    run_id: r2,
                    command: c2,
                },
            ) => r1 == r2 && c1 == c2,
            (Self::CursorSample(a), Self::CursorSample(b)) => a == b,
            (
                Self::ScreenStateChanged {
                    run_id: r1,
                    active: a1,
                },
                Self::ScreenStateChanged {
                    run_id: r2,
                    active: a2,
                },
            ) => r1 == r2 && a1 == a2,
            (
                Self::Notice {
                    run_id: r1,
                    notice: n1,
                },
                Self::Notice {
                    run_id: r2,
                    notice: n2,
                },
            ) => r1 == r2 && n1 == n2,
            (Self::Stopped { run_id: r1 }, Self::Stopped { run_id: r2 }) => r1 == r2,
            _ => false,
        }
    }
}

#[derive(Clone)]
pub struct RuntimeConfig {
    pub app_config: Option<AppConfig>,
    pub avatar_config: AvatarConfig,
    pub voice_fx_config: VoiceFxConfig,
    pub startup_error: Option<String>,
    pub tools: Arc<ToolRegistry>,
}

/// Format a polite Vietnamese notice when Gemini sends a `GoAway` pre-refresh warning.
pub fn format_go_away_notice(time_left: Option<&str>) -> String {
    match time_left.map(str::trim).filter(|t| !t.is_empty()) {
        Some(t) => format!("Cuộc trò chuyện sắp tự làm mới... (còn {t})"),
        None => "Cuộc trò chuyện sắp tự làm mới...".to_string(),
    }
}

/// Throttle input level UI updates to ~50 ms and significant deltas, while always emitting drops to `0.0`.
pub fn should_emit_input_level(
    last_level: f32,
    last_emitted_at: Option<Instant>,
    next_level: f32,
    now: Instant,
) -> bool {
    if next_level <= 0.0 && last_level > 0.0 {
        return true;
    }
    let elapsed_ok = match last_emitted_at {
        None => true,
        Some(prev) => now.saturating_duration_since(prev) >= INPUT_LEVEL_THROTTLE,
    };
    elapsed_ok && (next_level - last_level).abs() >= INPUT_LEVEL_DELTA_THRESHOLD
}

struct SubscriptionSeed {
    runtime_cfg: RuntimeConfig,
}

impl Hash for SubscriptionSeed {
    fn hash<H: Hasher>(&self, state: &mut H) {
        "gehihi-runtime-controller".hash(state);
    }
}

/// Build the background Iced subscription that bridges audio, screen capture, and Gemini Live.
pub fn runtime_subscription(runtime_cfg: RuntimeConfig) -> iced::Subscription<UiRuntimeEvent> {
    iced::Subscription::run_with(SubscriptionSeed { runtime_cfg }, build_runtime_stream)
}

fn build_runtime_stream(
    seed: &SubscriptionSeed,
) -> Pin<Box<dyn Stream<Item = UiRuntimeEvent> + Send>> {
    let runtime_cfg = seed.runtime_cfg.clone();
    Box::pin(iced::stream::channel(128, async move |mut output| {
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<ControllerCommand>();
        if output.send(UiRuntimeEvent::ControllerReady(cmd_tx)).await.is_err() {
            return;
        }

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
                    &mut output,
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
                        let _ = output.send(UiRuntimeEvent::Stopped { run_id }).await;
                    }
                    Some(ControllerCommand::SetMicMuted(_)) => {}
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
                        if muted && rt.ready && !rt.is_reconnecting {
                            let _ = rt.session.send_audio_stream_end().await;
                        }
                        RuntimeStep::Continue
                    }
                    Some(ControllerCommand::Start { run_id, mic_muted }) => {
                        RuntimeStep::Restart(run_id, mic_muted)
                    }
                },
                audio_ev = recv_opt(&mut rt.audio_rx) => match audio_ev {
                    Some(AudioEvent::CaptureChunk(pcm)) => {
                        if rt.ready && !rt.is_reconnecting {
                            rt.session.try_send_audio_pcm(pcm);
                        }
                        RuntimeStep::Continue
                    }
                    Some(AudioEvent::InputLevel(level)) => {
                        let now = Instant::now();
                        if should_emit_input_level(rt.last_level, rt.last_level_at, level, now) {
                            rt.last_level = level;
                            rt.last_level_at = Some(now);
                            send_ui(
                                &mut output,
                                UiRuntimeEvent::InputLevel {
                                    run_id: rt.run_id,
                                    level,
                                },
                            )
                            .await
                        } else {
                            RuntimeStep::Continue
                        }
                    }
                    Some(AudioEvent::OutputLipSync(sample)) => {
                        send_ui(
                            &mut output,
                            UiRuntimeEvent::OutputLipSync {
                                run_id: rt.run_id,
                                sample,
                            },
                        )
                        .await
                    }
                    Some(AudioEvent::PlaybackStateChanged(playing)) => {
                        send_ui(
                            &mut output,
                            UiRuntimeEvent::PlaybackChanged {
                                run_id: rt.run_id,
                                playing,
                            },
                        )
                        .await
                    }
                    Some(AudioEvent::BargeInStateChanged(active_barge)) => {
                        send_ui(
                            &mut output,
                            UiRuntimeEvent::BargeInChanged {
                                run_id: rt.run_id,
                                active: active_barge,
                            },
                        )
                        .await
                    }
                    Some(AudioEvent::Error(msg)) => {
                        send_ui(
                            &mut output,
                            UiRuntimeEvent::Notice {
                                run_id: Some(rt.run_id),
                                notice: NoticeBanner {
                                    kind: NoticeKind::Error,
                                    message: msg,
                                },
                            },
                        )
                        .await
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
                        let step = send_ui(
                            &mut output,
                            UiRuntimeEvent::ScreenStateChanged {
                                run_id: rt.run_id,
                                active: screen_active,
                            },
                        )
                        .await;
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
                        send_ui(
                            &mut output,
                            UiRuntimeEvent::Notice {
                                run_id: Some(rt.run_id),
                                notice: NoticeBanner {
                                    kind: NoticeKind::Warning,
                                    message: msg,
                                },
                            },
                        )
                        .await
                    }
                    None => {
                        rt.screen_rx = None;
                        RuntimeStep::Continue
                    }
                },
                session_ev = rt.session_rx.recv() => match session_ev {
                    Some(SessionEvent::Ready { model, voice, web_search_enabled }) => {
                        rt.ready = true;
                        if let Some(screen) = &rt.screen {
                            screen.request_immediate_frame();
                        }
                        let step = send_ui(
                            &mut output,
                            UiRuntimeEvent::SessionReady {
                                run_id: rt.run_id,
                                model,
                                voice,
                                web_search_enabled,
                            },
                        )
                        .await;
                        if matches!(step, RuntimeStep::Exit) {
                            step
                        } else {
                            let initial_sample = *rt.cursor_rx.borrow_and_update();
                            if let Some(sample) = initial_sample {
                                send_ui(&mut output, UiRuntimeEvent::CursorSample(sample)).await
                            } else {
                                RuntimeStep::Continue
                            }
                        }
                    }
                    Some(SessionEvent::AudioOutput { pcm_data, .. }) => {
                        rt.audio.enqueue_pcm24k(&pcm_data);
                        RuntimeStep::Continue
                    }
                    Some(SessionEvent::OutputTranscript { text }) => {
                        send_ui(
                            &mut output,
                            UiRuntimeEvent::OutputTranscript {
                                run_id: rt.run_id,
                                text,
                            },
                        )
                        .await
                    }
                    Some(SessionEvent::TextDelta { text }) => {
                        send_ui(
                            &mut output,
                            UiRuntimeEvent::TextDelta {
                                run_id: rt.run_id,
                                text,
                            },
                        )
                        .await
                    }
                    Some(SessionEvent::Activity(activity)) => {
                        let was_reconnecting = rt.is_reconnecting;
                        rt.is_reconnecting = activity.state == ServerActivityState::Reconnecting;
                        if was_reconnecting
                            && !rt.is_reconnecting
                            && rt.ready
                            && let Some(screen) = &rt.screen
                        {
                            screen.request_immediate_frame();
                        }
                        send_ui(
                            &mut output,
                            UiRuntimeEvent::Activity {
                                run_id: rt.run_id,
                                activity,
                            },
                        )
                        .await
                    }
                    Some(SessionEvent::ToolError { message, .. }) => {
                        send_ui(
                            &mut output,
                            UiRuntimeEvent::Notice {
                                run_id: Some(rt.run_id),
                                notice: NoticeBanner {
                                    kind: NoticeKind::Warning,
                                    message,
                                },
                            },
                        )
                        .await
                    }
                    Some(SessionEvent::Interrupted) => {
                        rt.audio.interrupt_playback();
                        send_ui(
                            &mut output,
                            UiRuntimeEvent::Interrupted { run_id: rt.run_id },
                        )
                        .await
                    }
                    Some(SessionEvent::TurnComplete) => {
                        rt.audio.flush_playback_fx();
                        send_ui(
                            &mut output,
                            UiRuntimeEvent::TurnComplete { run_id: rt.run_id },
                        )
                        .await
                    }
                    Some(SessionEvent::GoAway { time_left }) => {
                        send_ui(
                            &mut output,
                            UiRuntimeEvent::Notice {
                                run_id: Some(rt.run_id),
                                notice: NoticeBanner {
                                    kind: NoticeKind::Warning,
                                    message: format_go_away_notice(time_left.as_deref()),
                                },
                            },
                        )
                        .await
                    }
                    Some(SessionEvent::Error { message }) => {
                        send_ui(
                            &mut output,
                            UiRuntimeEvent::Notice {
                                run_id: Some(rt.run_id),
                                notice: NoticeBanner {
                                    kind: NoticeKind::Error,
                                    message,
                                },
                            },
                        )
                        .await
                    }
                    Some(SessionEvent::Stopped) | None => RuntimeStep::StopCurrent,
                    Some(SessionEvent::InputTranscript { .. }) => RuntimeStep::Continue,
                },
                avatar_cmd = recv_broadcast_opt(&mut rt.avatar_state_rx) => match avatar_cmd {
                    Ok(command) => {
                        send_ui(
                            &mut output,
                            UiRuntimeEvent::AvatarCommand {
                                run_id: rt.run_id,
                                command,
                            },
                        )
                        .await
                    }
                    Err(broadcast::error::RecvError::Lagged(lagged)) => {
                        tracing::debug!(lagged, "avatar_state broadcast receiver lagged");
                        RuntimeStep::Continue
                    }
                    Err(broadcast::error::RecvError::Closed) => {
                        rt.avatar_state_rx = None;
                        RuntimeStep::Continue
                    }
                },
                changed = rt.cursor_rx.changed() => {
                    if changed.is_ok() {
                        let sample_opt = *rt.cursor_rx.borrow_and_update();
                        if rt.ready
                            && let Some(sample) = sample_opt
                        {
                            send_ui(&mut output, UiRuntimeEvent::CursorSample(sample)).await
                        } else {
                            RuntimeStep::Continue
                        }
                    } else {
                        RuntimeStep::Continue
                    }
                }
            };

            match step {
                RuntimeStep::Continue => {}
                RuntimeStep::StopCurrent => {
                    if let Some(prev) = active.take() {
                        let stopped_id = prev.run_id;
                        teardown_active(prev).await;
                        let _ = output.send(UiRuntimeEvent::Stopped { run_id: stopped_id }).await;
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
    }))
}

async fn recv_opt<T>(rx: &mut Option<mpsc::Receiver<T>>) -> Option<T> {
    match rx {
        Some(receiver) => receiver.recv().await,
        None => std::future::pending().await,
    }
}

async fn recv_broadcast_opt<T: Clone>(
    rx: &mut Option<broadcast::Receiver<T>>,
) -> Result<T, broadcast::error::RecvError> {
    match rx {
        Some(receiver) => receiver.recv().await,
        None => std::future::pending().await,
    }
}

async fn send_ui(
    output: &mut futures_mpsc::Sender<UiRuntimeEvent>,
    ev: UiRuntimeEvent,
) -> RuntimeStep {
    if output.send(ev).await.is_ok() {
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
    audio_rx: Option<mpsc::Receiver<AudioEvent>>,
    screen: Option<ScreenCaptureEngine>,
    screen_rx: Option<mpsc::Receiver<ScreenEvent>>,
    cursor_tracker: GlobalCursorTracker,
    cursor_rx: watch::Receiver<Option<GlobalCursorSample>>,
    avatar_state_rx: Option<broadcast::Receiver<AvatarStateCommand>>,
    last_level: f32,
    last_level_at: Option<Instant>,
    screen_off_sentinel: Option<Bytes>,
}

async fn start_runtime(
    runtime_cfg: &RuntimeConfig,
    cmd_rx: &mut mpsc::UnboundedReceiver<ControllerCommand>,
    output: &mut futures_mpsc::Sender<UiRuntimeEvent>,
    run_id: u64,
    mut mic_muted: bool,
) -> StartOutcome {
    tracing::debug!(run_id, "start_runtime: start");
    let Some(app_cfg) = runtime_cfg.app_config.as_ref() else {
        let message = runtime_cfg.startup_error.clone().unwrap_or_else(|| {
            "Chưa tìm thấy cấu hình kết nối. Bạn vui lòng kiểm tra lại tệp .env trước khi bấm Bắt đầu.".to_string()
        });
        let _ = output
            .send(UiRuntimeEvent::Notice {
                run_id: Some(run_id),
                notice: NoticeBanner {
                    kind: NoticeKind::Error,
                    message,
                },
            })
            .await;
        let _ = output.send(UiRuntimeEvent::Stopped { run_id }).await;
        return StartOutcome::Done;
    };

    let (audio_tx, audio_rx) = mpsc::channel::<AudioEvent>(MEDIA_CHANNEL_CAPACITY);
    let voice_fx = runtime_cfg.voice_fx_config.clone();
    let mut audio_join = tokio::task::spawn_blocking(move || {
        VoiceAudioEngine::start(
            AudioEngineConfig {
                voice_fx,
                ..Default::default()
            },
            audio_tx,
        )
    });

    let audio = loop {
        tokio::select! {
            res = &mut audio_join => {
                match res {
                    Ok(Ok(engine)) => break engine,
                    Ok(Err(err)) => {
                        let _ = output.send(UiRuntimeEvent::Notice {
                            run_id: Some(run_id),
                            notice: NoticeBanner {
                                kind: NoticeKind::Error,
                                message: err.to_string(),
                            },
                        }).await;
                        let _ = output.send(UiRuntimeEvent::Stopped { run_id }).await;
                        return StartOutcome::Done;
                    }
                    Err(join_err) => {
                        let _ = output.send(UiRuntimeEvent::Notice {
                            run_id: Some(run_id),
                            notice: NoticeBanner {
                                kind: NoticeKind::Error,
                                message: format!("Không thể khởi tạo thiết bị âm thanh: {join_err}"),
                            },
                        }).await;
                        let _ = output.send(UiRuntimeEvent::Stopped { run_id }).await;
                        return StartOutcome::Done;
                    }
                }
            }
            cmd = cmd_rx.recv() => match cmd {
                None => {
                    tokio::spawn(async move {
                        if let Ok(Ok(engine)) = audio_join.await {
                            let _ = tokio::task::spawn_blocking(move || engine.stop()).await;
                        }
                    });
                    return StartOutcome::ChannelClosed;
                }
                Some(ControllerCommand::SetMicMuted(m)) => {
                    mic_muted = m;
                }
                Some(ControllerCommand::Stop { run_id: stop_id }) if stop_id == run_id => {
                    tokio::spawn(async move {
                        if let Ok(Ok(engine)) = audio_join.await {
                            let _ = tokio::task::spawn_blocking(move || engine.stop()).await;
                        }
                    });
                    let _ = output.send(UiRuntimeEvent::Stopped { run_id }).await;
                    return StartOutcome::Done;
                }
                Some(ControllerCommand::Start { run_id: new_id, mic_muted: new_muted }) => {
                    tokio::spawn(async move {
                        if let Ok(Ok(engine)) = audio_join.await {
                            let _ = tokio::task::spawn_blocking(move || engine.stop()).await;
                        }
                    });
                    let _ = output.send(UiRuntimeEvent::Stopped { run_id }).await;
                    return StartOutcome::Restart(new_id, new_muted);
                }
                Some(_) => {}
            }
        }
    };

    audio.set_mic_muted(mic_muted);
    tracing::debug!(run_id, "start_runtime: audio ready");

    let cursor_tracker = GlobalCursorTracker::start();
    let cursor_rx = cursor_tracker.subscribe();
    let external_cursor_sink = if !cursor_tracker.has_native_global_poller() {
        Some(cursor_tracker.external_sender())
    } else {
        None
    };

    let (screen_cancel_tx, screen_cancel_rx) = tokio::sync::watch::channel(false);
    let (screen_tx, screen_rx) = mpsc::channel::<ScreenEvent>(MEDIA_CHANNEL_CAPACITY);
    let screen_cfg = ScreenCaptureConfig {
        cursor_sink: external_cursor_sink,
        ..Default::default()
    };
    let mut screen_join = tokio::task::spawn_blocking(move || {
        ScreenCaptureEngine::start_cancellable(screen_cfg, screen_tx, Some(screen_cancel_rx))
    });

    let screen_result = loop {
        tokio::select! {
            res = &mut screen_join => break res,
            cmd = cmd_rx.recv() => match cmd {
                None => {
                    stop_pending_screen_and_audio(audio, cursor_tracker, screen_cancel_tx, screen_join).await;
                    return StartOutcome::ChannelClosed;
                }
                Some(ControllerCommand::SetMicMuted(m)) => {
                    audio.set_mic_muted(m);
                }
                Some(ControllerCommand::Stop { run_id: stop_id }) if stop_id == run_id => {
                    stop_pending_screen_and_audio(audio, cursor_tracker, screen_cancel_tx, screen_join).await;
                    let _ = output.send(UiRuntimeEvent::Stopped { run_id }).await;
                    return StartOutcome::Done;
                }
                Some(ControllerCommand::Start { run_id: new_id, mic_muted: new_muted }) => {
                    stop_pending_screen_and_audio(audio, cursor_tracker, screen_cancel_tx, screen_join).await;
                    let _ = output.send(UiRuntimeEvent::Stopped { run_id }).await;
                    return StartOutcome::Restart(new_id, new_muted);
                }
                Some(_) => {}
            }
        }
    };

    let (screen, initial_screen_active) = match screen_result {
        Ok(Ok(engine)) => {
            let _ = output
                .send(UiRuntimeEvent::ScreenStateChanged {
                    run_id,
                    active: true,
                })
                .await;
            (Some(engine), true)
        }
        Ok(Err(err)) => {
            let _ = output
                .send(UiRuntimeEvent::Notice {
                    run_id: Some(run_id),
                    notice: NoticeBanner {
                        kind: NoticeKind::Warning,
                        message: err.to_string(),
                    },
                })
                .await;
            let _ = output
                .send(UiRuntimeEvent::ScreenStateChanged {
                    run_id,
                    active: false,
                })
                .await;
            (None, false)
        }
        Err(join_err) => {
            let _ = output
                .send(UiRuntimeEvent::Notice {
                    run_id: Some(run_id),
                    notice: NoticeBanner {
                        kind: NoticeKind::Warning,
                        message: format!("Chưa bật được chia sẻ màn hình: {join_err}"),
                    },
                })
                .await;
            let _ = output
                .send(UiRuntimeEvent::ScreenStateChanged {
                    run_id,
                    active: false,
                })
                .await;
            (None, false)
        }
    };

    tracing::debug!(run_id, initial_screen_active, "start_runtime: screen ready");

    let (session, session_rx, session_join) = spawn_session(
        app_cfg.clone(),
        Arc::clone(&runtime_cfg.tools),
        StartSessionOptions {
            voice_override: None,
            initial_screen_active,
            greet_on_connect: app_cfg.gemini_greet_on_connect,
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
        audio_rx: Some(audio_rx),
        screen,
        screen_rx: screen_rx_opt,
        cursor_tracker,
        cursor_rx,
        avatar_state_rx: runtime_cfg.tools.subscribe_avatar_state(),
        last_level: 0.0,
        last_level_at: None,
        screen_off_sentinel: None,
    }))
}

async fn stop_pending_screen_and_audio(
    audio: VoiceAudioEngine,
    cursor_tracker: GlobalCursorTracker,
    screen_cancel_tx: tokio::sync::watch::Sender<bool>,
    screen_join: JoinHandle<anyhow::Result<ScreenCaptureEngine>>,
) {
    let _ = screen_cancel_tx.send(true);
    let cleanup = async move {
        let _ = tokio::task::spawn_blocking(move || {
            cursor_tracker.stop();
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
    let cursor_tracker = rt.cursor_tracker;
    let media_stop = tokio::task::spawn_blocking(move || {
        cursor_tracker.stop();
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
    use super::*;

    #[test]
    fn format_go_away_notice_handles_some_and_none() {
        assert_eq!(
            format_go_away_notice(Some("30s")),
            "Cuộc trò chuyện sắp tự làm mới... (còn 30s)"
        );
        assert_eq!(
            format_go_away_notice(Some("  ")),
            "Cuộc trò chuyện sắp tự làm mới..."
        );
        assert_eq!(
            format_go_away_notice(None),
            "Cuộc trò chuyện sắp tự làm mới..."
        );
    }

    #[test]
    fn should_emit_input_level_throttles_and_allows_zero_drop() {
        let t0 = Instant::now();

        // First emission with tiny delta is ignored
        assert!(!should_emit_input_level(0.0, None, 0.01, t0));

        // First emission with >= 0.015 delta is emitted
        assert!(should_emit_input_level(0.0, None, 0.2, t0));

        // < 50 ms ignored even with large delta
        assert!(!should_emit_input_level(
            0.2,
            Some(t0),
            0.8,
            t0 + Duration::from_millis(30)
        ));

        // >= 50 ms but tiny delta (< 0.015) is ignored
        assert!(!should_emit_input_level(
            0.2,
            Some(t0),
            0.21,
            t0 + Duration::from_millis(60)
        ));

        // >= 50 ms and >= 0.015 delta is emitted
        assert!(should_emit_input_level(
            0.2,
            Some(t0),
            0.25,
            t0 + Duration::from_millis(60)
        ));

        // Immediate drop to 0.0 is always emitted even < 50 ms
        assert!(should_emit_input_level(
            0.2,
            Some(t0),
            0.0,
            t0 + Duration::from_millis(5)
        ));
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
}
