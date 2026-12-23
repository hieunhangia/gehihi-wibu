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

pub const DRAG_SCREEN_TOOL_NAME: &str = "drag_screen";
pub const DRAG_SCREEN_BUSY_STATUS_TEXT: &str = "Đang kéo thả trên màn hình...";
pub const DRAG_SCREEN_ERROR_NOTICE_TEXT: &str =
    "Không thể kéo thả trên màn hình lúc này, trợ lý vẫn sẽ trả lời bạn.";

const DRAG_SCREEN_SYSTEM_INSTRUCTION: &str = "\
Use drag_screen only when it helps fulfill the user's request. \
Describe both start and destination elements clearly as visible on screen. \
After dragging, check verified (true/false/null), verification.status, verification.frame_sent, and the latest screen frame before confirming completion; never claim success when verified is false (ok: false / unchanged), and never pretend a post-action frame was seen when verification.frame_sent is false.";

pub struct DragScreenTool {
    grounder: Arc<dyn ScreenGrounder>,
    snapshot: Arc<dyn ScreenSnapshotPort>,
    pointer: Arc<dyn PointerPort>,
    exec_lock: Arc<tokio::sync::Mutex<()>>,
    settle_delay: Duration,
}

impl DragScreenTool {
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

impl Tool for DragScreenTool {
    fn name(&self) -> &'static str {
        DRAG_SCREEN_TOOL_NAME
    }

