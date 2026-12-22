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
    FunctionCall, FunctionResponsePayload, FunctionResponseScheduling, GeminiEvent,
};
use serde_json::json;
use tokio::time::Instant;
use crate::guard::{
    CallSignature, PreCallDecision, SessionGuard, SessionGuardConfig, inject_guardrail_warning,
};
use crate::policy::{
    DEFAULT_APPROVAL_TIMEOUT_SECS, MAX_APPROVAL_TIMEOUT_SECS, MIN_APPROVAL_TIMEOUT_SECS,
    PolicyDecision, ToolPolicy,
};
use crate::prompt::{INITIAL_GREETING_TRIGGER, build_effective_system_instruction};
use crate::state::{GoAwayDecision, ServerActivity, SessionState, ToolRunId};
use crate::tool::{ToolObservation, ToolRegistry, ToolVisualFrame};

const WRITE_TIMEOUT: Duration = Duration::from_secs(10);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);
const RECONNECT_CLOSE_TIMEOUT: Duration = Duration::from_millis(500);
const CMD_CHANNEL_CAPACITY: usize = 64;
const EVENT_CHANNEL_CAPACITY: usize = 128;
pub const MAX_VIDEO_FRAME_BYTES: usize = 1024 * 1024;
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
    pub approval_timeout: Duration,
}

impl std::fmt::Debug for StartSessionOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StartSessionOptions")
            .field("voice_override", &self.voice_override)
            .field("initial_screen_active", &self.initial_screen_active)
            .field("greet_on_connect", &self.greet_on_connect)
            .field("guard_config", &self.guard_config)
            .field("tool_policy", &self.tool_policy.as_ref().map(|_| "Some(ToolPolicy)"))
            .field("approval_timeout", &self.approval_timeout)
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
            approval_timeout: Duration::from_secs(DEFAULT_APPROVAL_TIMEOUT_SECS),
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
    ApprovalDecision {
        request_id: u64,
        approved: bool,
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
    ApprovalRequired {
        request_id: u64,
        tool: String,
        title: String,
        summary: String,
        detail: String,
        reason: String,
        timeout_secs: u64,
    },
    ApprovalResolved {
        request_id: u64,
        approved: bool,
    },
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

    pub async fn send_approval_decision(&self, request_id: u64, approved: bool) -> Result<()> {
        self.cmd_tx
            .send(SessionCommand::ApprovalDecision {
                request_id,
                approved,
            })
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

struct ToolFinishedMsg {
    session_gen: u64,
    run_id: Option<ToolRunId>,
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

struct PendingApproval {
    session_gen: u64,
    call: FunctionCall,
    scheduling: Option<FunctionResponseScheduling>,
    signature: Option<CallSignature>,
    deadline: Instant,
}

fn clamped_approval_timeout(raw: Duration) -> Duration {
    raw.clamp(
        Duration::from_secs(MIN_APPROVAL_TIMEOUT_SECS),
        Duration::from_secs(MAX_APPROVAL_TIMEOUT_SECS),
    )
}

fn next_approval_deadline(pending: &HashMap<u64, PendingApproval>) -> Option<(u64, Instant)> {
    pending
        .iter()
        .min_by_key(|(_, entry)| entry.deadline)
        .map(|(&id, entry)| (id, entry.deadline))
}

async fn sleep_until_opt(deadline: Option<Instant>) {
    match deadline {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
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
    silent_tool_handles: &mut Vec<JoinHandle<()>>,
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
                    run_id: Some(run_id),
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
                    run_id: None,
                    payload,
                    error_notice: None,
                    failed: outcome.failed,
                    signature,
                    post_action_frame: outcome.post_action_frame,
                    observation: outcome.observation,
                })
                .await;
        });
        silent_tool_handles.push(handle);
    }
}

async fn reject_all_pending_approvals(
    pending_approvals: &mut HashMap<u64, PendingApproval>,
    event_tx: &mpsc::Sender<SessionEvent>,
) -> Vec<PendingApproval> {
    let entries: Vec<(u64, PendingApproval)> = pending_approvals.drain().collect();
    let mut out = Vec::with_capacity(entries.len());
    for (request_id, entry) in entries {
        let _ = emit_event(
            event_tx,
            SessionEvent::ApprovalResolved {
                request_id,
                approved: false,
            },
        )
        .await;
        out.push(entry);
    }
    out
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
    silent_tool_handles: &mut Vec<JoinHandle<()>>,
) {
    for (_, handle) in tool_handles.drain() {
        handle.abort();
    }
    for handle in silent_tool_handles.drain(..) {
        handle.abort();
    }
}

