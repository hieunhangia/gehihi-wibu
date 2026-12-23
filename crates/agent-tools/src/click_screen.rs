use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};

use desktop_io::control::{
    DEFAULT_VLM_JPEG_QUALITY, DEFAULT_VLM_MAX_DIMENSION, NormalizedPoint, PointerPort,
    ScreenSnapshotPort,
};
use gemini_live::protocol::FunctionDeclaration;
use live_session::tool::{BoxFuture, Tool, ToolOutcome};
use vlm_client::GroundingPoint;

use crate::grounding::{
    MAX_GROUNDING_CONTEXT_CHARS, ScreenGrounder, parse_optional_mouse_button, parse_optional_text,
    parse_required_target,
};
use crate::verification::{DEFAULT_INPUT_SETTLE_DELAY, apply_verification, verify_post_action};

pub const CLICK_SCREEN_TOOL_NAME: &str = "click_screen";
pub const CLICK_SCREEN_BUSY_STATUS_TEXT: &str = "Đang tìm vị trí và nhấn chuột...";
pub const CLICK_SCREEN_ERROR_NOTICE_TEXT: &str =
    "Không thể nhấn chuột vào vị trí đó lúc này, trợ lý vẫn sẽ trả lời bạn.";

const CLICK_SCREEN_SYSTEM_INSTRUCTION: &str = "\
Use click_screen only when it helps fulfill the user's request. \
Describe target specifically using its visible label, icon, or control (use context to disambiguate similar controls). \
Do not click permanent deletion, payment, or sensitive confirmation controls without explicit user confirmation. \
After clicking, check verified (true/false/null), verification.status, verification.frame_sent, and the latest screen frame before confirming completion; never claim success when verified is false (ok: false / unchanged), and never pretend a post-action frame was seen when verification.frame_sent is false. \
If the target is not found, explain briefly.";

pub struct ClickScreenTool {
    grounder: Arc<dyn ScreenGrounder>,
    snapshot: Arc<dyn ScreenSnapshotPort>,
    pointer: Arc<dyn PointerPort>,
    exec_lock: Arc<tokio::sync::Mutex<()>>,
    settle_delay: Duration,
}

impl ClickScreenTool {
    pub fn new(
        grounder: Arc<dyn ScreenGrounder>,
        snapshot: Arc<dyn ScreenSnapshotPort>,
        pointer: Arc<dyn PointerPort>,
    ) -> Self {
        Self::with_exec_lock(
            grounder,
            snapshot,
            pointer,
            Arc::new(tokio::sync::Mutex::new(())),
        )
    }

    pub fn with_exec_lock(
        grounder: Arc<dyn ScreenGrounder>,
        snapshot: Arc<dyn ScreenSnapshotPort>,
        pointer: Arc<dyn PointerPort>,
        exec_lock: Arc<tokio::sync::Mutex<()>>,
    ) -> Self {
        Self {
            grounder,
            snapshot,
            pointer,
            exec_lock,
            settle_delay: DEFAULT_INPUT_SETTLE_DELAY,
        }
    }

    #[cfg(test)]
    pub(crate) fn with_settle_delay(mut self, delay: Duration) -> Self {
        self.settle_delay = delay;
        self
    }
}

