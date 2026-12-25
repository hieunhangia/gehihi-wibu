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
use crate::prompt::{
    INITIAL_GREETING_TRIGGER, PlatformPromptProfile, build_effective_system_instruction_with_profile,
};
use crate::state::{GoAwayDecision, ServerActivity, SessionState, ToolRunId};
use crate::tool::{ToolObservation, ToolRegistry, ToolVisualFrame};

const WRITE_TIMEOUT: Duration = Duration::from_secs(10);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);
const RECONNECT_CLOSE_TIMEOUT: Duration = Duration::from_millis(500);
const CMD_CHANNEL_CAPACITY: usize = 64;
const EVENT_CHANNEL_CAPACITY: usize = 128;
pub const MAX_VIDEO_FRAME_BYTES: usize = 1024 * 1024;
const PERIODIC_VIDEO_MIN_INTERVAL: Duration = Duration::from_millis(1000);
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
    pub prompt_profile: Option<PlatformPromptProfile>,
}

impl std::fmt::Debug for StartSessionOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StartSessionOptions")
            .field("voice_override", &self.voice_override)
            .field("initial_screen_active", &self.initial_screen_active)
            .field("greet_on_connect", &self.greet_on_connect)
            .field("guard_config", &self.guard_config)
            .field("tool_policy", &self.tool_policy.as_ref().map(|_| "Some(ToolPolicy)"))
            .field("prompt_profile", &self.prompt_profile)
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
            prompt_profile: None,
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

fn build_session_instruction(
    tools: &ToolRegistry,
    proactive_video: bool,
    screen_active: bool,
    non_blocking_tools: bool,
    prompt_profile: Option<&PlatformPromptProfile>,
) -> String {
    match prompt_profile {
        Some(profile) => build_effective_system_instruction_with_profile(
            tools,
            Local::now(),
            proactive_video,
            screen_active,
            non_blocking_tools,
            profile,
        ),
        None => {
            let detected = PlatformPromptProfile::default();
            build_effective_system_instruction_with_profile(
                tools,
                Local::now(),
                proactive_video,
                screen_active,
                non_blocking_tools,
                &detected,
            )
        }
    }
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
    session_cfg.system_instruction = build_session_instruction(
        tools,
        session_cfg.proactive_video,
        opts.initial_screen_active,
        non_blocking_tools,
        opts.prompt_profile.as_ref(),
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
        let updated = build_session_instruction(
            tools,
            session_cfg.proactive_video,
            latest_screen_active,
            non_blocking_tools,
            opts.prompt_profile.as_ref(),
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
    let mut last_video_sent_at: Option<tokio::time::Instant> = None;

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
                                            last_video_sent_at = Some(tokio::time::Instant::now());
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
                    opts.prompt_profile.as_ref(),
                    &mut session_state,
                    &mut session_guard,
                    active_tx,
                    tool_handles,
                    silent_tool_handles,
                    &mut active_tool_meta,
                    &mut last_video_sent_at,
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
                    opts.prompt_profile.as_ref(),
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
                        last_video_sent_at = None;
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
    prompt_profile: Option<&PlatformPromptProfile>,
    session_state: &mut SessionState,
    session_guard: &mut SessionGuard,
    active_tx: &mut Option<GeminiSender>,
    tool_handles: &mut HashMap<ToolRunId, JoinHandle<()>>,
    silent_tool_handles: &mut HashMap<u64, (Option<String>, JoinHandle<()>)>,
    active_tool_meta: &mut HashMap<ToolRunId, ActiveToolMeta>,
    last_video_sent_at: &mut Option<tokio::time::Instant>,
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
            let throttled = session_state.screen_active()
                && last_video_sent_at.is_some_and(|t| t.elapsed() < PERIODIC_VIDEO_MIN_INTERVAL);

            if throttled {
                tracing::debug!("Dropping video frame arriving faster than 1 FPS");
                Ok(())
            } else {
                match validate_video_frame_bytes(mime_type, &data) {
                    Ok(norm_mime) => {
                        let res = send_with_timeout(tx.send_video_frame(norm_mime, &data)).await;
                        if res.is_ok() && session_state.screen_active() {
                            *last_video_sent_at = Some(tokio::time::Instant::now());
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
                let new_instruction = build_session_instruction(
                    tools,
                    session_cfg.proactive_video,
                    active,
                    non_blocking_tools,
                    prompt_profile,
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
    prompt_profile: Option<&PlatformPromptProfile>,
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
        reconnect_cfg.system_instruction = build_session_instruction(
            tools,
            reconnect_cfg.proactive_video,
            screen_at_connect,
            non_blocking_tools,
            prompt_profile,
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
                    let updated = build_session_instruction(
                        tools,
                        session_cfg.proactive_video,
                        latest_screen,
                        non_blocking_tools,
                        prompt_profile,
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
mod tests;
