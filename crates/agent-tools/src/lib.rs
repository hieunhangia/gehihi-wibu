pub mod avatar_state;
pub mod type_text;
pub mod web_search;

use anyhow::Result;
use avatar_core::AvatarStateCommand;
use live_session::ToolRegistry;
use tavily_client::TavilyClient;
use tokio::sync::broadcast;

pub use avatar_state::{SET_AVATAR_STATE_TOOL_NAME, SetAvatarStateTool};
pub use type_text::{TYPE_TEXT_BUSY_STATUS_TEXT, TYPE_TEXT_TOOL_NAME, TypeTextTool};
pub use web_search::{WEB_SEARCH_TOOL_NAME, WebSearchTool};

#[derive(Debug, Clone)]
pub struct BuiltinToolsConfig {
    pub tavily_api_key: Option<String>,
    pub tavily_api_url: String,
    pub available_animation_clips: Vec<String>,
}

impl Default for BuiltinToolsConfig {
    fn default() -> Self {
        Self {
            tavily_api_key: None,
            tavily_api_url: tavily_client::DEFAULT_TAVILY_API_URL.to_string(),
            available_animation_clips: Vec::new(),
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
    let mut registry = ToolRegistry::new();
    if let Some(api_key) = config.tavily_api_key.as_deref() {
        let client = TavilyClient::new(api_key, &config.tavily_api_url)?;
        registry.register(WebSearchTool::new(client))?;
    }
    registry.register(TypeTextTool::platform_default())?;
    let (avatar_state_tx, _avatar_rx) = broadcast::channel(32);
    registry.register(SetAvatarStateTool::with_clips(
        avatar_state_tx.clone(),
        config.available_animation_clips.clone(),
    ))?;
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
        assert_eq!(without_search.registry.len(), 2);
        assert!(without_search.registry.contains(TYPE_TEXT_TOOL_NAME));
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
            vec![TYPE_TEXT_TOOL_NAME, SET_AVATAR_STATE_TOOL_NAME]
        );

        let with_search = build_builtin_tools(&BuiltinToolsConfig {
            tavily_api_key: Some("tvly-123".to_string()),
            ..Default::default()
        })
        .unwrap();
        assert!(!with_search.registry.is_empty());
        assert_eq!(with_search.registry.len(), 3);
        assert!(with_search.registry.contains(WEB_SEARCH_TOOL_NAME));
        assert!(with_search.registry.contains(TYPE_TEXT_TOOL_NAME));
        assert!(with_search.registry.contains(SET_AVATAR_STATE_TOOL_NAME));
        let _rx = with_search.subscribe_avatar_state();
        assert_eq!(
            with_search.registry.names(),
            vec![
                WEB_SEARCH_TOOL_NAME,
                TYPE_TEXT_TOOL_NAME,
                SET_AVATAR_STATE_TOOL_NAME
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
}
