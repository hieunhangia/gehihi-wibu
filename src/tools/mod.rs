pub mod avatar_state;
pub mod type_text;
pub mod web_search;

use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use anyhow::{Result, bail};
use serde_json::{Value, json};

use crate::avatar::state::AvatarStateCommand;
use crate::config::AppConfig;
use crate::gemini::protocol::{
    FunctionBehavior, FunctionCall, FunctionDeclaration, FunctionResponseScheduling, ThinkingLevel,
};
use crate::tavily::TavilyClient;
use crate::tools::avatar_state::SetAvatarStateTool;
use crate::tools::type_text::TypeTextTool;
use crate::tools::web_search::WebSearchTool;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub const DEFAULT_TOOL_BUSY_STATUS_TEXT: &str = "Đang xử lý yêu cầu...";
pub const DEFAULT_TOOL_ERROR_NOTICE_TEXT: &str =
    "Lúc này chưa thực hiện được thao tác này, trợ lý vẫn sẽ trả lời bạn.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolOutcome {
    pub response: Value,
    pub failed: bool,
}

impl ToolOutcome {
    /// Construct a successful tool outcome with the given JSON response payload.
    pub fn ok(response: Value) -> Self {
        Self {
            response,
            failed: false,
        }
    }

    /// Construct a failed tool outcome carrying an error message.
    pub fn err(message: impl Into<String>) -> Self {
        Self {
            response: json!({ "error": message.into() }),
            failed: true,
        }
    }
}

pub trait Tool: Send + Sync {
    fn name(&self) -> &'static str;
    fn declaration(&self) -> FunctionDeclaration;

    fn system_instruction(&self) -> Option<&str> {
        None
    }

    fn busy_status_text(&self) -> &str {
        DEFAULT_TOOL_BUSY_STATUS_TEXT
    }

    fn error_notice_text(&self) -> &str {
        DEFAULT_TOOL_ERROR_NOTICE_TEXT
    }

    fn non_blocking_scheduling(&self) -> FunctionResponseScheduling {
        FunctionResponseScheduling::WhenIdle
    }

    fn reports_busy_activity(&self) -> bool {
        true
    }

    fn execute<'a>(&'a self, args: &'a Value) -> BoxFuture<'a, ToolOutcome>;
}

#[derive(Clone, Default)]
pub struct ToolRegistry {
    ordered: Vec<Arc<dyn Tool>>,
    by_name: HashMap<&'static str, Arc<dyn Tool>>,
    avatar_state_tx: Option<tokio::sync::broadcast::Sender<AvatarStateCommand>>,
}

impl fmt::Debug for ToolRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ToolRegistry")
            .field("tools", &self.names())
            .finish()
    }
}

impl ToolRegistry {
    /// Create an empty tool registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Build a `ToolRegistry` from application configuration.
    pub fn from_config(config: &AppConfig) -> Result<Self> {
        Self::from_config_with_avatar_clips(config, Vec::new())
    }

    /// Build a `ToolRegistry` from application configuration and discovered `.vrma` action clips.
    pub fn from_config_with_avatar_clips(
        config: &AppConfig,
        available_animation_clips: Vec<String>,
    ) -> Result<Self> {
        let mut registry = Self::new();
        if let Some(api_key) = config.tavily_api_key.as_deref() {
            let client = TavilyClient::new(api_key, &config.tavily_api_url)?;
            registry.register(WebSearchTool::new(client))?;
        }
        registry.register(TypeTextTool::platform_default())?;
        let (avatar_tx, _avatar_rx) = tokio::sync::broadcast::channel(32);
        registry.avatar_state_tx = Some(avatar_tx.clone());
        registry.register(SetAvatarStateTool::with_clips(
            avatar_tx,
            available_animation_clips,
        ))?;
        Ok(registry)
    }

