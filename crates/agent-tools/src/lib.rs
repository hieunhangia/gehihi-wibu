pub mod avatar_state;
pub mod clipboard;
pub mod press_hotkey;
pub mod type_text;
pub mod wait;
pub mod web_search;

use std::sync::Arc;

use anyhow::Result;
use avatar_core::AvatarStateCommand;
use live_session::ToolRegistry;
use tavily_client::TavilyClient;
use tokio::sync::broadcast;

pub use avatar_state::{SET_AVATAR_STATE_TOOL_NAME, SetAvatarStateTool};
pub use clipboard::{CLIPBOARD_TOOL_NAME, ClipboardTool};
pub use press_hotkey::{PRESS_HOTKEY_TOOL_NAME, PressHotkeyTool};
pub use type_text::{TYPE_TEXT_BUSY_STATUS_TEXT, TYPE_TEXT_TOOL_NAME, TypeTextTool};
pub use wait::{WAIT_TOOL_NAME, WaitTool};
pub use web_search::{WEB_SEARCH_TOOL_NAME, WebSearchTool};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolEnableConfig {
    pub web_search: bool,
    pub type_text: bool,
    pub set_avatar_state: bool,
    pub press_hotkey: bool,
    pub clipboard: bool,
    pub wait: bool,
    pub click_screen: bool,
    pub scroll_screen: bool,
    pub drag_screen: bool,
    pub open_target: bool,
    pub window_control: bool,
    pub run_shell: bool,
    pub file_ops: bool,
}

