use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use bytes::Bytes;
use chrono::Local;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use gemini_live::client::{self, GeminiReceiver, GeminiSender, GeminiSessionConfig};
use gemini_live::protocol::{
    FunctionCall, FunctionResponsePayload, FunctionResponseScheduling, GeminiEvent, ThinkingLevel,
};
use serde_json::json;
use crate::guard::{
    CallSignature, PreCallDecision, SessionGuard, SessionGuardConfig, inject_guardrail_warning,
};
use crate::policy::{PolicyDecision, ToolPolicy};
use crate::prompt::{INITIAL_GREETING_TRIGGER, build_effective_system_instruction};
use crate::state::{GoAwayDecision, ServerActivity, SessionState, ToolRunId};
use crate::tool::{ToolObservation, ToolRegistry, ToolVisualFrame};

const WRITE_TIMEOUT: Duration = Duration::from_secs(10);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);
const RECONNECT_CLOSE_TIMEOUT: Duration = Duration::from_millis(500);
const CMD_CHANNEL_CAPACITY: usize = 64;
const EVENT_CHANNEL_CAPACITY: usize = 128;
pub const MAX_VIDEO_FRAME_BYTES: usize = 1024 * 1024;
const PERIODIC_VIDEO_MIN_INTERVAL: Duration = Duration::from_millis(1000);
const POST_TOOL_VIDEO_COOLDOWN: Duration = Duration::from_millis(1500);
const RECONNECT_BACKOFFS: [Duration; 3] = [
    Duration::from_millis(200),
    Duration::from_millis(600),
    Duration::from_millis(1500),
];

#[derive(Clone)]
pub struct StartSessionOptions {
    pub voice_override: Option<String>,
    pub initial_screen_active: bool,
    pub greet_on_connect: bool,
    pub guard_config: SessionGuardConfig,
    pub tool_policy: Option<Arc<dyn ToolPolicy>>,
}

impl std::fmt::Debug for StartSessionOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StartSessionOptions")
            .field("voice_override", &self.voice_override)
            .field("initial_screen_active", &self.initial_screen_active)
            .field("greet_on_connect", &self.greet_on_connect)
            .field("guard_config", &self.guard_config)
            .field("tool_policy", &self.tool_policy.as_ref().map(|_| "Some(ToolPolicy)"))
            .finish()
    }
}

