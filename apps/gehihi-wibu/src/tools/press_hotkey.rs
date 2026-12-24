use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};

use agent_tools::verification::{
    DEFAULT_INPUT_SETTLE_DELAY, POST_ACTION_FRAME_JPEG_QUALITY, POST_ACTION_FRAME_MAX_DIMENSION,
    apply_verification, capture_snapshot_best_effort, verify_post_action,
};
use gemini_live::protocol::FunctionDeclaration;
use live_session::tool::{BoxFuture, Tool, ToolObservation, ToolOutcome};
use platform_ports::{KeyCombo, KeyboardPort, ScreenSnapshotPort};

pub const PRESS_HOTKEY_TOOL_NAME: &str = "press_hotkey";
pub const PRESS_HOTKEY_BUSY_STATUS_TEXT: &str = "Đang nhấn phím tắt...";
pub const PRESS_HOTKEY_ERROR_NOTICE_TEXT: &str =
    "Không thể nhấn phím tắt lúc này, trợ lý vẫn sẽ trả lời bạn.";
pub const MAX_HOTKEY_REPEAT: u32 = 10;
const DEFAULT_REPEAT_DELAY: Duration = Duration::from_millis(30);

const PRESS_HOTKEY_SYSTEM_INSTRUCTION: &str = "\
Use press_hotkey only when it helps fulfill the user's request (including system shortcuts like Super+A, Super+I, and media/hardware keys). \
Do not press destructive shortcuts (e.g., permanent delete, closing unsaved apps) without explicit user request. \
If it fails, explain briefly and instruct the user to press the key manually. \
After pressing, check verified (true/false/null), verification.status, verification.frame_sent, and the latest screen frame before confirming completion; never claim success when verified is false (ok: false / unchanged), and never pretend a post-action frame was seen when verification.frame_sent is false.";