impl Default for ToolEnableConfig {
    fn default() -> Self {
        Self {
            web_search: true,
            type_text: true,
            set_avatar_state: true,
            press_hotkey: true,
            clipboard: true,
            wait: true,
            click_screen: true,
            scroll_screen: true,
            drag_screen: true,
            open_target: true,
            window_control: true,
            run_shell: false,
            file_ops: false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct BuiltinToolsConfig {
    pub tavily_api_key: Option<String>,
    pub tavily_api_url: String,
    pub available_animation_clips: Vec<String>,
    pub vlm: Option<vlm_client::VlmClientConfig>,
    pub enabled_tools: ToolEnableConfig,
}

impl Default for BuiltinToolsConfig {
    fn default() -> Self {
        Self {
            tavily_api_key: None,
            tavily_api_url: tavily_client::DEFAULT_TAVILY_API_URL.to_string(),
            available_animation_clips: Vec::new(),
            vlm: None,
            enabled_tools: ToolEnableConfig::default(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct BuiltinToolBundle {
    pub registry: ToolRegistry,
    pub avatar_state_tx: broadcast::Sender<AvatarStateCommand>,
}

impl BuiltinToolBundle {
    pub fn subscribe_avatar_state(&self) -> broadcast::Receiver<AvatarStateCommand> {
        self.avatar_state_tx.subscribe()
    }
}

/// Build a `ToolRegistry` populated with all enabled built-in desktop agent tools.
pub fn build_builtin_tools(config: &BuiltinToolsConfig) -> Result<BuiltinToolBundle> {
    if let Some(vlm_cfg) = &config.vlm {
        let _vlm_client = vlm_client::VlmClient::new(vlm_cfg.clone())?;
    }

    let mut registry = ToolRegistry::new();
    if config.enabled_tools.web_search
        && let Some(api_key) = config.tavily_api_key.as_deref()
    {
        let client = TavilyClient::new(api_key, &config.tavily_api_url)?;
        registry.register(WebSearchTool::new(client))?;
    }
    let needs_control = config.enabled_tools.type_text
        || config.enabled_tools.press_hotkey
        || config.enabled_tools.clipboard;
    if needs_control {
        let control_ports = desktop_io::control::create_platform_control_ports();
        let input_lock = Arc::new(tokio::sync::Mutex::new(()));

        if config.enabled_tools.type_text {
            registry.register(TypeTextTool::with_exec_lock(
                Arc::clone(&control_ports.typer),
                Arc::clone(&input_lock),
            ))?;
        }
        if config.enabled_tools.press_hotkey {
            registry.register(PressHotkeyTool::with_exec_lock(
                Arc::clone(&control_ports.keyboard),
                Arc::clone(&input_lock),
            ))?;
        }
        if config.enabled_tools.clipboard {
            registry.register(ClipboardTool::with_exec_lock(
                Arc::clone(&control_ports.clipboard),
                Arc::clone(&input_lock),
            ))?;
        }
    }
    if config.enabled_tools.wait {
        registry.register(WaitTool::new())?;
    }
    let (avatar_state_tx, _avatar_rx) = broadcast::channel(32);
    if config.enabled_tools.set_avatar_state {
        registry.register(SetAvatarStateTool::with_clips(
            avatar_state_tx.clone(),
            config.available_animation_clips.clone(),
        ))?;
    }

    tracing::info!(tools = ?registry.names(), "Registered built-in agent tools");

    Ok(BuiltinToolBundle {
        registry,
        avatar_state_tx,
    })
}

#[cfg(test)]
mod tests {
    use chrono::{Local, TimeZone};
    use gemini_live::protocol::FunctionResponseScheduling;
    use live_session::build_effective_system_instruction;

    use super::*;

    #[test]
    fn build_builtin_tools_with_and_without_tavily_key() {
        let without_search = build_builtin_tools(&BuiltinToolsConfig::default()).unwrap();
        assert!(!without_search.registry.is_empty());
        assert_eq!(without_search.registry.len(), 5);
        assert!(without_search.registry.contains(TYPE_TEXT_TOOL_NAME));
        assert!(without_search.registry.contains(PRESS_HOTKEY_TOOL_NAME));
        assert!(without_search.registry.contains(CLIPBOARD_TOOL_NAME));
        assert!(without_search.registry.contains(WAIT_TOOL_NAME));
        assert!(without_search.registry.contains(SET_AVATAR_STATE_TOOL_NAME));
        assert!(!without_search.registry.contains(WEB_SEARCH_TOOL_NAME));
        let _rx = without_search.subscribe_avatar_state();
        assert!(
            !without_search
                .registry
                .reports_busy_activity(SET_AVATAR_STATE_TOOL_NAME)
        );
        assert!(
            without_search
                .registry
                .reports_busy_activity(TYPE_TEXT_TOOL_NAME)
        );
        assert_eq!(
            without_search
                .registry
                .resolve_scheduling(SET_AVATAR_STATE_TOOL_NAME, None),
            Some(FunctionResponseScheduling::Silent)
        );
        assert_eq!(
            without_search.registry.names(),
            vec![
                TYPE_TEXT_TOOL_NAME,
                PRESS_HOTKEY_TOOL_NAME,
                CLIPBOARD_TOOL_NAME,
                WAIT_TOOL_NAME,
                SET_AVATAR_STATE_TOOL_NAME,
            ]
        );

        let with_search = build_builtin_tools(&BuiltinToolsConfig {
            tavily_api_key: Some("tvly-123".to_string()),
            ..Default::default()
        })
        .unwrap();
        assert!(!with_search.registry.is_empty());
        assert_eq!(with_search.registry.len(), 6);
        assert!(with_search.registry.contains(WEB_SEARCH_TOOL_NAME));
        assert!(with_search.registry.contains(TYPE_TEXT_TOOL_NAME));
        assert!(with_search.registry.contains(PRESS_HOTKEY_TOOL_NAME));
        assert!(with_search.registry.contains(CLIPBOARD_TOOL_NAME));
        assert!(with_search.registry.contains(WAIT_TOOL_NAME));
        assert!(with_search.registry.contains(SET_AVATAR_STATE_TOOL_NAME));
        let _rx = with_search.subscribe_avatar_state();
        assert_eq!(
            with_search.registry.names(),
            vec![
                WEB_SEARCH_TOOL_NAME,
                TYPE_TEXT_TOOL_NAME,
                PRESS_HOTKEY_TOOL_NAME,
                CLIPBOARD_TOOL_NAME,
                WAIT_TOOL_NAME,
                SET_AVATAR_STATE_TOOL_NAME,
            ]
        );
    }

    #[test]
    fn prompt_includes_web_search_instruction_when_registered() {
        let now = Local.with_ymd_and_hms(2026, 12, 14, 11, 15, 0).unwrap();

        let empty_tools = ToolRegistry::new();
        let without_tool = build_effective_system_instruction(&empty_tools, now, true, true);
        assert!(!without_tool.contains("web_search"));

        let mut with_tools = ToolRegistry::new();
        let client = TavilyClient::new("tvly-key", "https://api.tavily.com/search").unwrap();
        with_tools.register(WebSearchTool::new(client)).unwrap();

        let with_tool = build_effective_system_instruction(&with_tools, now, true, true);
        assert!(with_tool.contains("web_search"));
    }

    #[test]
    fn prompt_includes_type_text_guidance_when_registered() {
        let now = Local.with_ymd_and_hms(2026, 12, 14, 11, 15, 0).unwrap();

        let empty_tools = ToolRegistry::new();
        let without_type_text = build_effective_system_instruction(&empty_tools, now, true, true);
        assert!(!without_type_text.contains(TYPE_TEXT_TOOL_NAME));

        let mut with_tools = ToolRegistry::new();
        with_tools.register(TypeTextTool::platform_default()).unwrap();

        let with_type_text = build_effective_system_instruction(&with_tools, now, true, true);
        assert!(with_type_text.contains(TYPE_TEXT_TOOL_NAME));
        assert!(with_type_text.contains("Chỉ gọi công cụ type_text khi người dùng trực tiếp nhờ"));
        assert!(with_type_text.contains("KHÔNG hỏi xác nhận lại"));
        assert!(with_type_text.contains("KHÔNG đưa ký tự xuống dòng/Enter"));
    }

    #[test]
    fn tool_enable_config_defaults() {
        let cfg = ToolEnableConfig::default();
        assert!(cfg.web_search);
        assert!(cfg.type_text);
        assert!(cfg.set_avatar_state);
        assert!(cfg.press_hotkey);
        assert!(cfg.clipboard);
        assert!(cfg.wait);
        assert!(cfg.click_screen);
        assert!(cfg.scroll_screen);
        assert!(cfg.drag_screen);
        assert!(cfg.open_target);
        assert!(cfg.window_control);
        assert!(!cfg.run_shell);
        assert!(!cfg.file_ops);
    }

    #[test]
    fn build_builtin_tools_respects_enable_flags() {
        let cfg = BuiltinToolsConfig {
            tavily_api_key: Some("tvly-123".to_string()),
            enabled_tools: ToolEnableConfig {
                web_search: false,
                type_text: false,
                set_avatar_state: false,
                press_hotkey: false,
                clipboard: false,
                wait: false,
                ..Default::default()
            },
            ..Default::default()
        };

        let bundle = build_builtin_tools(&cfg).unwrap();
        assert!(bundle.registry.is_empty());
        assert!(!bundle.registry.contains(WEB_SEARCH_TOOL_NAME));
        assert!(!bundle.registry.contains(TYPE_TEXT_TOOL_NAME));
        assert!(!bundle.registry.contains(PRESS_HOTKEY_TOOL_NAME));
        assert!(!bundle.registry.contains(CLIPBOARD_TOOL_NAME));
        assert!(!bundle.registry.contains(WAIT_TOOL_NAME));
        assert!(!bundle.registry.contains(SET_AVATAR_STATE_TOOL_NAME));

        let mut rx = bundle.subscribe_avatar_state();
        let cmd = AvatarStateCommand {
            emotion: avatar_core::AvatarEmotion::Happy,
            intensity: 0.5,
            gesture: avatar_core::AvatarGesture::None,
            duration_sec: avatar_core::DEFAULT_EMOTION_DURATION_SEC,
            animation_clip: None,
        };
        bundle.avatar_state_tx.send(cmd.clone()).unwrap();
        assert_eq!(rx.try_recv().unwrap(), cmd);

        // Disabling only web_search leaves the remaining default tools registered
        let only_no_search = build_builtin_tools(&BuiltinToolsConfig {
            tavily_api_key: Some("tvly-123".to_string()),
            enabled_tools: ToolEnableConfig {
                web_search: false,
                ..Default::default()
            },
            ..Default::default()
        })
        .unwrap();
        assert_eq!(
            only_no_search.registry.names(),
            vec![
                TYPE_TEXT_TOOL_NAME,
                PRESS_HOTKEY_TOOL_NAME,
                CLIPBOARD_TOOL_NAME,
                WAIT_TOOL_NAME,
                SET_AVATAR_STATE_TOOL_NAME,
            ]
        );

        // Individual toggles for press_hotkey, clipboard, wait, type_text, set_avatar_state
        let no_control_tools = build_builtin_tools(&BuiltinToolsConfig {
            tavily_api_key: Some("tvly-123".to_string()),
            enabled_tools: ToolEnableConfig {
                type_text: false,
                press_hotkey: false,
                clipboard: false,
                ..Default::default()
            },
            ..Default::default()
        })
        .unwrap();
        assert_eq!(
            no_control_tools.registry.names(),
            vec![
                WEB_SEARCH_TOOL_NAME,
                WAIT_TOOL_NAME,
                SET_AVATAR_STATE_TOOL_NAME,
            ]
        );

        let no_wait_or_avatar = build_builtin_tools(&BuiltinToolsConfig {
            enabled_tools: ToolEnableConfig {
                wait: false,
                set_avatar_state: false,
                ..Default::default()
            },
            ..Default::default()
        })
        .unwrap();
        assert_eq!(
            no_wait_or_avatar.registry.names(),
            vec![
                TYPE_TEXT_TOOL_NAME,
                PRESS_HOTKEY_TOOL_NAME,
                CLIPBOARD_TOOL_NAME,
            ]
        );
    }

    #[test]
    fn build_builtin_tools_rejects_invalid_vlm_config() {
        let cfg = BuiltinToolsConfig {
            vlm: Some(vlm_client::VlmClientConfig {
                profile: vlm_client::GroundingProfile::Holo2_4b,
                base_url: "not-a-url".to_string(),
                model: None,
                api_key: None,
                timeout: vlm_client::DEFAULT_VLM_TIMEOUT,
            }),
            ..Default::default()
        };
        assert!(build_builtin_tools(&cfg).is_err());
    }
}