    /// Register a concrete tool implementation.
    pub fn register<T: Tool + 'static>(&mut self, tool: T) -> Result<()> {
        self.register_arc(Arc::new(tool))
    }

    /// Register a shared tool implementation, rejecting blank or duplicate names.
    pub fn register_arc(&mut self, tool: Arc<dyn Tool>) -> Result<()> {
        let name = tool.name();
        if name.trim().is_empty() {
            bail!("tool name must not be empty");
        }
        if self.by_name.contains_key(name) {
            bail!("duplicate tool registration for '{name}'");
        }
        self.ordered.push(Arc::clone(&tool));
        self.by_name.insert(name, tool);
        Ok(())
    }

    pub fn is_empty(&self) -> bool {
        self.ordered.is_empty()
    }

    pub fn len(&self) -> usize {
        self.ordered.len()
    }

    pub fn contains(&self, name: &str) -> bool {
        self.by_name.contains_key(name)
    }

    pub fn names(&self) -> Vec<&'static str> {
        self.ordered.iter().map(|t| t.name()).collect()
    }

    pub fn declarations(&self) -> Vec<FunctionDeclaration> {
        self.ordered.iter().map(|t| t.declaration()).collect()
    }

    pub fn system_instructions(&self) -> Vec<&str> {
        self.ordered
            .iter()
            .filter_map(|t| t.system_instruction().filter(|s| !s.trim().is_empty()))
            .collect()
    }

    pub fn busy_status_text(&self, name: &str) -> &str {
        self.by_name
            .get(name)
            .map_or(DEFAULT_TOOL_BUSY_STATUS_TEXT, |t| t.busy_status_text())
    }

    pub fn error_notice_text(&self, name: &str) -> &str {
        self.by_name
            .get(name)
            .map_or(DEFAULT_TOOL_ERROR_NOTICE_TEXT, |t| t.error_notice_text())
    }

    pub fn reports_busy_activity(&self, name: &str) -> bool {
        self.by_name
            .get(name)
            .is_none_or(|t| t.reports_busy_activity())
    }

    pub fn subscribe_avatar_state(
        &self,
    ) -> Option<tokio::sync::broadcast::Receiver<AvatarStateCommand>> {
        self.avatar_state_tx.as_ref().map(|tx| tx.subscribe())
    }

    /// Determine response scheduling for a tool call based on thinking level and behavior.
    pub fn resolve_scheduling(
        &self,
        name: &str,
        thinking_level: Option<ThinkingLevel>,
    ) -> Option<FunctionResponseScheduling> {
        if thinking_level.is_some_and(ThinkingLevel::is_background_thinking) {
            return None;
        }
        let tool = self.by_name.get(name)?;
        if tool.declaration().behavior == Some(FunctionBehavior::NonBlocking) {
            Some(tool.non_blocking_scheduling())
        } else {
            None
        }
    }

    /// Dispatch a `FunctionCall` to the registered tool, returning an error payload if unknown.
    pub async fn execute(&self, call: &FunctionCall) -> ToolOutcome {
        let Some(tool) = self.by_name.get(call.name.as_str()) else {
            return ToolOutcome {
                response: json!({ "error": "Unsupported tool" }),
                failed: false,
            };
        };
        tool.execute(&call.args).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::DEFAULT_TAVILY_API_URL;
    use crate::tools::avatar_state::SET_AVATAR_STATE_TOOL_NAME;
    use crate::tools::type_text::TYPE_TEXT_TOOL_NAME;
    use crate::tools::web_search::WEB_SEARCH_TOOL_NAME;

    struct DummyTool {
        name: &'static str,
        behavior: Option<FunctionBehavior>,
        busy: &'static str,
        err_notice: &'static str,
        scheduling: FunctionResponseScheduling,
        instruction: Option<&'static str>,
    }

    impl Tool for DummyTool {
        fn name(&self) -> &'static str {
            self.name
        }

        fn declaration(&self) -> FunctionDeclaration {
            FunctionDeclaration {
                name: self.name.to_string(),
                description: "dummy".to_string(),
                parameters: json!({ "type": "object", "properties": {} }),
                behavior: self.behavior,
            }
        }

        fn system_instruction(&self) -> Option<&str> {
            self.instruction
        }

        fn busy_status_text(&self) -> &str {
            self.busy
        }

        fn error_notice_text(&self) -> &str {
            self.err_notice
        }

        fn non_blocking_scheduling(&self) -> FunctionResponseScheduling {
            self.scheduling
        }

        fn execute<'a>(&'a self, args: &'a Value) -> BoxFuture<'a, ToolOutcome> {
            Box::pin(async move { ToolOutcome::ok(json!({ "echo": args })) })
        }
    }

    fn base_config(tavily_key: Option<&str>) -> AppConfig {
        AppConfig {
            gemini_api_key: "g-key".to_string(),
            gemini_model: "gemini-4-live".to_string(),
            gemini_voice: "Aoede".to_string(),
            gemini_ws_url: "wss://example.com".to_string(),
            tavily_api_key: tavily_key.map(ToString::to_string),
            tavily_api_url: DEFAULT_TAVILY_API_URL.to_string(),
            gemini_language_code: None,
            gemini_thinking_level: None,
            gemini_proactive_video: true,
            gemini_session_resumption: true,
            gemini_greet_on_connect: true,
        }
    }

    #[test]
    fn from_config_with_and_without_tavily_key() {
        let without_search = ToolRegistry::from_config(&base_config(None)).unwrap();
        assert!(!without_search.is_empty());
        assert_eq!(without_search.len(), 2);
        assert!(without_search.contains(TYPE_TEXT_TOOL_NAME));
        assert!(without_search.contains(SET_AVATAR_STATE_TOOL_NAME));
        assert!(!without_search.contains(WEB_SEARCH_TOOL_NAME));
        assert!(without_search.subscribe_avatar_state().is_some());
        assert!(!without_search.reports_busy_activity(SET_AVATAR_STATE_TOOL_NAME));
        assert!(without_search.reports_busy_activity(TYPE_TEXT_TOOL_NAME));
        assert_eq!(
            without_search.names(),
            vec![TYPE_TEXT_TOOL_NAME, SET_AVATAR_STATE_TOOL_NAME]
        );

        let with_search = ToolRegistry::from_config(&base_config(Some("tvly-123"))).unwrap();
        assert!(!with_search.is_empty());
        assert_eq!(with_search.len(), 3);
        assert!(with_search.contains(WEB_SEARCH_TOOL_NAME));
        assert!(with_search.contains(TYPE_TEXT_TOOL_NAME));
        assert!(with_search.contains(SET_AVATAR_STATE_TOOL_NAME));
        assert!(with_search.subscribe_avatar_state().is_some());
        assert_eq!(
            with_search.names(),
            vec![
                WEB_SEARCH_TOOL_NAME,
                TYPE_TEXT_TOOL_NAME,
                SET_AVATAR_STATE_TOOL_NAME
            ]
        );
    }

    #[test]
    fn registration_order_and_blank_or_duplicate_rejection() {
        let mut reg = ToolRegistry::new();
        assert!(
            reg.register(DummyTool {
                name: "   ",
                behavior: None,
                busy: "b",
                err_notice: "e",
                scheduling: FunctionResponseScheduling::WhenIdle,
                instruction: None,
            })
            .is_err()
        );

        reg.register(DummyTool {
            name: "alpha",
            behavior: Some(FunctionBehavior::NonBlocking),
            busy: "busy-alpha",
            err_notice: "err-alpha",
            scheduling: FunctionResponseScheduling::Silent,
            instruction: Some("inst-alpha"),
        })
        .unwrap();

        reg.register(DummyTool {
            name: "beta",
            behavior: Some(FunctionBehavior::Blocking),
            busy: "busy-beta",
            err_notice: "err-beta",
            scheduling: FunctionResponseScheduling::WhenIdle,
            instruction: Some("   "),
        })
        .unwrap();

        assert!(
            reg.register(DummyTool {
                name: "alpha",
                behavior: None,
                busy: "b",
                err_notice: "e",
                scheduling: FunctionResponseScheduling::WhenIdle,
                instruction: None,
            })
            .is_err()
        );

        assert_eq!(reg.names(), vec!["alpha", "beta"]);
        assert_eq!(reg.declarations().len(), 2);
        assert_eq!(reg.system_instructions(), vec!["inst-alpha"]);
    }

    #[tokio::test]
    async fn execute_registered_and_unknown_tools() {
        let mut reg = ToolRegistry::new();
        reg.register(DummyTool {
            name: "ping",
            behavior: None,
            busy: DEFAULT_TOOL_BUSY_STATUS_TEXT,
            err_notice: DEFAULT_TOOL_ERROR_NOTICE_TEXT,
            scheduling: FunctionResponseScheduling::WhenIdle,
            instruction: None,
        })
        .unwrap();

        let ok = reg
            .execute(&FunctionCall {
                id: Some("1".to_string()),
                name: "ping".to_string(),
                args: json!({ "x": 42 }),
            })
            .await;
        assert!(!ok.failed);
        assert_eq!(ok.response, json!({ "echo": { "x": 42 } }));

        let unknown = reg
            .execute(&FunctionCall {
                id: Some("2".to_string()),
                name: "missing_tool".to_string(),
                args: json!({}),
            })
            .await;
        assert!(!unknown.failed);
        assert_eq!(unknown.response, json!({ "error": "Unsupported tool" }));
    }

    #[test]
    fn status_texts_and_resolve_scheduling() {
        let mut reg = ToolRegistry::new();
        reg.register(DummyTool {
            name: "nb",
            behavior: Some(FunctionBehavior::NonBlocking),
            busy: "Custom busy",
            err_notice: "Custom err",
            scheduling: FunctionResponseScheduling::Interrupt,
            instruction: None,
        })
        .unwrap();
        reg.register(DummyTool {
            name: "blk",
            behavior: Some(FunctionBehavior::Blocking),
            busy: DEFAULT_TOOL_BUSY_STATUS_TEXT,
            err_notice: DEFAULT_TOOL_ERROR_NOTICE_TEXT,
            scheduling: FunctionResponseScheduling::WhenIdle,
            instruction: None,
        })
        .unwrap();

        assert_eq!(reg.busy_status_text("nb"), "Custom busy");
        assert_eq!(reg.error_notice_text("nb"), "Custom err");
        assert_eq!(reg.busy_status_text("unknown"), DEFAULT_TOOL_BUSY_STATUS_TEXT);
        assert_eq!(
            reg.error_notice_text("unknown"),
            DEFAULT_TOOL_ERROR_NOTICE_TEXT
        );

        assert_eq!(
            reg.resolve_scheduling("nb", None),
            Some(FunctionResponseScheduling::Interrupt)
        );
        assert_eq!(
            reg.resolve_scheduling("nb", Some(ThinkingLevel::Minimal)),
            Some(FunctionResponseScheduling::Interrupt)
        );
        assert_eq!(reg.resolve_scheduling("nb", Some(ThinkingLevel::Low)), None);
        assert_eq!(reg.resolve_scheduling("nb", Some(ThinkingLevel::Medium)), None);
        assert_eq!(reg.resolve_scheduling("nb", Some(ThinkingLevel::High)), None);

        assert_eq!(reg.resolve_scheduling("blk", None), None);
        assert_eq!(reg.resolve_scheduling("unknown", None), None);
    }
}