    fn declaration(&self) -> FunctionDeclaration {
        FunctionDeclaration {
            name: DRAG_SCREEN_TOOL_NAME.to_string(),
            description: "Locate a starting element and destination element on screen and drag from start to destination.".to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "from_target": {
                        "type": "string",
                        "description": "Visual description of the starting UI element to press and drag."
                    },
                    "to_target": {
                        "type": "string",
                        "description": "Visual description of the destination UI element or area to drop onto."
                    },
                    "from_context": {
                        "type": "string",
                        "description": "Optional spatial/window hint for from_target."
                    },
                    "to_context": {
                        "type": "string",
                        "description": "Optional spatial/window hint for to_target."
                    },
                    "button": {
                        "type": "string",
                        "enum": ["left", "right", "middle"],
                        "description": "Mouse button to hold during drag (default 'left')."
                    }
                },
                "required": ["from_target", "to_target"]
            }),
        }
    }

    fn system_instruction(&self) -> Option<&str> {
        Some(DRAG_SCREEN_SYSTEM_INSTRUCTION)
    }

    fn busy_status_text(&self) -> &str {
        DRAG_SCREEN_BUSY_STATUS_TEXT
    }

    fn error_notice_text(&self) -> &str {
        DRAG_SCREEN_ERROR_NOTICE_TEXT
    }

    fn execute<'a>(&'a self, args: &'a Value) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move {
            let from_target = match parse_required_target(args, "from_target") {
                Ok(v) => v,
                Err(err) => return ToolOutcome::err(err),
            };
            let to_target = match parse_required_target(args, "to_target") {
                Ok(v) => v,
                Err(err) => return ToolOutcome::err(err),
            };
            let from_context =
                match parse_optional_text(args, "from_context", MAX_GROUNDING_CONTEXT_CHARS) {
                    Ok(v) => v,
                    Err(err) => return ToolOutcome::err(err),
                };
            let to_context =
                match parse_optional_text(args, "to_context", MAX_GROUNDING_CONTEXT_CHARS) {
                    Ok(v) => v,
                    Err(err) => return ToolOutcome::err(err),
                };
            let button = match parse_optional_mouse_button(args) {
                Ok(v) => v,
                Err(err) => return ToolOutcome::err(err),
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
                Ok((g, Ok(snap))) => (g, snap),
                Ok((_g, Err(err))) => {
                    tracing::warn!(error = %err, "drag_screen snapshot capture failed");
                    return ToolOutcome::err(format!("Failed to capture screen snapshot: {err:#}"));
                }
                Err(join_err) => {
                    tracing::error!(error = %join_err, "drag_screen snapshot blocking task failed");
                    return ToolOutcome::err("Internal error while capturing screen snapshot.");
                }
            };

            let from_res = match self
                .grounder
                .locate(&from_target, from_context.as_deref(), &snap)
                .await
            {
                Ok(res) => res,
                Err(err) => {
                    tracing::warn!(error = %err, "drag_screen from_target grounding failed");
                    return ToolOutcome::err(format!(
                        "Failed to locate '{from_target}' on screen: {err:#}"
                    ));
                }
            };
            let from_raw = match (from_res.found, from_res.point) {
                (true, Some(pt)) => pt,
                _ => {
                    let detail = from_res
                        .reason
                        .as_deref()
                        .map(|r| format!(" ({r})"))
                        .unwrap_or_default();
                    return ToolOutcome::err(format!(
                        "Could not find from_target '{from_target}' on screen{detail}."
                    ));
                }
            };

            let to_res = match self
                .grounder
                .locate(&to_target, to_context.as_deref(), &snap)
                .await
            {
                Ok(res) => res,
                Err(err) => {
                    tracing::warn!(error = %err, "drag_screen to_target grounding failed");
                    return ToolOutcome::err(format!(
                        "Failed to locate '{to_target}' on screen: {err:#}"
                    ));
                }
            };
            let to_raw = match (to_res.found, to_res.point) {
                (true, Some(pt)) => pt,
                _ => {
                    let detail = to_res
                        .reason
                        .as_deref()
                        .map(|r| format!(" ({r})"))
                        .unwrap_or_default();
                    return ToolOutcome::err(format!(
                        "Could not find to_target '{to_target}' on screen{detail}."
                    ));
                }
            };

            let GroundingPoint { x: fx, y: fy } = from_raw;
            let from_pt = match NormalizedPoint::new(fx, fy) {
                Ok(pt) => pt,
                Err(err) => {
                    return ToolOutcome::err(format!(
                        "Grounding returned invalid coordinates for '{from_target}': {err:#}"
                    ));
                }
            };
            let GroundingPoint { x: tx, y: ty } = to_raw;
            let to_pt = match NormalizedPoint::new(tx, ty) {
                Ok(pt) => pt,
                Err(err) => {
                    return ToolOutcome::err(format!(
                        "Grounding returned invalid coordinates for '{to_target}': {err:#}"
                    ));
                }
            };

            let pointer = Arc::clone(&self.pointer);
            let drag_res = tokio::task::spawn_blocking(move || {
                let res = pointer.drag(from_pt, to_pt, button);
                (guard, res)
            })
            .await;

            match drag_res {
                Ok((guard, Ok(()))) => {
                    let verification = verify_post_action(
                        &self.snapshot,
                        Some(snap),
                        Some(to_pt),
                        self.settle_delay,
                    )
                    .await;
                    drop(guard);
                    let outcome = ToolOutcome::ok(json!({
                        "ok": true,
                        "button": button.canonical_name(),
                        "from": { "target": from_target, "x": from_pt.x, "y": from_pt.y },
                        "to": { "target": to_target, "x": to_pt.x, "y": to_pt.y }
                    }));
                    apply_verification(outcome, verification)
                }
                Ok((_guard, Err(err))) => {
                    tracing::warn!(error = %err, "drag_screen pointer drag failed");
                    ToolOutcome::err(format!("Failed to drag on screen: {err:#}"))
                }
                Err(join_err) => {
                    tracing::error!(error = %join_err, "drag_screen pointer blocking task failed");
                    ToolOutcome::err("Internal error while executing drag_screen.")
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use desktop_io::control::{MouseButton, ScreenSnapshot, ScrollDirection};
    use vlm_client::{GroundingPoint, GroundingResult};

    use super::*;

    struct MockSnapshot {
        calls: AtomicUsize,
    }

    impl MockSnapshot {
        fn new() -> Self {
            Self {
                calls: AtomicUsize::new(0),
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
            Ok(ScreenSnapshot {
                mime_type: "image/jpeg",
                data: vec![1, 2, 3].into(),
                width: 1280,
                height: 720,
                source_width: 1920,
                source_height: 1080,
            })
        }
    }

    struct SequenceGrounder {
        calls: Mutex<Vec<(String, Option<String>)>>,
        results: Mutex<VecDeque<GroundingResult>>,
    }

    impl SequenceGrounder {
        fn new(results: Vec<GroundingResult>) -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                results: Mutex::new(results.into()),
            }
        }

        fn calls(&self) -> Vec<(String, Option<String>)> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl ScreenGrounder for SequenceGrounder {
        fn locate<'a>(
            &'a self,
            target: &'a str,
            context: Option<&'a str>,
            _snapshot: &'a ScreenSnapshot,
        ) -> BoxFuture<'a, anyhow::Result<GroundingResult>> {
            let t = target.to_string();
            let c = context.map(str::to_string);
            Box::pin(async move {
                self.calls.lock().unwrap().push((t, c));
                Ok(self
                    .results
                    .lock()
                    .unwrap()
                    .pop_front()
                    .expect("unexpected extra locate call"))
            })
        }
    }

    struct MockPointer {
        drags: Mutex<Vec<(NormalizedPoint, NormalizedPoint, MouseButton)>>,
    }

    impl MockPointer {
        fn ok() -> Self {
            Self {
                drags: Mutex::new(Vec::new()),
            }
        }

        fn drags(&self) -> Vec<(NormalizedPoint, NormalizedPoint, MouseButton)> {
            self.drags.lock().unwrap().clone()
        }
    }

    impl PointerPort for MockPointer {
        fn click(
            &self,
            _point: NormalizedPoint,
            _button: MouseButton,
            _double_click: bool,
        ) -> anyhow::Result<()> {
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
            from: NormalizedPoint,
            to: NormalizedPoint,
            button: MouseButton,
        ) -> anyhow::Result<()> {
            self.drags.lock().unwrap().push((from, to, button));
            Ok(())
        }
    }

    #[test]
    fn declaration_and_metadata_match_spec() {
        let tool = DragScreenTool::new(
            Arc::new(SequenceGrounder::new(vec![])),
            Arc::new(MockSnapshot::new()),
            Arc::new(MockPointer::ok()),
        );
        assert_eq!(tool.name(), DRAG_SCREEN_TOOL_NAME);

        let decl = tool.declaration();
        assert_eq!(decl.name, DRAG_SCREEN_TOOL_NAME);
        assert_eq!(
            decl.parameters["required"],
            json!(["from_target", "to_target"])
        );
        let props = decl.parameters["properties"].as_object().unwrap();
        assert_eq!(props.len(), 5);
        assert!(props.contains_key("from_target"));
        assert!(props.contains_key("to_target"));
        assert!(props.contains_key("from_context"));
        assert!(props.contains_key("to_context"));
        assert_eq!(props["button"]["enum"], json!(["left", "right", "middle"]));

        assert!(tool.system_instruction().unwrap().contains("drag_screen"));
        assert_eq!(tool.busy_status_text(), DRAG_SCREEN_BUSY_STATUS_TEXT);
        assert_eq!(tool.error_notice_text(), DRAG_SCREEN_ERROR_NOTICE_TEXT);
    }

    #[tokio::test]
    async fn happy_path_uses_single_snapshot_two_vlm_calls_and_one_drag() {
        let grounder = Arc::new(SequenceGrounder::new(vec![
            GroundingResult {
                found: true,
                point: Some(GroundingPoint { x: 0.1, y: 0.2 }),
                reason: None,
            },
            GroundingResult {
                found: true,
                point: Some(GroundingPoint { x: 0.8, y: 0.9 }),
                reason: None,
            },
        ]));
        let snapshot = Arc::new(MockSnapshot::new());
        let pointer = Arc::new(MockPointer::ok());
        let tool = DragScreenTool::new(
            Arc::clone(&grounder) as Arc<dyn ScreenGrounder>,
            Arc::clone(&snapshot) as Arc<dyn ScreenSnapshotPort>,
            Arc::clone(&pointer) as Arc<dyn PointerPort>,
        )
        .with_settle_delay(Duration::ZERO);

        let res = tool
            .execute(&json!({
                "from_target": "card A",
                "to_target": "Done column",
                "from_context": "To Do",
                "to_context": "right side",
                "button": "middle"
            }))
            .await;

        assert!(!res.failed);
        assert_eq!(res.response["ok"], true);
        assert_eq!(res.response["button"], "middle");
        assert_eq!(
            res.response["from"],
            json!({ "target": "card A", "x": 0.1, "y": 0.2 })
        );
        assert_eq!(
            res.response["to"],
            json!({ "target": "Done column", "x": 0.8, "y": 0.9 })
        );
        assert_eq!(res.response["verification"]["status"], "unavailable");
        assert!(res.post_action_frame.is_some());
        assert!(res.observation.unwrap().mutates_desktop);
        assert_eq!(snapshot.call_count(), 2);
        assert_eq!(
            grounder.calls(),
            vec![
                ("card A".to_string(), Some("To Do".to_string())),
                ("Done column".to_string(), Some("right side".to_string())),
            ]
        );
        assert_eq!(
            pointer.drags(),
            vec![(
                NormalizedPoint { x: 0.1, y: 0.2 },
                NormalizedPoint { x: 0.8, y: 0.9 },
                MouseButton::Middle
            )]
        );
    }

    #[tokio::test]
    async fn real_jpeg_verification_changed_and_unchanged() {
        use crate::verification::make_test_jpeg_snapshot;

        struct SequenceSnapshot {
            results: Mutex<VecDeque<ScreenSnapshot>>,
        }

        impl ScreenSnapshotPort for SequenceSnapshot {
            fn capture_snapshot(
                &self,
                _max_dimension: u32,
                _jpeg_quality: u8,
            ) -> anyhow::Result<ScreenSnapshot> {
                Ok(self.results.lock().unwrap().pop_front().expect("snapshot"))
            }
        }

        let before = make_test_jpeg_snapshot(320, 180, [40, 40, 40], None);
        let after_changed = make_test_jpeg_snapshot(
            320,
            180,
            [40, 40, 40],
            Some((240, 130, 30, 30, [250, 200, 100])),
        );

        let make_grounder = || {
            Arc::new(SequenceGrounder::new(vec![
                GroundingResult {
                    found: true,
                    point: Some(GroundingPoint { x: 0.2, y: 0.2 }),
                    reason: None,
                },
                GroundingResult {
                    found: true,
                    point: Some(GroundingPoint { x: 0.8, y: 0.8 }),
                    reason: None,
                },
            ])) as Arc<dyn ScreenGrounder>
        };

        let changed_tool = DragScreenTool::new(
            make_grounder(),
            Arc::new(SequenceSnapshot {
                results: Mutex::new(VecDeque::from([before.clone(), after_changed])),
            }),
            Arc::new(MockPointer::ok()),
        )
        .with_settle_delay(Duration::ZERO);
        let changed = changed_tool
            .execute(&json!({ "from_target": "A", "to_target": "B" }))
            .await;
        assert!(!changed.failed);
        assert_eq!(changed.response["ok"], true);
        assert_eq!(changed.response["verified"], true);
        assert_eq!(changed.response["verification"]["status"], "changed");
        assert!(changed.post_action_frame.is_some());
        assert_eq!(changed.observation.unwrap().screen_changed, Some(true));

        let unchanged_tool = DragScreenTool::new(
            make_grounder(),
            Arc::new(SequenceSnapshot {
                results: Mutex::new(VecDeque::from([before.clone(), before])),
            }),
            Arc::new(MockPointer::ok()),
        )
        .with_settle_delay(Duration::ZERO);
        let unchanged = unchanged_tool
            .execute(&json!({ "from_target": "A", "to_target": "B" }))
            .await;
        assert!(!unchanged.failed);
        assert_eq!(unchanged.response["ok"], false);
        assert_eq!(unchanged.response["verified"], false);
        assert_eq!(unchanged.response["action_dispatched"], true);
        assert_eq!(unchanged.response["verification"]["status"], "unchanged");
        assert!(unchanged.post_action_frame.is_some());
        assert_eq!(unchanged.observation.unwrap().screen_changed, Some(false));
    }

    #[tokio::test]
    async fn from_target_not_found_skips_second_vlm_call_and_drag() {
        let grounder = Arc::new(SequenceGrounder::new(vec![GroundingResult {
            found: false,
            point: None,
            reason: Some("missing source".to_string()),
        }]));
        let snapshot = Arc::new(MockSnapshot::new());
        let pointer = Arc::new(MockPointer::ok());
        let tool = DragScreenTool::new(
            Arc::clone(&grounder) as Arc<dyn ScreenGrounder>,
            Arc::clone(&snapshot) as Arc<dyn ScreenSnapshotPort>,
            Arc::clone(&pointer) as Arc<dyn PointerPort>,
        );

        let res = tool
            .execute(&json!({ "from_target": "card A", "to_target": "Done" }))
            .await;
        assert!(res.failed);
        assert!(
            res.response["error"]
                .as_str()
                .unwrap()
                .contains("missing source")
        );
        assert_eq!(snapshot.call_count(), 1);
        assert_eq!(grounder.calls().len(), 1);
        assert!(pointer.drags().is_empty());
    }

    #[tokio::test]
    async fn to_target_not_found_skips_drag() {
        let grounder = Arc::new(SequenceGrounder::new(vec![
            GroundingResult {
                found: true,
                point: Some(GroundingPoint { x: 0.1, y: 0.2 }),
                reason: None,
            },
            GroundingResult {
                found: false,
                point: None,
                reason: Some("missing destination".to_string()),
            },
        ]));
        let snapshot = Arc::new(MockSnapshot::new());
        let pointer = Arc::new(MockPointer::ok());
        let tool = DragScreenTool::new(
            Arc::clone(&grounder) as Arc<dyn ScreenGrounder>,
            Arc::clone(&snapshot) as Arc<dyn ScreenSnapshotPort>,
            Arc::clone(&pointer) as Arc<dyn PointerPort>,
        );

        let res = tool
            .execute(&json!({ "from_target": "card A", "to_target": "Trash" }))
            .await;
        assert!(res.failed);
        assert!(
            res.response["error"]
                .as_str()
                .unwrap()
                .contains("missing destination")
        );
        assert_eq!(snapshot.call_count(), 1);
        assert_eq!(grounder.calls().len(), 2);
        assert!(pointer.drags().is_empty());
    }

    #[tokio::test]
    async fn invalid_args_rejected_before_lock() {
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        let held = lock.lock().await;
        let snapshot = Arc::new(MockSnapshot::new());
        let grounder = Arc::new(SequenceGrounder::new(vec![]));
        let pointer = Arc::new(MockPointer::ok());
        let tool = DragScreenTool::with_exec_lock(
            Arc::clone(&grounder) as Arc<dyn ScreenGrounder>,
            Arc::clone(&snapshot) as Arc<dyn ScreenSnapshotPort>,
            Arc::clone(&pointer) as Arc<dyn PointerPort>,
            Arc::clone(&lock),
        );

        let invalid_cases = vec![
            json!({}),
            json!({ "from_target": "a" }),
            json!({ "to_target": "b" }),
            json!({ "from_target": "   ", "to_target": "b" }),
            json!({ "from_target": "a", "to_target": "" }),
            json!({ "from_target": "a", "to_target": "b", "button": "extra" }),
            json!({ "from_target": "a", "to_target": "b", "from_context": 123 }),
        ];

        for args in invalid_cases {
            let outcome = tool.execute(&args).await;
            assert!(outcome.failed, "expected failure for args: {args}");
        }

        assert_eq!(snapshot.call_count(), 0);
        assert!(grounder.calls().is_empty());
        assert!(pointer.drags().is_empty());
        drop(held);
    }
}
