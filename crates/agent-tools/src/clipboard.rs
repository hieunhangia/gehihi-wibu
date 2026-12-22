use std::sync::Arc;

use serde_json::{Value, json};

use desktop_io::typing::ClipboardPort;
use gemini_live::protocol::{FunctionBehavior, FunctionDeclaration};
use live_session::tool::{BoxFuture, Tool, ToolOutcome};

pub const CLIPBOARD_TOOL_NAME: &str = "clipboard";
pub const CLIPBOARD_BUSY_STATUS_TEXT: &str = "Đang thao tác clipboard...";
pub const CLIPBOARD_ERROR_NOTICE_TEXT: &str =
    "Không thể thao tác clipboard lúc này, trợ lý vẫn sẽ trả lời bạn.";
pub const MAX_CLIPBOARD_WRITE_CHARS: usize = 50_000;
pub const MAX_CLIPBOARD_READ_CHARS: usize = 8_000;

const CLIPBOARD_SYSTEM_INSTRUCTION: &str = "\
Sử dụng công cụ clipboard để đọc, ghi hoặc xóa nội dung văn bản trong clipboard khi người dùng yêu cầu hoặc khi cần sao chép/dán dữ liệu để hoàn thành nhiệm vụ. \
Nếu clipboard thất bại, hãy thông báo ngắn gọn bằng tiếng Việt.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClipboardAction {
    Read,
    Write,
    Clear,
}

impl ClipboardAction {
    fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "read" => Some(Self::Read),
            "write" => Some(Self::Write),
            "clear" => Some(Self::Clear),
            _ => None,
        }
    }
}

pub struct ClipboardTool {
    clipboard: Arc<dyn ClipboardPort>,
    exec_lock: Arc<tokio::sync::Mutex<()>>,
}

impl ClipboardTool {
    /// Create a new `ClipboardTool` backed by the provided [`ClipboardPort`].
    pub fn new(clipboard: Arc<dyn ClipboardPort>) -> Self {
        Self::with_exec_lock(clipboard, Arc::new(tokio::sync::Mutex::new(())))
    }

    /// Create a new `ClipboardTool` sharing an external execution lock with other desktop I/O tools.
    pub fn with_exec_lock(
        clipboard: Arc<dyn ClipboardPort>,
        exec_lock: Arc<tokio::sync::Mutex<()>>,
    ) -> Self {
        Self {
            clipboard,
            exec_lock,
        }
    }
}

