pub mod client;
pub mod protocol;

pub use client::{
    CONNECT_TIMEOUT, DEFAULT_GEMINI_MODEL, DEFAULT_GEMINI_WS_URL, GeminiReceiver, GeminiSender,
    GeminiSessionConfig, SETUP_TIMEOUT, UPSTREAM_MAX_FRAME_SIZE, UPSTREAM_MAX_MESSAGE_SIZE,
    connect_session,
};
pub use protocol::{
    FunctionCall, FunctionDeclaration, FunctionResponsePayload, FunctionResponseScheduling,
    GeminiEvent, InteractionStatus, MediaResolution, SetupOptions, ThinkingLevel,
};
