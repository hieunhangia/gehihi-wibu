use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use anyhow::{Result, bail};
use bytes::Bytes;
use serde_json::{Value, json};

use gemini_live::protocol::{
    FunctionBehavior, FunctionCall, FunctionDeclaration, FunctionResponseScheduling,
    SessionFunctionDeclaration, ThinkingLevel,
};

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub const DEFAULT_TOOL_BUSY_STATUS_TEXT: &str = "Đang xử lý yêu cầu...";
pub const DEFAULT_TOOL_ERROR_NOTICE_TEXT: &str =
    "Lúc này chưa thực hiện được thao tác này, trợ lý vẫn sẽ trả lời bạn.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolVisualFrame {
    pub mime_type: &'static str,
    pub data: Bytes,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ToolObservation {
    pub mutates_desktop: bool,
    pub screen_changed: Option<bool>,
    pub screen_fingerprint: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolOutcome {
    pub response: Value,
    pub failed: bool,
    pub post_action_frame: Option<ToolVisualFrame>,
    pub observation: Option<ToolObservation>,
}

impl ToolOutcome {
    /// Construct a successful tool outcome with the given JSON response payload.
    pub fn ok(response: Value) -> Self {
        Self {
            response,
            failed: false,
            post_action_frame: None,
            observation: None,
        }
    }

    /// Construct a failed tool outcome carrying an error message.
    pub fn err(message: impl Into<String>) -> Self {
        Self {
            response: json!({ "error": message.into() }),
            failed: true,
            post_action_frame: None,
            observation: None,
        }
    }

    /// Attach a post-action visual frame to be sent before the tool response.
    pub fn with_post_action_frame(mut self, mime_type: &'static str, data: Bytes) -> Self {
        self.post_action_frame = Some(ToolVisualFrame { mime_type, data });
        self
    }

    /// Attach a structured desktop observation for loop and stagnation guardrails.
    pub fn with_observation(mut self, observation: ToolObservation) -> Self {
        self.observation = Some(observation);
        self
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

    fn response_scheduling(&self) -> FunctionResponseScheduling {
        FunctionResponseScheduling::WhenIdle
    }

    fn preferred_behavior(&self) -> FunctionBehavior {
        if self.response_scheduling() == FunctionResponseScheduling::Silent {
            FunctionBehavior::NonBlocking
        } else {
            FunctionBehavior::Blocking
        }
    }

    fn reports_busy_activity(&self) -> bool {
        true
    }

    fn counts_toward_budget(&self) -> bool {
        self.reports_busy_activity()
    }

    fn execute<'a>(&'a self, args: &'a Value) -> BoxFuture<'a, ToolOutcome>;
}

#[derive(Clone, Default)]
pub struct ToolRegistry {
    ordered: Vec<Arc<dyn Tool>>,
    by_name: HashMap<&'static str, Arc<dyn Tool>>,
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

    pub fn declarations_for(
        &self,
        thinking_level: Option<ThinkingLevel>,
    ) -> Vec<SessionFunctionDeclaration> {
        let force_non_blocking =
            thinking_level.is_some_and(ThinkingLevel::is_background_thinking);
        self.ordered
            .iter()
            .map(|t| SessionFunctionDeclaration {
                declaration: t.declaration(),
                behavior: if force_non_blocking {
                    FunctionBehavior::NonBlocking
                } else {
                    t.preferred_behavior()
                },
            })
            .collect()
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

    pub fn counts_toward_budget(&self, name: &str) -> bool {
        self.by_name
            .get(name)
            .is_none_or(|t| t.counts_toward_budget())
    }

    /// Resolve the execution behavior for a tool given the session's thinking level.
    pub fn resolve_behavior(
        &self,
        name: &str,
        thinking_level: Option<ThinkingLevel>,
    ) -> FunctionBehavior {
        if thinking_level.is_some_and(ThinkingLevel::is_background_thinking) {
            return FunctionBehavior::NonBlocking;
        }
        self.by_name
            .get(name)
            .map_or(FunctionBehavior::Blocking, |t| t.preferred_behavior())
    }

    /// Determine response scheduling for a tool call based on thinking level and resolved behavior.
    pub fn resolve_scheduling(
        &self,
        name: &str,
        thinking_level: Option<ThinkingLevel>,
    ) -> Option<FunctionResponseScheduling> {
        if thinking_level.is_some_and(ThinkingLevel::is_background_thinking) {
            return None;
        }
        if self.resolve_behavior(name, thinking_level) == FunctionBehavior::Blocking {
            return None;
        }
        Some(self.by_name.get(name)?.response_scheduling())
    }

    /// Dispatch a `FunctionCall` to the registered tool, returning an error payload if unknown.
    pub async fn execute(&self, call: &FunctionCall) -> ToolOutcome {
        let Some(tool) = self.by_name.get(call.name.as_str()) else {
            return ToolOutcome {
                response: json!({ "error": "Unsupported tool" }),
                failed: false,
                post_action_frame: None,
                observation: None,
            };
        };
        tool.execute(&call.args).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct DummyTool {
        name: &'static str,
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

        fn response_scheduling(&self) -> FunctionResponseScheduling {
            self.scheduling
        }

        fn execute<'a>(&'a self, args: &'a Value) -> BoxFuture<'a, ToolOutcome> {
            Box::pin(async move { ToolOutcome::ok(json!({ "echo": args })) })
        }
    }

    #[test]
    fn registration_order_and_blank_or_duplicate_rejection() {
        let mut reg = ToolRegistry::new();
        assert!(
            reg.register(DummyTool {
                name: "   ",
                busy: "b",
                err_notice: "e",
                scheduling: FunctionResponseScheduling::WhenIdle,
                instruction: None,
            })
            .is_err()
        );

        reg.register(DummyTool {
            name: "alpha",
            busy: "busy-alpha",
            err_notice: "err-alpha",
            scheduling: FunctionResponseScheduling::Silent,
            instruction: Some("inst-alpha"),
        })
        .unwrap();

        reg.register(DummyTool {
            name: "beta",
            busy: "busy-beta",
            err_notice: "err-beta",
            scheduling: FunctionResponseScheduling::WhenIdle,
            instruction: Some("   "),
        })
        .unwrap();

        assert!(
            reg.register(DummyTool {
                name: "alpha",
                busy: "b",
                err_notice: "e",
                scheduling: FunctionResponseScheduling::WhenIdle,
                instruction: None,
            })
            .is_err()
        );

        assert_eq!(reg.names(), vec!["alpha", "beta"]);
        let decls_fast = reg.declarations_for(None);
        assert_eq!(decls_fast.len(), 2);
        assert_eq!(decls_fast[0].behavior, FunctionBehavior::NonBlocking);
        assert_eq!(decls_fast[1].behavior, FunctionBehavior::Blocking);
        let decls_low = reg.declarations_for(Some(ThinkingLevel::Low));
        assert_eq!(decls_low[0].behavior, FunctionBehavior::NonBlocking);
        assert_eq!(decls_low[1].behavior, FunctionBehavior::NonBlocking);
        assert_eq!(reg.system_instructions(), vec!["inst-alpha"]);
    }

    #[tokio::test]
    async fn execute_registered_and_unknown_tools() {
        let mut reg = ToolRegistry::new();
        reg.register(DummyTool {
            name: "ping",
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
    fn status_texts_and_resolve_behavior_and_scheduling() {
        let mut reg = ToolRegistry::new();
        reg.register(DummyTool {
            name: "silent",
            busy: "Custom busy",
            err_notice: "Custom err",
            scheduling: FunctionResponseScheduling::Silent,
            instruction: None,
        })
        .unwrap();
        reg.register(DummyTool {
            name: "default_sched",
            busy: DEFAULT_TOOL_BUSY_STATUS_TEXT,
            err_notice: DEFAULT_TOOL_ERROR_NOTICE_TEXT,
            scheduling: FunctionResponseScheduling::WhenIdle,
            instruction: None,
        })
        .unwrap();

        assert_eq!(reg.busy_status_text("silent"), "Custom busy");
        assert_eq!(reg.error_notice_text("silent"), "Custom err");
        assert_eq!(reg.busy_status_text("unknown"), DEFAULT_TOOL_BUSY_STATUS_TEXT);
        assert_eq!(
            reg.error_notice_text("unknown"),
            DEFAULT_TOOL_ERROR_NOTICE_TEXT
        );

        assert_eq!(
            reg.resolve_behavior("silent", None),
            FunctionBehavior::NonBlocking
        );
        assert_eq!(
            reg.resolve_scheduling("silent", None),
            Some(FunctionResponseScheduling::Silent)
        );
        assert_eq!(
            reg.resolve_scheduling("silent", Some(ThinkingLevel::Minimal)),
            Some(FunctionResponseScheduling::Silent)
        );
        assert_eq!(
            reg.resolve_behavior("silent", Some(ThinkingLevel::Low)),
            FunctionBehavior::NonBlocking
        );
        assert_eq!(
            reg.resolve_scheduling("silent", Some(ThinkingLevel::Low)),
            None
        );
        assert_eq!(
            reg.resolve_scheduling("silent", Some(ThinkingLevel::Medium)),
            None
        );
        assert_eq!(
            reg.resolve_scheduling("silent", Some(ThinkingLevel::High)),
            None
        );

        assert_eq!(
            reg.resolve_behavior("default_sched", None),
            FunctionBehavior::Blocking
        );
        assert_eq!(reg.resolve_scheduling("default_sched", None), None);
        assert_eq!(
            reg.resolve_behavior("default_sched", Some(ThinkingLevel::Minimal)),
            FunctionBehavior::Blocking
        );
        assert_eq!(
            reg.resolve_scheduling("default_sched", Some(ThinkingLevel::Minimal)),
            None
        );
        assert_eq!(
            reg.resolve_behavior("default_sched", Some(ThinkingLevel::Low)),
            FunctionBehavior::NonBlocking
        );
        assert_eq!(
            reg.resolve_scheduling("default_sched", Some(ThinkingLevel::Low)),
            None
        );
        assert_eq!(reg.resolve_scheduling("unknown", None), None);
    }
}
