//! Shared OS-agnostic session configuration, validation, and live voice+session orchestration.

pub mod config;
pub mod session;

pub use config::{CoreSessionConfig, DEFAULT_TAVILY_API_URL, DEFAULT_VOICE};
pub use session::{LiveVoiceSession, LiveVoiceSessionEvent, LiveVoiceSessionOptions};
