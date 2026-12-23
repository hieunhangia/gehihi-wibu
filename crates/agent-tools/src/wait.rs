use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};

use gemini_live::protocol::FunctionDeclaration;
use live_session::tool::{BoxFuture, Tool, ToolOutcome};

pub const WAIT_TOOL_NAME: &str = "wait";
pub const WAIT_BUSY_STATUS_TEXT: &str = "Đang chờ...";
pub const WAIT_ERROR_NOTICE_TEXT: &str = "Không thể thực hiện chờ lúc này.";
pub const MIN_WAIT_MS: u64 = 50;
pub const MAX_WAIT_MS: u64 = 10_000;

const WAIT_SYSTEM_INSTRUCTION: &str = "\
Use wait to pause briefly while an application or webpage loads before taking the next step.";

#[derive(Debug, Clone)]
pub struct WaitTool {
    exec_lock: Arc<tokio::sync::Mutex<()>>,
}

impl Default for WaitTool {
    fn default() -> Self {
        Self::new()
    }
}

impl WaitTool {
    pub fn new() -> Self {
        Self {
            exec_lock: Arc::new(tokio::sync::Mutex::new(())),
        }
    }

    /// Share an execution mutex with other desktop-mutating tools so waits serialize cleanly.
    pub fn with_exec_lock(mut self, exec_lock: Arc<tokio::sync::Mutex<()>>) -> Self {
        self.exec_lock = exec_lock;
        self
    }
}

impl Tool for WaitTool {
    fn name(&self) -> &'static str {
        WAIT_TOOL_NAME
    }

    fn declaration(&self) -> FunctionDeclaration {
        FunctionDeclaration {
            name: WAIT_TOOL_NAME.to_string(),
            description: "Wait briefly (50..=10000 ms) while an application or webpage loads before taking the next step.".to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "duration_ms": {
                        "type": "integer",
                        "minimum": MIN_WAIT_MS,
                        "maximum": MAX_WAIT_MS,
                        "description": "Duration to wait in milliseconds (50..=10000)."
                    },
                    "reason": {
                        "type": "string",
                        "description": "Optional brief reason for waiting (e.g. waiting for app to open)."
                    }
                },
                "required": ["duration_ms"]
            }),
        }
    }

    fn system_instruction(&self) -> Option<&str> {
        Some(WAIT_SYSTEM_INSTRUCTION)
    }

    fn busy_status_text(&self) -> &str {
        WAIT_BUSY_STATUS_TEXT
    }

    fn error_notice_text(&self) -> &str {
        WAIT_ERROR_NOTICE_TEXT
    }

    fn execute<'a>(&'a self, args: &'a Value) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move {
            let Some(duration_ms) = args.get("duration_ms").and_then(Value::as_u64) else {
                return ToolOutcome::err(format!(
                    "Missing or invalid 'duration_ms' argument: expected an integer between {MIN_WAIT_MS} and {MAX_WAIT_MS}."
                ));
            };

            if !(MIN_WAIT_MS..=MAX_WAIT_MS).contains(&duration_ms) {
                return ToolOutcome::err(format!(
                    "Invalid 'duration_ms' argument: must be between {MIN_WAIT_MS} and {MAX_WAIT_MS} (got {duration_ms})."
                ));
            }

            let _guard = self.exec_lock.lock().await;
            tokio::time::sleep(Duration::from_millis(duration_ms)).await;
            ToolOutcome::ok(json!({ "ok": true, "waited_ms": duration_ms }))
        })
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use live_session::tool::ToolRegistry;

    use super::*;

    #[test]
    fn declaration_and_metadata_match_spec() {
        let tool = WaitTool::new();
        assert_eq!(tool.name(), WAIT_TOOL_NAME);

        let decl = tool.declaration();
        assert_eq!(decl.name, WAIT_TOOL_NAME);
        assert_eq!(decl.parameters["type"], "object");
        assert_eq!(decl.parameters["required"], json!(["duration_ms"]));

        let props = decl.parameters["properties"].as_object().unwrap();
        assert_eq!(props.len(), 2);
        assert_eq!(props["duration_ms"]["type"], "integer");
        assert_eq!(props["duration_ms"]["minimum"], MIN_WAIT_MS);
        assert_eq!(props["duration_ms"]["maximum"], MAX_WAIT_MS);
        assert_eq!(props["reason"]["type"], "string");

        assert!(tool.system_instruction().unwrap().contains("wait"));
        assert_eq!(tool.busy_status_text(), WAIT_BUSY_STATUS_TEXT);
        assert_eq!(tool.error_notice_text(), WAIT_ERROR_NOTICE_TEXT);

        let mut reg = ToolRegistry::new();
        reg.register(tool).unwrap();
        assert_eq!(
            reg.resolve_behavior(WAIT_TOOL_NAME, None),
            gemini_live::protocol::FunctionBehavior::Blocking
        );
        assert_eq!(reg.resolve_scheduling(WAIT_TOOL_NAME, None), None);
    }

    #[tokio::test]
    async fn valid_short_sleep() {
        let tool = WaitTool::new();
        let start = Instant::now();
        let outcome = tool
            .execute(&json!({ "duration_ms": 50, "reason": "app opening" }))
            .await;
        let elapsed = start.elapsed();

        assert!(!outcome.failed);
        assert_eq!(
            outcome.response,
            json!({ "ok": true, "waited_ms": 50 })
        );
        assert!(elapsed >= Duration::from_millis(40));
    }

    #[tokio::test]
    async fn rejects_out_of_range_and_non_integer_durations() {
        let tool = WaitTool::new();
        let invalid_cases = vec![
            json!({}),
            json!({ "duration_ms": 0 }),
            json!({ "duration_ms": 49 }),
            json!({ "duration_ms": 10_001 }),
            json!({ "duration_ms": -5 }),
            json!({ "duration_ms": 50.5 }),
            json!({ "duration_ms": "50" }),
            json!({ "duration_ms": null }),
            json!({ "duration_ms": true }),
        ];

        for args in invalid_cases {
            let start = Instant::now();
            let outcome = tool.execute(&args).await;
            assert!(outcome.failed, "expected failure for args: {args}");
            assert!(outcome.response.get("error").is_some());
            assert!(start.elapsed() < Duration::from_millis(40));
        }
    }
}
