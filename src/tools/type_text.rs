use std::sync::Arc;

use serde_json::{Value, json};

use crate::gemini::protocol::{FunctionBehavior, FunctionDeclaration};
use crate::tools::{BoxFuture, Tool, ToolOutcome};
use crate::typing::{TextTyper, TypeTextResult, validate_printable_text};

pub const TYPE_TEXT_TOOL_NAME: &str = "type_text";
pub const TYPE_TEXT_BUSY_STATUS_TEXT: &str = "Đang gõ chữ...";
pub const TYPE_TEXT_ERROR_NOTICE_TEXT: &str =
    "Không thể gõ chữ vào máy lúc này, trợ lý vẫn sẽ trả lời bạn.";

const TYPE_TEXT_SYSTEM_INSTRUCTION: &str = "\
Chỉ gọi công cụ type_text khi người dùng trực tiếp nhờ bạn gõ, nhập hoặc điền chữ vào máy tính của họ. \
Tuyệt đối KHÔNG tự ý gọi type_text chỉ vì nhìn thấy ô nhập liệu, ô tìm kiếm hay biểu mẫu trên màn hình đang chia sẻ, ngay cả khi chế độ chủ động hướng dẫn đang bật. \
Khi người dùng đã yêu cầu gõ và nội dung cần gõ đã rõ ràng, hãy gọi type_text ngay lập tức và KHÔNG hỏi xác nhận lại thêm lần nữa; chỉ hỏi lại thật ngắn gọn nếu bạn nghe chưa rõ hoặc người dùng chưa nói nội dung cần gõ. \
Chỉ truyền đúng các ký tự in được (chữ cái, chữ số, dấu cách, dấu câu, ký hiệu) tại vị trí con trỏ hiện tại; tuyệt đối KHÔNG đưa ký tự xuống dòng/Enter, Tab, ký tự điều khiển hay phím tắt vào nội dung, và công cụ này không bao giờ tự bấm Enter hay gửi đi. \
Sau khi type_text thành công, hãy báo ngắn gọn cho người dùng biết bạn đã gõ xong và nhắc nhẹ họ tự bấm Enter hoặc nút gửi nếu cần. \
Nếu type_text thất bại, hãy giải thích ngắn gọn bằng tiếng Việt dễ hiểu và hướng dẫn họ tự gõ tay.";

pub struct TypeTextTool {
    typer: Arc<dyn TextTyper>,
    exec_lock: Arc<tokio::sync::Mutex<()>>,
}

impl TypeTextTool {
    /// Create a new `TypeTextTool` backed by the provided [`TextTyper`].
    pub fn new(typer: Arc<dyn TextTyper>) -> Self {
        Self {
            typer,
            exec_lock: Arc::new(tokio::sync::Mutex::new(())),
        }
    }

    /// Create a `TypeTextTool` using the default platform [`TextTyper`].
    pub fn platform_default() -> Self {
        Self::new(crate::typing::create_platform_typer())
    }
}