async fn send_post_action_frame_if_allowed(
    tx: &mut GeminiSender,
    screen_active: bool,
    frame: Option<ToolVisualFrame>,
) -> Result<()> {
    if !screen_active {
        return Ok(());
    }
    let Some(frame) = frame else {
        return Ok(());
    };
    match validate_video_frame_bytes(frame.mime_type, &frame.data) {
        Ok(norm_mime) => send_with_timeout(tx.send_video_frame(norm_mime, &frame.data)).await,
        Err(reason) => {
            tracing::debug!(
                reason,
                size = frame.data.len(),
                "Skipping invalid post-action video frame"
            );
            Ok(())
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
    let mut silent_tool_handles: Vec<JoinHandle<()>> = Vec::new();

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
    silent_tool_handles: &mut Vec<JoinHandle<()>>,
) {
    if let Some(voice) = opts
        .voice_override
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        session_cfg.voice = voice.to_string();
    }
    session_cfg.tool_declarations = tools.declarations();
    session_cfg.system_instruction = build_effective_system_instruction(
        tools,
        Local::now(),
        session_cfg.proactive_video,
        opts.initial_screen_active,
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
        );
        session_cfg.system_instruction = updated.clone();
        if let Err(err) = send_with_timeout(tx.send_context_update(Some(&updated), None)).await {
            tracing::warn!(error = %err, "Failed to send initial screen state contextUpdate");
        }
    }

    *active_tx = Some(tx);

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

    let (tool_done_tx, mut tool_done_rx) = mpsc::channel::<ToolFinishedMsg>(CMD_CHANNEL_CAPACITY);
    let mut session_state = SessionState::new(
        session_cfg.enable_session_resumption,
        latest_screen_active,
    );
    let mut session_guard = SessionGuard::new(opts.guard_config);
    let mut active_tool_meta: HashMap<ToolRunId, ActiveToolMeta> = HashMap::new();
    let mut pending_approvals: HashMap<u64, PendingApproval> = HashMap::new();
    let mut next_approval_id: u64 = 1;
    let approval_timeout = clamped_approval_timeout(opts.approval_timeout);

    loop {
        let next_timeout = next_approval_deadline(&pending_approvals);
        let next_timeout_at = next_timeout.map(|(_, at)| at);
        let step = tokio::select! {
            biased;
            _ = wait_for_shutdown(shutdown_rx) => {
                let _ = reject_all_pending_approvals(&mut pending_approvals, event_tx).await;
                active_tool_meta.clear();
                LoopStep::Break
            }
            _ = sleep_until_opt(next_timeout_at) => {
                if let Some((request_id, _)) = next_timeout
                    && let Some(entry) = pending_approvals.remove(&request_id)
                {
                    session_state.remove_pending_approval(request_id);
                    if let Some(sig) = entry.signature {
                        let _ = session_guard.after_call(sig, false, None);
                    }
                    let followup = expects_model_followup(entry.scheduling);
                    let payload = FunctionResponsePayload {
                        id: entry.call.id,
                        name: entry.call.name,
                        response: json!({
                            "error": "Tool approval timed out and was automatically denied.",
                            "policy": {
                                "action": "denied_by_user",
                                "approved": false,
                                "reason": "timeout",
                                "instruction": "Do not retry automatically. Inform the user that the confirmation timed out."
                            }
                        }),
                        scheduling: entry.scheduling,
                    };
                    if !emit_event(
                        event_tx,
                        SessionEvent::ApprovalResolved {
                            request_id,
                            approved: false,
                        },
                    )
                    .await
                    {
                        LoopStep::Break
                    } else if let Some(tx) = active_tx.as_mut()
                        && let Err(err) = send_with_timeout(tx.send_tool_response(&[payload])).await
                    {
                        tracing::warn!(error = %err, "Failed to send timed-out approval toolResponse");
                        LoopStep::Reconnect {
                            immediate_first_attempt: false,
                            emit_error_if_unresumable: true,
                        }
                    } else {
                        session_state.on_tool_response_sent(followup);
                        if !flush_activity(&mut session_state, event_tx).await {
                            LoopStep::Break
                        } else if session_state.should_reconnect_for_go_away() {
                            LoopStep::Reconnect {
                                immediate_first_attempt: true,
                                emit_error_if_unresumable: true,
                            }
                        } else {
                            LoopStep::Continue
                        }
                    }
                } else {
                    LoopStep::Continue
                }
            }
            tool_msg = tool_done_rx.recv() => {
                match tool_msg {
                    Some(mut msg) => {
                        if let Some(run_id) = msg.run_id {
                            tool_handles.remove(&run_id);
                            active_tool_meta.remove(&run_id);
                            if !session_state.finish_tool(msg.session_gen, run_id) {
                                LoopStep::Continue
                            } else {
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
                                        Ok(()) => {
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
                                        } else if !flush_activity(&mut session_state, event_tx).await {
                                            LoopStep::Break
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
                                        tracing::warn!(error = %err, "Failed to send toolResponse to Gemini");
                                        LoopStep::Reconnect {
                                            immediate_first_attempt: false,
                                            emit_error_if_unresumable: true,
                                        }
                                    }
                                }
                            }
                        } else if msg.session_gen != session_state.session_gen() {
                            LoopStep::Continue
                        } else {
                            if let Some(sig) = msg.signature.take()
                                && let Some(warning) =
                                    session_guard.after_call(sig, msg.failed, msg.observation)
                            {
                                inject_guardrail_warning(&mut msg.payload.response, warning);
                            }
                            let followup = expects_model_followup(msg.payload.scheduling);
                            let write_res = if let Some(tx) = active_tx.as_mut() {
                                match send_post_action_frame_if_allowed(
                                    tx,
                                    session_state.screen_active(),
                                    msg.post_action_frame.take(),
                                )
                                .await
                                {
                                    Ok(()) => {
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
                                    if session_state.should_reconnect_for_go_away() {
                                        LoopStep::Reconnect {
                                            immediate_first_attempt: true,
                                            emit_error_if_unresumable: true,
                                        }
                                    } else {
                                        LoopStep::Continue
                                    }
                                }
                                Err(err) => {
                                    tracing::warn!(error = %err, "Failed to send silent toolResponse to Gemini");
                                    LoopStep::Reconnect {
                                        immediate_first_attempt: false,
                                        emit_error_if_unresumable: true,
                                    }
                                }
                            }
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
                    &mut pending_approvals,
                    &tool_done_tx,
                    event_tx,
                )
                .await
            }
            events_res = gemini_rx.next_events() => {
                match events_res {
                    Ok(Some(events)) => {
                        handle_gemini_events(
                            events,
                            tools,
                            &session_cfg,
                            opts.tool_policy.as_ref(),
                            approval_timeout,
                            &mut session_state,
                            &mut session_guard,
                            active_tx,
                            tool_handles,
                            silent_tool_handles,
                            &mut active_tool_meta,
                            &mut pending_approvals,
                            &mut next_approval_id,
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

                let _ = reject_all_pending_approvals(&mut pending_approvals, event_tx).await;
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
    silent_tool_handles: &mut Vec<JoinHandle<()>>,
    active_tool_meta: &mut HashMap<ToolRunId, ActiveToolMeta>,
    pending_approvals: &mut HashMap<u64, PendingApproval>,
    tool_done_tx: &mpsc::Sender<ToolFinishedMsg>,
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
            let _ = reject_all_pending_approvals(pending_approvals, event_tx).await;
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
            match validate_video_frame_bytes(mime_type, &data) {
                Ok(norm_mime) => send_with_timeout(tx.send_video_frame(norm_mime, &data)).await,
                Err(reason) => {
                    tracing::debug!(reason, size = data.len(), "Ignoring invalid video frame");
                    Ok(())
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
                let new_instruction = build_effective_system_instruction(
                    tools,
                    Local::now(),
                    session_cfg.proactive_video,
                    active,
                );
                session_cfg.system_instruction = new_instruction.clone();
                send_with_timeout(tx.send_context_update(Some(&new_instruction), None)).await
            } else {
                Ok(())
            }
        }
        SessionCommand::ApprovalDecision {
            request_id,
            approved,
        } => {
            let Some(entry) = pending_approvals.remove(&request_id) else {
                return LoopStep::Continue;
            };
            session_state.remove_pending_approval(request_id);
            if !emit_event(
                event_tx,
                SessionEvent::ApprovalResolved {
                    request_id,
                    approved,
                },
            )
            .await
            {
                return LoopStep::Break;
            }
            if entry.session_gen != session_state.session_gen() {
                if !flush_activity(session_state, event_tx).await {
                    return LoopStep::Break;
                }
                return LoopStep::Continue;
            }
            if approved {
                spawn_tool_execution(
                    entry.call,
                    entry.scheduling,
                    entry.signature,
                    tools,
                    session_state,
                    tool_handles,
                    silent_tool_handles,
                    active_tool_meta,
                    tool_done_tx,
                );
                if !flush_activity(session_state, event_tx).await {
                    return LoopStep::Break;
                }
                return LoopStep::Continue;
            }
            if let Some(sig) = entry.signature {
                let _ = session_guard.after_call(sig, false, None);
            }
            let followup = expects_model_followup(entry.scheduling);
            let payload = FunctionResponsePayload {
                id: entry.call.id,
                name: entry.call.name,
                response: json!({
                    "error": "Tool execution was denied by the user.",
                    "policy": {
                        "action": "denied_by_user",
                        "approved": false,
                        "reason": "user_denied",
                        "instruction": "Respect the user's decision. Do not retry this action."
                    }
                }),
                scheduling: entry.scheduling,
            };
            let res = send_with_timeout(tx.send_tool_response(&[payload])).await;
            if res.is_ok() {
                session_state.on_tool_response_sent(followup);
            }
            if !flush_activity(session_state, event_tx).await {
                return LoopStep::Break;
            }
            res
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
            let dropped = reject_all_pending_approvals(pending_approvals, event_tx).await;
            for entry in dropped {
                cancelled_responses.push(FunctionResponsePayload {
                    id: entry.call.id,
                    name: entry.call.name,
                    response: json!({
                        "error": "Tool execution was cancelled by the user.",
                        "policy": {
                            "action": "cancelled_by_user",
                            "instruction": "Stop the current tool sequence and wait for the user's next instruction."
                        }
                    }),
                    scheduling: entry.scheduling,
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
    approval_timeout: Duration,
    session_state: &mut SessionState,
    session_guard: &mut SessionGuard,
    active_tx: &mut Option<GeminiSender>,
    tool_handles: &mut HashMap<ToolRunId, JoinHandle<()>>,
    silent_tool_handles: &mut Vec<JoinHandle<()>>,
    active_tool_meta: &mut HashMap<ToolRunId, ActiveToolMeta>,
    pending_approvals: &mut HashMap<u64, PendingApproval>,
    next_approval_id: &mut u64,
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
                silent_tool_handles.retain(|handle| !handle.is_finished());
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
                            PolicyDecision::Allow { .. } => {}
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
                            PolicyDecision::RequireApproval(proposal) => {
                                let request_id = *next_approval_id;
                                *next_approval_id = next_approval_id.wrapping_add(1).max(1);
                                let timeout_secs = approval_timeout.as_secs().max(1);
                                session_state.add_pending_approval(
                                    request_id,
                                    call.name.clone(),
                                    proposal.title.clone(),
                                );
                                pending_approvals.insert(
                                    request_id,
                                    PendingApproval {
                                        session_gen: session_state.session_gen(),
                                        call: call.clone(),
                                        scheduling,
                                        signature,
                                        deadline: Instant::now() + approval_timeout,
                                    },
                                );
                                if !emit_event(
                                    event_tx,
                                    SessionEvent::ApprovalRequired {
                                        request_id,
                                        tool: call.name,
                                        title: proposal.title,
                                        summary: proposal.summary,
                                        detail: proposal.detail,
                                        reason: proposal.reason,
                                        timeout_secs,
                                    },
                                )
                                .await
                                {
                                    return LoopStep::Break;
                                }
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
                let trimmed_ids: Vec<&str> = ids
                    .iter()
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .collect();
                let to_cancel: Vec<u64> = pending_approvals
                    .iter()
                    .filter(|(_, entry)| {
                        entry
                            .call
                            .id
                            .as_deref()
                            .is_some_and(|cid| trimmed_ids.contains(&cid.trim()))
                    })
                    .map(|(&rid, _)| rid)
                    .collect();
                for request_id in to_cancel {
                    pending_approvals.remove(&request_id);
                    session_state.remove_pending_approval(request_id);
                    if !emit_event(
                        event_tx,
                        SessionEvent::ApprovalResolved {
                            request_id,
                            approved: false,
                        },
                    )
                    .await
                    {
                        return LoopStep::Break;
                    }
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
    silent_tool_handles: &mut Vec<JoinHandle<()>>,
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
        let mut reconnect_cfg = session_cfg.clone();
        reconnect_cfg.session_resumption_handle = Some(handle.clone());
        reconnect_cfg.system_instruction = build_effective_system_instruction(
            tools,
            Local::now(),
            reconnect_cfg.proactive_video,
            screen_at_connect,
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
            assert_eq!(
                text_msg["clientContent"]["turns"][0]["parts"][0]["text"],
                "Xin chào"
            );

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

                let _setup = read.next().await.unwrap().unwrap();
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
                if thinking_level.is_some() {
                    assert!(
                        resp_ok["toolResponse"]["functionResponses"][0]
                            .get("scheduling")
                            .is_none()
                    );
                } else {
                    assert_eq!(
                        resp_ok["toolResponse"]["functionResponses"][0]["scheduling"],
                        "WHEN_IDLE"
                    );
                }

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
            assert_eq!(
                text_msg["clientContent"]["turns"][0]["parts"][0]["text"],
                "after-dedup"
            );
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
                assert_eq!(
                    text_msg["clientContent"]["turns"][0]["parts"][0]["text"],
                    "on-conn-2"
                );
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
                assert_eq!(
                    text_msg["clientContent"]["turns"][0]["parts"][0]["text"],
                    "after-drop"
                );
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
            assert_eq!(
                greet_msg["clientContent"]["turns"][0]["parts"][0]["text"],
                INITIAL_GREETING_TRIGGER
            );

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
            assert_eq!(
                text_msg["clientContent"]["turns"][0]["parts"][0]["text"],
                "Sau khi kết nối lại"
            );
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
    async fn policy_deny_approve_reject_and_timeout_flows() {
        use std::sync::atomic::AtomicUsize;
        use crate::policy::{ApprovalProposal, PolicyDenial, RiskTier};

        struct TestPolicy;
        impl ToolPolicy for TestPolicy {
            fn evaluate(&self, tool_name: &str, args: &Value) -> PolicyDecision {
                match args.get("mode").and_then(Value::as_str) {
                    Some("deny") => PolicyDecision::Deny(PolicyDenial::new("blocked", "no")),
                    Some("approve") | Some("reject") | Some("timeout") => {
                        PolicyDecision::RequireApproval(ApprovalProposal {
                            risk_tier: RiskTier::Sensitive,
                            title: format!("Approve {tool_name}"),
                            summary: "Needs confirmation".to_string(),
                            detail: tool_name.to_string(),
                            reason: "test".to_string(),
                        })
                    }
                    _ => PolicyDecision::Allow {
                        tier: RiskTier::ReadOnly,
                    },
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

            for (id, mode) in [
                ("c1", "deny"),
                ("c2", "approve"),
                ("c3", "reject"),
                ("c4", "timeout"),
            ] {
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
                approval_timeout: Duration::from_secs(5),
                ..Default::default()
            },
        );

        assert!(matches!(recv_event(&mut rx).await, SessionEvent::Ready { .. }));

        // c2 -> approve
        let req2 = loop {
            if let SessionEvent::ApprovalRequired { request_id, .. } = recv_event(&mut rx).await {
                break request_id;
            }
        };
        handle.send_approval_decision(req2, true).await.unwrap();
        let resolved2 = loop {
            if let SessionEvent::ApprovalResolved {
                request_id,
                approved,
            } = recv_event(&mut rx).await
            {
                break (request_id, approved);
            }
        };
        assert_eq!(resolved2, (req2, true));

        // c3 -> reject
        let req3 = loop {
            if let SessionEvent::ApprovalRequired { request_id, .. } = recv_event(&mut rx).await {
                break request_id;
            }
        };
        handle.send_approval_decision(req3, false).await.unwrap();
        let resolved3 = loop {
            if let SessionEvent::ApprovalResolved {
                request_id,
                approved,
            } = recv_event(&mut rx).await
            {
                break (request_id, approved);
            }
        };
        assert_eq!(resolved3, (req3, false));

        // c4 -> timeout (clamped min is 5s)
        let req4 = loop {
            if let SessionEvent::ApprovalRequired { request_id, .. } = recv_event(&mut rx).await {
                break request_id;
            }
        };
        let resolved4 = tokio::time::timeout(Duration::from_secs(7), async {
            loop {
                if let Some(SessionEvent::ApprovalResolved {
                    request_id,
                    approved,
                }) = rx.recv().await
                {
                    break (request_id, approved);
                }
            }
        })
        .await
        .expect("timed out waiting for approval auto-deny");
        assert_eq!(resolved4, (req4, false));

        // Give server a moment to record final response before stop
        tokio::time::sleep(Duration::from_millis(50)).await;
        handle.request_stop();
        let _ = join.await;
        let _ = server.await;

        assert_eq!(exec_count.load(Ordering::SeqCst), 1);
        let recorded = responses.lock().await;
        assert_eq!(recorded.len(), 4);
        assert_eq!(
            recorded[0]["toolResponse"]["functionResponses"][0]["response"]["policy"]["action"],
            "deny"
        );
        assert_eq!(
            recorded[1]["toolResponse"]["functionResponses"][0]["response"]["ok"],
            true
        );
        assert_eq!(
            recorded[2]["toolResponse"]["functionResponses"][0]["response"]["policy"]["action"],
            "denied_by_user"
        );
        assert_eq!(
            recorded[3]["toolResponse"]["functionResponses"][0]["response"]["policy"]["reason"],
            "timeout"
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
}
