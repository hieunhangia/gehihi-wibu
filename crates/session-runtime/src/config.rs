use agent_tools::{CommonToolEnableConfig, CommonToolsConfig};
use anyhow::{Result, bail};
use gemini_live::client::{DEFAULT_GEMINI_MODEL, DEFAULT_GEMINI_WS_URL, GeminiSessionConfig};
use gemini_live::protocol::{MediaResolution, ThinkingLevel};
use live_session::{
    DEFAULT_MAX_TOOL_CALLS_PER_TURN, MAX_MAX_TOOL_CALLS_PER_TURN, MIN_MAX_TOOL_CALLS_PER_TURN,
    SessionGuardConfig,
};
use vlm_client::VlmClientConfig;
use voice_audio::AudioEngineConfig;

pub const DEFAULT_VOICE: &str = "Aoede";
pub use tavily_client::DEFAULT_TAVILY_API_URL;

fn default_true() -> bool {
    true
}

/// Canonical OS-agnostic session configuration shared by Desktop and Android.
#[derive(Debug, Clone)]
pub struct CoreSessionConfig {
    pub gemini_api_key: String,
    pub gemini_ws_url: Option<String>,
    pub voice: Option<String>,
    pub thinking_level: Option<String>,
    pub media_resolution: Option<String>,
    pub max_tool_calls_per_turn: Option<usize>,
    pub enabled_tools: CommonToolEnableConfig,
    pub proactive_video: bool,
    pub enable_session_resumption: bool,
    pub initial_screen_active: bool,
    pub greet_on_connect: bool,
    pub enable_audio: bool,
    pub tavily_api_key: Option<String>,
    pub tavily_api_url: Option<String>,
    pub vlm: Option<VlmClientConfig>,
    pub include_desktop_paste_hints: bool,
}

impl Default for CoreSessionConfig {
    fn default() -> Self {
        Self {
            gemini_api_key: String::new(),
            gemini_ws_url: None,
            voice: Some(DEFAULT_VOICE.to_string()),
            thinking_level: Some("minimal".to_string()),
            media_resolution: Some("medium".to_string()),
            max_tool_calls_per_turn: Some(DEFAULT_MAX_TOOL_CALLS_PER_TURN),
            enabled_tools: CommonToolEnableConfig::default(),
            proactive_video: default_true(),
            enable_session_resumption: default_true(),
            initial_screen_active: default_true(),
            greet_on_connect: default_true(),
            enable_audio: default_true(),
            tavily_api_key: None,
            tavily_api_url: Some(tavily_client::DEFAULT_TAVILY_API_URL.to_string()),
            vlm: None,
            include_desktop_paste_hints: true,
        }
    }
}

impl CoreSessionConfig {
    /// Collect all human-readable validation errors without aborting on the first one.
    pub fn validate(&self) -> Vec<String> {
        let mut errors = Vec::new();
        if let Err(err) = self.to_gemini_config() {
            errors.push(err.to_string());
        }
        if let Err(err) = self.to_session_guard_config() {
            errors.push(err.to_string());
        }
        errors
    }

    pub fn to_gemini_config(&self) -> Result<GeminiSessionConfig> {
        let api_key = self.gemini_api_key.trim();
        if api_key.is_empty() {
            bail!("gemini_api_key must not be empty");
        }

        let ws_url = self
            .gemini_ws_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_GEMINI_WS_URL)
            .to_string();