impl Default for StartSessionOptions {
    fn default() -> Self {
        Self {
            voice_override: None,
            initial_screen_active: true,
            greet_on_connect: true,
            guard_config: SessionGuardConfig::default(),
            tool_policy: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionCommand {
    AudioPcm(Bytes),
    VideoFrame {
        mime_type: &'static str,
        data: Bytes,
    },
    AudioStreamEnd,
    Text(String),
    ScreenState {
        active: bool,
    },
    CancelActiveTools,
    Stop,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionEvent {
    Ready {
        model: String,
        voice: String,
        web_search_enabled: bool,
    },
    AudioOutput {
        mime_type: String,
        pcm_data: Bytes,
    },
    Activity(ServerActivity),
    ToolError {
        tool: String,
        message: String,
    },
    Interrupted,
    TurnComplete,
    GoAway {
        time_left: Option<String>,
    },
    Error {
        message: String,
    },
    Stopped,
}

#[derive(Clone)]
pub struct SessionHandle {
    cmd_tx: mpsc::Sender<SessionCommand>,
    shutdown_tx: watch::Sender<bool>,
}

impl SessionHandle {
    /// Non-blocking audio PCM send so real-time audio capture threads never stall.
    pub fn try_send_audio_pcm(&self, pcm: Bytes) -> bool {
        if pcm.is_empty() {
            return true;
        }
        self.cmd_tx.try_send(SessionCommand::AudioPcm(pcm)).is_ok()
    }

    /// Non-blocking video frame send; drops frames cleanly under backpressure.
    pub fn try_send_video_frame(&self, mime_type: &'static str, data: Bytes) -> bool {
        self.cmd_tx
            .try_send(SessionCommand::VideoFrame { mime_type, data })
            .is_ok()
    }

    pub async fn send_audio_stream_end(&self) -> Result<()> {
        self.cmd_tx
            .send(SessionCommand::AudioStreamEnd)
            .await
            .context("session command channel closed")
    }

    pub async fn send_text(&self, text: String) -> Result<()> {
        self.cmd_tx
            .send(SessionCommand::Text(text))
            .await
            .context("session command channel closed")
    }

    pub async fn send_screen_state(&self, active: bool) -> Result<()> {
        self.cmd_tx
            .send(SessionCommand::ScreenState { active })
            .await
            .context("session command channel closed")
    }

    pub async fn cancel_active_tools(&self) -> Result<()> {
        self.cmd_tx
            .send(SessionCommand::CancelActiveTools)
            .await
            .context("session command channel closed")
    }

    /// Request immediate session stop, cancelling pending connects or active turns.
    pub fn request_stop(&self) {
        let _ = self.cmd_tx.try_send(SessionCommand::Stop);
        let _ = self.shutdown_tx.send(true);
    }
}

/// Normalize a supported video frame MIME type (`image/jpeg`, `image/png`, `image/webp`).
pub fn normalize_video_mime_type(mime_type: &str) -> Option<&'static str> {
    match mime_type.trim().to_ascii_lowercase().as_str() {
        "image/jpeg" => Some("image/jpeg"),
        "image/png" => Some("image/png"),
        "image/webp" => Some("image/webp"),
        _ => None,
    }
}

/// Validate a video frame's MIME type and payload size (non-empty and <= `MAX_VIDEO_FRAME_BYTES`).
pub fn validate_video_frame_bytes(mime_type: &str, data: &[u8]) -> Result<&'static str, &'static str> {
    let normalized = normalize_video_mime_type(mime_type).ok_or("unsupported video mime type")?;
    if data.is_empty() {
        return Err("empty video frame");
    }
    if data.len() > MAX_VIDEO_FRAME_BYTES {
        return Err("video frame exceeds maximum size");
    }
    Ok(normalized)
}

/// Spawn the background live session task and return its control handle, event stream, and join handle.
pub fn spawn_session(
    session_cfg: GeminiSessionConfig,
    tools: Arc<ToolRegistry>,
    opts: StartSessionOptions,
) -> (SessionHandle, mpsc::Receiver<SessionEvent>, JoinHandle<()>) {
    let (cmd_tx, cmd_rx) = mpsc::channel(CMD_CHANNEL_CAPACITY);
    let (event_tx, event_rx) = mpsc::channel(EVENT_CHANNEL_CAPACITY);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    let handle = SessionHandle {
        cmd_tx,
        shutdown_tx,
    };
    let join_handle = tokio::spawn(run_session(
        session_cfg,
        tools,
        opts,
        cmd_rx,
        event_tx,
        shutdown_rx,
    ));

    (handle, event_rx, join_handle)
}

enum ToolCompletionId {
    Busy(ToolRunId),
    Silent(u64),
}

struct ToolFinishedMsg {
    session_gen: u64,
    run_id: ToolCompletionId,
    payload: FunctionResponsePayload,
    error_notice: Option<String>,
    failed: bool,
    signature: Option<CallSignature>,
    post_action_frame: Option<ToolVisualFrame>,
    observation: Option<ToolObservation>,
}

struct ActiveToolMeta {
    call_id: Option<String>,
    tool_name: String,
    scheduling: Option<FunctionResponseScheduling>,
}

fn expects_model_followup(scheduling: Option<FunctionResponseScheduling>) -> bool {
    !matches!(scheduling, Some(FunctionResponseScheduling::Silent))
}

#[allow(clippy::too_many_arguments)]
fn spawn_tool_execution(
    call: FunctionCall,
    scheduling: Option<FunctionResponseScheduling>,
    signature: Option<CallSignature>,
    tools: &Arc<ToolRegistry>,
    session_state: &mut SessionState,
    tool_handles: &mut HashMap<ToolRunId, JoinHandle<()>>,
    silent_tool_handles: &mut HashMap<u64, (Option<String>, JoinHandle<()>)>,
    next_silent_run_id: &mut u64,
    active_tool_meta: &mut HashMap<ToolRunId, ActiveToolMeta>,
    tool_done_tx: &mpsc::Sender<ToolFinishedMsg>,
) {
    let tools_clone = Arc::clone(tools);
    let tool_done_tx = tool_done_tx.clone();
    let session_gen = session_state.session_gen();

    if tools.reports_busy_activity(&call.name) {
        let label = tools.busy_status_text(&call.name).to_string();
        let start_res = session_state.start_tool(call.id.clone(), call.name.clone(), label);
        if let Some(replaced_id) = start_res.replaced_run_id {
            active_tool_meta.remove(&replaced_id);
            if let Some(old_handle) = tool_handles.remove(&replaced_id) {
                old_handle.abort();
            }
        }

        let run_id = start_res.run_id;
        active_tool_meta.insert(
            run_id,
            ActiveToolMeta {
                call_id: call.id.clone(),
                tool_name: call.name.clone(),
                scheduling,
            },
        );
        let handle = tokio::spawn(async move {
            let outcome = tools_clone.execute(&call).await;
            let error_notice = if outcome.failed {
                Some(tools_clone.error_notice_text(&call.name).to_string())
            } else {
                None
            };
            let payload = FunctionResponsePayload {
                id: call.id,
                name: call.name,
                response: outcome.response,
                scheduling,
            };
            let _ = tool_done_tx
                .send(ToolFinishedMsg {
                    session_gen,
                    run_id: ToolCompletionId::Busy(run_id),
                    payload,
                    error_notice,
                    failed: outcome.failed,
                    signature,
                    post_action_frame: outcome.post_action_frame,
                    observation: outcome.observation,
                })
                .await;
        });
        tool_handles.insert(run_id, handle);
    } else {
        let normalized_call_id = call.id.as_deref().and_then(|id| {
            let trimmed = id.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        });
        let silent_id = *next_silent_run_id;
        *next_silent_run_id = next_silent_run_id.wrapping_add(1).max(1);
        let handle = tokio::spawn(async move {
            let outcome = tools_clone.execute(&call).await;
            if outcome.failed {
                tracing::debug!(
                    tool = %call.name,
                    response = %outcome.response,
                    "Silent background tool execution failed"
                );
            }
            let payload = FunctionResponsePayload {
                id: call.id,
                name: call.name,
                response: outcome.response,
                scheduling,
            };
            let _ = tool_done_tx
                .send(ToolFinishedMsg {
                    session_gen,
                    run_id: ToolCompletionId::Silent(silent_id),
                    payload,
                    error_notice: None,
                    failed: outcome.failed,
                    signature,
                    post_action_frame: outcome.post_action_frame,
                    observation: outcome.observation,
                })
                .await;
        });
        silent_tool_handles.insert(silent_id, (normalized_call_id, handle));
    }
}

enum LoopStep {
    Continue,
    Reconnect {
        immediate_first_attempt: bool,
        emit_error_if_unresumable: bool,
    },
    Break,
}

enum ReconnectOutcome {
    Reconnected((GeminiSender, GeminiReceiver)),
    Aborted,
}

async fn emit_event(event_tx: &mpsc::Sender<SessionEvent>, event: SessionEvent) -> bool {
    event_tx.send(event).await.is_ok()
}

async fn flush_activity(
    session_state: &mut SessionState,
    event_tx: &mpsc::Sender<SessionEvent>,
) -> bool {
    if let Some(activity) = session_state.take_activity_update() {
        emit_event(event_tx, SessionEvent::Activity(activity)).await
    } else {
        true
    }
}

fn abort_all_tools(
    tool_handles: &mut HashMap<ToolRunId, JoinHandle<()>>,
    silent_tool_handles: &mut HashMap<u64, (Option<String>, JoinHandle<()>)>,
) {
    for (_, handle) in tool_handles.drain() {
        handle.abort();
    }
    for (_, (_, handle)) in silent_tool_handles.drain() {
        handle.abort();
    }
}

fn annotate_verification_frame_sent(response: &mut serde_json::Value, sent: bool) {
    if let Some(verification) = response
        .as_object_mut()
        .and_then(|obj| obj.get_mut("verification"))
        .and_then(serde_json::Value::as_object_mut)
    {
        verification.insert("frame_sent".to_string(), json!(sent));
    }
}

async fn send_post_action_frame_if_allowed(
    tx: &mut GeminiSender,
    screen_active: bool,
    frame: Option<ToolVisualFrame>,
) -> Result<bool> {
    if !screen_active {
        return Ok(false);
    }
    let Some(frame) = frame else {
        return Ok(false);
    };
    match validate_video_frame_bytes(frame.mime_type, &frame.data) {
        Ok(norm_mime) => {
            send_with_timeout(tx.send_video_frame(norm_mime, &frame.data)).await?;
            Ok(true)
        }
        Err(reason) => {
            tracing::debug!(
                reason,
                size = frame.data.len(),
                "Skipping invalid post-action video frame"
            );
            Ok(false)
        }
    }
}

async fn send_with_timeout<F>(fut: F) -> Result<()>
where
    F: std::future::Future<Output = Result<()>>,
{
    tokio::time::timeout(WRITE_TIMEOUT, fut)
        .await
        .context("timed out writing to Gemini WebSocket")?
}

async fn wait_for_shutdown(shutdown_rx: &mut watch::Receiver<bool>) {
    let _ = shutdown_rx.wait_for(|s| *s).await;
}

async fn run_session(
    session_cfg: GeminiSessionConfig,
    tools: Arc<ToolRegistry>,
    opts: StartSessionOptions,
    mut cmd_rx: mpsc::Receiver<SessionCommand>,
    event_tx: mpsc::Sender<SessionEvent>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let mut active_tx: Option<GeminiSender> = None;
    let mut tool_handles: HashMap<ToolRunId, JoinHandle<()>> = HashMap::new();
    let mut silent_tool_handles: HashMap<u64, (Option<String>, JoinHandle<()>)> = HashMap::new();

    run_session_inner(
        session_cfg,
        &tools,
        &opts,
        &mut cmd_rx,
        &event_tx,
        &mut shutdown_rx,
        &mut active_tx,
        &mut tool_handles,
        &mut silent_tool_handles,
    )
    .await;

    abort_all_tools(&mut tool_handles, &mut silent_tool_handles);
    if let Some(mut tx) = active_tx.take() {
        let _ = tokio::time::timeout(CLOSE_TIMEOUT, tx.close()).await;
    }
    let _ = event_tx.send(SessionEvent::Stopped).await;
}

#[allow(clippy::too_many_arguments)]
async fn run_session_inner(
    mut session_cfg: GeminiSessionConfig,
    tools: &Arc<ToolRegistry>,
    opts: &StartSessionOptions,
    cmd_rx: &mut mpsc::Receiver<SessionCommand>,
    event_tx: &mpsc::Sender<SessionEvent>,
    shutdown_rx: &mut watch::Receiver<bool>,
    active_tx: &mut Option<GeminiSender>,
    tool_handles: &mut HashMap<ToolRunId, JoinHandle<()>>,
    silent_tool_handles: &mut HashMap<u64, (Option<String>, JoinHandle<()>)>,
) {
    if let Some(voice) = opts
        .voice_override
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        session_cfg.voice = voice.to_string();
    }
    let non_blocking_tools = session_cfg
        .thinking_level
        .is_some_and(ThinkingLevel::is_background_thinking);
    session_cfg.tool_declarations = tools.declarations_for(session_cfg.thinking_level);
    session_cfg.system_instruction = build_effective_system_instruction(
        tools,
        Local::now(),
        session_cfg.proactive_video,
        opts.initial_screen_active,
        non_blocking_tools,
    );

    let mut latest_screen_active = opts.initial_screen_active;
    let (mut tx, mut gemini_rx) = {
        let connect_fut = client::connect_session(&session_cfg);
        tokio::pin!(connect_fut);

        loop {
            tokio::select! {
                biased;
                _ = wait_for_shutdown(shutdown_rx) => {
                    return;
                }
                cmd = cmd_rx.recv() => {
                    match cmd {
                        None | Some(SessionCommand::Stop) => return,
                        Some(SessionCommand::ScreenState { active }) => {
                            latest_screen_active = active;
                        }
                        Some(_) => {}
                    }
                }
                res = &mut connect_fut => {
                    match res {
                        Ok(pair) => break pair,
                        Err(err) => {
                            tracing::warn!(error = %err, "Failed to connect to Gemini Live session");
                            let _ = emit_event(
                                event_tx,
                                SessionEvent::Error {
                                    message: "Không thể kết nối tới trợ lý Gemini. Vui lòng thử lại.".to_string(),
                                },
                            )
                            .await;
                            return;
                        }
                    }
                }
            }
        }
    };

    if latest_screen_active != opts.initial_screen_active {
        let updated = build_effective_system_instruction(
            tools,
            Local::now(),
            session_cfg.proactive_video,
            latest_screen_active,
            non_blocking_tools,
        );
        session_cfg.system_instruction = updated.clone();
        if let Err(err) = send_with_timeout(tx.send_context_update(Some(&updated), None)).await {
            tracing::warn!(error = %err, "Failed to send initial screen state contextUpdate");
        }
    }

    *active_tx = Some(tx);

    let mut session_state = SessionState::new(
        session_cfg.enable_session_resumption,
        latest_screen_active,
    );

    if opts.greet_on_connect
        && let Some(tx) = active_tx.as_mut()
    {
        let send_res = tokio::select! {
            biased;
            _ = wait_for_shutdown(shutdown_rx) => return,
            res = send_with_timeout(tx.send_text(INITIAL_GREETING_TRIGGER)) => res,
        };
        if let Err(err) = send_res {
            tracing::warn!(error = %err, "Failed to send initial greeting trigger");
            let _ = emit_event(
                event_tx,
                SessionEvent::Error {
                    message: "Kết nối với trợ lý bị gián đoạn. Bạn vui lòng bấm Bắt đầu lại."
                        .to_string(),
                },
            )
            .await;
            return;
        }
        session_state.on_greeting_sent();
    }

    if !emit_event(
        event_tx,
        SessionEvent::Ready {
            model: session_cfg.model.clone(),
            voice: session_cfg.voice.clone(),
            web_search_enabled: tools.contains("web_search"),
        },
    )
    .await
    {
        return;
    }

    let (tool_done_tx, mut tool_done_rx) = mpsc::channel::<ToolFinishedMsg>(CMD_CHANNEL_CAPACITY);
    let mut session_guard = SessionGuard::new(opts.guard_config);
    let mut active_tool_meta: HashMap<ToolRunId, ActiveToolMeta> = HashMap::new();
    let mut next_silent_run_id: u64 = 1;
    let mut last_periodic_video_at: Option<tokio::time::Instant> = None;
    let mut last_tool_activity_at: Option<tokio::time::Instant> = None;

    loop {
        let step = tokio::select! {
            biased;
            _ = wait_for_shutdown(shutdown_rx) => {
                active_tool_meta.clear();
                LoopStep::Break
            }
            events_res = gemini_rx.next_events() => {
                match events_res {
                    Ok(Some(events)) => {
                        handle_gemini_events(
                            events,
                            tools,
                            &session_cfg,
                            opts.tool_policy.as_ref(),
                            &mut session_state,
                            &mut session_guard,
                            active_tx,
                            tool_handles,
                            silent_tool_handles,
                            &mut next_silent_run_id,
                            &mut active_tool_meta,
                            &tool_done_tx,
                            event_tx,
                        )
                        .await
                    }
                    Ok(None) => LoopStep::Reconnect {
                        immediate_first_attempt: false,
                        emit_error_if_unresumable: false,
                    },
                    Err(err) => {
                        tracing::warn!(error = %err, "Gemini WebSocket receive error");
                        LoopStep::Reconnect {
                            immediate_first_attempt: false,
                            emit_error_if_unresumable: true,
                        }
                    }
                }
            }
            tool_msg = tool_done_rx.recv() => {
                match tool_msg {
                    Some(mut msg) => {
                        let is_busy = match msg.run_id {
                            ToolCompletionId::Busy(run_id) => {
                                tool_handles.remove(&run_id);
                                active_tool_meta.remove(&run_id);
                                session_state
                                    .finish_tool(msg.session_gen, run_id)
                                    .then_some(true)
                            }
                            ToolCompletionId::Silent(sid) => (silent_tool_handles
                                .remove(&sid)
                                .is_some()
                                && msg.session_gen == session_state.session_gen())
                            .then_some(false),
                        };

                        if let Some(is_busy) = is_busy {
                            if let Some(sig) = msg.signature.take()
                                && let Some(warning) =
                                    session_guard.after_call(sig, msg.failed, msg.observation)
                            {
                                inject_guardrail_warning(&mut msg.payload.response, warning);
                            }
                            let tool_name = msg.payload.name.clone();
                            let followup = expects_model_followup(msg.payload.scheduling);
                            let write_res = if let Some(tx) = active_tx.as_mut() {
                                match send_post_action_frame_if_allowed(
                                    tx,
                                    session_state.screen_active(),
                                    msg.post_action_frame.take(),
                                )
                                .await
                                {
                                    Ok(sent) => {
                                        if sent {
                                            let now = tokio::time::Instant::now();
                                            last_tool_activity_at = Some(now);
                                            last_periodic_video_at = Some(now);
                                        }
                                        annotate_verification_frame_sent(
                                            &mut msg.payload.response,
                                            sent,
                                        );
                                        send_with_timeout(tx.send_tool_response(&[msg.payload]))
                                            .await
                                    }
                                    Err(err) => Err(err),
                                }
                            } else {
                                Ok(())
                            };

                            match write_res {
                                Ok(()) => {
                                    session_state.on_tool_response_sent(followup);
                                    if is_busy {
                                        last_tool_activity_at = Some(tokio::time::Instant::now());
                                        if let Some(message) = msg.error_notice
                                            && !emit_event(
                                                event_tx,
                                                SessionEvent::ToolError {
                                                    tool: tool_name,
                                                    message,
                                                },
                                            )
                                            .await
                                        {
                                            LoopStep::Break
                                        } else if !flush_activity(&mut session_state, event_tx)
                                            .await
                                        {
                                            LoopStep::Break
                                        } else if session_state.should_reconnect_for_go_away() {
                                            LoopStep::Reconnect {
                                                immediate_first_attempt: true,
                                                emit_error_if_unresumable: true,
                                            }
                                        } else {
                                            LoopStep::Continue
                                        }
                                    } else if session_state.should_reconnect_for_go_away() {
                                        LoopStep::Reconnect {
                                            immediate_first_attempt: true,
                                            emit_error_if_unresumable: true,
                                        }
                                    } else {
                                        LoopStep::Continue
                                    }
                                }
                                Err(err) => {
                                    tracing::warn!(
                                        error = %err,
                                        is_busy,
                                        "Failed to send toolResponse to Gemini"
                                    );
                                    LoopStep::Reconnect {
                                        immediate_first_attempt: false,
                                        emit_error_if_unresumable: true,
                                    }
                                }
                            }
                        } else {
                            LoopStep::Continue
                        }
                    }
                    None => LoopStep::Continue,
                }
            }
            cmd = cmd_rx.recv() => {
                handle_command(
                    cmd,
                    tools,
                    &mut session_cfg,
                    &mut session_state,
                    &mut session_guard,
                    active_tx,
                    tool_handles,
                    silent_tool_handles,
                    &mut active_tool_meta,
                    &mut last_periodic_video_at,
                    last_tool_activity_at,
                    event_tx,
                )
                .await
            }
        };

        match step {
            LoopStep::Continue => {}
            LoopStep::Break => break,
            LoopStep::Reconnect {
                immediate_first_attempt,
                emit_error_if_unresumable,
            } => {
                if !session_state.can_reconnect() || *shutdown_rx.borrow() {
                    if emit_error_if_unresumable {
                        let _ = emit_event(
                            event_tx,
                            SessionEvent::Error {
                                message: "Kết nối với trợ lý bị gián đoạn. Bạn vui lòng bấm Bắt đầu lại.".to_string(),
                            },
                        )
                        .await;
                    }
                    break;
                }

                active_tool_meta.clear();
                match attempt_upstream_reconnect(
                    tools,
                    &mut session_cfg,
                    &mut session_state,
                    active_tx,
                    tool_handles,
                    silent_tool_handles,
                    cmd_rx,
                    event_tx,
                    shutdown_rx,
                    immediate_first_attempt,
                )
                .await
                {
                    ReconnectOutcome::Reconnected((new_tx, new_rx)) => {
                        *active_tx = Some(new_tx);
                        gemini_rx = new_rx;
                        last_periodic_video_at = None;
                        last_tool_activity_at = None;
                    }
                    ReconnectOutcome::Aborted => break,
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle_command(
    cmd: Option<SessionCommand>,
    tools: &Arc<ToolRegistry>,
    session_cfg: &mut GeminiSessionConfig,
    session_state: &mut SessionState,
    session_guard: &mut SessionGuard,
    active_tx: &mut Option<GeminiSender>,
    tool_handles: &mut HashMap<ToolRunId, JoinHandle<()>>,
    silent_tool_handles: &mut HashMap<u64, (Option<String>, JoinHandle<()>)>,
    active_tool_meta: &mut HashMap<ToolRunId, ActiveToolMeta>,
    last_periodic_video_at: &mut Option<tokio::time::Instant>,
    last_tool_activity_at: Option<tokio::time::Instant>,
    event_tx: &mpsc::Sender<SessionEvent>,
) -> LoopStep {
    let Some(cmd) = cmd else {
        return LoopStep::Break;
    };

    let Some(tx) = active_tx.as_mut() else {
        return LoopStep::Break;
    };

    let write_res = match cmd {
        SessionCommand::Stop => {
            active_tool_meta.clear();
            return LoopStep::Break;
        }
        SessionCommand::AudioPcm(pcm) => {
            if pcm.is_empty() {
                Ok(())
            } else {
                send_with_timeout(tx.send_audio_pcm(&pcm)).await
            }
        }
        SessionCommand::VideoFrame { mime_type, data } => {
            let suppressed = session_state.screen_active()
                && (if session_state.is_busy_for_periodic_video() {
                    tracing::debug!(
                        "Suppressing periodic video frame while session is busy (greeting/turn/thinking/tool/followup)"
                    );
                    true
                } else if last_tool_activity_at
                    .is_some_and(|t| t.elapsed() < POST_TOOL_VIDEO_COOLDOWN)
                {
                    tracing::debug!(
                        "Suppressing periodic video frame during post-tool cooldown"
                    );
                    true
                } else if last_periodic_video_at
                    .is_some_and(|t| t.elapsed() < PERIODIC_VIDEO_MIN_INTERVAL)
                {
                    tracing::debug!("Suppressing periodic video frame below min interval");
                    true
                } else {
                    false
                });

            if suppressed {
                Ok(())
            } else {
                match validate_video_frame_bytes(mime_type, &data) {
                    Ok(norm_mime) => {
                        let res = send_with_timeout(tx.send_video_frame(norm_mime, &data)).await;
                        if res.is_ok() && session_state.screen_active() {
                            *last_periodic_video_at = Some(tokio::time::Instant::now());
                        }
                        res
                    }
                    Err(reason) => {
                        tracing::debug!(reason, size = data.len(), "Ignoring invalid video frame");
                        Ok(())
                    }
                }
            }
        }
        SessionCommand::AudioStreamEnd => send_with_timeout(tx.send_audio_stream_end()).await,
        SessionCommand::Text(text) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                Ok(())
            } else {
                session_state.clear_awaiting_greeting();
                session_state.clear_pending_tool_followup();
                session_guard.on_user_input();
                send_with_timeout(tx.send_text(trimmed)).await
            }
        }
        SessionCommand::ScreenState { active } => {
            if session_state.set_screen_active(active) {
                let non_blocking_tools = session_cfg
                    .thinking_level
                    .is_some_and(ThinkingLevel::is_background_thinking);
                let new_instruction = build_effective_system_instruction(
                    tools,
                    Local::now(),
                    session_cfg.proactive_video,
                    active,
                    non_blocking_tools,
                );
                session_cfg.system_instruction = new_instruction.clone();
                send_with_timeout(tx.send_context_update(Some(&new_instruction), None)).await
            } else {
                Ok(())
            }
        }
        SessionCommand::CancelActiveTools => {
            abort_all_tools(tool_handles, silent_tool_handles);
            let mut cancelled_responses: Vec<FunctionResponsePayload> = Vec::new();
            for (_, meta) in active_tool_meta.drain() {
                cancelled_responses.push(FunctionResponsePayload {
                    id: meta.call_id,
                    name: meta.tool_name,
                    response: json!({
                        "error": "Tool execution was cancelled by the user.",
                        "policy": {
                            "action": "cancelled_by_user",
                            "instruction": "Stop the current tool sequence and wait for the user's next instruction."
                        }
                    }),
                    scheduling: meta.scheduling,
                });
            }
            session_state.clear_all_tools();
            session_state.clear_pending_tool_followup();
            session_guard.on_user_input();
            let res = if cancelled_responses.is_empty() {
                Ok(())
            } else {
                send_with_timeout(tx.send_tool_response(&cancelled_responses)).await
            };
            if !flush_activity(session_state, event_tx).await {
                return LoopStep::Break;
            }
            res
        }
    };

    if let Err(err) = write_res {
        tracing::warn!(error = %err, "Failed to write command to Gemini WebSocket");
        return LoopStep::Reconnect {
            immediate_first_attempt: false,
            emit_error_if_unresumable: true,
        };
    }

    LoopStep::Continue
}

#[allow(clippy::too_many_arguments)]
async fn handle_gemini_events(
    events: Vec<GeminiEvent>,
    tools: &Arc<ToolRegistry>,
    session_cfg: &GeminiSessionConfig,
    tool_policy: Option<&Arc<dyn ToolPolicy>>,
    session_state: &mut SessionState,
    session_guard: &mut SessionGuard,
    active_tx: &mut Option<GeminiSender>,
    tool_handles: &mut HashMap<ToolRunId, JoinHandle<()>>,
    silent_tool_handles: &mut HashMap<u64, (Option<String>, JoinHandle<()>)>,
    next_silent_run_id: &mut u64,
    active_tool_meta: &mut HashMap<ToolRunId, ActiveToolMeta>,
    tool_done_tx: &mpsc::Sender<ToolFinishedMsg>,
    event_tx: &mpsc::Sender<SessionEvent>,
) -> LoopStep {
    for event in events {
        match event {
            GeminiEvent::SessionResumptionUpdate {
                new_handle,
                resumable,
            } => {
                session_state.on_resumption_update(new_handle, resumable);
            }
            GeminiEvent::GoAway { time_left } => {
                if session_state.on_go_away() == GoAwayDecision::ForwardToClient
                    && !emit_event(event_tx, SessionEvent::GoAway { time_left }).await
                {
                    return LoopStep::Break;
                }
            }
            GeminiEvent::InteractionStatus { status } => {
                session_state.on_interaction_status(status);
            }
            GeminiEvent::AudioChunk {
                mime_type,
                pcm_data,
            } => {
                session_state.on_model_output();
                if !emit_event(
                    event_tx,
                    SessionEvent::AudioOutput {
                        mime_type,
                        pcm_data: Bytes::from(pcm_data),
                    },
                )
                .await
                {
                    return LoopStep::Break;
                }
            }
            GeminiEvent::OutputTranscript { .. } | GeminiEvent::TextDelta { .. } => {
                session_state.on_model_output();
            }
            GeminiEvent::InputTranscript { text } => {
                if !text.trim().is_empty() {
                    session_state.clear_awaiting_greeting();
                    session_state.clear_pending_tool_followup();
                    session_guard.on_user_input();
                }
            }
            GeminiEvent::Interrupted => {
                session_state.on_interrupted();
                session_guard.on_user_input();
                if !emit_event(event_tx, SessionEvent::Interrupted).await {
                    return LoopStep::Break;
                }
            }
            GeminiEvent::TurnComplete => {
                session_state.on_turn_complete();
                if !session_state.has_pending_tool_followup() {
                    session_guard.on_turn_complete(session_state.active_tool_count());
                }
                if !emit_event(event_tx, SessionEvent::TurnComplete).await {
                    return LoopStep::Break;
                }
            }
            GeminiEvent::ToolCall { function_calls } => {
                tool_handles.retain(|_, handle| !handle.is_finished());
                let mut blocked_responses: Vec<FunctionResponsePayload> = Vec::new();

                for call in function_calls {
                    let scheduling =
                        tools.resolve_scheduling(&call.name, session_cfg.thinking_level);
                    let signature = if tools.counts_toward_budget(&call.name) {
                        match session_guard.before_call(&call.name, &call.args) {
                            PreCallDecision::Allow { signature } => Some(signature),
                            PreCallDecision::Block(block) => {
                                tracing::warn!(
                                    tool = %call.name,
                                    reason = block.reason.as_str(),
                                    hard_stop = block.hard_stop,
                                    used = block.tool_calls_used,
                                    max = block.max_tool_calls,
                                    "SessionGuard blocked tool call"
                                );
                                blocked_responses.push(FunctionResponsePayload {
                                    id: call.id,
                                    name: call.name,
                                    response: block.to_response_value(),
                                    scheduling,
                                });
                                continue;
                            }
                        }
                    } else {
                        None
                    };

                    if let Some(policy) = tool_policy {
                        match policy.evaluate(&call.name, &call.args) {
                            PolicyDecision::Allow => {}
                            PolicyDecision::Deny(denial) => {
                                tracing::warn!(
                                    tool = %call.name,
                                    code = denial.code,
                                    "ToolPolicy denied tool call"
                                );
                                if let Some(sig) = signature {
                                    let _ = session_guard.after_call(sig, true, None);
                                }
                                blocked_responses.push(FunctionResponsePayload {
                                    id: call.id,
                                    name: call.name,
                                    response: denial.to_response_value(),
                                    scheduling,
                                });
                                continue;
                            }
                        }
                    }

                    spawn_tool_execution(
                        call,
                        scheduling,
                        signature,
                        tools,
                        session_state,
                        tool_handles,
                        silent_tool_handles,
                        next_silent_run_id,
                        active_tool_meta,
                        tool_done_tx,
                    );
                }

                if !blocked_responses.is_empty()
                    && let Some(tx) = active_tx.as_mut()
                {
                    let any_followup = blocked_responses
                        .iter()
                        .any(|r| expects_model_followup(r.scheduling));
                    if let Err(err) =
                        send_with_timeout(tx.send_tool_response(&blocked_responses)).await
                    {
                        tracing::warn!(error = %err, "Failed to send blocked toolResponse to Gemini");
                        return LoopStep::Reconnect {
                            immediate_first_attempt: false,
                            emit_error_if_unresumable: true,
                        };
                    }
                    session_state.on_tool_response_sent(any_followup);
                }
            }
            GeminiEvent::ToolCallCancellation { ids } => {
                for run_id in session_state.cancel_tools(&ids) {
                    active_tool_meta.remove(&run_id);
                    if let Some(handle) = tool_handles.remove(&run_id) {
                        handle.abort();
                    }
                }
                for raw_id in &ids {
                    let trimmed = raw_id.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    silent_tool_handles.retain(|_, (cid, handle)| {
                        if cid.as_deref() == Some(trimmed) {
                            handle.abort();
                            false
                        } else {
                            true
                        }
                    });
                }
            }
            GeminiEvent::SetupComplete => {}
        }
    }

    if !flush_activity(session_state, event_tx).await {
        return LoopStep::Break;
    }

    if session_state.should_reconnect_for_go_away() {
        return LoopStep::Reconnect {
            immediate_first_attempt: true,
            emit_error_if_unresumable: true,
        };
    }

    LoopStep::Continue
}

#[allow(clippy::too_many_arguments)]
async fn attempt_upstream_reconnect(
    tools: &Arc<ToolRegistry>,
    session_cfg: &mut GeminiSessionConfig,
    session_state: &mut SessionState,
    active_tx: &mut Option<GeminiSender>,
    tool_handles: &mut HashMap<ToolRunId, JoinHandle<()>>,
    silent_tool_handles: &mut HashMap<u64, (Option<String>, JoinHandle<()>)>,
    cmd_rx: &mut mpsc::Receiver<SessionCommand>,
    event_tx: &mpsc::Sender<SessionEvent>,
    shutdown_rx: &mut watch::Receiver<bool>,
    immediate_first_attempt: bool,
) -> ReconnectOutcome {
    let Some(handle) = session_state.begin_reconnect() else {
        return ReconnectOutcome::Aborted;
    };

    abort_all_tools(tool_handles, silent_tool_handles);
    if let Some(mut old_tx) = active_tx.take() {
        let _ = tokio::time::timeout(RECONNECT_CLOSE_TIMEOUT, old_tx.close()).await;
    }

    if !flush_activity(session_state, event_tx).await {
        return ReconnectOutcome::Aborted;
    }

    for (attempt, backoff) in RECONNECT_BACKOFFS.iter().enumerate() {
        if !(attempt == 0 && immediate_first_attempt) {
            let sleep = tokio::time::sleep(*backoff);
            tokio::pin!(sleep);
            loop {
                tokio::select! {
                    biased;
                    _ = wait_for_shutdown(shutdown_rx) => return ReconnectOutcome::Aborted,
                    cmd = cmd_rx.recv() => {
                        match cmd {
                            None | Some(SessionCommand::Stop) => return ReconnectOutcome::Aborted,
                            Some(SessionCommand::ScreenState { active }) => {
                                session_state.set_screen_active(active);
                            }
                            Some(_) => {}
                        }
                    }
                    _ = &mut sleep => break,
                }
            }
        }

        let screen_at_connect = session_state.screen_active();
        let non_blocking_tools = session_cfg
            .thinking_level
            .is_some_and(ThinkingLevel::is_background_thinking);
        let mut reconnect_cfg = session_cfg.clone();
        reconnect_cfg.session_resumption_handle = Some(handle.clone());
        reconnect_cfg.system_instruction = build_effective_system_instruction(
            tools,
            Local::now(),
            reconnect_cfg.proactive_video,
            screen_at_connect,
            non_blocking_tools,
        );

        let connect_fut = client::connect_session(&reconnect_cfg);
        tokio::pin!(connect_fut);

        let connect_res = loop {
            tokio::select! {
                biased;
                _ = wait_for_shutdown(shutdown_rx) => return ReconnectOutcome::Aborted,
                cmd = cmd_rx.recv() => {
                    match cmd {
                        None | Some(SessionCommand::Stop) => return ReconnectOutcome::Aborted,
                        Some(SessionCommand::ScreenState { active }) => {
                            session_state.set_screen_active(active);
                        }
                        Some(_) => {}
                    }
                }
                res = &mut connect_fut => break res,
            }
        };

        match connect_res {
            Ok((mut new_tx, new_rx)) => {
                session_cfg.system_instruction = reconnect_cfg.system_instruction.clone();
                let latest_screen = session_state.screen_active();
                if latest_screen != screen_at_connect {
                    let updated = build_effective_system_instruction(
                        tools,
                        Local::now(),
                        session_cfg.proactive_video,
                        latest_screen,
                        non_blocking_tools,
                    );
                    session_cfg.system_instruction = updated.clone();
                    if let Err(err) =
                        send_with_timeout(new_tx.send_context_update(Some(&updated), None)).await
                    {
                        tracing::warn!(error = %err, "Failed to send post-reconnect screen state contextUpdate");
                    }
                }

                session_state.finish_reconnect();
                if !flush_activity(session_state, event_tx).await {
                    let _ = tokio::time::timeout(CLOSE_TIMEOUT, new_tx.close()).await;
                    return ReconnectOutcome::Aborted;
                }
                return ReconnectOutcome::Reconnected((new_tx, new_rx));
            }
            Err(err) => {
                tracing::warn!(
                    attempt = attempt + 1,
                    error = %err,
                    "Failed to reconnect Gemini Live session"
                );
            }
        }
    }

    let _ = emit_event(
        event_tx,
        SessionEvent::Error {
            message: "Kết nối với trợ lý bị gián đoạn. Bạn vui lòng bấm Bắt đầu lại.".to_string(),
        },
    )
    .await;
    ReconnectOutcome::Aborted
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    use futures_util::{SinkExt, StreamExt};
    use serde_json::{Value, json};
    use tokio::net::TcpListener;
    use tokio::sync::Notify;
    use tokio_tungstenite::accept_async;
    use tokio_tungstenite::tungstenite::Message;
    use tokio_tungstenite::tungstenite::protocol::CloseFrame;
    use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

    use super::*;
    use gemini_live::protocol::{FunctionDeclaration, ThinkingLevel};
    use crate::tool::{BoxFuture, Tool, ToolOutcome};

    fn test_session_config(ws_url: String) -> GeminiSessionConfig {
        GeminiSessionConfig {
            ws_url,
            api_key: "super-secret-gemini-key".to_string(),
            model: "gemini-4-live".to_string(),
            voice: "Aoede".to_string(),
            language_code: None,
            system_instruction: String::new(),
            tool_declarations: Vec::new(),
            thinking_level: None,
            media_resolution: None,
            proactive_video: true,
            enable_session_resumption: true,
            session_resumption_handle: None,
        }
    }

    async fn recv_event(rx: &mut mpsc::Receiver<SessionEvent>) -> SessionEvent {
        tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("timed out waiting for SessionEvent")
            .expect("SessionEvent channel closed unexpectedly")
    }

    struct MockTool {
        name: &'static str,
        busy_label: &'static str,
        err_notice: &'static str,
        fail: bool,
        delay: Duration,
        started_notify: Option<Arc<Notify>>,
        cancelled_flag: Option<Arc<AtomicBool>>,
    }

    struct DropGuard(Arc<AtomicBool>);
    impl Drop for DropGuard {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    impl Tool for MockTool {
        fn name(&self) -> &'static str {
            self.name
        }

        fn declaration(&self) -> FunctionDeclaration {
            FunctionDeclaration {
                name: self.name.to_string(),
                description: "mock tool".to_string(),
                parameters: json!({ "type": "object", "properties": {} }),
            }
        }

        fn busy_status_text(&self) -> &str {
            self.busy_label
        }

        fn error_notice_text(&self) -> &str {
            self.err_notice
        }

        fn execute<'a>(&'a self, _args: &'a Value) -> BoxFuture<'a, ToolOutcome> {
            let fail = self.fail;
            let delay = self.delay;
            let started_notify = self.started_notify.clone();
            let cancelled_flag = self.cancelled_flag.clone();
            Box::pin(async move {
                let guard = cancelled_flag.map(DropGuard);
                if let Some(notify) = started_notify {
                    notify.notify_one();
                }
                if !delay.is_zero() {
                    tokio::time::sleep(delay).await;
                }
                if let Some(g) = guard {
                    std::mem::forget(g);
                }
                if fail {
                    ToolOutcome::err("boom")
                } else {
                    ToolOutcome::ok(json!({ "ok": true }))
                }
            })
        }
    }

    #[test]
    fn video_mime_and_bytes_validation() {
        assert_eq!(normalize_video_mime_type(" IMAGE/JPEG "), Some("image/jpeg"));
        assert_eq!(normalize_video_mime_type("image/png"), Some("image/png"));
        assert_eq!(normalize_video_mime_type("Image/WebP"), Some("image/webp"));
        assert_eq!(normalize_video_mime_type("image/gif"), None);

        assert_eq!(
            validate_video_frame_bytes("image/jpeg", b"123"),
            Ok("image/jpeg")
        );
        assert!(validate_video_frame_bytes("image/gif", b"123").is_err());
        assert!(validate_video_frame_bytes("image/jpeg", b"").is_err());

        let oversized = vec![0u8; MAX_VIDEO_FRAME_BYTES + 1];
        assert!(validate_video_frame_bytes("image/jpeg", &oversized).is_err());
    }

    #[tokio::test]
    async fn happy_path_end_to_end() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let ws = accept_async(stream).await.unwrap();
            let (mut write, mut read) = ws.split();

            let setup: Value =
                serde_json::from_str(read.next().await.unwrap().unwrap().to_text().unwrap())
                    .unwrap();
            assert_eq!(setup["setup"]["model"], "models/gemini-4-live");
            assert_eq!(
                setup["setup"]["generationConfig"]["speechConfig"]["voiceConfig"]["prebuiltVoiceConfig"]
                    ["voiceName"],
                "Puck"
            );

            write
                .send(Message::text(json!({ "setupComplete": {} }).to_string()))
                .await
                .unwrap();

            let audio_msg: Value =
                serde_json::from_str(read.next().await.unwrap().unwrap().to_text().unwrap())
                    .unwrap();
            assert_eq!(
                audio_msg["realtimeInput"]["audio"]["mimeType"],
                "audio/pcm;rate=16000"
            );

            let video_msg: Value =
                serde_json::from_str(read.next().await.unwrap().unwrap().to_text().unwrap())
                    .unwrap();
            assert_eq!(video_msg["realtimeInput"]["video"]["mimeType"], "image/jpeg");

            let end_msg: Value =
                serde_json::from_str(read.next().await.unwrap().unwrap().to_text().unwrap())
                    .unwrap();
            assert_eq!(end_msg["realtimeInput"]["audioStreamEnd"], true);

            let text_msg: Value =
                serde_json::from_str(read.next().await.unwrap().unwrap().to_text().unwrap())
                    .unwrap();
            assert_eq!(text_msg["realtimeInput"]["text"], "Xin chào");

            write
                .send(Message::text(
                    json!({
                        "serverContent": {
                            "inputTranscription": { "text": "Xin chào" },
                            "outputTranscription": { "text": "Chào bạn" },
                            "modelTurn": {
                                "parts": [{
                                    "inlineData": {
                                        "mimeType": "audio/pcm;rate=24000",
                                        "data": STANDARD.encode(b"\x01\x02")
                                    }
                                }]
                            },
                            "interrupted": true,
                            "turnComplete": true
                        }
                    })
                    .to_string(),
                ))
                .await
                .unwrap();

            // Wait for client close
            while let Some(Ok(msg)) = read.next().await {
                if matches!(msg, Message::Close(_)) {
                    break;
                }
            }
        });

        let cfg = test_session_config(format!("ws://{addr}"));
        let tools = Arc::new(ToolRegistry::new());
        let (handle, mut rx, join) = spawn_session(
            cfg,
            tools,
            StartSessionOptions {
                voice_override: Some("  Puck  ".to_string()),
                initial_screen_active: true,
                greet_on_connect: false,
                ..Default::default()
            },
        );

        assert_eq!(
            recv_event(&mut rx).await,
            SessionEvent::Ready {
                model: "gemini-4-live".to_string(),
                voice: "Puck".to_string(),
                web_search_enabled: false,
            }
        );

        assert!(handle.try_send_audio_pcm(Bytes::from_static(b"\x10\x20")));
        // Invalid/oversized frames are ignored cleanly without tearing down session
        assert!(handle.try_send_video_frame("image/gif", Bytes::from_static(b"bad")));
        assert!(handle.try_send_video_frame(
            "image/jpeg",
            Bytes::from(vec![0u8; MAX_VIDEO_FRAME_BYTES + 1])
        ));
        assert!(handle.try_send_video_frame("image/jpeg", Bytes::from_static(b"jpeg-bytes")));
        handle.send_audio_stream_end().await.unwrap();
        handle.send_text("  Xin chào  ".to_string()).await.unwrap();

        let mut saw_interrupted = false;
        let mut saw_audio = false;
        let mut saw_turn_complete = false;

        for _ in 0..3 {
            match recv_event(&mut rx).await {
                SessionEvent::Interrupted => saw_interrupted = true,
                SessionEvent::AudioOutput {
                    mime_type,
                    pcm_data,
                } => {
                    assert_eq!(mime_type, "audio/pcm;rate=24000");
                    assert_eq!(pcm_data, Bytes::from_static(b"\x01\x02"));
                    saw_audio = true;
                }
                SessionEvent::TurnComplete => saw_turn_complete = true,
                other => panic!("unexpected event: {other:?}"),
            }
        }
        assert!(saw_interrupted && saw_audio && saw_turn_complete);

        handle.request_stop();
        assert_eq!(recv_event(&mut rx).await, SessionEvent::Stopped);
        join.await.unwrap();
        server.await.unwrap();
    }

    #[tokio::test]
    async fn tool_lifecycle_scheduling_failure_and_cancellation() {
        for thinking_level in [None, Some(ThinkingLevel::Low)] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();

            let slow_started = Arc::new(Notify::new());
            let slow_cancelled = Arc::new(AtomicBool::new(false));
            let slow_started_srv = Arc::clone(&slow_started);

            let server = tokio::spawn(async move {
                let (stream, _) = listener.accept().await.unwrap();
                let ws = accept_async(stream).await.unwrap();
                let (mut write, mut read) = ws.split();

                let setup: Value =
                    serde_json::from_str(read.next().await.unwrap().unwrap().to_text().unwrap())
                        .unwrap();
                let decls = setup["setup"]["tools"][0]["functionDeclarations"]
                    .as_array()
                    .unwrap();
                let expected_behavior = if thinking_level.is_some() {
                    "NON_BLOCKING"
                } else {
                    "BLOCKING"
                };
                assert!(decls.iter().all(|d| d["behavior"] == expected_behavior));
                write
                    .send(Message::text(json!({ "setupComplete": {} }).to_string()))
                    .await
                    .unwrap();

                // 1. Success tool call
                write
                    .send(Message::text(
                        json!({
                            "toolCall": {
                                "functionCalls": [{
                                    "id": "c-ok",
                                    "name": "ok_tool",
                                    "args": {}
                                }]
                            }
                        })
                        .to_string(),
                    ))
                    .await
                    .unwrap();

                let resp_ok: Value =
                    serde_json::from_str(read.next().await.unwrap().unwrap().to_text().unwrap())
                        .unwrap();
                assert_eq!(resp_ok["toolResponse"]["functionResponses"][0]["id"], "c-ok");
                assert!(
                    resp_ok["toolResponse"]["functionResponses"][0]
                        .get("scheduling")
                        .is_none()
                );

                // 2. Failing tool call
                write
                    .send(Message::text(
                        json!({
                            "toolCall": {
                                "functionCalls": [{
                                    "id": "c-fail",
                                    "name": "fail_tool",
                                    "args": {}
                                }]
                            }
                        })
                        .to_string(),
                    ))
                    .await
                    .unwrap();

                let resp_fail: Value =
                    serde_json::from_str(read.next().await.unwrap().unwrap().to_text().unwrap())
                        .unwrap();
                assert_eq!(
                    resp_fail["toolResponse"]["functionResponses"][0]["id"],
                    "c-fail"
                );
                assert_eq!(
                    resp_fail["toolResponse"]["functionResponses"][0]["response"]["error"],
                    "boom"
                );

                // 3. Cancellable slow tool call
                write
                    .send(Message::text(
                        json!({
                            "toolCall": {
                                "functionCalls": [{
                                    "id": "c-slow",
                                    "name": "slow_tool",
                                    "args": {}
                                }]
                            }
                        })
                        .to_string(),
                    ))
                    .await
                    .unwrap();

                slow_started_srv.notified().await;
                write
                    .send(Message::text(
                        json!({
                            "toolCallCancellation": {
                                "ids": ["c-slow"]
                            }
                        })
                        .to_string(),
                    ))
                    .await
                    .unwrap();

                while let Some(Ok(msg)) = read.next().await {
                    if matches!(msg, Message::Close(_)) {
                        break;
                    }
                }
            });

            let mut cfg = test_session_config(format!("ws://{addr}"));
            cfg.thinking_level = thinking_level;

            let mut reg = ToolRegistry::new();
            reg.register(MockTool {
                name: "ok_tool",
                busy_label: "Đang chạy ok_tool...",
                err_notice: "err",
                fail: false,
                delay: Duration::ZERO,
                started_notify: None,
                cancelled_flag: None,
            })
            .unwrap();
            reg.register(MockTool {
                name: "fail_tool",
                busy_label: "Đang chạy fail_tool...",
                err_notice: "Lỗi công cụ!",
                fail: true,
                delay: Duration::ZERO,
                started_notify: None,
                cancelled_flag: None,
            })
            .unwrap();
            reg.register(MockTool {
                name: "slow_tool",
                busy_label: "Đang chạy slow_tool...",
                err_notice: "err",
                fail: false,
                delay: Duration::from_secs(10),
                started_notify: Some(slow_started),
                cancelled_flag: Some(Arc::clone(&slow_cancelled)),
            })
            .unwrap();

            let (handle, mut rx, join) = spawn_session(
                cfg,
                Arc::new(reg),
                StartSessionOptions {
                    greet_on_connect: false,
                    ..Default::default()
                },
            );

            assert!(matches!(recv_event(&mut rx).await, SessionEvent::Ready { .. }));

            assert_eq!(
                recv_event(&mut rx).await,
                SessionEvent::Activity(ServerActivity::tool_running(
                    "ok_tool",
                    "Đang chạy ok_tool..."
                ))
            );
            assert_eq!(
                recv_event(&mut rx).await,
                SessionEvent::Activity(ServerActivity::idle())
            );

            assert_eq!(
                recv_event(&mut rx).await,
                SessionEvent::Activity(ServerActivity::tool_running(
                    "fail_tool",
                    "Đang chạy fail_tool..."
                ))
            );
            assert_eq!(
                recv_event(&mut rx).await,
                SessionEvent::ToolError {
                    tool: "fail_tool".to_string(),
                    message: "Lỗi công cụ!".to_string(),
                }
            );
            assert_eq!(
                recv_event(&mut rx).await,
                SessionEvent::Activity(ServerActivity::idle())
            );

            assert_eq!(
                recv_event(&mut rx).await,
                SessionEvent::Activity(ServerActivity::tool_running(
                    "slow_tool",
                    "Đang chạy slow_tool..."
                ))
            );
            assert_eq!(
                recv_event(&mut rx).await,
                SessionEvent::Activity(ServerActivity::idle())
            );

            tokio::time::sleep(Duration::from_millis(20)).await;
            assert!(slow_cancelled.load(Ordering::SeqCst));

            handle.request_stop();
            assert_eq!(recv_event(&mut rx).await, SessionEvent::Stopped);
            join.await.unwrap();
            server.await.unwrap();
        }
    }

    #[tokio::test]
    async fn screen_state_change_sends_context_update_and_deduplicates() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let done = Arc::new(Notify::new());
        let done_srv = Arc::clone(&done);

        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let ws = accept_async(stream).await.unwrap();
            let (mut write, mut read) = ws.split();

            let _setup = read.next().await.unwrap().unwrap();
            write
                .send(Message::text(json!({ "setupComplete": {} }).to_string()))
                .await
                .unwrap();

            let ctx_msg: Value =
                serde_json::from_str(read.next().await.unwrap().unwrap().to_text().unwrap())
                    .unwrap();
            let inst = ctx_msg["contextUpdate"]["systemInstruction"]["parts"][0]["text"]
                .as_str()
                .unwrap();
            assert!(inst.contains("ĐANG TẮT"));

            let text_msg: Value =
                serde_json::from_str(read.next().await.unwrap().unwrap().to_text().unwrap())
                    .unwrap();
            assert_eq!(text_msg["realtimeInput"]["text"], "after-dedup");
            done_srv.notify_one();

            while let Some(Ok(msg)) = read.next().await {
                if matches!(msg, Message::Close(_)) {
                    break;
                }
            }
        });

        let cfg = test_session_config(format!("ws://{addr}"));
        let (handle, mut rx, join) = spawn_session(
            cfg,
            Arc::new(ToolRegistry::new()),
            StartSessionOptions {
                voice_override: None,
                initial_screen_active: true,
                greet_on_connect: false,
                ..Default::default()
            },
        );

        assert!(matches!(recv_event(&mut rx).await, SessionEvent::Ready { .. }));

        // Duplicate `true` is ignored; `false` sends contextUpdate; duplicate `false` is ignored
        handle.send_screen_state(true).await.unwrap();
        handle.send_screen_state(false).await.unwrap();
        handle.send_screen_state(false).await.unwrap();
        handle.send_text("after-dedup".to_string()).await.unwrap();

        done.notified().await;
        handle.request_stop();
        assert_eq!(recv_event(&mut rx).await, SessionEvent::Stopped);
        join.await.unwrap();
        server.await.unwrap();
    }

    #[tokio::test]
    async fn session_resumption_on_go_away_and_unexpected_close_and_disabled_go_away() {
        // 1. GoAway with resumption enabled -> reconnects with handle and delivers text on conn #2
        {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let done = Arc::new(Notify::new());
            let done_srv = Arc::clone(&done);

            let server = tokio::spawn(async move {
                // Connection 1
                let (s1, _) = listener.accept().await.unwrap();
                let ws1 = accept_async(s1).await.unwrap();
                let (mut w1, mut r1) = ws1.split();
                let _setup1 = r1.next().await.unwrap().unwrap();
                w1.send(Message::text(
                    json!({
                        "setupComplete": {},
                        "sessionResumptionUpdate": {
                            "newHandle": "resume-token-1",
                            "resumable": true
                        }
                    })
                    .to_string(),
                ))
                .await
                .unwrap();

                w1.send(Message::text(
                    json!({ "goAway": { "timeLeft": "5s" } }).to_string(),
                ))
                .await
                .unwrap();

                // Connection 2
                let (s2, _) = listener.accept().await.unwrap();
                let ws2 = accept_async(s2).await.unwrap();
                let (mut w2, mut r2) = ws2.split();
                let setup2: Value =
                    serde_json::from_str(r2.next().await.unwrap().unwrap().to_text().unwrap())
                        .unwrap();
                assert_eq!(
                    setup2["setup"]["sessionResumption"]["handle"],
                    "resume-token-1"
                );
                w2.send(Message::text(json!({ "setupComplete": {} }).to_string()))
                    .await
                    .unwrap();

                let text_msg: Value =
                    serde_json::from_str(r2.next().await.unwrap().unwrap().to_text().unwrap())
                        .unwrap();
                assert_eq!(text_msg["realtimeInput"]["text"], "on-conn-2");
                done_srv.notify_one();

                while let Some(Ok(msg)) = r2.next().await {
                    if matches!(msg, Message::Close(_)) {
                        break;
                    }
                }
            });

            let cfg = test_session_config(format!("ws://{addr}"));
            let (handle, mut rx, join) = spawn_session(
                cfg,
                Arc::new(ToolRegistry::new()),
                StartSessionOptions {
                    greet_on_connect: false,
                    ..Default::default()
                },
            );

            assert!(matches!(recv_event(&mut rx).await, SessionEvent::Ready { .. }));
            assert_eq!(
                recv_event(&mut rx).await,
                SessionEvent::Activity(ServerActivity::reconnecting())
            );
            assert_eq!(
                recv_event(&mut rx).await,
                SessionEvent::Activity(ServerActivity::idle())
            );

            handle.send_text("on-conn-2".to_string()).await.unwrap();
            done.notified().await;
            handle.request_stop();
            assert_eq!(recv_event(&mut rx).await, SessionEvent::Stopped);
            join.await.unwrap();
            server.await.unwrap();
        }

        // 2. Unexpected upstream close -> reconnects with handle
        {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let done = Arc::new(Notify::new());
            let done_srv = Arc::clone(&done);

            let server = tokio::spawn(async move {
                let (s1, _) = listener.accept().await.unwrap();
                let ws1 = accept_async(s1).await.unwrap();
                let (mut w1, mut r1) = ws1.split();
                let _setup1 = r1.next().await.unwrap().unwrap();
                w1.send(Message::text(
                    json!({
                        "setupComplete": {},
                        "sessionResumptionUpdate": {
                            "newHandle": "resume-token-2",
                            "resumable": true
                        }
                    })
                    .to_string(),
                ))
                .await
                .unwrap();
                w1.send(Message::Close(None)).await.unwrap();

                let (s2, _) = listener.accept().await.unwrap();
                let ws2 = accept_async(s2).await.unwrap();
                let (mut w2, mut r2) = ws2.split();
                let setup2: Value =
                    serde_json::from_str(r2.next().await.unwrap().unwrap().to_text().unwrap())
                        .unwrap();
                assert_eq!(
                    setup2["setup"]["sessionResumption"]["handle"],
                    "resume-token-2"
                );
                w2.send(Message::text(json!({ "setupComplete": {} }).to_string()))
                    .await
                    .unwrap();

                let text_msg: Value =
                    serde_json::from_str(r2.next().await.unwrap().unwrap().to_text().unwrap())
                        .unwrap();
                assert_eq!(text_msg["realtimeInput"]["text"], "after-drop");
                done_srv.notify_one();

                while let Some(Ok(msg)) = r2.next().await {
                    if matches!(msg, Message::Close(_)) {
                        break;
                    }
                }
            });

            let cfg = test_session_config(format!("ws://{addr}"));
            let (handle, mut rx, join) = spawn_session(
                cfg,
                Arc::new(ToolRegistry::new()),
                StartSessionOptions {
                    greet_on_connect: false,
                    ..Default::default()
                },
            );

            assert!(matches!(recv_event(&mut rx).await, SessionEvent::Ready { .. }));
            assert_eq!(
                recv_event(&mut rx).await,
                SessionEvent::Activity(ServerActivity::reconnecting())
            );
            assert_eq!(
                recv_event(&mut rx).await,
                SessionEvent::Activity(ServerActivity::idle())
            );

            handle.send_text("after-drop".to_string()).await.unwrap();
            done.notified().await;
            handle.request_stop();
            assert_eq!(recv_event(&mut rx).await, SessionEvent::Stopped);
            join.await.unwrap();
            server.await.unwrap();
        }

        // 3. GoAway forwarded when resumption is disabled
        {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();

            let server = tokio::spawn(async move {
                let (s, _) = listener.accept().await.unwrap();
                let ws = accept_async(s).await.unwrap();
                let (mut w, mut r) = ws.split();
                let _setup = r.next().await.unwrap().unwrap();
                w.send(Message::text(json!({ "setupComplete": {} }).to_string()))
                    .await
                    .unwrap();
                w.send(Message::text(
                    json!({ "goAway": { "timeLeft": "3s" } }).to_string(),
                ))
                .await
                .unwrap();

                while let Some(Ok(msg)) = r.next().await {
                    if matches!(msg, Message::Close(_)) {
                        break;
                    }
                }
            });

            let mut cfg = test_session_config(format!("ws://{addr}"));
            cfg.enable_session_resumption = false;
            let (handle, mut rx, join) = spawn_session(
                cfg,
                Arc::new(ToolRegistry::new()),
                StartSessionOptions {
                    greet_on_connect: false,
                    ..Default::default()
                },
            );

            assert!(matches!(recv_event(&mut rx).await, SessionEvent::Ready { .. }));
            assert_eq!(
                recv_event(&mut rx).await,
                SessionEvent::GoAway {
                    time_left: Some("3s".to_string()),
                }
            );

            handle.request_stop();
            assert_eq!(recv_event(&mut rx).await, SessionEvent::Stopped);
            join.await.unwrap();
            server.await.unwrap();
        }
    }

    #[tokio::test]
    async fn early_stop_during_pending_connect_and_handshake_failure() {
        // 1. Early stop during pending connect emits Stopped without Error
        {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();

            let server = tokio::spawn(async move {
                let (stream, _) = listener.accept().await.unwrap();
                let ws = accept_async(stream).await.unwrap();
                let (_w, mut r) = ws.split();
                // Read setup but never send setupComplete; wait for client disconnect
                while let Some(Ok(_)) = r.next().await {}
            });

            let cfg = test_session_config(format!("ws://{addr}"));
            let (handle, mut rx, join) =
                spawn_session(cfg, Arc::new(ToolRegistry::new()), StartSessionOptions::default());

            tokio::time::sleep(Duration::from_millis(30)).await;
            handle.request_stop();

            assert_eq!(recv_event(&mut rx).await, SessionEvent::Stopped);
            join.await.unwrap();
            server.await.unwrap();
        }

        // 2. Upstream handshake failure emits Error (without leaking API key) followed by Stopped
        {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();

            let server = tokio::spawn(async move {
                let (stream, _) = listener.accept().await.unwrap();
                let ws = accept_async(stream).await.unwrap();
                let (mut w, mut r) = ws.split();
                let _setup = r.next().await.unwrap().unwrap();
                w.send(Message::Close(Some(CloseFrame {
                    code: CloseCode::Policy,
                    reason: "invalid api key".into(),
                })))
                .await
                .unwrap();
            });

            let cfg = test_session_config(format!("ws://{addr}"));
            let api_key = cfg.api_key.clone();
            let (_handle, mut rx, join) =
                spawn_session(cfg, Arc::new(ToolRegistry::new()), StartSessionOptions::default());

            match recv_event(&mut rx).await {
                SessionEvent::Error { message } => {
                    assert!(!message.contains(&api_key));
                    assert!(message.contains("Không thể kết nối"));
                }
                other => panic!("expected Error event, got {other:?}"),
            }
            assert_eq!(recv_event(&mut rx).await, SessionEvent::Stopped);
            join.await.unwrap();
            server.await.unwrap();
        }
    }

    #[tokio::test]
    async fn proactive_greeting_sent_on_initial_connect_and_skipped_on_reconnect() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let done = Arc::new(Notify::new());
        let done_srv = Arc::clone(&done);

        let server = tokio::spawn(async move {
            // Connection 1
            let (s1, _) = listener.accept().await.unwrap();
            let ws1 = accept_async(s1).await.unwrap();
            let (mut w1, mut r1) = ws1.split();
            let _setup1 = r1.next().await.unwrap().unwrap();
            w1.send(Message::text(
                json!({
                    "setupComplete": {},
                    "sessionResumptionUpdate": {
                        "newHandle": "resume-greet-1",
                        "resumable": true
                    }
                })
                .to_string(),
            ))
            .await
            .unwrap();

            let greet_msg: Value =
                serde_json::from_str(r1.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
            assert_eq!(greet_msg["realtimeInput"]["text"], INITIAL_GREETING_TRIGGER);

            w1.send(Message::text(
                json!({
                    "serverContent": {
                        "outputTranscription": { "text": "Chào buổi trưa bạn!" },
                        "modelTurn": {
                            "parts": [{
                                "inlineData": {
                                    "mimeType": "audio/pcm;rate=24000",
                                    "data": STANDARD.encode(b"\x03\x04")
                                }
                            }]
                        },
                        "turnComplete": true
                    }
                })
                .to_string(),
            ))
            .await
            .unwrap();

            w1.send(Message::text(
                json!({ "goAway": { "timeLeft": "5s" } }).to_string(),
            ))
            .await
            .unwrap();

            // Connection 2
            let (s2, _) = listener.accept().await.unwrap();
            let ws2 = accept_async(s2).await.unwrap();
            let (mut w2, mut r2) = ws2.split();
            let setup2: Value =
                serde_json::from_str(r2.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
            assert_eq!(
                setup2["setup"]["sessionResumption"]["handle"],
                "resume-greet-1"
            );
            w2.send(Message::text(json!({ "setupComplete": {} }).to_string()))
                .await
                .unwrap();

            let text_msg: Value =
                serde_json::from_str(r2.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
            assert_eq!(text_msg["realtimeInput"]["text"], "Sau khi kết nối lại");
            done_srv.notify_one();

            while let Some(Ok(msg)) = r2.next().await {
                if matches!(msg, Message::Close(_)) {
                    break;
                }
            }
        });

        let cfg = test_session_config(format!("ws://{addr}"));
        let (handle, mut rx, join) = spawn_session(
            cfg,
            Arc::new(ToolRegistry::new()),
            StartSessionOptions {
                greet_on_connect: true,
                ..Default::default()
            },
        );

        assert!(matches!(recv_event(&mut rx).await, SessionEvent::Ready { .. }));

        let mut saw_audio = false;
        let mut saw_turn_complete = false;
        for _ in 0..2 {
            match recv_event(&mut rx).await {
                SessionEvent::AudioOutput {
                    mime_type,
                    pcm_data,
                } => {
                    assert_eq!(mime_type, "audio/pcm;rate=24000");
                    assert_eq!(pcm_data, Bytes::from_static(b"\x03\x04"));
                    saw_audio = true;
                }
                SessionEvent::TurnComplete => saw_turn_complete = true,
                other => panic!("unexpected event: {other:?}"),
            }
        }
        assert!(saw_audio && saw_turn_complete);

        assert_eq!(
            recv_event(&mut rx).await,
            SessionEvent::Activity(ServerActivity::reconnecting())
        );
        assert_eq!(
            recv_event(&mut rx).await,
            SessionEvent::Activity(ServerActivity::idle())
        );

        handle
            .send_text("Sau khi kết nối lại".to_string())
            .await
            .unwrap();
        done.notified().await;
        handle.request_stop();
        assert_eq!(recv_event(&mut rx).await, SessionEvent::Stopped);
        join.await.unwrap();
        server.await.unwrap();
    }

    #[tokio::test]
    async fn silent_tool_executes_without_busy_activity_or_tool_error() {
        use gemini_live::protocol::FunctionResponseScheduling;
        use tokio::sync::broadcast;

        const SILENT_STATE_TOOL_NAME: &str = "silent_state";

        struct MockSilentTool {
            tx: broadcast::Sender<String>,
        }

        impl Tool for MockSilentTool {
            fn name(&self) -> &'static str {
                SILENT_STATE_TOOL_NAME
            }

            fn declaration(&self) -> FunctionDeclaration {
                FunctionDeclaration {
                    name: SILENT_STATE_TOOL_NAME.to_string(),
                    description: "mock silent state tool".to_string(),
                    parameters: json!({
                        "type": "object",
                        "properties": {
                            "mode": { "type": "string" }
                        },
                        "required": ["mode"]
                    }),
                }
            }

            fn response_scheduling(&self) -> FunctionResponseScheduling {
                FunctionResponseScheduling::Silent
            }

            fn reports_busy_activity(&self) -> bool {
                false
            }

            fn execute<'a>(&'a self, args: &'a Value) -> BoxFuture<'a, ToolOutcome> {
                Box::pin(async move {
                    match args.get("mode").and_then(Value::as_str) {
                        Some("happy") => {
                            let _ = self.tx.send("happy".to_string());
                            ToolOutcome::ok(json!({ "ok": true }))
                        }
                        other => ToolOutcome::err(format!("invalid mode: {other:?}")),
                    }
                })
            }
        }

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let ws = accept_async(stream).await.unwrap();
            let (mut write, mut read) = ws.split();

            let _setup = read.next().await.unwrap().unwrap();
            write
                .send(Message::text(json!({ "setupComplete": {} }).to_string()))
                .await
                .unwrap();

            // 1. Valid silent tool call
            write
                .send(Message::text(
                    json!({
                        "toolCall": {
                            "functionCalls": [{
                                "id": "s-ok",
                                "name": SILENT_STATE_TOOL_NAME,
                                "args": { "mode": "happy" }
                            }]
                        }
                    })
                    .to_string(),
                ))
                .await
                .unwrap();

            let resp_ok: Value =
                serde_json::from_str(read.next().await.unwrap().unwrap().to_text().unwrap())
                    .unwrap();
            assert_eq!(resp_ok["toolResponse"]["functionResponses"][0]["id"], "s-ok");
            assert_eq!(
                resp_ok["toolResponse"]["functionResponses"][0]["scheduling"],
                "SILENT"
            );
            assert_eq!(
                resp_ok["toolResponse"]["functionResponses"][0]["response"]["ok"],
                true
            );

            // 2. Failing silent tool call (invalid mode)
            write
                .send(Message::text(
                    json!({
                        "toolCall": {
                            "functionCalls": [{
                                "id": "s-fail",
                                "name": SILENT_STATE_TOOL_NAME,
                                "args": { "mode": "unknown_mood" }
                            }]
                        }
                    })
                    .to_string(),
                ))
                .await
                .unwrap();

            let resp_fail: Value =
                serde_json::from_str(read.next().await.unwrap().unwrap().to_text().unwrap())
                    .unwrap();
            assert_eq!(
                resp_fail["toolResponse"]["functionResponses"][0]["id"],
                "s-fail"
            );
            assert_eq!(
                resp_fail["toolResponse"]["functionResponses"][0]["scheduling"],
                "SILENT"
            );
            assert!(
                resp_fail["toolResponse"]["functionResponses"][0]["response"]
                    .get("error")
                    .is_some()
            );

            while let Some(Ok(msg)) = read.next().await {
                if matches!(msg, Message::Close(_)) {
                    break;
                }
            }
        });

        let cfg = test_session_config(format!("ws://{addr}"));
        let (state_tx, mut state_rx) = broadcast::channel(8);
        let mut reg = ToolRegistry::new();
        reg.register(MockSilentTool { tx: state_tx }).unwrap();

        assert_eq!(
            reg.resolve_scheduling(SILENT_STATE_TOOL_NAME, None),
            Some(FunctionResponseScheduling::Silent)
        );

        let (handle, mut rx, join) = spawn_session(
            cfg,
            Arc::new(reg),
            StartSessionOptions {
                greet_on_connect: false,
                ..Default::default()
            },
        );

        assert!(matches!(recv_event(&mut rx).await, SessionEvent::Ready { .. }));

        // Wait until state_rx receives the valid event, then give failure response time to flush.
        let mode = tokio::time::timeout(Duration::from_secs(2), state_rx.recv())
            .await
            .expect("timed out waiting for silent state event")
            .expect("state_rx closed");
        assert_eq!(mode, "happy");
        tokio::time::sleep(Duration::from_millis(50)).await;

        handle.request_stop();
        // Next event must be Stopped: zero Activity(ToolRunning) and zero ToolError emitted.
        assert_eq!(
            recv_event(&mut rx).await,
            SessionEvent::Stopped,
            "silent tool must not emit Activity or ToolError"
        );

        join.await.unwrap();
        server.await.unwrap();
    }

    #[tokio::test]
    async fn post_action_frame_ordering_and_screen_active_privacy() {
        struct VisualTool {
            name: &'static str,
            mime_type: &'static str,
            frame: Bytes,
        }

        impl Tool for VisualTool {
            fn name(&self) -> &'static str {
                self.name
            }

            fn declaration(&self) -> FunctionDeclaration {
                FunctionDeclaration {
                    name: self.name.to_string(),
                    description: "visual tool".to_string(),
                    parameters: json!({ "type": "object", "properties": {} }),
                }
            }

            fn execute<'a>(&'a self, _args: &'a Value) -> BoxFuture<'a, ToolOutcome> {
                let mime = self.mime_type;
                let frame = self.frame.clone();
                Box::pin(async move {
                    ToolOutcome::ok(json!({ "ok": true })).with_post_action_frame(mime, frame)
                })
            }
        }

        // Case 1: screen_active == true -> frame sent strictly before toolResponse
        {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();

            let server = tokio::spawn(async move {
                let (stream, _) = listener.accept().await.unwrap();
                let ws = accept_async(stream).await.unwrap();
                let (mut write, mut read) = ws.split();

                let _setup = read.next().await.unwrap().unwrap();
                write
                    .send(Message::text(json!({ "setupComplete": {} }).to_string()))
                    .await
                    .unwrap();

                // 1. Valid frame
                write
                    .send(Message::text(
                        json!({
                            "toolCall": {
                                "functionCalls": [{
                                    "id": "v-1",
                                    "name": "valid_visual",
                                    "args": {}
                                }]
                            }
                        })
                        .to_string(),
                    ))
                    .await
                    .unwrap();

                let first: Value =
                    serde_json::from_str(read.next().await.unwrap().unwrap().to_text().unwrap())
                        .unwrap();
                assert_eq!(first["realtimeInput"]["video"]["mimeType"], "image/jpeg");
                assert_eq!(
                    first["realtimeInput"]["video"]["data"],
                    STANDARD.encode(b"post-frame")
                );

                let second: Value =
                    serde_json::from_str(read.next().await.unwrap().unwrap().to_text().unwrap())
                        .unwrap();
                assert_eq!(second["toolResponse"]["functionResponses"][0]["id"], "v-1");

                // 2. Invalid MIME frame -> skipped cleanly, toolResponse still arrives
                write
                    .send(Message::text(
                        json!({
                            "toolCall": {
                                "functionCalls": [{
                                    "id": "v-bad",
                                    "name": "bad_visual",
                                    "args": {}
                                }]
                            }
                        })
                        .to_string(),
                    ))
                    .await
                    .unwrap();

                let bad_resp: Value =
                    serde_json::from_str(read.next().await.unwrap().unwrap().to_text().unwrap())
                        .unwrap();
                assert_eq!(
                    bad_resp["toolResponse"]["functionResponses"][0]["id"],
                    "v-bad"
                );

                // 3. Oversized frame -> skipped cleanly, toolResponse still arrives
                write
                    .send(Message::text(
                        json!({
                            "toolCall": {
                                "functionCalls": [{
                                    "id": "v-big",
                                    "name": "big_visual",
                                    "args": {}
                                }]
                            }
                        })
                        .to_string(),
                    ))
                    .await
                    .unwrap();

                let big_resp: Value =
                    serde_json::from_str(read.next().await.unwrap().unwrap().to_text().unwrap())
                        .unwrap();
                assert_eq!(
                    big_resp["toolResponse"]["functionResponses"][0]["id"],
                    "v-big"
                );

                while let Some(Ok(msg)) = read.next().await {
                    if matches!(msg, Message::Close(_)) {
                        break;
                    }
                }
            });

            let mut reg = ToolRegistry::new();
            reg.register(VisualTool {
                name: "valid_visual",
                mime_type: "IMAGE/JPEG",
                frame: Bytes::from_static(b"post-frame"),
            })
            .unwrap();
            reg.register(VisualTool {
                name: "bad_visual",
                mime_type: "image/gif",
                frame: Bytes::from_static(b"bad"),
            })
            .unwrap();
            reg.register(VisualTool {
                name: "big_visual",
                mime_type: "image/jpeg",
                frame: Bytes::from(vec![0u8; MAX_VIDEO_FRAME_BYTES + 1]),
            })
            .unwrap();

            let (handle, mut rx, join) = spawn_session(
                test_session_config(format!("ws://{addr}")),
                Arc::new(reg),
                StartSessionOptions {
                    initial_screen_active: true,
                    greet_on_connect: false,
                    ..Default::default()
                },
            );

            assert!(matches!(recv_event(&mut rx).await, SessionEvent::Ready { .. }));
            for _ in 0..3 {
                assert!(matches!(
                    recv_event(&mut rx).await,
                    SessionEvent::Activity(_)
                ));
                assert_eq!(
                    recv_event(&mut rx).await,
                    SessionEvent::Activity(ServerActivity::idle())
                );
            }

            handle.request_stop();
            assert_eq!(recv_event(&mut rx).await, SessionEvent::Stopped);
            join.await.unwrap();
            server.await.unwrap();
        }

        // Case 2: screen_active == false -> frame suppressed, toolResponse still sent
        {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();

            let server = tokio::spawn(async move {
                let (stream, _) = listener.accept().await.unwrap();
                let ws = accept_async(stream).await.unwrap();
                let (mut write, mut read) = ws.split();

                let _setup = read.next().await.unwrap().unwrap();
                write
                    .send(Message::text(json!({ "setupComplete": {} }).to_string()))
                    .await
                    .unwrap();

                write
                    .send(Message::text(
                        json!({
                            "toolCall": {
                                "functionCalls": [{
                                    "id": "v-off",
                                    "name": "valid_visual",
                                    "args": {}
                                }]
                            }
                        })
                        .to_string(),
                    ))
                    .await
                    .unwrap();

                let msg: Value =
                    serde_json::from_str(read.next().await.unwrap().unwrap().to_text().unwrap())
                        .unwrap();
                assert!(msg.get("realtimeInput").is_none());
                assert_eq!(msg["toolResponse"]["functionResponses"][0]["id"], "v-off");

                while let Some(Ok(msg)) = read.next().await {
                    if matches!(msg, Message::Close(_)) {
                        break;
                    }
                }
            });

            let mut reg = ToolRegistry::new();
            reg.register(VisualTool {
                name: "valid_visual",
                mime_type: "image/jpeg",
                frame: Bytes::from_static(b"secret-screen"),
            })
            .unwrap();

            let (handle, mut rx, join) = spawn_session(
                test_session_config(format!("ws://{addr}")),
                Arc::new(reg),
                StartSessionOptions {
                    initial_screen_active: false,
                    greet_on_connect: false,
                    ..Default::default()
                },
            );

            assert!(matches!(recv_event(&mut rx).await, SessionEvent::Ready { .. }));
            assert!(matches!(
                recv_event(&mut rx).await,
                SessionEvent::Activity(_)
            ));
            assert_eq!(
                recv_event(&mut rx).await,
                SessionEvent::Activity(ServerActivity::idle())
            );

            handle.request_stop();
            assert_eq!(recv_event(&mut rx).await, SessionEvent::Stopped);
            join.await.unwrap();
            server.await.unwrap();
        }
    }

    #[tokio::test]
    async fn guardrail_budget_blocks_locks_across_turn_complete_and_resets_on_user_input() {
        use std::sync::atomic::AtomicUsize;

        struct CountingTool {
            name: &'static str,
            count: Arc<AtomicUsize>,
            silent: bool,
        }

        impl Tool for CountingTool {
            fn name(&self) -> &'static str {
                self.name
            }

            fn declaration(&self) -> FunctionDeclaration {
                FunctionDeclaration {
                    name: self.name.to_string(),
                    description: "counting tool".to_string(),
                    parameters: json!({ "type": "object", "properties": {} }),
                }
            }

            fn reports_busy_activity(&self) -> bool {
                !self.silent
            }

            fn execute<'a>(&'a self, _args: &'a Value) -> BoxFuture<'a, ToolOutcome> {
                let count = Arc::clone(&self.count);
                Box::pin(async move {
                    let n = count.fetch_add(1, Ordering::SeqCst) + 1;
                    ToolOutcome::ok(json!({ "ok": true, "n": n }))
                })
            }
        }

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let busy_count = Arc::new(AtomicUsize::new(0));
        let silent_count = Arc::new(AtomicUsize::new(0));
        let busy_count_srv = Arc::clone(&busy_count);
        let silent_count_srv = Arc::clone(&silent_count);

        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let ws = accept_async(stream).await.unwrap();
            let (mut write, mut read) = ws.split();

            let _setup = read.next().await.unwrap().unwrap();
            write
                .send(Message::text(json!({ "setupComplete": {} }).to_string()))
                .await
                .unwrap();

            // 1. First busy call allowed (budget = 1)
            write
                .send(Message::text(
                    json!({
                        "toolCall": {
                            "functionCalls": [{ "id": "b1", "name": "busy_tool", "args": {} }]
                        }
                    })
                    .to_string(),
                ))
                .await
                .unwrap();
            let r1: Value =
                serde_json::from_str(read.next().await.unwrap().unwrap().to_text().unwrap())
                    .unwrap();
            assert_eq!(r1["toolResponse"]["functionResponses"][0]["id"], "b1");
            assert_eq!(
                r1["toolResponse"]["functionResponses"][0]["response"]["ok"],
                true
            );

            // 2. Second busy call blocked by budget exhaustion (tool never executes)
            write
                .send(Message::text(
                    json!({
                        "toolCall": {
                            "functionCalls": [{ "id": "b2", "name": "busy_tool", "args": {} }]
                        }
                    })
                    .to_string(),
                ))
                .await
                .unwrap();
            let r2: Value =
                serde_json::from_str(read.next().await.unwrap().unwrap().to_text().unwrap())
                    .unwrap();
            assert_eq!(r2["toolResponse"]["functionResponses"][0]["id"], "b2");
            assert_eq!(
                r2["toolResponse"]["functionResponses"][0]["response"]["guardrail"]["action"],
                "stop"
            );
            assert_eq!(
                r2["toolResponse"]["functionResponses"][0]["response"]["guardrail"]["hard_stop"],
                true
            );
            assert_eq!(busy_count_srv.load(Ordering::SeqCst), 1);

            // 3. Silent tool still executes even while hard-stopped
            write
                .send(Message::text(
                    json!({
                        "toolCall": {
                            "functionCalls": [{ "id": "s1", "name": "silent_tool", "args": {} }]
                        }
                    })
                    .to_string(),
                ))
                .await
                .unwrap();
            let rs: Value =
                serde_json::from_str(read.next().await.unwrap().unwrap().to_text().unwrap())
                    .unwrap();
            assert_eq!(rs["toolResponse"]["functionResponses"][0]["id"], "s1");
            assert_eq!(
                rs["toolResponse"]["functionResponses"][0]["response"]["ok"],
                true
            );
            assert_eq!(silent_count_srv.load(Ordering::SeqCst), 1);

            // 4. TurnComplete does NOT unlock hard stop
            write
                .send(Message::text(
                    json!({ "serverContent": { "turnComplete": true } }).to_string(),
                ))
                .await
                .unwrap();
            write
                .send(Message::text(
                    json!({
                        "toolCall": {
                            "functionCalls": [{ "id": "b3", "name": "busy_tool", "args": {} }]
                        }
                    })
                    .to_string(),
                ))
                .await
                .unwrap();
            let r3: Value =
                serde_json::from_str(read.next().await.unwrap().unwrap().to_text().unwrap())
                    .unwrap();
            assert_eq!(r3["toolResponse"]["functionResponses"][0]["id"], "b3");
            assert_eq!(
                r3["toolResponse"]["functionResponses"][0]["response"]["guardrail"]["action"],
                "stop"
            );
            assert_eq!(busy_count_srv.load(Ordering::SeqCst), 1);

            // 5. Non-empty InputTranscript DOES unlock hard stop
            write
                .send(Message::text(
                    json!({
                        "serverContent": { "inputTranscription": { "text": "thử lại đi em" } }
                    })
                    .to_string(),
                ))
                .await
                .unwrap();
            write
                .send(Message::text(
                    json!({
                        "toolCall": {
                            "functionCalls": [{ "id": "b4", "name": "busy_tool", "args": {} }]
                        }
                    })
                    .to_string(),
                ))
                .await
                .unwrap();
            let r4: Value =
                serde_json::from_str(read.next().await.unwrap().unwrap().to_text().unwrap())
                    .unwrap();
            assert_eq!(r4["toolResponse"]["functionResponses"][0]["id"], "b4");
            assert_eq!(
                r4["toolResponse"]["functionResponses"][0]["response"]["ok"],
                true
            );
            assert_eq!(busy_count_srv.load(Ordering::SeqCst), 2);

            while let Some(Ok(msg)) = read.next().await {
                if matches!(msg, Message::Close(_)) {
                    break;
                }
            }
        });

        let mut reg = ToolRegistry::new();
        reg.register(CountingTool {
            name: "busy_tool",
            count: Arc::clone(&busy_count),
            silent: false,
        })
        .unwrap();
        reg.register(CountingTool {
            name: "silent_tool",
            count: Arc::clone(&silent_count),
            silent: true,
        })
        .unwrap();

        let (handle, mut rx, join) = spawn_session(
            test_session_config(format!("ws://{addr}")),
            Arc::new(reg),
            StartSessionOptions {
                greet_on_connect: false,
                guard_config: SessionGuardConfig {
                    max_tool_calls_per_turn: 1,
                    ..Default::default()
                },
                ..Default::default()
            },
        );

        assert!(matches!(recv_event(&mut rx).await, SessionEvent::Ready { .. }));
        // b1 activity
        assert!(matches!(
            recv_event(&mut rx).await,
            SessionEvent::Activity(_)
        ));
        assert_eq!(
            recv_event(&mut rx).await,
            SessionEvent::Activity(ServerActivity::idle())
        );
        // TurnComplete from step 4
        assert_eq!(recv_event(&mut rx).await, SessionEvent::TurnComplete);
        // b4 activity after InputTranscript reset
        assert!(matches!(
            recv_event(&mut rx).await,
            SessionEvent::Activity(_)
        ));
        assert_eq!(
            recv_event(&mut rx).await,
            SessionEvent::Activity(ServerActivity::idle())
        );

        handle.request_stop();
        assert_eq!(recv_event(&mut rx).await, SessionEvent::Stopped);
        join.await.unwrap();
        server.await.unwrap();

        assert_eq!(busy_count.load(Ordering::SeqCst), 2);
        assert_eq!(silent_count.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn policy_deny_and_allow_flows() {
        use std::sync::atomic::AtomicUsize;
        use crate::policy::PolicyDenial;

        struct TestPolicy;
        impl ToolPolicy for TestPolicy {
            fn evaluate(&self, _tool_name: &str, args: &Value) -> PolicyDecision {
                match args.get("mode").and_then(Value::as_str) {
                    Some("deny") => PolicyDecision::Deny(PolicyDenial::new("blocked", "no")),
                    _ => PolicyDecision::Allow,
                }
            }
        }

        struct CounterTool(Arc<AtomicUsize>);
        impl Tool for CounterTool {
            fn name(&self) -> &'static str {
                "gated_tool"
            }
            fn declaration(&self) -> FunctionDeclaration {
                FunctionDeclaration {
                    name: "gated_tool".to_string(),
                    description: "gated".to_string(),
                    parameters: json!({ "type": "object", "properties": {} }),
                }
            }
            fn execute<'a>(&'a self, _args: &'a Value) -> BoxFuture<'a, ToolOutcome> {
                Box::pin(async move {
                    self.0.fetch_add(1, Ordering::SeqCst);
                    ToolOutcome::ok(json!({ "ok": true }))
                })
            }
        }

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let responses = Arc::new(tokio::sync::Mutex::new(Vec::<Value>::new()));
        let responses_srv = Arc::clone(&responses);

        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = accept_async(stream).await.unwrap();
            let _setup = ws.next().await.unwrap().unwrap();
            ws.send(Message::Text(json!({ "setupComplete": {} }).to_string().into()))
                .await
                .unwrap();

            for (id, mode) in [("c1", "deny"), ("c2", "allow")] {
                ws.send(Message::Text(
                    json!({
                        "toolCall": {
                            "functionCalls": [{
                                "id": id,
                                "name": "gated_tool",
                                "args": { "mode": mode }
                            }]
                        }
                    })
                    .to_string()
                    .into(),
                ))
                .await
                .unwrap();

                let msg = ws.next().await.unwrap().unwrap();
                let parsed: Value = serde_json::from_str(&msg.into_text().unwrap()).unwrap();
                responses_srv.lock().await.push(parsed);
            }
            let _ = ws.next().await;
        });

        let exec_count = Arc::new(AtomicUsize::new(0));
        let mut reg = ToolRegistry::new();
        reg.register(CounterTool(Arc::clone(&exec_count))).unwrap();

        let (handle, mut rx, join) = spawn_session(
            test_session_config(format!("ws://{addr}")),
            Arc::new(reg),
            StartSessionOptions {
                greet_on_connect: false,
                tool_policy: Some(Arc::new(TestPolicy)),
                ..Default::default()
            },
        );

        assert!(matches!(recv_event(&mut rx).await, SessionEvent::Ready { .. }));

        // Wait until c2 completes and returns to idle
        loop {
            if let SessionEvent::Activity(act) = recv_event(&mut rx).await
                && act == ServerActivity::idle()
            {
                break;
            }
        }

        // Give server a moment to record final response before stop
        tokio::time::sleep(Duration::from_millis(50)).await;
        handle.request_stop();
        let _ = join.await;
        let _ = server.await;

        assert_eq!(exec_count.load(Ordering::SeqCst), 1);
        let recorded = responses.lock().await;
        assert_eq!(recorded.len(), 2);
        assert_eq!(
            recorded[0]["toolResponse"]["functionResponses"][0]["response"]["policy"]["action"],
            "deny"
        );
        assert_eq!(
            recorded[0]["toolResponse"]["functionResponses"][0]["response"]["policy"]["code"],
            "blocked"
        );
        assert_eq!(
            recorded[1]["toolResponse"]["functionResponses"][0]["response"]["ok"],
            true
        );
    }

    #[tokio::test]
    async fn cancel_active_tools_aborts_slow_tool_and_sends_cancelled_response() {
        struct SlowTool;
        impl Tool for SlowTool {
            fn name(&self) -> &'static str {
                "slow_tool"
            }
            fn declaration(&self) -> FunctionDeclaration {
                FunctionDeclaration {
                    name: "slow_tool".to_string(),
                    description: "slow".to_string(),
                    parameters: json!({ "type": "object", "properties": {} }),
                }
            }
            fn execute<'a>(&'a self, _args: &'a Value) -> BoxFuture<'a, ToolOutcome> {
                Box::pin(async move {
                    tokio::time::sleep(Duration::from_secs(30)).await;
                    ToolOutcome::ok(json!({ "ok": true }))
                })
            }
        }

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let captured = Arc::new(tokio::sync::Mutex::new(None::<Value>));
        let captured_srv = Arc::clone(&captured);

        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = accept_async(stream).await.unwrap();
            let _setup = ws.next().await.unwrap().unwrap();
            ws.send(Message::Text(json!({ "setupComplete": {} }).to_string().into()))
                .await
                .unwrap();
            ws.send(Message::Text(
                json!({
                    "toolCall": {
                        "functionCalls": [{
                            "id": "slow-1",
                            "name": "slow_tool",
                            "args": {}
                        }]
                    }
                })
                .to_string()
                .into(),
            ))
            .await
            .unwrap();
            let msg = ws.next().await.unwrap().unwrap();
            *captured_srv.lock().await =
                Some(serde_json::from_str(&msg.into_text().unwrap()).unwrap());
            let _ = ws.next().await;
        });

        let mut reg = ToolRegistry::new();
        reg.register(SlowTool).unwrap();

        let (handle, mut rx, join) = spawn_session(
            test_session_config(format!("ws://{addr}")),
            Arc::new(reg),
            StartSessionOptions {
                greet_on_connect: false,
                ..Default::default()
            },
        );

        assert!(matches!(recv_event(&mut rx).await, SessionEvent::Ready { .. }));
        assert!(matches!(
            recv_event(&mut rx).await,
            SessionEvent::Activity(a) if a.state == crate::state::ServerActivityState::ToolRunning
        ));

        handle.cancel_active_tools().await.unwrap();
        assert_eq!(
            recv_event(&mut rx).await,
            SessionEvent::Activity(ServerActivity::idle())
        );

        tokio::time::sleep(Duration::from_millis(50)).await;
        handle.request_stop();
        let _ = join.await;
        let _ = server.await;

        let val = captured.lock().await.clone().expect("expected cancelled response");
        assert_eq!(
            val["toolResponse"]["functionResponses"][0]["response"]["policy"]["action"],
            "cancelled_by_user"
        );
    }

    #[tokio::test]
    async fn filler_turn_complete_does_not_reset_guard_when_tool_followup_is_pending() {
        use std::sync::atomic::AtomicUsize;

        struct FastNonBlockingTool(Arc<AtomicUsize>);
        impl Tool for FastNonBlockingTool {
            fn name(&self) -> &'static str {
                "fast_nb"
            }
            fn declaration(&self) -> FunctionDeclaration {
                FunctionDeclaration {
                    name: "fast_nb".to_string(),
                    description: "fast non-blocking".to_string(),
                    parameters: json!({ "type": "object", "properties": {} }),
                }
            }
            fn preferred_behavior(&self) -> gemini_live::protocol::FunctionBehavior {
                gemini_live::protocol::FunctionBehavior::NonBlocking
            }
            fn execute<'a>(&'a self, _args: &'a Value) -> BoxFuture<'a, ToolOutcome> {
                Box::pin(async move {
                    self.0.fetch_add(1, Ordering::SeqCst);
                    ToolOutcome::ok(json!({ "ok": true }))
                })
            }
        }

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let exec_count = Arc::new(AtomicUsize::new(0));
        let exec_count_srv = Arc::clone(&exec_count);

        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = accept_async(stream).await.unwrap();
            let _setup = ws.next().await.unwrap().unwrap();
            ws.send(Message::Text(json!({ "setupComplete": {} }).to_string().into()))
                .await
                .unwrap();

            // 1. Model starts filler speech AND emits a non-blocking tool call
            ws.send(Message::Text(
                json!({
                    "serverContent": {
                        "modelTurn": {
                            "parts": [{ "text": "Đợi em xíu, em đang mở nè!" }]
                        }
                    },
                    "toolCall": {
                        "functionCalls": [{ "id": "nb-1", "name": "fast_nb", "args": {} }]
                    }
                })
                .to_string()
                .into(),
            ))
            .await
            .unwrap();

            // Wait for toolResponse (sent while filler speech turn is still in progress)
            let r1: Value =
                serde_json::from_str(&ws.next().await.unwrap().unwrap().into_text().unwrap())
                    .unwrap();
            assert_eq!(r1["toolResponse"]["functionResponses"][0]["id"], "nb-1");
            assert_eq!(
                r1["toolResponse"]["functionResponses"][0]["response"]["ok"],
                true
            );
            assert_eq!(
                r1["toolResponse"]["functionResponses"][0]["scheduling"],
                "WHEN_IDLE"
            );

            // 2. Filler turn finishes AFTER toolResponse was already sent
            ws.send(Message::Text(
                json!({ "serverContent": { "turnComplete": true } })
                    .to_string()
                    .into(),
            ))
            .await
            .unwrap();

            // 3. On the follow-up turn, model tries to call another tool past max_tool_calls_per_turn=1.
            // Because pending_tool_followup kept SessionGuard from resetting on filler TurnComplete,
            // this second call MUST be blocked with budget_exhausted.
            ws.send(Message::Text(
                json!({
                    "toolCall": {
                        "functionCalls": [{ "id": "nb-2", "name": "fast_nb", "args": {} }]
                    }
                })
                .to_string()
                .into(),
            ))
            .await
            .unwrap();

            let r2: Value =
                serde_json::from_str(&ws.next().await.unwrap().unwrap().into_text().unwrap())
                    .unwrap();
            assert_eq!(r2["toolResponse"]["functionResponses"][0]["id"], "nb-2");
            assert_eq!(
                r2["toolResponse"]["functionResponses"][0]["response"]["guardrail"]["action"],
                "stop"
            );
            assert_eq!(
                r2["toolResponse"]["functionResponses"][0]["response"]["guardrail"]["reason"],
                "budget_exhausted"
            );
            assert_eq!(exec_count_srv.load(Ordering::SeqCst), 1);

            while let Some(Ok(msg)) = ws.next().await {
                if matches!(msg, Message::Close(_)) {
                    break;
                }
            }
        });

        let mut reg = ToolRegistry::new();
        reg.register(FastNonBlockingTool(Arc::clone(&exec_count)))
            .unwrap();

        let (handle, mut rx, join) = spawn_session(
            test_session_config(format!("ws://{addr}")),
            Arc::new(reg),
            StartSessionOptions {
                greet_on_connect: false,
                guard_config: SessionGuardConfig {
                    max_tool_calls_per_turn: 1,
                    ..Default::default()
                },
                ..Default::default()
            },
        );

        assert!(matches!(recv_event(&mut rx).await, SessionEvent::Ready { .. }));
        assert!(matches!(
            recv_event(&mut rx).await,
            SessionEvent::Activity(_)
        ));
        assert_eq!(
            recv_event(&mut rx).await,
            SessionEvent::Activity(ServerActivity::idle())
        );
        assert_eq!(recv_event(&mut rx).await, SessionEvent::TurnComplete);

        tokio::time::sleep(Duration::from_millis(50)).await;
        handle.request_stop();
        assert_eq!(recv_event(&mut rx).await, SessionEvent::Stopped);
        join.await.unwrap();
        server.await.unwrap();
        assert_eq!(exec_count.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn greeting_sent_before_ready_event() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let done = Arc::new(Notify::new());
        let done_srv = Arc::clone(&done);

        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let ws = accept_async(stream).await.unwrap();
            let (mut write, mut read) = ws.split();

            let _setup = read.next().await.unwrap().unwrap();
            write
                .send(Message::text(json!({ "setupComplete": {} }).to_string()))
                .await
                .unwrap();

            let first_msg: Value =
                serde_json::from_str(read.next().await.unwrap().unwrap().to_text().unwrap())
                    .unwrap();
            assert_eq!(first_msg["realtimeInput"]["text"], INITIAL_GREETING_TRIGGER);

            let second_msg: Value =
                serde_json::from_str(read.next().await.unwrap().unwrap().to_text().unwrap())
                    .unwrap();
            assert_eq!(second_msg["realtimeInput"]["text"], "after-ready");
            done_srv.notify_one();

            while let Some(Ok(msg)) = read.next().await {
                if matches!(msg, Message::Close(_)) {
                    break;
                }
            }
        });

        let (handle, mut rx, join) = spawn_session(
            test_session_config(format!("ws://{addr}")),
            Arc::new(ToolRegistry::new()),
            StartSessionOptions {
                greet_on_connect: true,
                ..Default::default()
            },
        );

        assert!(matches!(recv_event(&mut rx).await, SessionEvent::Ready { .. }));
        handle.send_text("after-ready".to_string()).await.unwrap();
        done.notified().await;

        handle.request_stop();
        assert_eq!(recv_event(&mut rx).await, SessionEvent::Stopped);
        join.await.unwrap();
        server.await.unwrap();
    }

    #[tokio::test]
    async fn silent_tool_aborted_by_tool_call_cancellation() {
        let started = Arc::new(Notify::new());
        let cancelled = Arc::new(AtomicBool::new(false));

        struct SlowSilentTool {
            started: Arc<Notify>,
            cancelled: Arc<AtomicBool>,
        }

        impl Tool for SlowSilentTool {
            fn name(&self) -> &'static str {
                "slow_silent"
            }
            fn declaration(&self) -> FunctionDeclaration {
                FunctionDeclaration {
                    name: "slow_silent".to_string(),
                    description: "slow silent".to_string(),
                    parameters: json!({ "type": "object", "properties": {} }),
                }
            }
            fn response_scheduling(&self) -> FunctionResponseScheduling {
                FunctionResponseScheduling::Silent
            }
            fn reports_busy_activity(&self) -> bool {
                false
            }
            fn execute<'a>(&'a self, _args: &'a Value) -> BoxFuture<'a, ToolOutcome> {
                let started = Arc::clone(&self.started);
                let cancelled = Arc::clone(&self.cancelled);
                Box::pin(async move {
                    let guard = DropGuard(cancelled);
                    started.notify_one();
                    tokio::time::sleep(Duration::from_secs(30)).await;
                    std::mem::forget(guard);
                    ToolOutcome::ok(json!({ "ok": true }))
                })
            }
        }

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let started_srv = Arc::clone(&started);

        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let ws = accept_async(stream).await.unwrap();
            let (mut write, mut read) = ws.split();

            let _setup = read.next().await.unwrap().unwrap();
            write
                .send(Message::text(json!({ "setupComplete": {} }).to_string()))
                .await
                .unwrap();

            write
                .send(Message::text(
                    json!({
                        "toolCall": {
                            "functionCalls": [{
                                "id": "  sil-1  ",
                                "name": "slow_silent",
                                "args": {}
                            }]
                        }
                    })
                    .to_string(),
                ))
                .await
                .unwrap();

            started_srv.notified().await;
            write
                .send(Message::text(
                    json!({
                        "toolCallCancellation": {
                            "ids": ["sil-1"]
                        }
                    })
                    .to_string(),
                ))
                .await
                .unwrap();

            while let Some(Ok(msg)) = read.next().await {
                if matches!(msg, Message::Close(_)) {
                    break;
                }
            }
        });

        let mut reg = ToolRegistry::new();
        reg.register(SlowSilentTool {
            started,
            cancelled: Arc::clone(&cancelled),
        })
        .unwrap();

        let (handle, mut rx, join) = spawn_session(
            test_session_config(format!("ws://{addr}")),
            Arc::new(reg),
            StartSessionOptions {
                greet_on_connect: false,
                ..Default::default()
            },
        );

        assert!(matches!(recv_event(&mut rx).await, SessionEvent::Ready { .. }));
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(cancelled.load(Ordering::SeqCst));

        handle.request_stop();
        assert_eq!(recv_event(&mut rx).await, SessionEvent::Stopped);
        join.await.unwrap();
        server.await.unwrap();
    }

    #[tokio::test]
    async fn post_action_frame_annotates_verification_frame_sent() {
        struct VerifyTool {
            name: &'static str,
            frame: Option<(&'static str, Bytes)>,
            include_verification: bool,
        }

        impl Tool for VerifyTool {
            fn name(&self) -> &'static str {
                self.name
            }
            fn declaration(&self) -> FunctionDeclaration {
                FunctionDeclaration {
                    name: self.name.to_string(),
                    description: "verify tool".to_string(),
                    parameters: json!({ "type": "object", "properties": {} }),
                }
            }
            fn execute<'a>(&'a self, _args: &'a Value) -> BoxFuture<'a, ToolOutcome> {
                let frame = self.frame.clone();
                let include_verification = self.include_verification;
                Box::pin(async move {
                    let payload = if include_verification {
                        json!({
                            "ok": true,
                            "verification": { "changed": true }
                        })
                    } else {
                        json!({ "ok": true })
                    };
                    let mut outcome = ToolOutcome::ok(payload);
                    if let Some((mime, data)) = frame {
                        outcome = outcome.with_post_action_frame(mime, data);
                    }
                    outcome
                })
            }
        }

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let ws = accept_async(stream).await.unwrap();
            let (mut write, mut read) = ws.split();

            let _setup = read.next().await.unwrap().unwrap();
            write
                .send(Message::text(json!({ "setupComplete": {} }).to_string()))
                .await
                .unwrap();

            // 1. Valid frame with screen_active = true -> frame_sent = true
            write
                .send(Message::text(
                    json!({ "toolCall": { "functionCalls": [{ "id": "vf-1", "name": "vf_ok", "args": {} }] } }).to_string(),
                ))
                .await
                .unwrap();
            let video: Value =
                serde_json::from_str(read.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
            assert_eq!(video["realtimeInput"]["video"]["mimeType"], "image/jpeg");
            let r1: Value =
                serde_json::from_str(read.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
            assert_eq!(
                r1["toolResponse"]["functionResponses"][0]["response"]["verification"]["frame_sent"],
                true
            );

            // 2. Invalid frame -> frame_sent = false
            write
                .send(Message::text(
                    json!({ "toolCall": { "functionCalls": [{ "id": "vf-2", "name": "vf_bad", "args": {} }] } }).to_string(),
                ))
                .await
                .unwrap();
            let r2: Value =
                serde_json::from_str(read.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
            assert_eq!(
                r2["toolResponse"]["functionResponses"][0]["response"]["verification"]["frame_sent"],
                false
            );

            // 3. No post_action_frame with verification object -> frame_sent = false
            write
                .send(Message::text(
                    json!({ "toolCall": { "functionCalls": [{ "id": "vf-3", "name": "vf_none", "args": {} }] } }).to_string(),
                ))
                .await
                .unwrap();
            let r3: Value =
                serde_json::from_str(read.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
            assert_eq!(
                r3["toolResponse"]["functionResponses"][0]["response"]["verification"]["frame_sent"],
                false
            );

            // 4. Tool without verification object -> does NOT create verification field
            write
                .send(Message::text(
                    json!({ "toolCall": { "functionCalls": [{ "id": "vf-no-obj", "name": "vf_no_obj", "args": {} }] } }).to_string(),
                ))
                .await
                .unwrap();
            let r_no_obj: Value =
                serde_json::from_str(read.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
            assert!(
                r_no_obj["toolResponse"]["functionResponses"][0]["response"]
                    .get("verification")
                    .is_none()
            );

            // 5. screen_active = false + valid frame -> frame_sent = false
            let _ctx: Value =
                serde_json::from_str(read.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
            write
                .send(Message::text(
                    json!({ "toolCall": { "functionCalls": [{ "id": "vf-4", "name": "vf_ok", "args": {} }] } }).to_string(),
                ))
                .await
                .unwrap();
            let r4: Value =
                serde_json::from_str(read.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
            assert!(r4.get("realtimeInput").is_none());
            assert_eq!(
                r4["toolResponse"]["functionResponses"][0]["response"]["verification"]["frame_sent"],
                false
            );

            while let Some(Ok(msg)) = read.next().await {
                if matches!(msg, Message::Close(_)) {
                    break;
                }
            }
        });

        let mut reg = ToolRegistry::new();
        reg.register(VerifyTool {
            name: "vf_ok",
            frame: Some(("image/jpeg", Bytes::from_static(b"ok-frame"))),
            include_verification: true,
        })
        .unwrap();
        reg.register(VerifyTool {
            name: "vf_bad",
            frame: Some(("image/gif", Bytes::from_static(b"bad-frame"))),
            include_verification: true,
        })
        .unwrap();
        reg.register(VerifyTool {
            name: "vf_none",
            frame: None,
            include_verification: true,
        })
        .unwrap();
        reg.register(VerifyTool {
            name: "vf_no_obj",
            frame: None,
            include_verification: false,
        })
        .unwrap();

        let (handle, mut rx, join) = spawn_session(
            test_session_config(format!("ws://{addr}")),
            Arc::new(reg),
            StartSessionOptions {
                initial_screen_active: true,
                greet_on_connect: false,
                ..Default::default()
            },
        );

        assert!(matches!(recv_event(&mut rx).await, SessionEvent::Ready { .. }));
        for _ in 0..4 {
            assert!(matches!(recv_event(&mut rx).await, SessionEvent::Activity(_)));
            assert_eq!(
                recv_event(&mut rx).await,
                SessionEvent::Activity(ServerActivity::idle())
            );
        }

        handle.send_screen_state(false).await.unwrap();
        // Wait for vf-4 cycle
        assert!(matches!(recv_event(&mut rx).await, SessionEvent::Activity(_)));
        assert_eq!(
            recv_event(&mut rx).await,
            SessionEvent::Activity(ServerActivity::idle())
        );

        handle.request_stop();
        assert_eq!(recv_event(&mut rx).await, SessionEvent::Stopped);
        join.await.unwrap();
        server.await.unwrap();
    }

    #[tokio::test]
    async fn video_frame_pacing_suppresses_collisions_and_allows_screen_off_sentinel() {
        struct GatedVisualTool {
            started: Arc<Notify>,
            release: Arc<Notify>,
        }

        impl Tool for GatedVisualTool {
            fn name(&self) -> &'static str {
                "gated_visual"
            }
            fn declaration(&self) -> FunctionDeclaration {
                FunctionDeclaration {
                    name: "gated_visual".to_string(),
                    description: "gated visual tool".to_string(),
                    parameters: json!({ "type": "object", "properties": {} }),
                }
            }
            fn execute<'a>(&'a self, _args: &'a Value) -> BoxFuture<'a, ToolOutcome> {
                let started = Arc::clone(&self.started);
                let release = Arc::clone(&self.release);
                Box::pin(async move {
                    started.notify_one();
                    release.notified().await;
                    ToolOutcome::ok(json!({
                        "ok": true,
                        "verification": { "status": "changed", "screen_changed": true }
                    }))
                    .with_post_action_frame("image/jpeg", Bytes::from_static(b"post-action-img"))
                })
            }
        }

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let started = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let started_srv = Arc::clone(&started);
        let release_srv = Arc::clone(&release);

        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let ws = accept_async(stream).await.unwrap();
            let (mut write, mut read) = ws.split();

            let _setup = read.next().await.unwrap().unwrap();
            write
                .send(Message::text(json!({ "setupComplete": {} }).to_string()))
                .await
                .unwrap();

            // 1. First periodic frame arrives cleanly; back-to-back second is suppressed.
            let first_periodic: Value =
                serde_json::from_str(read.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
            assert_eq!(
                first_periodic["realtimeInput"]["video"]["data"],
                STANDARD.encode(b"periodic-1")
            );

            // 2. Start gated tool; wait until active.
            write
                .send(Message::text(
                    json!({
                        "toolCall": {
                            "functionCalls": [{ "id": "gv-1", "name": "gated_visual", "args": {} }]
                        }
                    })
                    .to_string(),
                ))
                .await
                .unwrap();
            started_srv.notified().await;
            release_srv.notify_one();

            // Post-action frame MUST arrive next (periodic-2 and periodic-during-tool were suppressed).
            let post_frame: Value =
                serde_json::from_str(read.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
            assert_eq!(
                post_frame["realtimeInput"]["video"]["data"],
                STANDARD.encode(b"post-action-img")
            );

            let tool_resp: Value =
                serde_json::from_str(read.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
            assert_eq!(tool_resp["toolResponse"]["functionResponses"][0]["id"], "gv-1");
            assert_eq!(
                tool_resp["toolResponse"]["functionResponses"][0]["response"]["verification"]["frame_sent"],
                true
            );

            // 3. After screen turns off, sentinel frame bypasses cooldown/throttle.
            let ctx_off: Value =
                serde_json::from_str(read.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
            assert!(ctx_off.get("contextUpdate").is_some());

            let sentinel: Value =
                serde_json::from_str(read.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
            assert_eq!(
                sentinel["realtimeInput"]["video"]["data"],
                STANDARD.encode(b"sentinel-off")
            );

            while let Some(Ok(msg)) = read.next().await {
                if matches!(msg, Message::Close(_)) {
                    break;
                }
            }
        });

        let mut reg = ToolRegistry::new();
        reg.register(GatedVisualTool {
            started: Arc::clone(&started),
            release: Arc::clone(&release),
        })
        .unwrap();

        let (handle, mut rx, join) = spawn_session(
            test_session_config(format!("ws://{addr}")),
            Arc::new(reg),
            StartSessionOptions {
                initial_screen_active: true,
                greet_on_connect: false,
                ..Default::default()
            },
        );

        assert!(matches!(recv_event(&mut rx).await, SessionEvent::Ready { .. }));

        // Periodic-1 passes; periodic-2 immediately after is dropped.
        assert!(handle.try_send_video_frame("image/jpeg", Bytes::from_static(b"periodic-1")));
        assert!(handle.try_send_video_frame("image/jpeg", Bytes::from_static(b"periodic-2")));

        // Wait for tool to start running, send periodic frame while tool is active (must drop).
        assert!(matches!(
            recv_event(&mut rx).await,
            SessionEvent::Activity(a) if a.state == crate::state::ServerActivityState::ToolRunning
        ));
        assert!(
            handle.try_send_video_frame("image/jpeg", Bytes::from_static(b"periodic-during-tool"))
        );

        // Wait for tool to finish (post_action_frame sent).
        assert_eq!(
            recv_event(&mut rx).await,
            SessionEvent::Activity(ServerActivity::idle())
        );

        // Periodic frame immediately during post-action cooldown MUST be dropped.
        assert!(
            handle.try_send_video_frame("image/jpeg", Bytes::from_static(b"periodic-cooldown"))
        );

        // Turn screen off: sentinel frame MUST bypass throttling/cooldown.
        handle.send_screen_state(false).await.unwrap();
        assert!(handle.try_send_video_frame("image/jpeg", Bytes::from_static(b"sentinel-off")));

        tokio::time::sleep(Duration::from_millis(50)).await;
        handle.request_stop();
        assert_eq!(recv_event(&mut rx).await, SessionEvent::Stopped);
        join.await.unwrap();
        server.await.unwrap();
    }

    #[tokio::test]
    async fn cancelled_silent_tool_drops_queued_tool_response() {
        struct InstantSilentTool;
        impl Tool for InstantSilentTool {
            fn name(&self) -> &'static str {
                "instant_silent"
            }
            fn declaration(&self) -> FunctionDeclaration {
                FunctionDeclaration {
                    name: "instant_silent".to_string(),
                    description: "instant silent".to_string(),
                    parameters: json!({ "type": "object", "properties": {} }),
                }
            }
            fn response_scheduling(&self) -> FunctionResponseScheduling {
                FunctionResponseScheduling::Silent
            }
            fn reports_busy_activity(&self) -> bool {
                false
            }
            fn execute<'a>(&'a self, _args: &'a Value) -> BoxFuture<'a, ToolOutcome> {
                Box::pin(async { ToolOutcome::ok(json!({ "ok": true })) })
            }
        }

        let mut reg = ToolRegistry::new();
        reg.register(InstantSilentTool).unwrap();
        let tools = Arc::new(reg);
        let mut session_state = SessionState::new(true, true);
        let mut session_guard = SessionGuard::new(SessionGuardConfig::default());
        let mut active_tx: Option<GeminiSender> = None;
        let mut tool_handles: HashMap<ToolRunId, JoinHandle<()>> = HashMap::new();
        let mut silent_tool_handles: HashMap<u64, (Option<String>, JoinHandle<()>)> =
            HashMap::new();
        let mut next_silent_run_id: u64 = 1;
        let mut active_tool_meta: HashMap<ToolRunId, ActiveToolMeta> = HashMap::new();
        let (tool_done_tx, mut tool_done_rx) = mpsc::channel::<ToolFinishedMsg>(8);
        let (event_tx, _event_rx) = mpsc::channel::<SessionEvent>(8);
        let cfg = test_session_config("ws://127.0.0.1:0".to_string());

        spawn_tool_execution(
            FunctionCall {
                id: Some("sil-race".to_string()),
                name: "instant_silent".to_string(),
                args: json!({}),
            },
            Some(FunctionResponseScheduling::Silent),
            None,
            &tools,
            &mut session_state,
            &mut tool_handles,
            &mut silent_tool_handles,
            &mut next_silent_run_id,
            &mut active_tool_meta,
            &tool_done_tx,
        );

        // Wait until the task has queued its ToolFinishedMsg BEFORE cancellation is processed.
        let msg = tokio::time::timeout(Duration::from_secs(2), tool_done_rx.recv())
            .await
            .expect("timed out waiting for silent tool completion")
            .expect("tool_done_rx closed");

        // Now process ToolCallCancellation for the same call_id.
        let _ = handle_gemini_events(
            vec![GeminiEvent::ToolCallCancellation {
                ids: vec!["sil-race".to_string()],
            }],
            &tools,
            &cfg,
            None,
            &mut session_state,
            &mut session_guard,
            &mut active_tx,
            &mut tool_handles,
            &mut silent_tool_handles,
            &mut next_silent_run_id,
            &mut active_tool_meta,
            &tool_done_tx,
            &event_tx,
        )
        .await;

        let ToolCompletionId::Silent(sid) = msg.run_id else {
            panic!("expected ToolCompletionId::Silent");
        };
        assert!(
            silent_tool_handles.remove(&sid).is_none(),
            "cancelled silent tool handle must be removed so queued toolResponse is dropped"
        );
    }

    #[tokio::test]
    async fn new_tool_call_preserves_finished_silent_tool_handle_until_drained() {
        struct InstantSilentTool;
        impl Tool for InstantSilentTool {
            fn name(&self) -> &'static str {
                "instant_silent"
            }
            fn declaration(&self) -> FunctionDeclaration {
                FunctionDeclaration {
                    name: "instant_silent".to_string(),
                    description: "instant silent".to_string(),
                    parameters: json!({ "type": "object", "properties": {} }),
                }
            }
            fn response_scheduling(&self) -> FunctionResponseScheduling {
                FunctionResponseScheduling::Silent
            }
            fn reports_busy_activity(&self) -> bool {
                false
            }
            fn execute<'a>(&'a self, _args: &'a Value) -> BoxFuture<'a, ToolOutcome> {
                Box::pin(async { ToolOutcome::ok(json!({ "ok": true })) })
            }
        }

        let mut reg = ToolRegistry::new();
        reg.register(InstantSilentTool).unwrap();
        let tools = Arc::new(reg);
        let mut session_state = SessionState::new(true, true);
        let mut session_guard = SessionGuard::new(SessionGuardConfig::default());
        let mut active_tx: Option<GeminiSender> = None;
        let mut tool_handles: HashMap<ToolRunId, JoinHandle<()>> = HashMap::new();
        let mut silent_tool_handles: HashMap<u64, (Option<String>, JoinHandle<()>)> =
            HashMap::new();
        let mut next_silent_run_id: u64 = 1;
        let mut active_tool_meta: HashMap<ToolRunId, ActiveToolMeta> = HashMap::new();
        let (tool_done_tx, mut tool_done_rx) = mpsc::channel::<ToolFinishedMsg>(8);
        let (event_tx, _event_rx) = mpsc::channel::<SessionEvent>(8);
        let cfg = test_session_config("ws://127.0.0.1:0".to_string());

        spawn_tool_execution(
            FunctionCall {
                id: Some("sil-1".to_string()),
                name: "instant_silent".to_string(),
                args: json!({}),
            },
            Some(FunctionResponseScheduling::Silent),
            None,
            &tools,
            &mut session_state,
            &mut tool_handles,
            &mut silent_tool_handles,
            &mut next_silent_run_id,
            &mut active_tool_meta,
            &tool_done_tx,
        );

        let msg = tokio::time::timeout(Duration::from_secs(2), tool_done_rx.recv())
            .await
            .expect("timed out waiting for silent tool completion")
            .expect("tool_done_rx closed");
        let ToolCompletionId::Silent(sid) = msg.run_id else {
            panic!("expected ToolCompletionId::Silent");
        };

        // Ensure the spawned JoinHandle reports finished before the next ToolCall arrives.
        while !silent_tool_handles[&sid].1.is_finished() {
            tokio::task::yield_now().await;
        }

        // Handling a new ToolCall must NOT evict the finished-but-undrained silent handle.
        let _ = handle_gemini_events(
            vec![GeminiEvent::ToolCall {
                function_calls: vec![FunctionCall {
                    id: Some("sil-2".to_string()),
                    name: "instant_silent".to_string(),
                    args: json!({}),
                }],
            }],
            &tools,
            &cfg,
            None,
            &mut session_state,
            &mut session_guard,
            &mut active_tx,
            &mut tool_handles,
            &mut silent_tool_handles,
            &mut next_silent_run_id,
            &mut active_tool_meta,
            &tool_done_tx,
            &event_tx,
        )
        .await;

        assert!(
            silent_tool_handles.remove(&sid).is_some(),
            "finished silent tool handle must remain until tool_done_rx drains it"
        );
        abort_all_tools(&mut tool_handles, &mut silent_tool_handles);
    }

    #[tokio::test]
    async fn go_away_during_blocking_tool_waits_for_followup_turn_complete() {
        struct QuickBlockingTool;
        impl Tool for QuickBlockingTool {
            fn name(&self) -> &'static str {
                "quick_blocking"
            }
            fn declaration(&self) -> FunctionDeclaration {
                FunctionDeclaration {
                    name: "quick_blocking".to_string(),
                    description: "quick blocking".to_string(),
                    parameters: json!({ "type": "object", "properties": {} }),
                }
            }
            fn execute<'a>(&'a self, _args: &'a Value) -> BoxFuture<'a, ToolOutcome> {
                Box::pin(async {
                    tokio::time::sleep(Duration::from_millis(30)).await;
                    ToolOutcome::ok(json!({ "ok": true }))
                })
            }
        }

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let reconnected = Arc::new(AtomicBool::new(false));
        let reconnected_srv = Arc::clone(&reconnected);

        let server = tokio::spawn(async move {
            // Connection 1
            let (stream1, _) = listener.accept().await.unwrap();
            let ws1 = accept_async(stream1).await.unwrap();
            let (mut write1, mut read1) = ws1.split();
            let _setup1 = read1.next().await.unwrap().unwrap();
            write1
                .send(Message::text(json!({ "setupComplete": {} }).to_string()))
                .await
                .unwrap();

            write1
                .send(Message::text(
                    json!({
                        "sessionResumptionUpdate": {
                            "newHandle": "resume-blocking-1",
                            "resumable": true
                        }
                    })
                    .to_string(),
                ))
                .await
                .unwrap();

            write1
                .send(Message::text(
                    json!({
                        "goAway": { "timeLeft": "5s" },
                        "toolCall": {
                            "functionCalls": [{
                                "id": "blk-1",
                                "name": "quick_blocking",
                                "args": {}
                            }]
                        }
                    })
                    .to_string(),
                ))
                .await
                .unwrap();

            let resp: Value =
                serde_json::from_str(read1.next().await.unwrap().unwrap().to_text().unwrap())
                    .unwrap();
            assert_eq!(resp["toolResponse"]["functionResponses"][0]["id"], "blk-1");

            // Give the runner time: it MUST NOT reconnect before follow-up turn arrives and completes.
            tokio::time::sleep(Duration::from_millis(120)).await;
            assert!(
                !reconnected_srv.load(Ordering::SeqCst),
                "runner reconnected prematurely before BLOCKING tool follow-up"
            );

            // Now send follow-up model output and turnComplete.
            write1
                .send(Message::text(
                    json!({
                        "serverContent": {
                            "modelTurn": {
                                "parts": [{ "text": "Xong rồi nè!" }]
                            },
                            "turnComplete": true
                        }
                    })
                    .to_string(),
                ))
                .await
                .unwrap();

            // Connection 2: reconnect MUST happen now with the resumption handle.
            let (stream2, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept())
                .await
                .expect("expected reconnect after follow-up turnComplete")
                .unwrap();
            reconnected_srv.store(true, Ordering::SeqCst);
            let ws2 = accept_async(stream2).await.unwrap();
            let (mut write2, mut read2) = ws2.split();
            let setup2: Value =
                serde_json::from_str(read2.next().await.unwrap().unwrap().to_text().unwrap())
                    .unwrap();
            assert_eq!(
                setup2["setup"]["sessionResumption"]["handle"],
                "resume-blocking-1"
            );
            write2
                .send(Message::text(json!({ "setupComplete": {} }).to_string()))
                .await
                .unwrap();

            while let Some(Ok(msg)) = read2.next().await {
                if matches!(msg, Message::Close(_)) {
                    break;
                }
            }
        });

        let mut reg = ToolRegistry::new();
        reg.register(QuickBlockingTool).unwrap();

        let (handle, mut rx, join) = spawn_session(
            test_session_config(format!("ws://{addr}")),
            Arc::new(reg),
            StartSessionOptions {
                greet_on_connect: false,
                ..Default::default()
            },
        );

        assert!(matches!(recv_event(&mut rx).await, SessionEvent::Ready { .. }));
        assert!(matches!(
            recv_event(&mut rx).await,
            SessionEvent::Activity(a) if a.state == crate::state::ServerActivityState::ToolRunning
        ));
        assert_eq!(
            recv_event(&mut rx).await,
            SessionEvent::Activity(ServerActivity::idle())
        );
        assert_eq!(recv_event(&mut rx).await, SessionEvent::TurnComplete);
        assert_eq!(
            recv_event(&mut rx).await,
            SessionEvent::Activity(ServerActivity::reconnecting())
        );
        assert_eq!(
            recv_event(&mut rx).await,
            SessionEvent::Activity(ServerActivity::idle())
        );

        handle.request_stop();
        assert_eq!(recv_event(&mut rx).await, SessionEvent::Stopped);
        join.await.unwrap();
        server.await.unwrap();
        assert!(reconnected.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn periodic_video_suppressed_during_greeting_turn_and_non_visual_tool_cooldown() {
        struct QuickNonVisualTool;
        impl Tool for QuickNonVisualTool {
            fn name(&self) -> &'static str {
                "quick_non_visual"
            }
            fn declaration(&self) -> FunctionDeclaration {
                FunctionDeclaration {
                    name: "quick_non_visual".to_string(),
                    description: "quick non-visual busy tool".to_string(),
                    parameters: json!({ "type": "object", "properties": {} }),
                }
            }
            fn execute<'a>(&'a self, _args: &'a Value) -> BoxFuture<'a, ToolOutcome> {
                Box::pin(async { ToolOutcome::ok(json!({ "ok": true })) })
            }
        }

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let ws = accept_async(stream).await.unwrap();
            let (mut write, mut read) = ws.split();

            let _setup = read.next().await.unwrap().unwrap();
            write
                .send(Message::text(json!({ "setupComplete": {} }).to_string()))
                .await
                .unwrap();

            // 1. Greeting trigger arrives first.
            let greeting: Value =
                serde_json::from_str(read.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
            assert_eq!(greeting["realtimeInput"]["text"], INITIAL_GREETING_TRIGGER);

            // Start greeting speech (turn_in_progress = true), then finish it.
            write
                .send(Message::text(
                    json!({
                        "serverContent": {
                            "modelTurn": { "parts": [{ "text": "Chào senpai!" }] }
                        }
                    })
                    .to_string(),
                ))
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_millis(40)).await;
            write
                .send(Message::text(
                    json!({ "serverContent": { "turnComplete": true } }).to_string(),
                ))
                .await
                .unwrap();

            // 2. Only `after-greeting` should arrive (frames during greeting & turn were suppressed).
            let after_greeting: Value =
                serde_json::from_str(read.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
            assert_eq!(
                after_greeting["realtimeInput"]["video"]["data"],
                STANDARD.encode(b"after-greeting")
            );

            // 3. Run a non-visual busy tool (no post_action_frame).
            write
                .send(Message::text(
                    json!({
                        "toolCall": {
                            "functionCalls": [{ "id": "nv-1", "name": "quick_non_visual", "args": {} }]
                        }
                    })
                    .to_string(),
                ))
                .await
                .unwrap();

            let tool_resp: Value =
                serde_json::from_str(read.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
            assert_eq!(tool_resp["toolResponse"]["functionResponses"][0]["id"], "nv-1");

            // Model follows up and completes turn while POST_TOOL_VIDEO_COOLDOWN is still active.
            write
                .send(Message::text(
                    json!({
                        "serverContent": {
                            "modelTurn": { "parts": [{ "text": "Xong rồi nè!" }] },
                            "turnComplete": true
                        }
                    })
                    .to_string(),
                ))
                .await
                .unwrap();

            // 4. Turn off screen to send sentinel; frame during cooldown & pending_tool_followup must have been dropped.
            let ctx_off: Value =
                serde_json::from_str(read.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
            assert!(ctx_off.get("contextUpdate").is_some());

            let sentinel: Value =
                serde_json::from_str(read.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
            assert_eq!(
                sentinel["realtimeInput"]["video"]["data"],
                STANDARD.encode(b"sentinel-after-nv")
            );

            while let Some(Ok(msg)) = read.next().await {
                if matches!(msg, Message::Close(_)) {
                    break;
                }
            }
        });

        let mut reg = ToolRegistry::new();
        reg.register(QuickNonVisualTool).unwrap();

        let (handle, mut rx, join) = spawn_session(
            test_session_config(format!("ws://{addr}")),
            Arc::new(reg),
            StartSessionOptions {
                initial_screen_active: true,
                greet_on_connect: true,
                ..Default::default()
            },
        );

        assert!(matches!(recv_event(&mut rx).await, SessionEvent::Ready { .. }));

        // Immediately after Ready, awaiting_greeting is true -> must be suppressed.
        assert!(handle.try_send_video_frame("image/jpeg", Bytes::from_static(b"during-awaiting")));
        tokio::time::sleep(Duration::from_millis(20)).await;
        // During turn_in_progress -> must be suppressed.
        assert!(handle.try_send_video_frame("image/jpeg", Bytes::from_static(b"during-turn")));

        assert_eq!(recv_event(&mut rx).await, SessionEvent::TurnComplete);

        // Now idle -> frame passes immediately.
        assert!(handle.try_send_video_frame("image/jpeg", Bytes::from_static(b"after-greeting")));

        // Wait for non-visual busy tool to run and finish.
        assert!(matches!(
            recv_event(&mut rx).await,
            SessionEvent::Activity(a) if a.state == crate::state::ServerActivityState::ToolRunning
        ));
        assert_eq!(
            recv_event(&mut rx).await,
            SessionEvent::Activity(ServerActivity::idle())
        );

        // While pending_tool_followup is true -> must be suppressed.
        assert!(handle.try_send_video_frame("image/jpeg", Bytes::from_static(b"during-followup")));
        assert_eq!(recv_event(&mut rx).await, SessionEvent::TurnComplete);

        // Even after TurnComplete, POST_TOOL_VIDEO_COOLDOWN (1500ms) is still active -> must be suppressed.
        assert!(handle.try_send_video_frame("image/jpeg", Bytes::from_static(b"during-nv-cooldown")));

        // Screen-off sentinel bypasses cooldown.
        handle.send_screen_state(false).await.unwrap();
        assert!(handle.try_send_video_frame("image/jpeg", Bytes::from_static(b"sentinel-after-nv")));

        tokio::time::sleep(Duration::from_millis(50)).await;
        handle.request_stop();
        assert_eq!(recv_event(&mut rx).await, SessionEvent::Stopped);
        join.await.unwrap();
        server.await.unwrap();
    }
}
