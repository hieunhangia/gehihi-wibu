use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result};

use agent_tools::ToolEnableConfig;
use gemini_live::client::GeminiSessionConfig;
use gemini_live::protocol::ThinkingLevel;
use live_session::{
    DEFAULT_APPROVAL_TIMEOUT_SECS, DEFAULT_MAX_TOOL_CALLS_PER_TURN, MAX_APPROVAL_TIMEOUT_SECS,
    MAX_MAX_TOOL_CALLS_PER_TURN, MIN_APPROVAL_TIMEOUT_SECS, MIN_MAX_TOOL_CALLS_PER_TURN,
    SessionGuardConfig,
};
use vlm_client::{DEFAULT_VLM_TIMEOUT, GroundingProfile, VlmClient, VlmClientConfig};

pub use gemini_live::DEFAULT_GEMINI_WS_URL;
pub use tavily_client::DEFAULT_TAVILY_API_URL;

#[derive(Clone)]
pub struct AppConfig {
    pub gemini_api_key: String,
    pub gemini_model: String,
    pub gemini_voice: String,
    pub gemini_ws_url: String,
    pub tavily_api_key: Option<String>,
    pub tavily_api_url: String,
    pub gemini_language_code: Option<String>,
    pub gemini_thinking_level: Option<ThinkingLevel>,
    pub gemini_proactive_video: bool,
    pub gemini_session_resumption: bool,
    pub gemini_greet_on_connect: bool,
    pub vlm: Option<VlmClientConfig>,
    pub enabled_tools: ToolEnableConfig,
    pub session_guard: SessionGuardConfig,
    pub approval_timeout_secs: u64,
    pub file_allowed_roots: Vec<PathBuf>,
}

impl fmt::Debug for AppConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppConfig")
            .field("gemini_api_key", &"[REDACTED]")
            .field("gemini_model", &self.gemini_model)
            .field("gemini_voice", &self.gemini_voice)
            .field("gemini_ws_url", &self.gemini_ws_url)
            .field(
                "tavily_api_key",
                &self.tavily_api_key.as_deref().map(|_| "[REDACTED]"),
            )
            .field("tavily_api_url", &self.tavily_api_url)
            .field("gemini_language_code", &self.gemini_language_code)
            .field("gemini_thinking_level", &self.gemini_thinking_level)
            .field("gemini_proactive_video", &self.gemini_proactive_video)
            .field("gemini_session_resumption", &self.gemini_session_resumption)
            .field("gemini_greet_on_connect", &self.gemini_greet_on_connect)
            .field("vlm", &self.vlm)
            .field("enabled_tools", &self.enabled_tools)
            .field("session_guard", &self.session_guard)
            .field("approval_timeout_secs", &self.approval_timeout_secs)
            .field("file_allowed_roots", &self.file_allowed_roots)
            .finish()
    }
}

impl AppConfig {
    /// Load configuration from process environment variables.
    pub fn from_env() -> Result<Self> {
        Self::from_lookup(|k| std::env::var(k).ok())
    }