pub struct PressHotkeyTool {
    keyboard: Arc<dyn KeyboardPort>,
    exec_lock: Arc<tokio::sync::Mutex<()>>,
    repeat_delay: Duration,
    snapshot: Option<Arc<dyn ScreenSnapshotPort>>,
    settle_delay: Duration,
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
            snapshot: None,
            settle_delay: DEFAULT_INPUT_SETTLE_DELAY,
        }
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
            snapshot: None,
            settle_delay: DEFAULT_INPUT_SETTLE_DELAY,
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
            description: "Press a single key or keyboard shortcut chord (e.g. 'Enter', 'Tab', 'Escape', 'Ctrl+C', 'Ctrl+Shift+V', 'Alt+Tab', 'Super'). Use only when it helps fulfill the user's request; avoid destructive actions unless explicitly requested.".to_string(),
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
                let res = (|| -> anyhow::Result<()> {
                    for i in 0..repeat {
                        if i > 0 && !repeat_delay.is_zero() {
                            std::thread::sleep(repeat_delay);
                        }
                        keyboard.press_combo(&combo)?;
                    }
                    Ok(())
                })();
                (owned_guard, res)
            })
            .await;

            match join_res {
                Ok((owned_guard, Ok(()))) => {
                    let outcome = ToolOutcome::ok(json!({
                        "ok": true,
                        "keys": canonical,
                        "repeat": repeat
                    }));
                    if let Some(snapshot) = &self.snapshot {
                        let verification =
                            verify_post_action(snapshot, before, None, self.settle_delay).await;
                        drop(owned_guard);
                        apply_verification(outcome, verification)
                    } else {
                        drop(owned_guard);
                        outcome.with_observation(ToolObservation {
                            mutates_desktop: true,
                            screen_changed: None,
                            screen_fingerprint: None,
                        })
                    }
                }
                Ok((owned_guard, Err(err))) => {
                    drop(owned_guard);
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

    fn make_test_jpeg_snapshot(
        width: u32,
        height: u32,
        bg_rgb: [u8; 3],
    ) -> platform_ports::ScreenSnapshot {
        use image::codecs::jpeg::JpegEncoder;
        use image::{Rgb, RgbImage};

        let img = RgbImage::from_pixel(width, height, Rgb(bg_rgb));
        let mut buf = Vec::new();
        let mut enc = JpegEncoder::new_with_quality(&mut buf, 90);
        enc.encode_image(&img).expect("encode test JPEG");
        platform_ports::ScreenSnapshot {
            mime_type: "image/jpeg",
            data: buf.into(),
            width,
            height,
            source_width: width,
            source_height: height,
        }
    }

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
        assert!(instruction.contains("destructive shortcuts"));

        assert_eq!(tool.busy_status_text(), PRESS_HOTKEY_BUSY_STATUS_TEXT);
        assert!(!tool.busy_status_text().is_empty());
        assert_eq!(tool.error_notice_text(), PRESS_HOTKEY_ERROR_NOTICE_TEXT);
        assert!(!tool.error_notice_text().is_empty());

        let mut reg = ToolRegistry::new();
        reg.register(tool).unwrap();
        assert_eq!(
            reg.resolve_behavior(PRESS_HOTKEY_TOOL_NAME, None),
            gemini_live::protocol::FunctionBehavior::Blocking
        );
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
            vec![
                "Enter",
                "Ctrl+Shift+V",
                "Ctrl+Shift+V",
                "Ctrl+Shift+V",
                "Tab"
            ]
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

    struct SequenceSnapshot {
        items: Mutex<std::collections::VecDeque<Result<platform_ports::ScreenSnapshot, String>>>,
        calls: AtomicUsize,
    }

    impl SequenceSnapshot {
        fn new(items: Vec<Result<platform_ports::ScreenSnapshot, String>>) -> Arc<Self> {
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
        let tool = PressHotkeyTool::new(Arc::new(MockKeyboard::ok()));
        let outcome = tool.execute(&json!({ "keys": "Enter" })).await;
        assert!(!outcome.failed);
        assert!(outcome.response.get("verification").is_none());
        assert!(outcome.post_action_frame.is_none());
        assert_eq!(
            outcome.observation,
            Some(ToolObservation {
                mutates_desktop: true,
                screen_changed: None,
                screen_fingerprint: None,
            })
        );
    }

    #[tokio::test]
    async fn invalid_args_skip_before_snapshot() {
        let snap = SequenceSnapshot::new(vec![]);
        let tool = PressHotkeyTool::new(Arc::new(MockKeyboard::ok()))
            .with_snapshot(Arc::clone(&snap) as Arc<dyn ScreenSnapshotPort>)
            .with_settle_delay(Duration::ZERO);
        let outcome = tool.execute(&json!({ "keys": "Unknown" })).await;
        assert!(outcome.failed);
        assert_eq!(snap.call_count(), 0);
    }

    #[tokio::test]
    async fn verification_reports_changed_and_unchanged() {
        let before = make_test_jpeg_snapshot(160, 90, [20, 30, 40]);
        let after_changed = make_test_jpeg_snapshot(160, 90, [210, 190, 170]);
        let snap_changed = SequenceSnapshot::new(vec![Ok(before.clone()), Ok(after_changed)]);
        let tool_changed = PressHotkeyTool::new(Arc::new(MockKeyboard::ok()))
            .with_snapshot(Arc::clone(&snap_changed) as Arc<dyn ScreenSnapshotPort>)
            .with_settle_delay(Duration::ZERO);
        let r_changed = tool_changed.execute(&json!({ "keys": "Ctrl+C" })).await;
        assert!(!r_changed.failed);
        assert_eq!(r_changed.response["ok"], true);
        assert_eq!(r_changed.response["verified"], true);
        assert_eq!(r_changed.response["verification"]["status"], "changed");
        assert_eq!(r_changed.response["verification"]["screen_changed"], true);
        assert!(r_changed.post_action_frame.is_some());
        let obs = r_changed.observation.unwrap();
        assert!(obs.mutates_desktop);
        assert_eq!(obs.screen_changed, Some(true));
        assert!(obs.screen_fingerprint.is_some());
        assert_eq!(snap_changed.call_count(), 2);

        let snap_same = SequenceSnapshot::new(vec![Ok(before.clone()), Ok(before)]);
        let tool_same = PressHotkeyTool::new(Arc::new(MockKeyboard::ok()))
            .with_snapshot(Arc::clone(&snap_same) as Arc<dyn ScreenSnapshotPort>)
            .with_settle_delay(Duration::ZERO);
        let r_same = tool_same.execute(&json!({ "keys": "Tab" })).await;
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
        let snap_fail = SequenceSnapshot::new(vec![
            Err("before failed".to_string()),
            Err("after failed".to_string()),
        ]);
        let tool_ok = PressHotkeyTool::new(Arc::new(MockKeyboard::ok()))
            .with_snapshot(Arc::clone(&snap_fail) as Arc<dyn ScreenSnapshotPort>)
            .with_settle_delay(Duration::ZERO);
        let outcome = tool_ok.execute(&json!({ "keys": "Enter" })).await;
        assert!(!outcome.failed);
        assert_eq!(outcome.response["verification"]["status"], "unavailable");
        assert!(outcome.post_action_frame.is_none());
        let obs = outcome.observation.unwrap();
        assert!(obs.mutates_desktop);
        assert_eq!(obs.screen_changed, None);

        let before = make_test_jpeg_snapshot(64, 64, [10, 20, 30]);
        let snap_err = SequenceSnapshot::new(vec![Ok(before.clone()), Ok(before)]);
        let tool_err = PressHotkeyTool::new(Arc::new(MockKeyboard::failing("boom")))
            .with_snapshot(Arc::clone(&snap_err) as Arc<dyn ScreenSnapshotPort>)
            .with_settle_delay(Duration::ZERO);
        let err_outcome = tool_err.execute(&json!({ "keys": "Enter" })).await;
        assert!(err_outcome.failed);
        assert_eq!(snap_err.call_count(), 1);
        assert!(err_outcome.post_action_frame.is_none());
        assert!(err_outcome.observation.is_none());
    }
}
