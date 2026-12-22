pub mod guard;
pub mod policy;
pub mod prompt;
pub mod runner;
pub mod state;
pub mod tool;
pub mod ui_state;

pub use guard::{
    CallSignature, DEFAULT_MAX_BLOCKED_BEFORE_HARD_TRIP, DEFAULT_MAX_CONSECUTIVE_FAILURES,
    DEFAULT_MAX_REPEAT_INEFFECTIVE_CALLS, DEFAULT_MAX_STAGNANT_DESKTOP_STEPS,
    DEFAULT_MAX_TOOL_CALLS_PER_TURN, GuardBlock, GuardBlockReason, MAX_MAX_TOOL_CALLS_PER_TURN,
    MIN_MAX_TOOL_CALLS_PER_TURN, PreCallDecision, SessionGuard, SessionGuardConfig,
    inject_guardrail_warning,
};
pub use policy::{
    AllowAllPolicy, ApprovalProposal, DEFAULT_APPROVAL_TIMEOUT_SECS, MAX_APPROVAL_TIMEOUT_SECS,
    MIN_APPROVAL_TIMEOUT_SECS, PolicyDecision, PolicyDenial, RiskTier, ToolPolicy,
};
pub use prompt::{
    BASE_SYSTEM_INSTRUCTION, INITIAL_GREETING_TRIGGER, build_effective_system_instruction,
    build_effective_system_instruction_with_platform, detect_platform_context,
};
pub use runner::{
    MAX_VIDEO_FRAME_BYTES, SessionCommand, SessionEvent, SessionHandle, StartSessionOptions,
    normalize_video_mime_type, spawn_session, validate_video_frame_bytes,
};
pub use state::{GoAwayDecision, ServerActivity, ServerActivityState, SessionState, ToolRunId};
pub use tool::{
    BoxFuture, DEFAULT_TOOL_BUSY_STATUS_TEXT, DEFAULT_TOOL_ERROR_NOTICE_TEXT, Tool,
    ToolObservation, ToolOutcome, ToolRegistry, ToolVisualFrame,
};
pub use ui_state::{
    ConnectionPhase, DesktopUiState, UiStatusKind, UiStatusTone, UiStatusView,
};