    /// Load configuration using a custom key-lookup function.
    pub fn from_lookup<F>(lookup: F) -> Result<Self>
    where
        F: Fn(&str) -> Option<String>,
    {
        let get_trimmed = |key: &str| -> Option<String> {
            lookup(key).and_then(|v| {
                let trimmed = v.trim();
                if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed.to_string())
                }
            })
        };

        let require = |key: &str| -> Result<String> {
            get_trimmed(key).with_context(|| format!("missing or empty required env var {key}"))
        };

        let gemini_api_key = require("GEMINI_API_KEY")?;
        let gemini_model = require("GEMINI_MODEL")?;
        let gemini_voice = require("GEMINI_VOICE")?;

        let gemini_ws_url =
            get_trimmed("GEMINI_WS_URL").unwrap_or_else(|| DEFAULT_GEMINI_WS_URL.to_string());
        let tavily_api_key = get_trimmed("TAVILY_API_KEY");
        let tavily_api_url =
            get_trimmed("TAVILY_API_URL").unwrap_or_else(|| DEFAULT_TAVILY_API_URL.to_string());
        let gemini_language_code = get_trimmed("GEMINI_LANGUAGE_CODE");

        let gemini_thinking_level = match get_trimmed("GEMINI_THINKING_LEVEL") {
            Some(raw) => {
                let level = ThinkingLevel::parse_level(&raw).ok_or_else(|| {
                    anyhow::anyhow!(
                        "invalid GEMINI_THINKING_LEVEL value '{raw}': expected minimal, low, medium, or high"
                    )
                })?;
                Some(level)
            }
            None => None,
        };

        let gemini_proactive_video =
            parse_bool_var("GEMINI_PROACTIVE_VIDEO", get_trimmed("GEMINI_PROACTIVE_VIDEO"), true)?;
        let gemini_session_resumption = parse_bool_var(
            "GEMINI_SESSION_RESUMPTION",
            get_trimmed("GEMINI_SESSION_RESUMPTION"),
            true,
        )?;
        let gemini_greet_on_connect = parse_bool_var(
            "GEMINI_GREET_ON_CONNECT",
            get_trimmed("GEMINI_GREET_ON_CONNECT"),
            true,
        )?;

        let enabled_tools = ToolEnableConfig {
            web_search: parse_bool_var(
                "TOOL_WEB_SEARCH_ENABLED",
                get_trimmed("TOOL_WEB_SEARCH_ENABLED"),
                true,
            )?,
            type_text: parse_bool_var(
                "TOOL_TYPE_TEXT_ENABLED",
                get_trimmed("TOOL_TYPE_TEXT_ENABLED"),
                true,
            )?,
            set_avatar_state: parse_bool_var(
                "TOOL_SET_AVATAR_STATE_ENABLED",
                get_trimmed("TOOL_SET_AVATAR_STATE_ENABLED"),
                true,
            )?,
            press_hotkey: parse_bool_var(
                "TOOL_PRESS_HOTKEY_ENABLED",
                get_trimmed("TOOL_PRESS_HOTKEY_ENABLED"),
                true,
            )?,
            clipboard: parse_bool_var(
                "TOOL_CLIPBOARD_ENABLED",
                get_trimmed("TOOL_CLIPBOARD_ENABLED"),
                true,
            )?,
            wait: parse_bool_var("TOOL_WAIT_ENABLED", get_trimmed("TOOL_WAIT_ENABLED"), true)?,
            click_screen: parse_bool_var(
                "TOOL_CLICK_SCREEN_ENABLED",
                get_trimmed("TOOL_CLICK_SCREEN_ENABLED"),
                true,
            )?,
            scroll_screen: parse_bool_var(
                "TOOL_SCROLL_SCREEN_ENABLED",
                get_trimmed("TOOL_SCROLL_SCREEN_ENABLED"),
                true,
            )?,
            drag_screen: parse_bool_var(
                "TOOL_DRAG_SCREEN_ENABLED",
                get_trimmed("TOOL_DRAG_SCREEN_ENABLED"),
                true,
            )?,
            open_target: parse_bool_var(
                "TOOL_OPEN_TARGET_ENABLED",
                get_trimmed("TOOL_OPEN_TARGET_ENABLED"),
                true,
            )?,
            window_control: parse_bool_var(
                "TOOL_WINDOW_CONTROL_ENABLED",
                get_trimmed("TOOL_WINDOW_CONTROL_ENABLED"),
                true,
            )?,
            system_control: parse_bool_var(
                "TOOL_SYSTEM_CONTROL_ENABLED",
                get_trimmed("TOOL_SYSTEM_CONTROL_ENABLED"),
                true,
            )?,
            run_shell: parse_bool_var(
                "TOOL_RUN_SHELL_ENABLED",
                get_trimmed("TOOL_RUN_SHELL_ENABLED"),
                true,
            )?,
            file_ops: parse_bool_var(
                "TOOL_FILE_OPS_ENABLED",
                get_trimmed("TOOL_FILE_OPS_ENABLED"),
                true,
            )?,
        };

        let vlm_profile_raw = get_trimmed("VLM_PROFILE");
        let vlm_base_url_raw = get_trimmed("VLM_BASE_URL");
        let vlm_model_raw = get_trimmed("VLM_MODEL");
        let vlm_api_key_raw = get_trimmed("VLM_API_KEY");
        let vlm_timeout_ms_raw = get_trimmed("VLM_TIMEOUT_MS");

        let any_vlm_set = vlm_profile_raw.is_some()
            || vlm_base_url_raw.is_some()
            || vlm_model_raw.is_some()
            || vlm_api_key_raw.is_some()
            || vlm_timeout_ms_raw.is_some();

        let vlm = if any_vlm_set {
            let profile_str =
                vlm_profile_raw.context("missing or empty required env var VLM_PROFILE")?;
            let profile = GroundingProfile::parse(&profile_str).ok_or_else(|| {
                anyhow::anyhow!(
                    "invalid VLM_PROFILE value '{profile_str}': expected lfm3-vl-2b or holo2-4b"
                )
            })?;

            let base_url =
                vlm_base_url_raw.context("missing or empty required env var VLM_BASE_URL")?;

            let timeout = match vlm_timeout_ms_raw {
                Some(raw) => {
                    let ms: u64 = raw.parse().with_context(|| {
                        format!("invalid VLM_TIMEOUT_MS value '{raw}': expected positive integer")
                    })?;
                    if ms == 0 {
                        anyhow::bail!("invalid VLM_TIMEOUT_MS value '0': must be greater than zero");
                    }
                    Duration::from_millis(ms)
                }
                None => DEFAULT_VLM_TIMEOUT,
            };

            let vlm_cfg = VlmClientConfig {
                profile,
                base_url,
                model: vlm_model_raw,
                api_key: vlm_api_key_raw,
                timeout,
            };
            let _ = VlmClient::new(vlm_cfg.clone())?;
            Some(vlm_cfg)
        } else {
            None
        };

        let max_tool_calls_per_turn = match get_trimmed("AGENT_MAX_TOOL_CALLS_PER_TURN") {
            Some(raw) => {
                let value: usize = raw.parse().with_context(|| {
                    format!(
                        "invalid AGENT_MAX_TOOL_CALLS_PER_TURN value '{raw}': expected integer in {MIN_MAX_TOOL_CALLS_PER_TURN}..={MAX_MAX_TOOL_CALLS_PER_TURN}"
                    )
                })?;
                if !(MIN_MAX_TOOL_CALLS_PER_TURN..=MAX_MAX_TOOL_CALLS_PER_TURN).contains(&value) {
                    anyhow::bail!(
                        "invalid AGENT_MAX_TOOL_CALLS_PER_TURN value '{value}': expected integer in {MIN_MAX_TOOL_CALLS_PER_TURN}..={MAX_MAX_TOOL_CALLS_PER_TURN}"
                    );
                }
                value
            }
            None => DEFAULT_MAX_TOOL_CALLS_PER_TURN,
        };
        let session_guard = SessionGuardConfig {
            max_tool_calls_per_turn,
            ..SessionGuardConfig::default()
        };

        let approval_timeout_secs = match get_trimmed("AGENT_APPROVAL_TIMEOUT_SECS") {
            Some(raw) => {
                let value: u64 = raw.parse().with_context(|| {
                    format!(
                        "invalid AGENT_APPROVAL_TIMEOUT_SECS value '{raw}': expected integer in {MIN_APPROVAL_TIMEOUT_SECS}..={MAX_APPROVAL_TIMEOUT_SECS}"
                    )
                })?;
                if !(MIN_APPROVAL_TIMEOUT_SECS..=MAX_APPROVAL_TIMEOUT_SECS).contains(&value) {
                    anyhow::bail!(
                        "invalid AGENT_APPROVAL_TIMEOUT_SECS value '{value}': expected integer in {MIN_APPROVAL_TIMEOUT_SECS}..={MAX_APPROVAL_TIMEOUT_SECS}"
                    );
                }
                value
            }
            None => DEFAULT_APPROVAL_TIMEOUT_SECS,
        };

        let file_allowed_roots = match get_trimmed("AGENT_FILE_ALLOWED_ROOTS") {
            Some(raw) => std::env::split_paths(&raw)
                .filter(|p| !p.as_os_str().is_empty())
                .collect(),
            None => Vec::new(),
        };

        Ok(Self {
            gemini_api_key,
            gemini_model,
            gemini_voice,
            gemini_ws_url,
            tavily_api_key,
            tavily_api_url,
            gemini_language_code,
            gemini_thinking_level,
            gemini_proactive_video,
            gemini_session_resumption,
            gemini_greet_on_connect,
            vlm,
            enabled_tools,
            session_guard,
            approval_timeout_secs,
            file_allowed_roots,
        })
    }

    /// Build a `BuiltinToolsConfig` from this application configuration and discovered animation clips.
    pub fn to_builtin_tools_config(
        &self,
        available_animation_clips: Vec<String>,
    ) -> agent_tools::BuiltinToolsConfig {
        agent_tools::BuiltinToolsConfig {
            tavily_api_key: self.tavily_api_key.clone(),
            tavily_api_url: self.tavily_api_url.clone(),
            available_animation_clips,
            vlm: self.vlm.clone(),
            enabled_tools: self.enabled_tools.clone(),
            self_window_region: None,
        }
    }
}