impl Tool for TypeTextTool {
    fn name(&self) -> &'static str {
        TYPE_TEXT_TOOL_NAME
    }

    fn declaration(&self) -> FunctionDeclaration {
        FunctionDeclaration {
            name: TYPE_TEXT_TOOL_NAME.to_string(),
            description: "Type exact printable text at the user's current cursor position. ONLY call this tool when the user explicitly asks you to type, enter, or fill in text on their machine; NEVER call it proactively when you see a text field on screen. Once the user requests typing and the text is clear, execute immediately without asking for confirmation again. Printable characters only (letters, numbers, spaces, punctuation, symbols); NEVER include Enter/newlines, Tab, control characters, or hotkeys. This tool never submits or presses Enter.".to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "text": {
                        "type": "string",
                        "description": "Exact printable text to type at the current cursor position (1 to 2000 Unicode characters: letters, numbers, spaces, punctuation, symbols). Must NOT contain Enter/newlines, Tab, control characters, or keyboard shortcuts."
                    }
                },
                "required": ["text"]
            }),
            behavior: Some(FunctionBehavior::Blocking),
        }
    }

    fn system_instruction(&self) -> Option<&str> {
        Some(TYPE_TEXT_SYSTEM_INSTRUCTION)
    }

    fn busy_status_text(&self) -> &str {
        TYPE_TEXT_BUSY_STATUS_TEXT
    }

    fn error_notice_text(&self) -> &str {
        TYPE_TEXT_ERROR_NOTICE_TEXT
    }

    fn execute<'a>(&'a self, args: &'a Value) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move {
            let Some(text) = args.get("text").and_then(Value::as_str) else {
                return ToolOutcome::err(
                    "Missing or invalid 'text' argument: expected a printable string.",
                );
            };

            if let Err(err) = validate_printable_text(text) {
                return ToolOutcome::err(format!("Invalid 'text' argument: {err}"));
            }

            let exec_lock = Arc::clone(&self.exec_lock);
            let typer = Arc::clone(&self.typer);
            let owned_text = text.to_owned();

            let owned_guard = exec_lock.lock_owned().await;
            let join_res = tokio::task::spawn_blocking(move || {
                let _guard = owned_guard;
                typer.type_text(&owned_text)
            })
            .await;

            match join_res {
                Ok(Ok(TypeTextResult { chars_typed })) => {
                    ToolOutcome::ok(json!({ "ok": true, "chars_typed": chars_typed }))
                }
                Ok(Err(err)) => {
                    tracing::warn!(error = %err, "type_text tool failed");
                    ToolOutcome::err(format!("Failed to type text: {err:#}"))
                }
                Err(join_err) => {
                    tracing::error!(error = %join_err, "type_text blocking task failed");
                    ToolOutcome::err("Internal error while executing type_text.")
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use anyhow::bail;

    use super::*;
    use crate::tools::ToolRegistry;
    use crate::typing::MAX_TYPE_TEXT_CHARS;

    struct MockTyper {
        calls: Mutex<Vec<String>>,
        fail_with: Option<String>,
        delay: Duration,
        active: AtomicUsize,
        max_active: AtomicUsize,
    }

    impl MockTyper {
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

    impl TextTyper for MockTyper {
        fn type_text(&self, text: &str) -> anyhow::Result<TypeTextResult> {
            let cur = self.active.fetch_add(1, Ordering::SeqCst) + 1;
            self.max_active.fetch_max(cur, Ordering::SeqCst);

            if !self.delay.is_zero() {
                std::thread::sleep(self.delay);
            }

            self.calls.lock().unwrap().push(text.to_string());
            self.active.fetch_sub(1, Ordering::SeqCst);

            if let Some(msg) = &self.fail_with {
                bail!("{msg}");
            }

            Ok(TypeTextResult {
                chars_typed: text.chars().count(),
            })
        }
    }

    #[test]
    fn declaration_and_metadata_match_spec() {
        let tool = TypeTextTool::new(Arc::new(MockTyper::ok()));
        assert_eq!(tool.name(), TYPE_TEXT_TOOL_NAME);

        let decl = tool.declaration();
        assert_eq!(decl.name, TYPE_TEXT_TOOL_NAME);
        assert_eq!(decl.behavior, Some(FunctionBehavior::Blocking));
        assert_eq!(decl.parameters["type"], "object");
        assert_eq!(decl.parameters["required"], json!(["text"]));

        let props = decl.parameters["properties"].as_object().unwrap();
        assert_eq!(props.len(), 1);
        assert_eq!(props["text"]["type"], "string");
        assert!(!props.contains_key("submit"));

        let instruction = tool.system_instruction().unwrap();
        assert!(instruction.contains("type_text"));
        assert!(instruction.contains("KHÔNG tự ý gọi"));
        assert!(instruction.contains("KHÔNG hỏi xác nhận lại"));

        assert_eq!(tool.busy_status_text(), TYPE_TEXT_BUSY_STATUS_TEXT);
        assert!(!tool.busy_status_text().is_empty());
        assert_eq!(tool.error_notice_text(), TYPE_TEXT_ERROR_NOTICE_TEXT);
        assert!(!tool.error_notice_text().is_empty());

        let mut reg = ToolRegistry::new();
        reg.register(tool).unwrap();
        assert_eq!(reg.resolve_scheduling(TYPE_TEXT_TOOL_NAME, None), None);
    }

    #[tokio::test]
    async fn invalid_args_fail_without_invoking_typer() {
        let typer = Arc::new(MockTyper::ok());
        let tool = TypeTextTool::new(Arc::clone(&typer) as Arc<dyn TextTyper>);
        let too_long = "a".repeat(MAX_TYPE_TEXT_CHARS + 1);

        let invalid_cases = vec![
            json!({}),
            json!("plain string"),
            json!({ "text": null }),
            json!({ "text": 123 }),
            json!({ "text": true }),
            json!({ "text": ["xin chao"] }),
            json!({ "text": "" }),
            json!({ "text": "   " }),
            json!({ "text": "dòng 1\ndòng 2" }),
            json!({ "text": "dòng 1\rdòng 2" }),
            json!({ "text": "cột 1\tcột 2" }),
            json!({ "text": "abc\0def" }),
            json!({ "text": "abc\u{2028}def" }),
            json!({ "text": "abc\u{2029}def" }),
            json!({ "text": too_long }),
        ];

        for args in invalid_cases {
            let outcome = tool.execute(&args).await;
            assert!(outcome.failed, "expected failure for args: {args}");
            assert!(outcome.response.get("error").is_some());
        }

        assert!(typer.calls().is_empty());
    }

    #[tokio::test]
    async fn happy_path_preserves_untrimmed_vietnamese_text_and_ignores_extra_keys() {
        let typer = Arc::new(MockTyper::ok());
        let tool = TypeTextTool::new(Arc::clone(&typer) as Arc<dyn TextTyper>);

        let text = " Xin chào Việt Nam! 😊 ";
        let expected_chars = text.chars().count();
        let outcome = tool
            .execute(&json!({ "text": text, "submit": true }))
            .await;

        assert!(!outcome.failed);
        assert_eq!(
            outcome.response,
            json!({ "ok": true, "chars_typed": expected_chars })
        );
        assert_eq!(typer.calls(), vec![text.to_string()]);
    }

    #[tokio::test]
    async fn backend_failure_returns_failed_outcome() {
        let typer = Arc::new(MockTyper::failing("portal denied"));
        let tool = TypeTextTool::new(Arc::clone(&typer) as Arc<dyn TextTyper>);

        let outcome = tool.execute(&json!({ "text": "Xin chào" })).await;
        assert!(outcome.failed);
        let err = outcome.response["error"].as_str().unwrap();
        assert!(err.contains("portal denied"));
        assert_eq!(typer.calls(), vec!["Xin chào".to_string()]);
    }

    #[tokio::test]
    async fn concurrent_calls_are_strictly_serialized() {
        let typer = Arc::new(MockTyper::slow(Duration::from_millis(40)));
        let tool = Arc::new(TypeTextTool::new(Arc::clone(&typer) as Arc<dyn TextTyper>));

        let t1 = Arc::clone(&tool);
        let t2 = Arc::clone(&tool);
        let (r1, r2) = tokio::join!(
            async move { t1.execute(&json!({ "text": "first" })).await },
            async move { t2.execute(&json!({ "text": "second" })).await },
        );

        assert!(!r1.failed);
        assert!(!r2.failed);
        assert_eq!(typer.max_active(), 1);
        assert_eq!(typer.calls().len(), 2);
    }

    #[tokio::test]
    async fn aborting_in_flight_future_holds_lock_until_blocking_call_finishes() {
        struct GateTyper {
            events: Mutex<Vec<String>>,
            first_started_tx: Mutex<Option<std::sync::mpsc::Sender<()>>>,
            first_release_rx: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
        }

        impl TextTyper for GateTyper {
            fn type_text(&self, text: &str) -> anyhow::Result<TypeTextResult> {
                self.events.lock().unwrap().push(format!("start:{text}"));
                if text == "first" {
                    if let Some(tx) = self.first_started_tx.lock().unwrap().take() {
                        let _ = tx.send(());
                    }
                    if let Some(rx) = self.first_release_rx.lock().unwrap().take() {
                        let _ = rx.recv();
                    }
                }
                self.events.lock().unwrap().push(format!("end:{text}"));
                Ok(TypeTextResult {
                    chars_typed: text.chars().count(),
                })
            }
        }

        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let typer = Arc::new(GateTyper {
            events: Mutex::new(Vec::new()),
            first_started_tx: Mutex::new(Some(started_tx)),
            first_release_rx: Mutex::new(Some(release_rx)),
        });
        let tool = Arc::new(TypeTextTool::new(Arc::clone(&typer) as Arc<dyn TextTyper>));

        let tool_for_first = Arc::clone(&tool);
        let first_handle =
            tokio::spawn(async move { tool_for_first.execute(&json!({ "text": "first" })).await });

        // Wait until the first call is actively inside the blocking TextTyper.
        tokio::task::spawn_blocking(move || started_rx.recv().unwrap())
            .await
            .unwrap();

        // Abort the first async task while its blocking call is still running.
        first_handle.abort();
        let _ = first_handle.await;

        let tool_for_second = Arc::clone(&tool);
        let second_handle = tokio::spawn(async move {
            tool_for_second
                .execute(&json!({ "text": "second" }))
                .await
        });

        // Give the second task a moment to attempt acquiring the lock.
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert_eq!(*typer.events.lock().unwrap(), vec!["start:first"]);

        // Release the first blocking call; only then should the second call enter TextTyper.
        release_tx.send(()).unwrap();
        let second_outcome = second_handle.await.unwrap();
        assert!(!second_outcome.failed);

        assert_eq!(
            *typer.events.lock().unwrap(),
            vec!["start:first", "end:first", "start:second", "end:second"]
        );
    }
}