impl Tool for ClipboardTool {
    fn name(&self) -> &'static str {
        CLIPBOARD_TOOL_NAME
    }

    fn declaration(&self) -> FunctionDeclaration {
        FunctionDeclaration {
            name: CLIPBOARD_TOOL_NAME.to_string(),
            description: "Read, write, or clear plain text in the system clipboard.".to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["read", "write", "clear"]
                    },
                    "text": {
                        "type": "string",
                        "description": "Plain text to write (required when action is 'write', max 50000 chars, no NUL)."
                    }
                },
                "required": ["action"]
            }),
            behavior: Some(FunctionBehavior::Blocking),
        }
    }

    fn system_instruction(&self) -> Option<&str> {
        Some(CLIPBOARD_SYSTEM_INSTRUCTION)
    }

    fn busy_status_text(&self) -> &str {
        CLIPBOARD_BUSY_STATUS_TEXT
    }

    fn error_notice_text(&self) -> &str {
        CLIPBOARD_ERROR_NOTICE_TEXT
    }

    fn execute<'a>(&'a self, args: &'a Value) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move {
            let Some(action_raw) = args.get("action").and_then(Value::as_str) else {
                return ToolOutcome::err(
                    "Missing or invalid 'action' argument: expected 'read', 'write', or 'clear'.",
                );
            };

            let Some(action) = ClipboardAction::parse(action_raw) else {
                return ToolOutcome::err(format!(
                    "Invalid 'action' argument '{action_raw}': expected 'read', 'write', or 'clear'."
                ));
            };

            let write_text: Option<String> = match action {
                ClipboardAction::Write => {
                    let Some(text) = args.get("text").and_then(Value::as_str) else {
                        return ToolOutcome::err(
                            "Missing or invalid 'text' argument: required string when action is 'write'.",
                        );
                    };
                    if text.contains('\0') {
                        return ToolOutcome::err(
                            "Invalid 'text' argument: NUL characters are not allowed.",
                        );
                    }
                    let count = text.chars().count();
                    if count > MAX_CLIPBOARD_WRITE_CHARS {
                        return ToolOutcome::err(format!(
                            "Invalid 'text' argument: exceeds maximum length of {MAX_CLIPBOARD_WRITE_CHARS} characters (got {count})."
                        ));
                    }
                    Some(text.to_owned())
                }
                ClipboardAction::Read | ClipboardAction::Clear => None,
            };

            let exec_lock = Arc::clone(&self.exec_lock);
            let clipboard = Arc::clone(&self.clipboard);

            let owned_guard = exec_lock.lock_owned().await;
            let join_res = tokio::task::spawn_blocking(move || {
                let _guard = owned_guard;
                match action {
                    ClipboardAction::Read => {
                        let text = clipboard.get_text()?;
                        match text {
                            Some(s) => {
                                let total_chars = s.chars().count();
                                let truncated = total_chars > MAX_CLIPBOARD_READ_CHARS;
                                let out = if truncated {
                                    s.chars().take(MAX_CLIPBOARD_READ_CHARS).collect::<String>()
                                } else {
                                    s
                                };
                                Ok(json!({
                                    "ok": true,
                                    "action": "read",
                                    "has_text": true,
                                    "text": out,
                                    "total_chars": total_chars,
                                    "truncated": truncated
                                }))
                            }
                            None => Ok(json!({
                                "ok": true,
                                "action": "read",
                                "has_text": false,
                                "text": null,
                                "total_chars": 0,
                                "truncated": false
                            })),
                        }
                    }
                    ClipboardAction::Write => {
                        let text = write_text.expect("validated write text");
                        let chars_written = text.chars().count();
                        clipboard.set_text(&text)?;
                        Ok(json!({
                            "ok": true,
                            "action": "write",
                            "chars_written": chars_written
                        }))
                    }
                    ClipboardAction::Clear => {
                        clipboard.clear()?;
                        Ok::<Value, anyhow::Error>(json!({
                            "ok": true,
                            "action": "clear"
                        }))
                    }
                }
            })
            .await;

            match join_res {
                Ok(Ok(val)) => ToolOutcome::ok(val),
                Ok(Err(err)) => {
                    tracing::warn!(error = %err, "clipboard tool failed");
                    ToolOutcome::err(format!("Failed to access clipboard: {err:#}"))
                }
                Err(join_err) => {
                    tracing::error!(error = %join_err, "clipboard blocking task failed");
                    ToolOutcome::err("Internal error while executing clipboard.")
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use anyhow::bail;
    use live_session::tool::ToolRegistry;

    use super::*;

    struct MockClipboard {
        text: Mutex<Option<String>>,
        ops: Mutex<Vec<String>>,
        fail_with: Option<String>,
    }

    impl MockClipboard {
        fn new(initial: Option<&str>) -> Self {
            Self {
                text: Mutex::new(initial.map(ToString::to_string)),
                ops: Mutex::new(Vec::new()),
                fail_with: None,
            }
        }

        fn failing(msg: &str) -> Self {
            Self {
                fail_with: Some(msg.to_string()),
                ..Self::new(None)
            }
        }

        fn ops(&self) -> Vec<String> {
            self.ops.lock().unwrap().clone()
        }
    }

    impl ClipboardPort for MockClipboard {
        fn get_text(&self) -> anyhow::Result<Option<String>> {
            self.ops.lock().unwrap().push("read".to_string());
            if let Some(msg) = &self.fail_with {
                bail!("{msg}");
            }
            Ok(self.text.lock().unwrap().clone())
        }

        fn set_text(&self, text: &str) -> anyhow::Result<()> {
            self.ops.lock().unwrap().push("write".to_string());
            if let Some(msg) = &self.fail_with {
                bail!("{msg}");
            }
            *self.text.lock().unwrap() = Some(text.to_string());
            Ok(())
        }

        fn clear(&self) -> anyhow::Result<()> {
            self.ops.lock().unwrap().push("clear".to_string());
            if let Some(msg) = &self.fail_with {
                bail!("{msg}");
            }
            *self.text.lock().unwrap() = None;
            Ok(())
        }
    }

    #[test]
    fn declaration_and_metadata_match_spec() {
        let tool = ClipboardTool::new(Arc::new(MockClipboard::new(None)));
        assert_eq!(tool.name(), CLIPBOARD_TOOL_NAME);

        let decl = tool.declaration();
        assert_eq!(decl.name, CLIPBOARD_TOOL_NAME);
        assert_eq!(decl.behavior, Some(FunctionBehavior::Blocking));
        assert_eq!(decl.parameters["type"], "object");
        assert_eq!(decl.parameters["required"], json!(["action"]));

        let props = decl.parameters["properties"].as_object().unwrap();
        assert_eq!(props.len(), 2);
        assert_eq!(
            props["action"]["enum"],
            json!(["read", "write", "clear"])
        );
        assert_eq!(props["text"]["type"], "string");

        assert!(tool.system_instruction().unwrap().contains("clipboard"));
        assert_eq!(tool.busy_status_text(), CLIPBOARD_BUSY_STATUS_TEXT);
        assert_eq!(tool.error_notice_text(), CLIPBOARD_ERROR_NOTICE_TEXT);

        let mut reg = ToolRegistry::new();
        reg.register(tool).unwrap();
        assert_eq!(reg.resolve_scheduling(CLIPBOARD_TOOL_NAME, None), None);
    }

    #[tokio::test]
    async fn read_empty_normal_and_truncated_utf8() {
        let cb = Arc::new(MockClipboard::new(None));
        let tool = ClipboardTool::new(Arc::clone(&cb) as Arc<dyn ClipboardPort>);

        let empty = tool.execute(&json!({ "action": "read" })).await;
        assert!(!empty.failed);
        assert_eq!(
            empty.response,
            json!({
                "ok": true,
                "action": "read",
                "has_text": false,
                "text": null,
                "total_chars": 0,
                "truncated": false
            })
        );

        let sample = "Xin chào Việt Nam!";
        *cb.text.lock().unwrap() = Some(sample.to_string());
        let normal = tool.execute(&json!({ "action": "read" })).await;
        assert!(!normal.failed);
        assert_eq!(
            normal.response,
            json!({
                "ok": true,
                "action": "read",
                "has_text": true,
                "text": sample,
                "total_chars": sample.chars().count(),
                "truncated": false
            })
        );

        let long_vn = "ệ".repeat(MAX_CLIPBOARD_READ_CHARS + 25);
        *cb.text.lock().unwrap() = Some(long_vn);
        let trunc = tool.execute(&json!({ "action": "read" })).await;
        assert!(!trunc.failed);
        assert_eq!(trunc.response["has_text"], true);
        assert_eq!(trunc.response["truncated"], true);
        assert_eq!(
            trunc.response["total_chars"],
            MAX_CLIPBOARD_READ_CHARS + 25
        );
        let out_str = trunc.response["text"].as_str().unwrap();
        assert_eq!(out_str.chars().count(), MAX_CLIPBOARD_READ_CHARS);
    }

    #[tokio::test]
    async fn write_clear_and_validation_rejections() {
        let cb = Arc::new(MockClipboard::new(Some("old")));
        let tool = ClipboardTool::new(Arc::clone(&cb) as Arc<dyn ClipboardPort>);

        // Invalid actions and write payloads rejected before touching clipboard
        let too_long = "a".repeat(MAX_CLIPBOARD_WRITE_CHARS + 1);
        let invalid_cases = vec![
            json!({}),
            json!({ "action": "paste" }),
            json!({ "action": 123 }),
            json!({ "action": "write" }),
            json!({ "action": "write", "text": 42 }),
            json!({ "action": "write", "text": "abc\0def" }),
            json!({ "action": "write", "text": too_long }),
        ];

        for args in invalid_cases {
            let outcome = tool.execute(&args).await;
            assert!(outcome.failed, "expected failure for args: {args}");
            assert!(outcome.response.get("error").is_some());
        }
        assert!(cb.ops().is_empty());

        // Write normal text
        let r_write = tool
            .execute(&json!({ "action": "write", "text": "Xin chào" }))
            .await;
        assert!(!r_write.failed);
        assert_eq!(
            r_write.response,
            json!({ "ok": true, "action": "write", "chars_written": 8 })
        );
        assert_eq!(cb.text.lock().unwrap().as_deref(), Some("Xin chào"));

        // Empty string write is allowed
        let r_empty = tool
            .execute(&json!({ "action": "write", "text": "" }))
            .await;
        assert!(!r_empty.failed);
        assert_eq!(
            r_empty.response,
            json!({ "ok": true, "action": "write", "chars_written": 0 })
        );
        assert_eq!(cb.text.lock().unwrap().as_deref(), Some(""));

        // Clear
        let r_clear = tool.execute(&json!({ "action": "clear" })).await;
        assert!(!r_clear.failed);
        assert_eq!(r_clear.response, json!({ "ok": true, "action": "clear" }));
        assert_eq!(*cb.text.lock().unwrap(), None);
    }

    #[tokio::test]
    async fn backend_failure_returns_failed_outcome() {
        let cb = Arc::new(MockClipboard::failing("clipboard locked"));
        let tool = ClipboardTool::new(Arc::clone(&cb) as Arc<dyn ClipboardPort>);

        let outcome = tool.execute(&json!({ "action": "read" })).await;
        assert!(outcome.failed);
        assert!(
            outcome.response["error"]
                .as_str()
                .unwrap()
                .contains("clipboard locked")
        );
    }
}
