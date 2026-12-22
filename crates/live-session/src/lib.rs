pub mod prompt;
pub mod runner;
pub mod state;
pub mod tool;
pub mod ui_state;

pub use prompt::{
    BASE_SYSTEM_INSTRUCTION, INITIAL_GREETING_TRIGGER, build_effective_system_instruction,
};
pub use runner::{
    MAX_VIDEO_FRAME_BYTES, SessionCommand, SessionEvent, SessionHandle, StartSessionOptions,
    normalize_video_mime_type, spawn_session, validate_video_frame_bytes,
};
pub use state::{GoAwayDecision, ServerActivity, ServerActivityState, SessionState, ToolRunId};
pub use tool::{
    BoxFuture, DEFAULT_TOOL_BUSY_STATUS_TEXT, DEFAULT_TOOL_ERROR_NOTICE_TEXT, Tool, ToolOutcome,
    ToolRegistry,
};
pub use ui_state::{
    ConnectionPhase, DesktopUiState, SubtitleSource, SubtitleState, UiStatusKind, UiStatusTone,
    UiStatusView, append_transcript_chunk,
};