impl From<&AppConfig> for GeminiSessionConfig {
    fn from(cfg: &AppConfig) -> Self {
        Self {
            ws_url: cfg.gemini_ws_url.clone(),
            api_key: cfg.gemini_api_key.clone(),
            model: cfg.gemini_model.clone(),
            voice: cfg.gemini_voice.clone(),
            language_code: cfg.gemini_language_code.clone(),
            system_instruction: String::new(),
            tool_declarations: Vec::new(),
            thinking_level: cfg.gemini_thinking_level,
            proactive_video: cfg.gemini_proactive_video,
            enable_session_resumption: cfg.gemini_session_resumption,
            session_resumption_handle: None,
        }
    }
}

/// Parse a case-insensitive boolean string (`true`/`1`/`yes`/`on` or `false`/`0`/`no`/`off`).
pub fn parse_bool_str(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Some(true),
        "false" | "0" | "no" | "off" => Some(false),
        _ => None,
    }
}

/// Parse a boolean env var via `lookup`, logging a warning and returning `default` on invalid values.
pub fn parse_bool_env_or_default<F>(name: &str, default: bool, lookup: F) -> bool
where
    F: Fn(&str) -> Option<String>,
{
    let Some(raw) = lookup(name) else {
        return default;
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return default;
    }
    match parse_bool_str(trimmed) {
        Some(val) => val,
        None => {
            tracing::warn!(
                env = name,
                value = trimmed,
                default,
                "Unrecognized boolean value for env var; using default"
            );
            default
        }
    }
}

