use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};

use desktop_io::typing::{KeyCombo, KeyboardPort};
use gemini_live::protocol::{FunctionBehavior, FunctionDeclaration};
use live_session::tool::{BoxFuture, Tool, ToolOutcome};

pub const PRESS_HOTKEY_TOOL_NAME: &str = "press_hotkey";
pub const PRESS_HOTKEY_BUSY_STATUS_TEXT: &str = "Đang nhấn phím tắt...";
pub const PRESS_HOTKEY_ERROR_NOTICE_TEXT: &str =
    "Không thể nhấn phím tắt lúc này, trợ lý vẫn sẽ trả lời bạn.";
pub const MAX_HOTKEY_REPEAT: u32 = 10;
const DEFAULT_REPEAT_DELAY: Duration = Duration::from_millis(30);

const PRESS_HOTKEY_SYSTEM_INSTRUCTION: &str = "\
Chỉ gọi công cụ press_hotkey để nhấn phím đơn hoặc tổ hợp phím khi phục vụ trực tiếp yêu cầu điều khiển máy tính của người dùng. \
Không tự ý nhấn các phím hoặc tổ hợp phím phá hủy dữ liệu (như xóa vĩnh viễn, đóng ứng dụng chưa lưu) khi người dùng chưa yêu cầu rõ ràng. \
Nếu press_hotkey thất bại, hãy giải thích ngắn gọn bằng tiếng Việt và hướng dẫn người dùng tự nhấn phím.";

pub struct PressHotkeyTool {
    keyboard: Arc<dyn KeyboardPort>,
    exec_lock: Arc<tokio::sync::Mutex<()>>,
    repeat_delay: Duration,
}

impl PressHotkeyTool {
    /// Create a new `PressHotkeyTool` backed by the provided [`KeyboardPort`].
    pub fn new(keyboard: Arc<dyn KeyboardPort>) -> Self {
        Self::with_exec_lock(keyboard, Arc::new(tokio::sync::Mutex::new(())))
    }

    /// Create a new `PressHotkeyTool` sharing an external execution lock with other desktop I/O tools.
    pub fn with_exec_lock(
        keyboard: Arc<dyn KeyboardPort>,
        exec_lock: Arc<tokio::sync::Mutex<()>>,
    ) -> Self {
        Self {
            keyboard,
            exec_lock,
            repeat_delay: DEFAULT_REPEAT_DELAY,
        }
    }

    #[cfg(test)]
    pub(crate) fn with_delay(
        keyboard: Arc<dyn KeyboardPort>,
        exec_lock: Arc<tokio::sync::Mutex<()>>,
        repeat_delay: Duration,
    ) -> Self {
        Self {
            keyboard,
            exec_lock,
            repeat_delay,
        }
    }
}