impl Tool for ClickScreenTool {
    fn name(&self) -> &'static str {
        CLICK_SCREEN_TOOL_NAME
    }

    fn declaration(&self) -> FunctionDeclaration {
        FunctionDeclaration {
            name: CLICK_SCREEN_TOOL_NAME.to_string(),
            description: "Locate a visible UI element on screen by visual description and click it with the mouse.".to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "target": {
                        "type": "string",
                        "description": "Clear visual description of the UI element to click (visible label, icon, or control, e.g. 'Submit button', 'Chrome address bar')."
                    },
                    "context": {
                        "type": "string",
                        "description": "Optional spatial/window disambiguation hint (e.g. 'top right corner', 'inside Settings dialog')."
                    },
                    "button": {
                        "type": "string",
                        "enum": ["left", "right", "middle"],
                        "description": "Mouse button to click (default 'left')."
                    },
                    "double_click": {
                        "type": "boolean",
                        "description": "Whether to double-click instead of single-click (default false)."
                    }
                },
                "required": ["target"]
            }),
        }
    }

    fn system_instruction(&self) -> Option<&str> {
        Some(CLICK_SCREEN_SYSTEM_INSTRUCTION)
    }

    fn busy_status_text(&self) -> &str {
        CLICK_SCREEN_BUSY_STATUS_TEXT
    }

    fn error_notice_text(&self) -> &str {
        CLICK_SCREEN_ERROR_NOTICE_TEXT
    }

    fn execute<'a>(&'a self, args: &'a Value) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move {
            let target = match parse_required_target(args, "target") {
                Ok(v) => v,
                Err(err) => return ToolOutcome::err(err),
            };
            let context = match parse_optional_text(args, "context", MAX_GROUNDING_CONTEXT_CHARS) {
                Ok(v) => v,
                Err(err) => return ToolOutcome::err(err),
            };
            let button = match parse_optional_mouse_button(args) {
                Ok(v) => v,
                Err(err) => return ToolOutcome::err(err),
            };
            let double_click = match args.get("double_click") {
                None | Some(Value::Null) => false,
                Some(Value::Bool(v)) => *v,
                Some(_) => {
                    return ToolOutcome::err(
                        "Invalid 'double_click' argument: expected a boolean.",
                    );
                }
            };

            let guard = Arc::clone(&self.exec_lock).lock_owned().await;

            let snapshot_port = Arc::clone(&self.snapshot);
            let (guard, snap) = match tokio::task::spawn_blocking(move || {
                let res = snapshot_port
                    .capture_snapshot(DEFAULT_VLM_MAX_DIMENSION, DEFAULT_VLM_JPEG_QUALITY);
                (guard, res)
            })
            .await
            {
                Ok((guard, Ok(snap))) => (guard, snap),
                Ok((_guard, Err(err))) => {
                    tracing::warn!(error = %err, "click_screen snapshot capture failed");
                    return ToolOutcome::err(format!("Failed to capture screen snapshot: {err:#}"));
                }
                Err(join_err) => {
                    tracing::error!(error = %join_err, "click_screen snapshot blocking task failed");
                    return ToolOutcome::err("Internal error while capturing screen snapshot.");
                }
            };

            let ground_res = match self
                .grounder
                .locate(&target, context.as_deref(), &snap)
                .await
            {
                Ok(res) => res,
                Err(err) => {
                    tracing::warn!(error = %err, "click_screen grounding failed");
                    return ToolOutcome::err(format!("Failed to locate '{target}' on screen: {err:#}"));
                }
            };

            let (raw_point, reason) = match (ground_res.found, ground_res.point) {
                (true, Some(pt)) => (pt, ground_res.reason),
                _ => {
                    let detail = ground_res
                        .reason
                        .as_deref()
                        .map(|r| format!(" ({r})"))
                        .unwrap_or_default();
                    return ToolOutcome::err(format!(
                        "Could not find target '{target}' on screen{detail}."
                    ));
                }
            };

            let GroundingPoint { x, y } = raw_point;
            let point = match NormalizedPoint::new(x, y) {
                Ok(pt) => pt,
                Err(err) => {
                    tracing::warn!(error = %err, x, y, "click_screen received out-of-range coordinates");
                    return ToolOutcome::err(format!(
                        "Grounding returned invalid coordinates for '{target}': {err:#}"
                    ));
                }
            };

            let pointer = Arc::clone(&self.pointer);
            let click_res = tokio::task::spawn_blocking(move || {
                let res = pointer.click(point, button, double_click);
                (guard, res)
            })
            .await;

            match click_res {
                Ok((guard, Ok(()))) => {
                    let verification = verify_post_action(
                        &self.snapshot,
                        Some(snap),
                        Some(point),
                        self.settle_delay,
                    )
                    .await;
                    drop(guard);
                    let outcome = ToolOutcome::ok(json!({
                        "ok": true,
                        "target": target,
                        "button": button.canonical_name(),
                        "double_click": double_click,
                        "x": point.x,
                        "y": point.y,
                        "reason": reason
                    }));
                    apply_verification(outcome, verification)
                }
                Ok((_guard, Err(err))) => {
                    tracing::warn!(error = %err, "click_screen pointer click failed");
                    ToolOutcome::err(format!("Failed to click screen: {err:#}"))
                }
                Err(join_err) => {
                    tracing::error!(error = %join_err, "click_screen pointer blocking task failed");
                    ToolOutcome::err("Internal error while executing click_screen.")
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
    use desktop_io::control::{MouseButton, ScreenSnapshot, ScrollDirection};
    use live_session::tool::ToolRegistry;
    use vlm_client::{GroundingPoint, GroundingResult};

    use super::*;
    use crate::grounding::MAX_GROUNDING_TARGET_CHARS;

    struct MockSnapshot {
        calls: AtomicUsize,
        fail_with: Option<String>,
        events: Option<Arc<Mutex<Vec<String>>>>,
    }

    impl MockSnapshot {
        fn ok() -> Self {
            Self {
                calls: AtomicUsize::new(0),
                fail_with: None,
                events: None,
            }
        }

        fn failing(msg: &str) -> Self {
            Self {
                calls: AtomicUsize::new(0),
                fail_with: Some(msg.to_string()),
                events: None,
            }
        }

        fn call_count(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    impl ScreenSnapshotPort for MockSnapshot {
        fn capture_snapshot(
            &self,
            _max_dimension: u32,
            _jpeg_quality: u8,
        ) -> anyhow::Result<ScreenSnapshot> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if let Some(ev) = &self.events {
                ev.lock().unwrap().push("snapshot".to_string());
            }
            if let Some(msg) = &self.fail_with {
                bail!("{msg}");
            }
            Ok(ScreenSnapshot {
                mime_type: "image/jpeg",
                data: vec![0xFF, 0xD8, 0xFF].into(),
                width: 1280,
                height: 720,
                source_width: 1920,
                source_height: 1080,
            })
        }
    }

    struct MockGrounder {
        calls: Mutex<Vec<(String, Option<String>)>>,
        result: Mutex<Result<GroundingResult, String>>,
        delay: Duration,
        events: Option<Arc<Mutex<Vec<String>>>>,
    }

    impl MockGrounder {
        fn found(x: f64, y: f64, reason: Option<&str>) -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                result: Mutex::new(Ok(GroundingResult {
                    found: true,
                    point: Some(GroundingPoint { x, y }),
                    reason: reason.map(str::to_string),
                })),
                delay: Duration::ZERO,
                events: None,
            }
        }

        fn not_found(reason: Option<&str>) -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                result: Mutex::new(Ok(GroundingResult {
                    found: false,
                    point: None,
                    reason: reason.map(str::to_string),
                })),
                delay: Duration::ZERO,
                events: None,
            }
        }

        fn failing(msg: &str) -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                result: Mutex::new(Err(msg.to_string())),
                delay: Duration::ZERO,
                events: None,
            }
        }

        fn calls(&self) -> Vec<(String, Option<String>)> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl ScreenGrounder for MockGrounder {
        fn locate<'a>(
            &'a self,
            target: &'a str,
            context: Option<&'a str>,
            _snapshot: &'a ScreenSnapshot,
        ) -> BoxFuture<'a, anyhow::Result<GroundingResult>> {
            let target_owned = target.to_string();
            let context_owned = context.map(str::to_string);
            Box::pin(async move {
                self.calls
                    .lock()
                    .unwrap()
                    .push((target_owned.clone(), context_owned));
                if let Some(ev) = &self.events {
                    ev.lock().unwrap().push(format!("locate:{target_owned}"));
                }
                if !self.delay.is_zero() {
                    tokio::time::sleep(self.delay).await;
                }
                match self.result.lock().unwrap().clone() {
                    Ok(res) => Ok(res),
                    Err(msg) => bail!("{msg}"),
                }
            })
        }
    }

    struct MockPointer {
        clicks: Mutex<Vec<(NormalizedPoint, MouseButton, bool)>>,
        fail_with: Option<String>,
        events: Option<Arc<Mutex<Vec<String>>>>,
    }

    impl MockPointer {
        fn ok() -> Self {
            Self {
                clicks: Mutex::new(Vec::new()),
                fail_with: None,
                events: None,
            }
        }

        fn failing(msg: &str) -> Self {
            Self {
                clicks: Mutex::new(Vec::new()),
                fail_with: Some(msg.to_string()),
                events: None,
            }
        }

        fn clicks(&self) -> Vec<(NormalizedPoint, MouseButton, bool)> {
            self.clicks.lock().unwrap().clone()
        }
    }

    impl PointerPort for MockPointer {
        fn click(
            &self,
            point: NormalizedPoint,
            button: MouseButton,
            double_click: bool,
        ) -> anyhow::Result<()> {
            if let Some(ev) = &self.events {
                ev.lock().unwrap().push("click".to_string());
            }
            self.clicks
                .lock()
                .unwrap()
                .push((point, button, double_click));
            if let Some(msg) = &self.fail_with {
                bail!("{msg}");
            }
            Ok(())
        }

        fn scroll(
            &self,
            _point: Option<NormalizedPoint>,
            _direction: ScrollDirection,
            _ticks: u32,
        ) -> anyhow::Result<()> {
            Ok(())
        }

        fn drag(
            &self,
            _from: NormalizedPoint,
            _to: NormalizedPoint,
            _button: MouseButton,
        ) -> anyhow::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn declaration_and_metadata_match_spec() {
        let tool = ClickScreenTool::new(
            Arc::new(MockGrounder::found(0.5, 0.5, None)),
            Arc::new(MockSnapshot::ok()),
            Arc::new(MockPointer::ok()),
        );
        assert_eq!(tool.name(), CLICK_SCREEN_TOOL_NAME);

        let decl = tool.declaration();
        assert_eq!(decl.name, CLICK_SCREEN_TOOL_NAME);
        assert_eq!(decl.parameters["required"], json!(["target"]));

        let props = decl.parameters["properties"].as_object().unwrap();
        assert_eq!(props.len(), 4);
        assert_eq!(props["target"]["type"], "string");
        assert_eq!(props["context"]["type"], "string");
        assert_eq!(props["button"]["enum"], json!(["left", "right", "middle"]));
        assert_eq!(props["double_click"]["type"], "boolean");

        let instruction = tool.system_instruction().unwrap();
        assert!(instruction.contains("click_screen"));
        assert!(instruction.contains("context"));
        assert!(instruction.contains("permanent deletion"));

        assert_eq!(tool.busy_status_text(), CLICK_SCREEN_BUSY_STATUS_TEXT);
        assert_eq!(tool.error_notice_text(), CLICK_SCREEN_ERROR_NOTICE_TEXT);

        let mut reg = ToolRegistry::new();
        reg.register(tool).unwrap();
        assert_eq!(
            reg.resolve_behavior(CLICK_SCREEN_TOOL_NAME, None),
            gemini_live::protocol::FunctionBehavior::Blocking
        );
        assert_eq!(reg.resolve_scheduling(CLICK_SCREEN_TOOL_NAME, None), None);
    }

    #[tokio::test]
    async fn happy_path_default_left_single_and_explicit_right_double() {
        let grounder = Arc::new(MockGrounder::found(0.25, 0.75, Some("found button")));
        let snapshot = Arc::new(MockSnapshot::ok());
        let pointer = Arc::new(MockPointer::ok());
        let tool = ClickScreenTool::new(
            Arc::clone(&grounder) as Arc<dyn ScreenGrounder>,
            Arc::clone(&snapshot) as Arc<dyn ScreenSnapshotPort>,
            Arc::clone(&pointer) as Arc<dyn PointerPort>,
        )
        .with_settle_delay(Duration::ZERO);

        let r1 = tool.execute(&json!({ "target": "  Submit button  " })).await;
        assert!(!r1.failed);
        assert_eq!(r1.response["ok"], true);
        assert!(r1.response["verified"].is_null());
        assert_eq!(r1.response["action_dispatched"], true);
        assert_eq!(r1.response["target"], "Submit button");
        assert_eq!(r1.response["button"], "left");
        assert_eq!(r1.response["double_click"], false);
        assert_eq!(r1.response["x"], 0.25);
        assert_eq!(r1.response["y"], 0.75);
        assert_eq!(r1.response["reason"], "found button");
        assert_eq!(r1.response["verification"]["status"], "unavailable");
        assert!(r1.post_action_frame.is_some());
        assert!(r1.observation.unwrap().mutates_desktop);

        let r2 = tool
            .execute(&json!({
                "target": "File icon",
                "context": " desktop ",
                "button": "right",
                "double_click": true
            }))
            .await;
        assert!(!r2.failed);
        assert_eq!(r2.response["ok"], true);
        assert!(r2.response["verified"].is_null());
        assert_eq!(r2.response["action_dispatched"], true);
        assert_eq!(r2.response["target"], "File icon");
        assert_eq!(r2.response["button"], "right");
        assert_eq!(r2.response["double_click"], true);
        assert_eq!(r2.response["x"], 0.25);
        assert_eq!(r2.response["y"], 0.75);
        assert_eq!(r2.response["reason"], "found button");
        assert_eq!(r2.response["verification"]["status"], "unavailable");
        assert!(r2.post_action_frame.is_some());
        assert!(r2.observation.unwrap().mutates_desktop);

        assert_eq!(snapshot.call_count(), 4);
        assert_eq!(
            grounder.calls(),
            vec![
                ("Submit button".to_string(), None),
                ("File icon".to_string(), Some("desktop".to_string())),
            ]
        );
        assert_eq!(
            pointer.clicks(),
            vec![
                (
                    NormalizedPoint { x: 0.25, y: 0.75 },
                    MouseButton::Left,
                    false
                ),
                (
                    NormalizedPoint { x: 0.25, y: 0.75 },
                    MouseButton::Right,
                    true
                ),
            ]
        );
    }

    #[tokio::test]
    async fn invalid_args_rejected_before_snapshot_vlm_pointer() {
        let grounder = Arc::new(MockGrounder::found(0.5, 0.5, None));
        let snapshot = Arc::new(MockSnapshot::ok());
        let pointer = Arc::new(MockPointer::ok());
        let tool = ClickScreenTool::new(
            Arc::clone(&grounder) as Arc<dyn ScreenGrounder>,
            Arc::clone(&snapshot) as Arc<dyn ScreenSnapshotPort>,
            Arc::clone(&pointer) as Arc<dyn PointerPort>,
        );

        let too_long_target = "x".repeat(MAX_GROUNDING_TARGET_CHARS + 1);
        let too_long_context = "c".repeat(MAX_GROUNDING_CONTEXT_CHARS + 1);

        let invalid_cases = vec![
            json!({}),
            json!({ "target": "" }),
            json!({ "target": "   " }),
            json!({ "target": 123 }),
            json!({ "target": too_long_target }),
            json!({ "target": "Save", "context": too_long_context }),
            json!({ "target": "Save", "context": 42 }),
            json!({ "target": "Save", "button": "invalid" }),
            json!({ "target": "Save", "button": 1 }),
            json!({ "target": "Save", "double_click": "yes" }),
        ];

        for args in invalid_cases {
            let outcome = tool.execute(&args).await;
            assert!(outcome.failed, "expected failure for args: {args}");
        }

        assert_eq!(snapshot.call_count(), 0);
        assert!(grounder.calls().is_empty());
        assert!(pointer.clicks().is_empty());
    }

    #[tokio::test]
    async fn vlm_not_found_and_out_of_range_skip_pointer() {
        let snapshot = Arc::new(MockSnapshot::ok());
        let pointer = Arc::new(MockPointer::ok());
        let not_found_tool = ClickScreenTool::new(
            Arc::new(MockGrounder::not_found(Some("occluded by popup"))),
            Arc::clone(&snapshot) as Arc<dyn ScreenSnapshotPort>,
            Arc::clone(&pointer) as Arc<dyn PointerPort>,
        );

        let r1 = not_found_tool
            .execute(&json!({ "target": "Cancel" }))
            .await;
        assert!(r1.failed);
        assert!(
            r1.response["error"]
                .as_str()
                .unwrap()
                .contains("occluded by popup")
        );
        assert!(pointer.clicks().is_empty());

        let bad_coord_tool = ClickScreenTool::new(
            Arc::new(MockGrounder::found(1.5, 0.2, None)),
            Arc::clone(&snapshot) as Arc<dyn ScreenSnapshotPort>,
            Arc::clone(&pointer) as Arc<dyn PointerPort>,
        );
        let r2 = bad_coord_tool.execute(&json!({ "target": "Save" })).await;
        assert!(r2.failed);
        assert!(
            r2.response["error"]
                .as_str()
                .unwrap()
                .contains("invalid coordinates")
        );
        assert!(pointer.clicks().is_empty());
    }

    #[tokio::test]
    async fn snapshot_vlm_and_pointer_failure_paths() {
        let grounder = Arc::new(MockGrounder::found(0.5, 0.5, None));
        let pointer = Arc::new(MockPointer::ok());
        let snap_fail_tool = ClickScreenTool::new(
            Arc::clone(&grounder) as Arc<dyn ScreenGrounder>,
            Arc::new(MockSnapshot::failing("no display")),
            Arc::clone(&pointer) as Arc<dyn PointerPort>,
        );
        let r1 = snap_fail_tool.execute(&json!({ "target": "OK" })).await;
        assert!(r1.failed);
        assert!(r1.response["error"].as_str().unwrap().contains("no display"));
        assert!(grounder.calls().is_empty());
        assert!(pointer.clicks().is_empty());

        let vlm_fail_tool = ClickScreenTool::new(
            Arc::new(MockGrounder::failing("vlm timeout")),
            Arc::new(MockSnapshot::ok()),
            Arc::clone(&pointer) as Arc<dyn PointerPort>,
        );
        let r2 = vlm_fail_tool.execute(&json!({ "target": "OK" })).await;
        assert!(r2.failed);
        assert!(
            r2.response["error"]
                .as_str()
                .unwrap()
                .contains("vlm timeout")
        );
        assert!(pointer.clicks().is_empty());

        let ptr_fail_tool = ClickScreenTool::new(
            Arc::new(MockGrounder::found(0.5, 0.5, None)),
            Arc::new(MockSnapshot::ok()),
            Arc::new(MockPointer::failing("pointer rejected")),
        )
        .with_settle_delay(Duration::ZERO);
        let r3 = ptr_fail_tool.execute(&json!({ "target": "OK" })).await;
        assert!(r3.failed);
        assert!(
            r3.response["error"]
                .as_str()
                .unwrap()
                .contains("pointer rejected")
        );
        assert!(r3.response.get("verification").is_none());
        assert!(r3.post_action_frame.is_none());
        assert!(r3.observation.is_none());
    }

    #[tokio::test]
    async fn concurrent_calls_are_serialized_across_snapshot_vlm_pointer() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let grounder = Arc::new(MockGrounder {
            delay: Duration::from_millis(30),
            events: Some(Arc::clone(&events)),
            ..MockGrounder::found(0.5, 0.5, None)
        });
        let snapshot = Arc::new(MockSnapshot {
            events: Some(Arc::clone(&events)),
            ..MockSnapshot::ok()
        });
        let pointer = Arc::new(MockPointer {
            events: Some(Arc::clone(&events)),
            ..MockPointer::ok()
        });
        let tool = Arc::new(
            ClickScreenTool::with_exec_lock(
                grounder,
                snapshot,
                pointer,
                Arc::new(tokio::sync::Mutex::new(())),
            )
            .with_settle_delay(Duration::ZERO),
        );

        let t1 = Arc::clone(&tool);
        let t2 = Arc::clone(&tool);
        let (r1, r2) = tokio::join!(
            async move { t1.execute(&json!({ "target": "A" })).await },
            async move { t2.execute(&json!({ "target": "B" })).await },
        );
        assert!(!r1.failed);
        assert!(!r2.failed);

        let log = events.lock().unwrap().clone();
        assert_eq!(log.len(), 8);
        assert_eq!(log[0], "snapshot");
        assert!(log[1].starts_with("locate:"));
        assert_eq!(log[2], "click");
        assert_eq!(log[3], "snapshot");
        assert_eq!(log[4], "snapshot");
        assert!(log[5].starts_with("locate:"));
        assert_eq!(log[6], "click");
        assert_eq!(log[7], "snapshot");
    }

    struct SequenceSnapshot {
        results: Mutex<std::collections::VecDeque<Result<ScreenSnapshot, String>>>,
    }

    impl SequenceSnapshot {
        fn from_results(
            results: Vec<Result<ScreenSnapshot, String>>,
        ) -> Arc<dyn ScreenSnapshotPort> {
            Arc::new(Self {
                results: Mutex::new(results.into()),
            })
        }
    }

    impl ScreenSnapshotPort for SequenceSnapshot {
        fn capture_snapshot(
            &self,
            _max_dimension: u32,
            _jpeg_quality: u8,
        ) -> anyhow::Result<ScreenSnapshot> {
            match self
                .results
                .lock()
                .unwrap()
                .pop_front()
                .expect("unexpected snapshot call")
            {
                Ok(snap) => Ok(snap),
                Err(msg) => bail!("{msg}"),
            }
        }
    }

    #[tokio::test]
    async fn real_jpeg_verification_changed_unchanged_and_after_failure() {
        use crate::verification::make_test_jpeg_snapshot;

        let before = make_test_jpeg_snapshot(320, 180, [30, 40, 50], None);
        let after_changed =
            make_test_jpeg_snapshot(320, 180, [30, 40, 50], Some((157, 87, 6, 6, [240, 240, 240])));

        let changed_tool = ClickScreenTool::new(
            Arc::new(MockGrounder::found(0.5, 0.5, None)),
            SequenceSnapshot::from_results(vec![Ok(before.clone()), Ok(after_changed)]),
            Arc::new(MockPointer::ok()),
        )
        .with_settle_delay(Duration::ZERO);
        let changed = changed_tool.execute(&json!({ "target": "Toggle" })).await;
        assert!(!changed.failed);
        assert_eq!(changed.response["ok"], true);
        assert_eq!(changed.response["verified"], true);
        assert_eq!(changed.response["verification"]["status"], "changed");
        assert_eq!(changed.response["verification"]["screen_changed"], true);
        assert!(
            changed.response["verification"]["local_diff_pct"]
                .as_f64()
                .unwrap()
                > 0.0
        );
        assert!(changed.post_action_frame.is_some());
        assert_eq!(changed.observation.unwrap().screen_changed, Some(true));

        let unchanged_tool = ClickScreenTool::new(
            Arc::new(MockGrounder::found(0.5, 0.5, None)),
            SequenceSnapshot::from_results(vec![Ok(before.clone()), Ok(before.clone())]),
            Arc::new(MockPointer::ok()),
        )
        .with_settle_delay(Duration::ZERO);
        let unchanged = unchanged_tool.execute(&json!({ "target": "Toggle" })).await;
        assert!(!unchanged.failed);
        assert_eq!(unchanged.response["ok"], false);
        assert_eq!(unchanged.response["verified"], false);
        assert_eq!(unchanged.response["action_dispatched"], true);
        assert_eq!(unchanged.response["verification"]["status"], "unchanged");
        assert_eq!(unchanged.response["verification"]["screen_changed"], false);
        assert!(
            !unchanged.response["verification"]["hint"]
                .as_str()
                .unwrap()
                .is_empty()
        );
        assert!(unchanged.post_action_frame.is_some());
        assert_eq!(unchanged.observation.unwrap().screen_changed, Some(false));

        let after_fail_tool = ClickScreenTool::new(
            Arc::new(MockGrounder::found(0.5, 0.5, None)),
            SequenceSnapshot::from_results(vec![Ok(before), Err("display lost".to_string())]),
            Arc::new(MockPointer::ok()),
        )
        .with_settle_delay(Duration::ZERO);
        let after_fail = after_fail_tool.execute(&json!({ "target": "Toggle" })).await;
        assert!(!after_fail.failed);
        assert_eq!(after_fail.response["verification"]["status"], "unavailable");
        assert!(after_fail.post_action_frame.is_none());
        let obs = after_fail.observation.unwrap();
        assert!(obs.mutates_desktop);
        assert_eq!(obs.screen_changed, None);
    }
}