fn parse_bool_var(name: &str, value: Option<String>, default: bool) -> Result<bool> {
    let Some(raw) = value else {
        return Ok(default);
    };
    parse_bool_str(&raw).with_context(|| format!("invalid boolean value '{raw}' for env var {name}"))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn map_lookup(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        move |k| map.get(k).cloned()
    }

    #[test]
    fn missing_or_blank_required_vars_fail_with_var_name() {
        let err = AppConfig::from_lookup(map_lookup(&[
            ("GEMINI_MODEL", "gemini-4-live"),
            ("GEMINI_VOICE", "Aoede"),
        ]))
        .unwrap_err();
        assert!(err.to_string().contains("GEMINI_API_KEY"));

        let err = AppConfig::from_lookup(map_lookup(&[
            ("GEMINI_API_KEY", "secret"),
            ("GEMINI_MODEL", "   "),
            ("GEMINI_VOICE", "Aoede"),
        ]))
        .unwrap_err();
        assert!(err.to_string().contains("GEMINI_MODEL"));

        let err = AppConfig::from_lookup(map_lookup(&[
            ("GEMINI_API_KEY", "secret"),
            ("GEMINI_MODEL", "gemini-4-live"),
            ("GEMINI_VOICE", ""),
        ]))
        .unwrap_err();
        assert!(err.to_string().contains("GEMINI_VOICE"));
    }

    #[test]
    fn defaults_and_whitespace_only_optional_vars() {
        let cfg = AppConfig::from_lookup(map_lookup(&[
            ("GEMINI_API_KEY", "  secret-key  "),
            ("GEMINI_MODEL", " gemini-4-live "),
            ("GEMINI_VOICE", " Aoede "),
            ("GEMINI_WS_URL", "   "),
            ("TAVILY_API_KEY", "\t\n"),
            ("TAVILY_API_URL", " "),
            ("GEMINI_LANGUAGE_CODE", "  "),
            ("GEMINI_THINKING_LEVEL", "   "),
            ("GEMINI_PROACTIVE_VIDEO", " "),
            ("GEMINI_SESSION_RESUMPTION", ""),
            ("GEMINI_GREET_ON_CONNECT", "  "),
        ]))
        .unwrap();

        assert_eq!(cfg.gemini_api_key, "secret-key");
        assert_eq!(cfg.gemini_model, "gemini-4-live");
        assert_eq!(cfg.gemini_voice, "Aoede");
        assert_eq!(cfg.gemini_ws_url, DEFAULT_GEMINI_WS_URL);
        assert_eq!(cfg.tavily_api_key, None);
        assert_eq!(cfg.tavily_api_url, DEFAULT_TAVILY_API_URL);
        assert_eq!(cfg.gemini_language_code, None);
        assert_eq!(cfg.gemini_thinking_level, None);
        assert!(cfg.gemini_proactive_video);
        assert!(cfg.gemini_session_resumption);
        assert!(cfg.gemini_greet_on_connect);
    }

    #[test]
    fn overrides_and_boolean_variants() {
        let cfg = AppConfig::from_lookup(map_lookup(&[
            ("GEMINI_API_KEY", "k1"),
            ("GEMINI_MODEL", "m1"),
            ("GEMINI_VOICE", "v1"),
            ("GEMINI_WS_URL", "wss://example.com/ws"),
            ("TAVILY_API_KEY", "tvly-123"),
            ("TAVILY_API_URL", "https://tavily.local/search"),
            ("GEMINI_LANGUAGE_CODE", "vi-VN"),
            ("GEMINI_THINKING_LEVEL", " Medium "),
            ("GEMINI_PROACTIVE_VIDEO", "OFF"),
            ("GEMINI_SESSION_RESUMPTION", "No"),
            ("GEMINI_GREET_ON_CONNECT", "false"),
        ]))
        .unwrap();

        assert_eq!(cfg.gemini_ws_url, "wss://example.com/ws");
        assert_eq!(cfg.tavily_api_key.as_deref(), Some("tvly-123"));
        assert_eq!(cfg.tavily_api_url, "https://tavily.local/search");
        assert_eq!(cfg.gemini_language_code.as_deref(), Some("vi-VN"));
        assert_eq!(cfg.gemini_thinking_level, Some(ThinkingLevel::Medium));
        assert!(!cfg.gemini_proactive_video);
        assert!(!cfg.gemini_session_resumption);
        assert!(!cfg.gemini_greet_on_connect);
    }

    #[test]
    fn invalid_thinking_level_and_invalid_booleans_error() {
        let err = AppConfig::from_lookup(map_lookup(&[
            ("GEMINI_API_KEY", "k"),
            ("GEMINI_MODEL", "m"),
            ("GEMINI_VOICE", "v"),
            ("GEMINI_THINKING_LEVEL", "ultra"),
        ]))
        .unwrap_err();
        assert!(err.to_string().contains("GEMINI_THINKING_LEVEL"));

        let err = AppConfig::from_lookup(map_lookup(&[
            ("GEMINI_API_KEY", "k"),
            ("GEMINI_MODEL", "m"),
            ("GEMINI_VOICE", "v"),
            ("GEMINI_PROACTIVE_VIDEO", "maybe"),
        ]))
        .unwrap_err();
        assert!(err.to_string().contains("GEMINI_PROACTIVE_VIDEO"));

        let err = AppConfig::from_lookup(map_lookup(&[
            ("GEMINI_API_KEY", "k"),
            ("GEMINI_MODEL", "m"),
            ("GEMINI_VOICE", "v"),
            ("GEMINI_SESSION_RESUMPTION", "2"),
        ]))
        .unwrap_err();
        assert!(err.to_string().contains("GEMINI_SESSION_RESUMPTION"));

        let err = AppConfig::from_lookup(map_lookup(&[
            ("GEMINI_API_KEY", "k"),
            ("GEMINI_MODEL", "m"),
            ("GEMINI_VOICE", "v"),
            ("GEMINI_GREET_ON_CONNECT", "nah"),
        ]))
        .unwrap_err();
        assert!(err.to_string().contains("GEMINI_GREET_ON_CONNECT"));

        let cfg = AppConfig::from_lookup(map_lookup(&[
            ("GEMINI_API_KEY", "k"),
            ("GEMINI_MODEL", "m"),
            ("GEMINI_VOICE", "v"),
            ("GEMINI_GREET_ON_CONNECT", "0"),
        ]))
        .unwrap();
        assert!(!cfg.gemini_greet_on_connect);
    }

    #[test]
    fn debug_redacts_both_api_keys() {
        let cfg = AppConfig::from_lookup(map_lookup(&[
            ("GEMINI_API_KEY", "super-secret-gemini-key"),
            ("GEMINI_MODEL", "m"),
            ("GEMINI_VOICE", "v"),
            ("TAVILY_API_KEY", "super-secret-tavily-key"),
        ]))
        .unwrap();

        let dbg = format!("{cfg:?}");
        assert!(!dbg.contains("super-secret-gemini-key"));
        assert!(!dbg.contains("super-secret-tavily-key"));
        assert!(dbg.contains("[REDACTED]"));
        assert!(dbg.contains("Some(\"[REDACTED]\")"));
    }

    #[test]
    fn converts_to_gemini_session_config_and_redacts_secrets() {
        use gemini_live::protocol::FunctionDeclaration;
        use serde_json::json;

        let app_cfg = AppConfig::from_lookup(map_lookup(&[
            ("GEMINI_API_KEY", "my-secret-api-key"),
            ("GEMINI_MODEL", "gemini-4-live"),
            ("GEMINI_VOICE", "Aoede"),
            ("GEMINI_LANGUAGE_CODE", "vi-VN"),
            ("GEMINI_THINKING_LEVEL", "high"),
            ("GEMINI_PROACTIVE_VIDEO", "false"),
            ("GEMINI_SESSION_RESUMPTION", "true"),
        ]))
        .unwrap();

        let mut session_cfg = GeminiSessionConfig::from(&app_cfg);
        session_cfg.session_resumption_handle = Some("secret-handle-value".to_string());
        session_cfg.tool_declarations.push(FunctionDeclaration {
            name: "search_web".to_string(),
            description: "desc".to_string(),
            parameters: json!({}),
            behavior: None,
        });

        assert_eq!(session_cfg.ws_url, app_cfg.gemini_ws_url);
        assert_eq!(session_cfg.api_key, "my-secret-api-key");
        assert_eq!(session_cfg.language_code.as_deref(), Some("vi-VN"));
        assert_eq!(session_cfg.thinking_level, Some(ThinkingLevel::High));
        assert!(!session_cfg.proactive_video);
        assert!(session_cfg.enable_session_resumption);

        let dbg = format!("{session_cfg:?}");
        assert!(!dbg.contains("my-secret-api-key"));
        assert!(!dbg.contains("secret-handle-value"));
        assert!(dbg.contains("[REDACTED]"));
        assert!(dbg.contains("search_web"));
    }

    #[test]
    fn default_enabled_tools_and_no_vlm() {
        let cfg = AppConfig::from_lookup(map_lookup(&[
            ("GEMINI_API_KEY", "k"),
            ("GEMINI_MODEL", "m"),
            ("GEMINI_VOICE", "v"),
            ("VLM_PROFILE", "  "),
            ("VLM_BASE_URL", "\t"),
            ("VLM_MODEL", ""),
            ("VLM_API_KEY", " "),
            ("VLM_TIMEOUT_MS", " "),
        ]))
        .unwrap();

        assert!(cfg.vlm.is_none());
        assert_eq!(cfg.enabled_tools, ToolEnableConfig::default());

        let builtin = cfg.to_builtin_tools_config(vec!["wave".to_string()]);
        assert!(builtin.vlm.is_none());
        assert_eq!(builtin.enabled_tools, ToolEnableConfig::default());
        assert_eq!(builtin.available_animation_clips, vec!["wave"]);
    }

    #[test]
    fn parses_all_tool_enable_toggles_and_rejects_invalid() {
        let cfg = AppConfig::from_lookup(map_lookup(&[
            ("GEMINI_API_KEY", "k"),
            ("GEMINI_MODEL", "m"),
            ("GEMINI_VOICE", "v"),
            ("TOOL_WEB_SEARCH_ENABLED", "false"),
            ("TOOL_TYPE_TEXT_ENABLED", "0"),
            ("TOOL_SET_AVATAR_STATE_ENABLED", "off"),
            ("TOOL_PRESS_HOTKEY_ENABLED", "no"),
            ("TOOL_CLIPBOARD_ENABLED", "FALSE"),
            ("TOOL_WAIT_ENABLED", "0"),
            ("TOOL_CLICK_SCREEN_ENABLED", "off"),
            ("TOOL_SCROLL_SCREEN_ENABLED", "no"),
            ("TOOL_DRAG_SCREEN_ENABLED", "false"),
            ("TOOL_OPEN_TARGET_ENABLED", "0"),
            ("TOOL_WINDOW_CONTROL_ENABLED", "off"),
            ("TOOL_SYSTEM_CONTROL_ENABLED", "0"),
            ("TOOL_RUN_SHELL_ENABLED", "true"),
            ("TOOL_FILE_OPS_ENABLED", "yes"),
        ]))
        .unwrap();

        assert_eq!(
            cfg.enabled_tools,
            ToolEnableConfig {
                web_search: false,
                type_text: false,
                set_avatar_state: false,
                press_hotkey: false,
                clipboard: false,
                wait: false,
                click_screen: false,
                scroll_screen: false,
                drag_screen: false,
                open_target: false,
                window_control: false,
                system_control: false,
                run_shell: true,
                file_ops: true,
            }
        );

        let err = AppConfig::from_lookup(map_lookup(&[
            ("GEMINI_API_KEY", "k"),
            ("GEMINI_MODEL", "m"),
            ("GEMINI_VOICE", "v"),
            ("TOOL_RUN_SHELL_ENABLED", "maybe"),
        ]))
        .unwrap_err();
        assert!(err.to_string().contains("TOOL_RUN_SHELL_ENABLED"));
    }

    #[test]
    fn parses_vlm_lfm3_defaults_without_key_or_model_override() {
        let cfg = AppConfig::from_lookup(map_lookup(&[
            ("GEMINI_API_KEY", "gemini-should-not-fallback"),
            ("GEMINI_MODEL", "m"),
            ("GEMINI_VOICE", "v"),
            ("VLM_PROFILE", "lfm3-vl-2b"),
            ("VLM_BASE_URL", "http://127.0.0.1:8080/v1"),
        ]))
        .unwrap();

        let vlm = cfg.vlm.expect("expected vlm config");
        assert_eq!(vlm.profile, GroundingProfile::Lfm3Vl2b);
        assert_eq!(vlm.base_url, "http://127.0.0.1:8080/v1");
        assert_eq!(vlm.model, None);
        assert_eq!(vlm.api_key, None);
        assert_eq!(vlm.timeout, DEFAULT_VLM_TIMEOUT);
    }

    #[test]
    fn parses_vlm_holo2_with_api_key_and_custom_options() {
        let cfg = AppConfig::from_lookup(map_lookup(&[
            ("GEMINI_API_KEY", "gemini-key"),
            ("GEMINI_MODEL", "m"),
            ("GEMINI_VOICE", "v"),
            ("VLM_PROFILE", "holo2-4b"),
            ("VLM_BASE_URL", "http://127.0.0.1:11434/v1"),
            ("VLM_MODEL", "my-local-holo2"),
            ("VLM_API_KEY", "holo-key"),
            ("VLM_TIMEOUT_MS", "2500"),
        ]))
        .unwrap();

        let vlm = cfg.vlm.as_ref().expect("expected vlm config");
        assert_eq!(vlm.profile, GroundingProfile::Holo2_4b);
        assert_eq!(vlm.base_url, "http://127.0.0.1:11434/v1");
        assert_eq!(vlm.model.as_deref(), Some("my-local-holo2"));
        assert_eq!(vlm.api_key.as_deref(), Some("holo-key"));
        assert_eq!(vlm.timeout, Duration::from_millis(2500));

        let builtin = cfg.to_builtin_tools_config(Vec::new());
        assert_eq!(
            builtin.vlm.as_ref().and_then(|v| v.model.as_deref()),
            Some("my-local-holo2")
        );
    }

    #[test]
    fn partial_or_invalid_vlm_config_errors() {
        let err = AppConfig::from_lookup(map_lookup(&[
            ("GEMINI_API_KEY", "k"),
            ("GEMINI_MODEL", "m"),
            ("GEMINI_VOICE", "v"),
            ("VLM_BASE_URL", "http://127.0.0.1:8080/v1"),
        ]))
        .unwrap_err();
        assert!(err.to_string().contains("VLM_PROFILE"));

        let err = AppConfig::from_lookup(map_lookup(&[
            ("GEMINI_API_KEY", "k"),
            ("GEMINI_MODEL", "m"),
            ("GEMINI_VOICE", "v"),
            ("VLM_PROFILE", "lfm3-vl-2b"),
        ]))
        .unwrap_err();
        assert!(err.to_string().contains("VLM_BASE_URL"));

        let err = AppConfig::from_lookup(map_lookup(&[
            ("GEMINI_API_KEY", "k"),
            ("GEMINI_MODEL", "m"),
            ("GEMINI_VOICE", "v"),
            ("VLM_PROFILE", "qwen"),
            ("VLM_BASE_URL", "http://127.0.0.1:8080/v1"),
        ]))
        .unwrap_err();
        assert!(err.to_string().contains("VLM_PROFILE"));
        assert!(err.to_string().contains("lfm3-vl-2b"));
        assert!(err.to_string().contains("holo2-4b"));

        let err = AppConfig::from_lookup(map_lookup(&[
            ("GEMINI_API_KEY", "k"),
            ("GEMINI_MODEL", "m"),
            ("GEMINI_VOICE", "v"),
            ("VLM_PROFILE", "holo2-4b"),
            ("VLM_BASE_URL", "http://127.0.0.1:8080/v1"),
            ("VLM_TIMEOUT_MS", "0"),
        ]))
        .unwrap_err();
        assert!(err.to_string().contains("VLM_TIMEOUT_MS"));

        let err = AppConfig::from_lookup(map_lookup(&[
            ("GEMINI_API_KEY", "k"),
            ("GEMINI_MODEL", "m"),
            ("GEMINI_VOICE", "v"),
            ("VLM_PROFILE", "holo2-4b"),
            ("VLM_BASE_URL", "http://127.0.0.1:8080/v1"),
            ("VLM_TIMEOUT_MS", "abc"),
        ]))
        .unwrap_err();
        assert!(err.to_string().contains("VLM_TIMEOUT_MS"));

        let err = AppConfig::from_lookup(map_lookup(&[
            ("GEMINI_API_KEY", "k"),
            ("GEMINI_MODEL", "m"),
            ("GEMINI_VOICE", "v"),
            ("VLM_PROFILE", "holo2-4b"),
            ("VLM_BASE_URL", "not-a-url"),
        ]))
        .unwrap_err();
        assert!(err.to_string().contains("base_url"));
    }

    #[test]
    fn debug_redacts_vlm_api_key() {
        let cfg = AppConfig::from_lookup(map_lookup(&[
            ("GEMINI_API_KEY", "super-secret-gemini-key"),
            ("GEMINI_MODEL", "m"),
            ("GEMINI_VOICE", "v"),
            ("TAVILY_API_KEY", "super-secret-tavily-key"),
            ("VLM_PROFILE", "holo2-4b"),
            ("VLM_BASE_URL", "http://127.0.0.1:8080/v1"),
            ("VLM_API_KEY", "super-secret-vlm-key"),
        ]))
        .unwrap();

        let dbg = format!("{cfg:?}");
        assert!(!dbg.contains("super-secret-gemini-key"));
        assert!(!dbg.contains("super-secret-tavily-key"));
        assert!(!dbg.contains("super-secret-vlm-key"));
        assert!(dbg.contains("[REDACTED]"));
        assert!(dbg.contains("session_guard"));
    }

    #[test]
    fn session_guard_defaults_on_missing_or_blank() {
        let cfg_missing = AppConfig::from_lookup(map_lookup(&[
            ("GEMINI_API_KEY", "k"),
            ("GEMINI_MODEL", "m"),
            ("GEMINI_VOICE", "v"),
        ]))
        .unwrap();
        assert_eq!(cfg_missing.session_guard, SessionGuardConfig::default());
        assert_eq!(
            cfg_missing.session_guard.max_tool_calls_per_turn,
            DEFAULT_MAX_TOOL_CALLS_PER_TURN
        );

        let cfg_empty = AppConfig::from_lookup(map_lookup(&[
            ("GEMINI_API_KEY", "k"),
            ("GEMINI_MODEL", "m"),
            ("GEMINI_VOICE", "v"),
            ("AGENT_MAX_TOOL_CALLS_PER_TURN", ""),
        ]))
        .unwrap();
        assert_eq!(cfg_empty.session_guard, SessionGuardConfig::default());

        let cfg_ws = AppConfig::from_lookup(map_lookup(&[
            ("GEMINI_API_KEY", "k"),
            ("GEMINI_MODEL", "m"),
            ("GEMINI_VOICE", "v"),
            ("AGENT_MAX_TOOL_CALLS_PER_TURN", "   "),
        ]))
        .unwrap();
        assert_eq!(cfg_ws.session_guard, SessionGuardConfig::default());
    }

    #[test]
    fn session_guard_accepts_valid_overrides_and_boundaries() {
        for (raw, expected) in [("1", 1), ("25", 25), ("500", 500)] {
            let cfg = AppConfig::from_lookup(map_lookup(&[
                ("GEMINI_API_KEY", "k"),
                ("GEMINI_MODEL", "m"),
                ("GEMINI_VOICE", "v"),
                ("AGENT_MAX_TOOL_CALLS_PER_TURN", raw),
            ]))
            .unwrap();
            assert_eq!(cfg.session_guard.max_tool_calls_per_turn, expected);
        }
    }

    #[test]
    fn session_guard_rejects_invalid_values() {
        for raw in ["0", "501", "-1", "-5", "abc"] {
            let err = AppConfig::from_lookup(map_lookup(&[
                ("GEMINI_API_KEY", "k"),
                ("GEMINI_MODEL", "m"),
                ("GEMINI_VOICE", "v"),
                ("AGENT_MAX_TOOL_CALLS_PER_TURN", raw),
            ]))
            .unwrap_err();
            let msg = err.to_string();
            assert!(
                msg.contains("AGENT_MAX_TOOL_CALLS_PER_TURN"),
                "expected var name in error for '{raw}': {msg}"
            );
            assert!(
                msg.contains("1..=500"),
                "expected range 1..=500 in error for '{raw}': {msg}"
            );
        }
    }

    #[test]
    fn approval_timeout_and_file_allowed_roots_parse_cleanly() {
        let defaults = AppConfig::from_lookup(map_lookup(&[
            ("GEMINI_API_KEY", "k"),
            ("GEMINI_MODEL", "m"),
            ("GEMINI_VOICE", "v"),
        ]))
        .unwrap();
        assert_eq!(defaults.approval_timeout_secs, DEFAULT_APPROVAL_TIMEOUT_SECS);
        assert!(defaults.file_allowed_roots.is_empty());
        assert!(defaults.enabled_tools.run_shell);
        assert!(defaults.enabled_tools.file_ops);
        assert!(defaults.enabled_tools.system_control);

        let custom = AppConfig::from_lookup(map_lookup(&[
            ("GEMINI_API_KEY", "k"),
            ("GEMINI_MODEL", "m"),
            ("GEMINI_VOICE", "v"),
            ("AGENT_APPROVAL_TIMEOUT_SECS", "45"),
            ("AGENT_FILE_ALLOWED_ROOTS", "/tmp"),
        ]))
        .unwrap();
        assert_eq!(custom.approval_timeout_secs, 45);
        assert_eq!(custom.file_allowed_roots, vec![PathBuf::from("/tmp")]);

        for bad in ["4", "121", "abc"] {
            let err = AppConfig::from_lookup(map_lookup(&[
                ("GEMINI_API_KEY", "k"),
                ("GEMINI_MODEL", "m"),
                ("GEMINI_VOICE", "v"),
                ("AGENT_APPROVAL_TIMEOUT_SECS", bad),
            ]))
            .unwrap_err();
            assert!(err.to_string().contains("AGENT_APPROVAL_TIMEOUT_SECS"));
        }
    }
}