        let voice = self
            .voice
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_VOICE)
            .to_string();

        let thinking_level = match self
            .thinking_level
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(raw) => Some(ThinkingLevel::parse_level(raw).ok_or_else(|| {
                anyhow::anyhow!(
                    "invalid thinking_level '{raw}': expected minimal, low, medium, or high"
                )
            })?),
            None => None,
        };

        let media_resolution = match self
            .media_resolution
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(raw) => MediaResolution::parse_setting(raw).ok_or_else(|| {
                anyhow::anyhow!(
                    "invalid media_resolution '{raw}': expected low, medium, high, or auto"
                )
            })?,
            None => Some(MediaResolution::Medium),
        };

        Ok(GeminiSessionConfig {
            ws_url,
            api_key: api_key.to_string(),
            model: DEFAULT_GEMINI_MODEL.to_string(),
            voice,
            language_code: None,
            system_instruction: String::new(),
            tool_declarations: Vec::new(),
            thinking_level,
            media_resolution,
            proactive_video: self.proactive_video,
            enable_session_resumption: self.enable_session_resumption,
            session_resumption_handle: None,
        })
    }

    pub fn to_session_guard_config(&self) -> Result<SessionGuardConfig> {
        let max_tool_calls_per_turn = match self.max_tool_calls_per_turn {
            Some(value) => {
                if !(MIN_MAX_TOOL_CALLS_PER_TURN..=MAX_MAX_TOOL_CALLS_PER_TURN).contains(&value) {
                    bail!(
                        "invalid max_tool_calls_per_turn '{value}': expected integer in {MIN_MAX_TOOL_CALLS_PER_TURN}..={MAX_MAX_TOOL_CALLS_PER_TURN}"
                    );
                }
                value
            }
            None => DEFAULT_MAX_TOOL_CALLS_PER_TURN,
        };
        Ok(SessionGuardConfig {
            max_tool_calls_per_turn,
            ..SessionGuardConfig::default()
        })
    }

    pub fn to_audio_engine_config(&self) -> Result<AudioEngineConfig> {
        Ok(AudioEngineConfig::default())
    }

    pub fn to_common_tools_config(&self) -> Result<CommonToolsConfig> {
        let defaults = CommonToolsConfig::default();

        let tavily_api_key = self
            .tavily_api_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        let tavily_api_url = self
            .tavily_api_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or(defaults.tavily_api_url);

        Ok(CommonToolsConfig {
            tavily_api_key,
            tavily_api_url,
            vlm: self.vlm.clone(),
            enabled_tools: self.enabled_tools.clone(),
            include_desktop_paste_hints: self.include_desktop_paste_hints,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_core_config_uses_aoede_and_requires_api_key() {
        let cfg = CoreSessionConfig::default();
        assert_eq!(DEFAULT_VOICE, "Aoede");
        assert_eq!(cfg.voice.as_deref(), Some("Aoede"));
        assert!(!cfg.validate().is_empty());
        assert!(
            cfg.to_gemini_config()
                .unwrap_err()
                .to_string()
                .contains("gemini_api_key")
        );
    }

    #[test]
    fn valid_core_config_converts_cleanly() {
        let cfg = CoreSessionConfig {
            gemini_api_key: "secret".to_string(),
            voice: Some("Aoede".to_string()),
            thinking_level: Some("low".to_string()),
            media_resolution: Some("high".to_string()),
            max_tool_calls_per_turn: Some(25),
            include_desktop_paste_hints: false,
            ..CoreSessionConfig::default()
        };
        assert!(cfg.validate().is_empty());
        let g = cfg.to_gemini_config().unwrap();
        assert_eq!(g.voice, "Aoede");
        assert_eq!(g.thinking_level, Some(ThinkingLevel::Low));
        assert_eq!(g.media_resolution, Some(MediaResolution::High));
        let guard = cfg.to_session_guard_config().unwrap();
        assert_eq!(guard.max_tool_calls_per_turn, 25);
        let _audio = cfg.to_audio_engine_config().unwrap();
        let tools = cfg.to_common_tools_config().unwrap();
        assert!(!tools.include_desktop_paste_hints);
    }

    #[test]
    fn rejects_out_of_range_tool_limits() {
        let cfg = CoreSessionConfig {
            gemini_api_key: "k".to_string(),
            max_tool_calls_per_turn: Some(0),
            ..CoreSessionConfig::default()
        };
        let errs = cfg.validate();
        assert_eq!(errs.len(), 1);
    }
}
