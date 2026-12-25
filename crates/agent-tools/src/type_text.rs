use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};

use crate::verification::{
    DEFAULT_INPUT_SETTLE_DELAY, POST_ACTION_FRAME_JPEG_QUALITY, POST_ACTION_FRAME_MAX_DIMENSION,
    apply_verification, capture_snapshot_best_effort, verify_post_action,
};
use platform_ports::{
    PasteShortcut, ScreenSnapshotPort, TextTyper, TypeTextResult, validate_printable_text,
};
use gemini_live::protocol::FunctionDeclaration;
use live_session::tool::{BoxFuture, Tool, ToolObservation, ToolOutcome};

pub const TYPE_TEXT_TOOL_NAME: &str = "type_text";
pub const TYPE_TEXT_BUSY_STATUS_TEXT: &str = "Đang gõ chữ...";
pub const TYPE_TEXT_ERROR_NOTICE_TEXT: &str =
    "Không thể gõ chữ vào máy lúc này, trợ lý vẫn sẽ trả lời bạn.";

const TYPE_TEXT_SYSTEM_INSTRUCTION_DESKTOP: &str = "\
Use type_text only when it helps fulfill the user's request. \
When the text to enter is clear, call type_text immediately without asking for confirmation again; ask briefly only if the text is unclear or missing. \
Pass only printable characters (letters, numbers, spaces, punctuation, symbols) at the current cursor position; never include newlines/Enter, Tab, control characters, or hotkeys. \
Use default paste_shortcut \"ctrl_v\" for normal apps, and \"ctrl_shift_v\" (or \"shift_insert\") for terminals. \
If it fails, explain briefly and instruct the user to type manually. \
After typing, check verified (true/false/null), verification.status, verification.frame_sent, and the latest screen frame before confirming the text appeared in the right input field; never claim success when verified is false (ok: false / unchanged), and never pretend a post-action frame was seen when verification.frame_sent is false.";

const TYPE_TEXT_SYSTEM_INSTRUCTION_MOBILE: &str = "\
Use type_text only when it helps fulfill the user's request. \
When the text to enter is clear, call type_text immediately without asking for confirmation again; ask briefly only if the text is unclear or missing. \
Pass only printable characters (letters, numbers, spaces, punctuation, symbols) at the current cursor position; never include newlines/Enter, Tab, control characters, or hotkeys. \
If it fails, explain briefly and instruct the user to type manually. \
After typing, check verified (true/false/null), verification.status, verification.frame_sent, and the latest screen frame before confirming the text appeared in the right input field; never claim success when verified is false (ok: false / unchanged), and never pretend a post-action frame was seen when verification.frame_sent is false.";

fn paste_shortcut_canonical(shortcut: PasteShortcut) -> &'static str {
    match shortcut {
        PasteShortcut::CtrlV => "ctrl_v",
        PasteShortcut::CtrlShiftV => "ctrl_shift_v",
        PasteShortcut::ShiftInsert => "shift_insert",
    }
}

pub struct TypeTextTool {
    typer: Arc<dyn TextTyper>,
    exec_lock: Arc<tokio::sync::Mutex<()>>,
    snapshot: Option<Arc<dyn ScreenSnapshotPort>>,
    settle_delay: Duration,
    include_paste_shortcut_hints: bool,
}

impl TypeTextTool {
    /// Create a new `TypeTextTool` backed by the provided [`TextTyper`].
    pub fn new(typer: Arc<dyn TextTyper>) -> Self {
        Self::with_exec_lock(typer, Arc::new(tokio::sync::Mutex::new(())))
    }

    /// Create a new `TypeTextTool` sharing an external execution lock with other UI I/O tools.
    pub fn with_exec_lock(
        typer: Arc<dyn TextTyper>,
        exec_lock: Arc<tokio::sync::Mutex<()>>,
    ) -> Self {
        Self {
            typer,
            exec_lock,
            snapshot: None,
            settle_delay: DEFAULT_INPUT_SETTLE_DELAY,
            include_paste_shortcut_hints: true,
        }
    }