impl Tool for PressHotkeyTool {
    fn name(&self) -> &'static str {
        PRESS_HOTKEY_TOOL_NAME
    }

    fn declaration(&self) -> FunctionDeclaration {
        FunctionDeclaration {
            name: PRESS_HOTKEY_TOOL_NAME.to_string(),
            description: "Press a single key or keyboard shortcut chord (e.g. 'Enter', 'Tab', 'Escape', 'Ctrl+C', 'Ctrl+Shift+V', 'Alt+Tab', 'Super'). Only press keys directly serving the user's request; avoid destructive actions unless explicitly requested.".to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "keys": {
                        "type": "string",
                        "description": "Single key or shortcut chord, e.g. 'Enter', 'Tab', 'Escape', 'Ctrl+C', 'Ctrl+Shift+V', 'Alt+Tab', 'Super'."
                    },
                    "repeat": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": MAX_HOTKEY_REPEAT,
                        "description": "Number of times to press the key/combo (1..=10, default 1)."
                    }
                },
                "required": ["keys"]
            }),
            behavior: Some(FunctionBehavior::Blocking),
        }
    }

    fn system_instruction(&self) -> Option<&str> {
        Some(PRESS_HOTKEY_SYSTEM_INSTRUCTION)
    }

    fn busy_status_text(&self) -> &str {
        PRESS_HOTKEY_BUSY_STATUS_TEXT
    }

    fn error_notice_text(&self) -> &str {
        PRESS_HOTKEY_ERROR_NOTICE_TEXT
    }

    fn execute<'a>(&'a self, args: &'a Value) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move {
            let Some(keys_raw) = args.get("keys").and_then(Value::as_str) else {
                return ToolOutcome::err(
                    "Missing or invalid 'keys' argument: expected a non-empty key string.",
                );
            };

            let combo = match KeyCombo::parse(keys_raw) {
                Ok(parsed) => parsed,
                Err(err) => {
                    return ToolOutcome::err(format!("Invalid 'keys' argument: {err:#}"));
                }
            };

            let repeat: u32 = match args.get("repeat") {
                None | Some(Value::Null) => 1,
                Some(val) => match val.as_u64() {
                    Some(n) if (1..=MAX_HOTKEY_REPEAT as u64).contains(&n) => n as u32,
                    _ => {
                        return ToolOutcome::err(format!(
                            "Invalid 'repeat' argument: expected an integer between 1 and {MAX_HOTKEY_REPEAT}."
                        ));
                    }
                },
            };

            let canonical = combo.canonical_string();
            let exec_lock = Arc::clone(&self.exec_lock);
            let keyboard = Arc::clone(&self.keyboard);
            let repeat_delay = self.repeat_delay;

            let owned_guard = exec_lock.lock_owned().await;
            let join_res = tokio::task::spawn_blocking(move || {
                let _guard = owned_guard;
                for i in 0..repeat {
                    if i > 0 && !repeat_delay.is_zero() {
                        std::thread::sleep(repeat_delay);
                    }
                    keyboard.press_combo(&combo)?;
                }
                Ok::<(), anyhow::Error>(())
            })
            .await;

            match join_res {
                Ok(Ok(())) => ToolOutcome::ok(json!({
                    "ok": true,
                    "keys": canonical,
                    "repeat": repeat
                })),
                Ok(Err(err)) => {
                    tracing::warn!(error = %err, "press_hotkey tool failed");
                    ToolOutcome::err(format!("Failed to press hotkey: {err:#}"))
                }
                Err(join_err) => {
                    tracing::error!(error = %join_err, "press_hotkey blocking task failed");
                    ToolOutcome::err("Internal error while executing press_hotkey.")
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use anyhow::bail;
    use live_session::tool::ToolRegistry;

    use super::*;

    struct MockKeyboard {
        calls: Mutex<Vec<String>>,
        fail_with: Option<String>,
        delay: Duration,
        active: AtomicUsize,
        max_active: AtomicUsize,
    }

    impl MockKeyboard {
        fn ok() -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                fail_with: None,
                delay: Duration::ZERO,
                active: AtomicUsize::new(0),
                max_active: AtomicUsize::new(0),
            }
        }

        fn failing(msg: &str) -> Self {
            Self {
                fail_with: Some(msg.to_string()),
                ..Self::ok()
            }
        }

        fn slow(delay: Duration) -> Self {
            Self {
                delay,
                ..Self::ok()
            }
        }

        fn calls(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }

        fn max_active(&self) -> usize {
            self.max_active.load(Ordering::SeqCst)
        }
    }

    impl KeyboardPort for MockKeyboard {
        fn press_combo(&self, combo: &KeyCombo) -> anyhow::Result<()> {
            let cur = self.active.fetch_add(1, Ordering::SeqCst) + 1;
            self.max_active.fetch_max(cur, Ordering::SeqCst);

            if !self.delay.is_zero() {
                std::thread::sleep(self.delay);
            }

            self.calls.lock().unwrap().push(combo.canonical_string());
            self.active.fetch_sub(1, Ordering::SeqCst);

            if let Some(msg) = &self.fail_with {
                bail!("{msg}");
            }

            Ok(())
        }
    }

    #[test]
    fn declaration_and_metadata_match_spec() {
        let tool = PressHotkeyTool::new(Arc::new(MockKeyboard::ok()));
        assert_eq!(tool.name(), PRESS_HOTKEY_TOOL_NAME);

        let decl = tool.declaration();
        assert_eq!(decl.name, PRESS_HOTKEY_TOOL_NAME);
        assert_eq!(decl.behavior, Some(FunctionBehavior::Blocking));
        assert_eq!(decl.parameters["type"], "object");
        assert_eq!(decl.parameters["required"], json!(["keys"]));

        let props = decl.parameters["properties"].as_object().unwrap();
        assert_eq!(props.len(), 2);
        assert_eq!(props["keys"]["type"], "string");
        assert_eq!(props["repeat"]["type"], "integer");
        assert_eq!(props["repeat"]["minimum"], 1);
        assert_eq!(props["repeat"]["maximum"], MAX_HOTKEY_REPEAT);

        let instruction = tool.system_instruction().unwrap();
        assert!(instruction.contains("press_hotkey"));
        assert!(instruction.contains("phá hủy dữ liệu"));

        assert_eq!(tool.busy_status_text(), PRESS_HOTKEY_BUSY_STATUS_TEXT);
        assert!(!tool.busy_status_text().is_empty());
        assert_eq!(tool.error_notice_text(), PRESS_HOTKEY_ERROR_NOTICE_TEXT);
        assert!(!tool.error_notice_text().is_empty());

        let mut reg = ToolRegistry::new();
        reg.register(tool).unwrap();
        assert_eq!(reg.resolve_scheduling(PRESS_HOTKEY_TOOL_NAME, None), None);
    }

    #[tokio::test]
    async fn valid_single_key_chord_and_repeat() {
        let kb = Arc::new(MockKeyboard::ok());
        let tool = PressHotkeyTool::with_delay(
            Arc::clone(&kb) as Arc<dyn KeyboardPort>,
            Arc::new(tokio::sync::Mutex::new(())),
            Duration::ZERO,
        );

        let r1 = tool.execute(&json!({ "keys": "enter" })).await;
        assert!(!r1.failed);
        assert_eq!(
            r1.response,
            json!({ "ok": true, "keys": "Enter", "repeat": 1 })
        );

        let r2 = tool
            .execute(&json!({ "keys": "ctrl + shift + v", "repeat": 3 }))
            .await;
        assert!(!r2.failed);
        assert_eq!(
            r2.response,
            json!({ "ok": true, "keys": "Ctrl+Shift+V", "repeat": 3 })
        );

        let r3 = tool
            .execute(&json!({ "keys": "Tab", "repeat": null }))
            .await;
        assert!(!r3.failed);
        assert_eq!(
            r3.response,
            json!({ "ok": true, "keys": "Tab", "repeat": 1 })
        );

        assert_eq!(
            kb.calls(),
            vec!["Enter", "Ctrl+Shift+V", "Ctrl+Shift+V", "Ctrl+Shift+V", "Tab"]
        );
    }

    #[tokio::test]
    async fn invalid_keys_and_repeat_rejected_before_keyboard() {
        let kb = Arc::new(MockKeyboard::ok());
        let tool = PressHotkeyTool::new(Arc::clone(&kb) as Arc<dyn KeyboardPort>);

        let invalid_cases = vec![
            json!({}),
            json!({ "keys": "" }),
            json!({ "keys": 123 }),
            json!({ "keys": "Ctrl++A" }),
            json!({ "keys": "Unknown" }),
            json!({ "keys": "Enter", "repeat": 0 }),
            json!({ "keys": "Enter", "repeat": 11 }),
            json!({ "keys": "Enter", "repeat": -1 }),
            json!({ "keys": "Enter", "repeat": 1.5 }),
            json!({ "keys": "Enter", "repeat": "2" }),
            json!({ "keys": "Enter", "repeat": true }),
        ];

        for args in invalid_cases {
            let outcome = tool.execute(&args).await;
            assert!(outcome.failed, "expected failure for args: {args}");
            assert!(outcome.response.get("error").is_some());
        }

        assert!(kb.calls().is_empty());
    }

    #[tokio::test]
    async fn backend_failure_returns_failed_outcome() {
        let kb = Arc::new(MockKeyboard::failing("uinput unavailable"));
        let tool = PressHotkeyTool::new(Arc::clone(&kb) as Arc<dyn KeyboardPort>);

        let outcome = tool.execute(&json!({ "keys": "Ctrl+C" })).await;
        assert!(outcome.failed);
        assert!(
            outcome.response["error"]
                .as_str()
                .unwrap()
                .contains("uinput unavailable")
        );
        assert_eq!(kb.calls(), vec!["Ctrl+C"]);
    }

    #[tokio::test]
    async fn concurrent_calls_are_strictly_serialized() {
        let kb = Arc::new(MockKeyboard::slow(Duration::from_millis(30)));
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        let tool = Arc::new(PressHotkeyTool::with_delay(
            Arc::clone(&kb) as Arc<dyn KeyboardPort>,
            lock,
            Duration::ZERO,
        ));

        let t1 = Arc::clone(&tool);
        let t2 = Arc::clone(&tool);
        let (r1, r2) = tokio::join!(
            async move { t1.execute(&json!({ "keys": "Enter" })).await },
            async move { t2.execute(&json!({ "keys": "Escape" })).await },
        );

        assert!(!r1.failed);
        assert!(!r2.failed);
        assert_eq!(kb.max_active(), 1);
        assert_eq!(kb.calls().len(), 2);
    }
}