    /// Control whether desktop paste shortcut hints (`ctrl_v`/`ctrl_shift_v`/`shift_insert`) are exposed.
    pub fn with_paste_shortcut_hints(mut self, include: bool) -> Self {
        self.include_paste_shortcut_hints = include;
        self
    }

    /// Attach a [`ScreenSnapshotPort`] for best-effort post-action visual verification.
    pub fn with_snapshot(mut self, snapshot: Arc<dyn ScreenSnapshotPort>) -> Self {
        self.snapshot = Some(snapshot);
        self
    }

    #[cfg(test)]
    pub(crate) fn with_settle_delay(mut self, delay: Duration) -> Self {
        self.settle_delay = delay;
        self
    }
}

impl Tool for TypeTextTool {
    fn name(&self) -> &'static str {
        TYPE_TEXT_TOOL_NAME
    }

    fn declaration(&self) -> FunctionDeclaration {
        FunctionDeclaration {
            name: TYPE_TEXT_TOOL_NAME.to_string(),
            description: "Type exact printable text at the user's current cursor position. Use only when it helps fulfill the user's request. When the text is clear, execute immediately without asking for confirmation again. Printable characters only (letters, numbers, spaces, punctuation, symbols); NEVER include Enter/newlines, Tab, control characters, or hotkeys. This tool never submits or presses Enter.".to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "text": {
                        "type": "string",
                        "description": "Exact printable text to type at the current cursor position (1 to 2000 Unicode characters: letters, numbers, spaces, punctuation, symbols). Must NOT contain Enter/newlines, Tab, control characters, or keyboard shortcuts."
                    },
                    "paste_shortcut": {
                        "type": "string",
                        "enum": ["ctrl_v", "ctrl_shift_v", "shift_insert"],
                        "description": "Paste shortcut to use. Default 'ctrl_v' for normal apps; use 'ctrl_shift_v' (or 'shift_insert') when typing into a terminal emulator."
                    }
                },
                "required": ["text"]
            }),
        }
    }

    fn system_instruction(&self) -> Option<&str> {
        if self.include_paste_shortcut_hints {
            Some(TYPE_TEXT_SYSTEM_INSTRUCTION_DESKTOP)
        } else {
            Some(TYPE_TEXT_SYSTEM_INSTRUCTION_MOBILE)
        }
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

            let shortcut = match args.get("paste_shortcut") {
                None | Some(Value::Null) => PasteShortcut::CtrlV,
                Some(Value::String(raw)) => match PasteShortcut::parse(raw) {
                    Some(parsed) => parsed,
                    None => {
                        return ToolOutcome::err(format!(
                            "Invalid 'paste_shortcut' argument '{raw}': expected one of 'ctrl_v', 'ctrl_shift_v', 'shift_insert'."
                        ));
                    }
                },
                Some(_) => {
                    return ToolOutcome::err(
                        "Invalid 'paste_shortcut' argument: expected a string ('ctrl_v', 'ctrl_shift_v', or 'shift_insert').",
                    );
                }
            };
            let shortcut_canonical = paste_shortcut_canonical(shortcut);

            let exec_lock = Arc::clone(&self.exec_lock);
            let typer = Arc::clone(&self.typer);
            let owned_text = text.to_owned();

            let owned_guard = exec_lock.lock_owned().await;
            let before = match &self.snapshot {
                Some(snapshot) => {
                    capture_snapshot_best_effort(
                        snapshot,
                        POST_ACTION_FRAME_MAX_DIMENSION,
                        POST_ACTION_FRAME_JPEG_QUALITY,
                    )
                    .await
                }
                None => None,
            };
            let join_res = tokio::task::spawn_blocking(move || {
                let res = typer.type_text(&owned_text, shortcut);
                (owned_guard, res)
            })
            .await;

            match join_res {
                Ok((owned_guard, Ok(TypeTextResult { chars_typed }))) => {
                    let outcome = ToolOutcome::ok(json!({
                        "ok": true,
                        "chars_typed": chars_typed,
                        "paste_shortcut": shortcut_canonical
                    }));
                    if let Some(snapshot) = &self.snapshot {
                        let verification =
                            verify_post_action(snapshot, before, None, self.settle_delay).await;
                        drop(owned_guard);
                        apply_verification(outcome, verification)
                    } else {
                        drop(owned_guard);
                        outcome.with_observation(ToolObservation {
                            mutates_ui: true,
                            screen_changed: None,
                            screen_fingerprint: None,
                        })
                    }
                }
                Ok((owned_guard, Err(err))) => {
                    drop(owned_guard);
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
    use live_session::tool::ToolRegistry;
    use platform_ports::MAX_TYPE_TEXT_CHARS;

    struct MockTyper {
        calls: Mutex<Vec<(String, PasteShortcut)>>,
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

        fn calls(&self) -> Vec<(String, PasteShortcut)> {
            self.calls.lock().unwrap().clone()
        }

        fn max_active(&self) -> usize {
            self.max_active.load(Ordering::SeqCst)
        }
    }

    impl TextTyper for MockTyper {
        fn type_text(
            &self,
            text: &str,
            paste_shortcut: PasteShortcut,
        ) -> anyhow::Result<TypeTextResult> {
            let cur = self.active.fetch_add(1, Ordering::SeqCst) + 1;
            self.max_active.fetch_max(cur, Ordering::SeqCst);

            if !self.delay.is_zero() {
                std::thread::sleep(self.delay);
            }

            self.calls
                .lock()
                .unwrap()
                .push((text.to_string(), paste_shortcut));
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
        assert_eq!(decl.parameters["type"], "object");
        assert_eq!(decl.parameters["required"], json!(["text"]));

        let props = decl.parameters["properties"].as_object().unwrap();
        assert_eq!(props.len(), 2);
        assert_eq!(props["text"]["type"], "string");
        assert_eq!(props["paste_shortcut"]["type"], "string");
        assert_eq!(
            props["paste_shortcut"]["enum"],
            json!(["ctrl_v", "ctrl_shift_v", "shift_insert"])
        );
        assert!(!props.contains_key("submit"));

        let instruction = tool.system_instruction().unwrap();
        assert!(instruction.contains("type_text"));
        assert!(instruction.contains("only when it helps fulfill the user's request"));
        assert!(instruction.contains("without asking for confirmation again"));
        assert!(instruction.contains("never include newlines/Enter"));
        assert!(instruction.contains("ctrl_shift_v"));
        assert!(instruction.contains("shift_insert"));

        assert_eq!(tool.busy_status_text(), TYPE_TEXT_BUSY_STATUS_TEXT);
        assert!(!tool.busy_status_text().is_empty());
        assert_eq!(tool.error_notice_text(), TYPE_TEXT_ERROR_NOTICE_TEXT);
        assert!(!tool.error_notice_text().is_empty());

        let mut reg = ToolRegistry::new();
        reg.register(tool).unwrap();
        assert_eq!(
            reg.resolve_behavior(TYPE_TEXT_TOOL_NAME, None),
            gemini_live::protocol::FunctionBehavior::Blocking
        );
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
            json!({ "text": "hello", "paste_shortcut": "alt_v" }),
            json!({ "text": "hello", "paste_shortcut": 123 }),
            json!({ "text": "hello", "paste_shortcut": true }),
            json!({ "text": "hello", "paste_shortcut": "" }),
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
            json!({
                "ok": true,
                "chars_typed": expected_chars,
                "paste_shortcut": "ctrl_v"
            })
        );
        assert_eq!(typer.calls(), vec![(text.to_string(), PasteShortcut::CtrlV)]);
    }

    #[tokio::test]
    async fn supports_null_and_explicit_paste_shortcuts() {
        let typer = Arc::new(MockTyper::ok());
        let tool = TypeTextTool::new(Arc::clone(&typer) as Arc<dyn TextTyper>);

        let r_null = tool
            .execute(&json!({ "text": "a", "paste_shortcut": null }))
            .await;
        assert!(!r_null.failed);
        assert_eq!(r_null.response["paste_shortcut"], "ctrl_v");

        let r_csv = tool
            .execute(&json!({ "text": "echo hi", "paste_shortcut": "ctrl_shift_v" }))
            .await;
        assert!(!r_csv.failed);
        assert_eq!(
            r_csv.response,
            json!({ "ok": true, "chars_typed": 7, "paste_shortcut": "ctrl_shift_v" })
        );

        let r_si = tool
            .execute(&json!({ "text": "ls", "paste_shortcut": "shift_insert" }))
            .await;
        assert!(!r_si.failed);
        assert_eq!(
            r_si.response,
            json!({ "ok": true, "chars_typed": 2, "paste_shortcut": "shift_insert" })
        );

        assert_eq!(
            typer.calls(),
            vec![
                ("a".to_string(), PasteShortcut::CtrlV),
                ("echo hi".to_string(), PasteShortcut::CtrlShiftV),
                ("ls".to_string(), PasteShortcut::ShiftInsert),
            ]
        );
    }

    #[tokio::test]
    async fn backend_failure_returns_failed_outcome() {
        let typer = Arc::new(MockTyper::failing("portal denied"));
        let tool = TypeTextTool::new(Arc::clone(&typer) as Arc<dyn TextTyper>);

        let outcome = tool.execute(&json!({ "text": "Xin chào" })).await;
        assert!(outcome.failed);
        let err = outcome.response["error"].as_str().unwrap();
        assert!(err.contains("portal denied"));
        assert_eq!(
            typer.calls(),
            vec![("Xin chào".to_string(), PasteShortcut::CtrlV)]
        );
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
            fn type_text(
                &self,
                text: &str,
                _paste_shortcut: PasteShortcut,
            ) -> anyhow::Result<TypeTextResult> {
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

    struct SequenceSnapshot {
        items: Mutex<std::collections::VecDeque<Result<platform_ports::ScreenSnapshot, String>>>,
        calls: AtomicUsize,
    }

    impl SequenceSnapshot {
        fn new(
            items: Vec<Result<platform_ports::ScreenSnapshot, String>>,
        ) -> Arc<Self> {
            Arc::new(Self {
                items: Mutex::new(items.into()),
                calls: AtomicUsize::new(0),
            })
        }

        fn call_count(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    impl ScreenSnapshotPort for SequenceSnapshot {
        fn capture_snapshot(
            &self,
            _max_dimension: u32,
            _jpeg_quality: u8,
        ) -> anyhow::Result<platform_ports::ScreenSnapshot> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            match self.items.lock().unwrap().pop_front() {
                Some(Ok(snap)) => Ok(snap),
                Some(Err(msg)) => bail!("{msg}"),
                None => bail!("no snapshot queued"),
            }
        }
    }

    #[tokio::test]
    async fn snapshot_none_sets_observation_without_verification() {
        let typer = Arc::new(MockTyper::ok());
        let tool = TypeTextTool::new(Arc::clone(&typer) as Arc<dyn TextTyper>);
        let outcome = tool.execute(&json!({ "text": "hello" })).await;
        assert!(!outcome.failed);
        assert!(outcome.response.get("verification").is_none());
        assert!(outcome.post_action_frame.is_none());
        assert_eq!(
            outcome.observation,
            Some(ToolObservation {
                mutates_ui: true,
                screen_changed: None,
                screen_fingerprint: None,
            })
        );
    }

    #[tokio::test]
    async fn invalid_args_skip_before_snapshot() {
        let snap = SequenceSnapshot::new(vec![]);
        let tool = TypeTextTool::new(Arc::new(MockTyper::ok()))
            .with_snapshot(Arc::clone(&snap) as Arc<dyn ScreenSnapshotPort>)
            .with_settle_delay(Duration::ZERO);
        let outcome = tool.execute(&json!({ "text": "" })).await;
        assert!(outcome.failed);
        assert_eq!(snap.call_count(), 0);
    }

    #[tokio::test]
    async fn verification_reports_changed_and_unchanged() {
        use crate::verification::make_test_jpeg_snapshot;

        let before = make_test_jpeg_snapshot(160, 90, [20, 30, 40], None);
        let after_changed = make_test_jpeg_snapshot(160, 90, [220, 210, 200], None);
        let snap_changed = SequenceSnapshot::new(vec![Ok(before.clone()), Ok(after_changed)]);
        let tool_changed = TypeTextTool::new(Arc::new(MockTyper::ok()))
            .with_snapshot(Arc::clone(&snap_changed) as Arc<dyn ScreenSnapshotPort>)
            .with_settle_delay(Duration::ZERO);
        let r_changed = tool_changed.execute(&json!({ "text": "hi" })).await;
        assert!(!r_changed.failed);
        assert_eq!(r_changed.response["ok"], true);
        assert_eq!(r_changed.response["verified"], true);
        assert_eq!(r_changed.response["verification"]["status"], "changed");
        assert_eq!(r_changed.response["verification"]["screen_changed"], true);
        assert!(r_changed.post_action_frame.is_some());
        let obs = r_changed.observation.unwrap();
        assert!(obs.mutates_ui);
        assert_eq!(obs.screen_changed, Some(true));
        assert!(obs.screen_fingerprint.is_some());
        assert_eq!(snap_changed.call_count(), 2);

        let snap_same = SequenceSnapshot::new(vec![Ok(before.clone()), Ok(before)]);
        let tool_same = TypeTextTool::new(Arc::new(MockTyper::ok()))
            .with_snapshot(Arc::clone(&snap_same) as Arc<dyn ScreenSnapshotPort>)
            .with_settle_delay(Duration::ZERO);
        let r_same = tool_same.execute(&json!({ "text": "hi" })).await;
        assert!(!r_same.failed);
        assert_eq!(r_same.response["ok"], false);
        assert_eq!(r_same.response["verified"], false);
        assert_eq!(r_same.response["action_dispatched"], true);
        assert_eq!(r_same.response["verification"]["status"], "unchanged");
        assert_eq!(r_same.response["verification"]["screen_changed"], false);
        assert!(r_same.post_action_frame.is_some());
        assert_eq!(r_same.observation.unwrap().screen_changed, Some(false));
        assert_eq!(snap_same.call_count(), 2);
    }

    #[tokio::test]
    async fn snapshot_failure_resilient_and_backend_error_skips_after() {
        use crate::verification::make_test_jpeg_snapshot;

        let snap_fail = SequenceSnapshot::new(vec![
            Err("before failed".to_string()),
            Err("after failed".to_string()),
        ]);
        let tool_ok = TypeTextTool::new(Arc::new(MockTyper::ok()))
            .with_snapshot(Arc::clone(&snap_fail) as Arc<dyn ScreenSnapshotPort>)
            .with_settle_delay(Duration::ZERO);
        let outcome = tool_ok.execute(&json!({ "text": "ok" })).await;
        assert!(!outcome.failed);
        assert_eq!(outcome.response["verification"]["status"], "unavailable");
        assert!(outcome.post_action_frame.is_none());
        let obs = outcome.observation.unwrap();
        assert!(obs.mutates_ui);
        assert_eq!(obs.screen_changed, None);

        let before = make_test_jpeg_snapshot(64, 64, [10, 20, 30], None);
        let snap_err = SequenceSnapshot::new(vec![Ok(before.clone()), Ok(before)]);
        let tool_err = TypeTextTool::new(Arc::new(MockTyper::failing("boom")))
            .with_snapshot(Arc::clone(&snap_err) as Arc<dyn ScreenSnapshotPort>)
            .with_settle_delay(Duration::ZERO);
        let err_outcome = tool_err.execute(&json!({ "text": "ok" })).await;
        assert!(err_outcome.failed);
        assert_eq!(snap_err.call_count(), 1);
        assert!(err_outcome.post_action_frame.is_none());
        assert!(err_outcome.observation.is_none());
    }
}
