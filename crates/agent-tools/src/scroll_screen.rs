use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};

use desktop_io::control::{
    DEFAULT_VLM_JPEG_QUALITY, DEFAULT_VLM_MAX_DIMENSION, MAX_SCROLL_TICKS, NormalizedPoint,
    PointerPort, ScreenSnapshotPort, ScrollDirection,
};
use gemini_live::protocol::FunctionDeclaration;
use live_session::tool::{BoxFuture, Tool, ToolOutcome};
use vlm_client::GroundingPoint;

use crate::grounding::{
    MAX_GROUNDING_CONTEXT_CHARS, MAX_GROUNDING_TARGET_CHARS, ScreenGrounder, parse_optional_text,
};
use crate::verification::{
    DEFAULT_INPUT_SETTLE_DELAY, POST_ACTION_FRAME_JPEG_QUALITY, POST_ACTION_FRAME_MAX_DIMENSION,
    apply_verification, capture_snapshot_best_effort, verify_post_action,
};

pub const SCROLL_SCREEN_TOOL_NAME: &str = "scroll_screen";
pub const SCROLL_SCREEN_BUSY_STATUS_TEXT: &str = "Đang cuộn màn hình...";
pub const SCROLL_SCREEN_ERROR_NOTICE_TEXT: &str =
    "Không thể cuộn màn hình lúc này, trợ lý vẫn sẽ trả lời bạn.";
pub const DEFAULT_SCROLL_AMOUNT: u32 = 3;

const SCROLL_SCREEN_SYSTEM_INSTRUCTION: &str = "\
Use scroll_screen to scroll up, down, left, or right; use only when it helps fulfill the user's request. \
If scrolling a specific region (and target is available), provide target to hover over it first. \
After scrolling, check verified (true/false/null), verification.status, verification.frame_sent, and the latest screen frame before confirming completion or detecting reaching the end/wrong area; never claim success when verified is false (ok: false / unchanged), and never pretend a post-action frame was seen when verification.frame_sent is false.";

pub struct ScrollScreenTool {
    grounder: Option<Arc<dyn ScreenGrounder>>,
    snapshot: Arc<dyn ScreenSnapshotPort>,
    pointer: Arc<dyn PointerPort>,
    exec_lock: Arc<tokio::sync::Mutex<()>>,
    settle_delay: Duration,
}

impl ScrollScreenTool {
    pub fn new(
        grounder: Option<Arc<dyn ScreenGrounder>>,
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
        grounder: Option<Arc<dyn ScreenGrounder>>,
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

impl Tool for ScrollScreenTool {
    fn name(&self) -> &'static str {
        SCROLL_SCREEN_TOOL_NAME
    }

    fn declaration(&self) -> FunctionDeclaration {
        let mut properties = serde_json::Map::new();
        properties.insert(
            "direction".to_string(),
            json!({
                "type": "string",
                "enum": ["up", "down", "left", "right"],
                "description": "Direction to scroll."
            }),
        );
        properties.insert(
            "amount".to_string(),
            json!({
                "type": "integer",
                "minimum": 1,
                "maximum": MAX_SCROLL_TICKS,
                "default": DEFAULT_SCROLL_AMOUNT,
                "description": "Number of scroll wheel ticks (1..=20, default 3)."
            }),
        );
        if self.grounder.is_some() {
            properties.insert(
                "target".to_string(),
                json!({
                    "type": "string",
                    "description": "Optional visual description of the scrollable region to hover before scrolling."
                }),
            );
            properties.insert(
                "context".to_string(),
                json!({
                    "type": "string",
                    "description": "Optional spatial/window disambiguation hint for target."
                }),
            );
        }

        FunctionDeclaration {
            name: SCROLL_SCREEN_TOOL_NAME.to_string(),
            description: "Scroll the screen or a specific scrollable region up, down, left, or right.".to_string(),
            parameters: json!({
                "type": "object",
                "properties": properties,
                "required": ["direction"]
            }),
        }
    }

    fn system_instruction(&self) -> Option<&str> {
        Some(SCROLL_SCREEN_SYSTEM_INSTRUCTION)
    }

    fn busy_status_text(&self) -> &str {
        SCROLL_SCREEN_BUSY_STATUS_TEXT
    }

    fn error_notice_text(&self) -> &str {
        SCROLL_SCREEN_ERROR_NOTICE_TEXT
    }

    fn execute<'a>(&'a self, args: &'a Value) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move {
            let Some(direction_raw) = args.get("direction").and_then(Value::as_str) else {
                return ToolOutcome::err(
                    "Missing or invalid 'direction' argument: expected one of 'up', 'down', 'left', 'right'.",
                );
            };
            let Some(direction) = ScrollDirection::parse(direction_raw) else {
                return ToolOutcome::err(format!(
                    "Invalid 'direction' argument '{direction_raw}': expected one of 'up', 'down', 'left', 'right'."
                ));
            };

            let amount: u32 = match args.get("amount") {
                None | Some(Value::Null) => DEFAULT_SCROLL_AMOUNT,
                Some(val) => match val.as_u64() {
                    Some(n) if (1..=MAX_SCROLL_TICKS as u64).contains(&n) => n as u32,
                    _ => {
                        return ToolOutcome::err(format!(
                            "Invalid 'amount' argument: expected an integer between 1 and {MAX_SCROLL_TICKS}."
                        ));
                    }
                },
            };

            let target = match parse_optional_text(args, "target", MAX_GROUNDING_TARGET_CHARS) {
                Ok(v) => v,
                Err(err) => return ToolOutcome::err(err),
            };
            let context = match parse_optional_text(args, "context", MAX_GROUNDING_CONTEXT_CHARS) {
                Ok(v) => v,
                Err(err) => return ToolOutcome::err(err),
            };

            if target.is_some() && self.grounder.is_none() {
                return ToolOutcome::err(
                    "Cannot scroll at a specific target because VLM grounding is not configured; omit 'target' to scroll at the current cursor position.",
                );
            }

            let mut guard = Arc::clone(&self.exec_lock).lock_owned().await;

            let (point, before_snap) = if let Some(target_str) = target.as_deref() {
                let grounder = self.grounder.as_ref().expect("checked above");
                let snapshot_port = Arc::clone(&self.snapshot);
                let (returned_guard, snap) = match tokio::task::spawn_blocking(move || {
                    let res = snapshot_port
                        .capture_snapshot(DEFAULT_VLM_MAX_DIMENSION, DEFAULT_VLM_JPEG_QUALITY);
                    (guard, res)
                })
                .await
                {
                    Ok((g, Ok(snap))) => (g, snap),
                    Ok((_g, Err(err))) => {
                        tracing::warn!(error = %err, "scroll_screen snapshot capture failed");
                        return ToolOutcome::err(format!(
                            "Failed to capture screen snapshot: {err:#}"
                        ));
                    }
                    Err(join_err) => {
                        tracing::error!(error = %join_err, "scroll_screen snapshot blocking task failed");
                        return ToolOutcome::err(
                            "Internal error while capturing screen snapshot.",
                        );
                    }
                };
                guard = returned_guard;

                let ground_res = match grounder
                    .locate(target_str, context.as_deref(), &snap)
                    .await
                {
                    Ok(res) => res,
                    Err(err) => {
                        tracing::warn!(error = %err, "scroll_screen grounding failed");
                        return ToolOutcome::err(format!(
                            "Failed to locate '{target_str}' on screen: {err:#}"
                        ));
                    }
                };

                let raw_point = match (ground_res.found, ground_res.point) {
                    (true, Some(pt)) => pt,
                    _ => {
                        let detail = ground_res
                            .reason
                            .as_deref()
                            .map(|r| format!(" ({r})"))
                            .unwrap_or_default();
                        return ToolOutcome::err(format!(
                            "Could not find target '{target_str}' on screen{detail}."
                        ));
                    }
                };

                let GroundingPoint { x, y } = raw_point;
                let pt = match NormalizedPoint::new(x, y) {
                    Ok(pt) => pt,
                    Err(err) => {
                        tracing::warn!(error = %err, x, y, "scroll_screen received out-of-range coordinates");
                        return ToolOutcome::err(format!(
                            "Grounding returned invalid coordinates for '{target_str}': {err:#}"
                        ));
                    }
                };
                (Some(pt), Some(snap))
            } else {
                let snap = capture_snapshot_best_effort(
                    &self.snapshot,
                    POST_ACTION_FRAME_MAX_DIMENSION,
                    POST_ACTION_FRAME_JPEG_QUALITY,
                )
                .await;
                (None, snap)
            };

            let pointer = Arc::clone(&self.pointer);
            let scroll_res = tokio::task::spawn_blocking(move || {
                let res = pointer.scroll(point, direction, amount);
                (guard, res)
            })
            .await;

            match scroll_res {
                Ok((guard, Ok(()))) => {
                    let verification = verify_post_action(
                        &self.snapshot,
                        before_snap,
                        point,
                        self.settle_delay,
                    )
                    .await;
                    drop(guard);
                    let outcome = ToolOutcome::ok(json!({
                        "ok": true,
                        "direction": direction.canonical_name(),
                        "amount": amount,
                        "target": target,
                        "x": point.map(|p| p.x),
                        "y": point.map(|p| p.y)
                    }));
                    apply_verification(outcome, verification)
                }
                Ok((_guard, Err(err))) => {
                    tracing::warn!(error = %err, "scroll_screen pointer scroll failed");
                    ToolOutcome::err(format!("Failed to scroll screen: {err:#}"))
                }
                Err(join_err) => {
                    tracing::error!(error = %join_err, "scroll_screen pointer blocking task failed");
                    ToolOutcome::err("Internal error while executing scroll_screen.")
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
    use desktop_io::control::{MouseButton, ScreenSnapshot};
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

    struct MockGrounder {
        calls: Mutex<Vec<(String, Option<String>)>>,
        result: GroundingResult,
    }

    impl MockGrounder {
        fn found(x: f64, y: f64) -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                result: GroundingResult {
                    found: true,
                    point: Some(GroundingPoint { x, y }),
                    reason: None,
                },
            }
        }

        fn not_found(reason: Option<&str>) -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                result: GroundingResult {
                    found: false,
                    point: None,
                    reason: reason.map(str::to_string),
                },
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
            let t = target.to_string();
            let c = context.map(str::to_string);
            let res = self.result.clone();
            Box::pin(async move {
                self.calls.lock().unwrap().push((t, c));
                Ok(res)
            })
        }
    }

    struct MockPointer {
        scrolls: Mutex<Vec<(Option<NormalizedPoint>, ScrollDirection, u32)>>,
        fail_with: Option<String>,
    }

    impl MockPointer {
        fn ok() -> Self {
            Self {
                scrolls: Mutex::new(Vec::new()),
                fail_with: None,
            }
        }

        fn scrolls(&self) -> Vec<(Option<NormalizedPoint>, ScrollDirection, u32)> {
            self.scrolls.lock().unwrap().clone()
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
            point: Option<NormalizedPoint>,
            direction: ScrollDirection,
            ticks: u32,
        ) -> anyhow::Result<()> {
            self.scrolls.lock().unwrap().push((point, direction, ticks));
            if let Some(msg) = &self.fail_with {
                bail!("{msg}");
            }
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
    fn declaration_includes_target_only_when_grounder_present() {
        let without = ScrollScreenTool::new(
            None,
            Arc::new(MockSnapshot::new()),
            Arc::new(MockPointer::ok()),
        );
        let decl_without = without.declaration();
        assert_eq!(decl_without.parameters["required"], json!(["direction"]));
        let props_without = decl_without.parameters["properties"].as_object().unwrap();
        assert!(props_without.contains_key("direction"));
        assert!(props_without.contains_key("amount"));
        assert!(!props_without.contains_key("target"));
        assert!(!props_without.contains_key("context"));

        let with = ScrollScreenTool::new(
            Some(Arc::new(MockGrounder::found(0.5, 0.5))),
            Arc::new(MockSnapshot::new()),
            Arc::new(MockPointer::ok()),
        );
        let props_with = with.declaration().parameters["properties"]
            .as_object()
            .unwrap()
            .clone();
        assert!(props_with.contains_key("direction"));
        assert!(props_with.contains_key("amount"));
        assert!(props_with.contains_key("target"));
        assert!(props_with.contains_key("context"));
        assert_eq!(with.busy_status_text(), SCROLL_SCREEN_BUSY_STATUS_TEXT);
        assert_eq!(with.error_notice_text(), SCROLL_SCREEN_ERROR_NOTICE_TEXT);
    }

    #[tokio::test]
    async fn scroll_without_target_captures_before_and_after_without_vlm() {
        let grounder = Arc::new(MockGrounder::found(0.5, 0.5));
        let snapshot = Arc::new(MockSnapshot::new());
        let pointer = Arc::new(MockPointer::ok());
        let tool = ScrollScreenTool::new(
            Some(Arc::clone(&grounder) as Arc<dyn ScreenGrounder>),
            Arc::clone(&snapshot) as Arc<dyn ScreenSnapshotPort>,
            Arc::clone(&pointer) as Arc<dyn PointerPort>,
        )
        .with_settle_delay(Duration::ZERO);

        let res = tool.execute(&json!({ "direction": "down" })).await;
        assert!(!res.failed);
        assert_eq!(res.response["ok"], true);
        assert_eq!(res.response["direction"], "down");
        assert_eq!(res.response["amount"], DEFAULT_SCROLL_AMOUNT);
        assert!(res.response["target"].is_null());
        assert!(res.response["x"].is_null());
        assert!(res.response["y"].is_null());
        assert_eq!(res.response["verification"]["status"], "unavailable");
        assert!(res.post_action_frame.is_some());
        assert!(res.observation.unwrap().mutates_desktop);
        assert_eq!(snapshot.call_count(), 2);
        assert!(grounder.calls().is_empty());
        assert_eq!(
            pointer.scrolls(),
            vec![(None, ScrollDirection::Down, DEFAULT_SCROLL_AMOUNT)]
        );
    }

    #[tokio::test]
    async fn scroll_without_target_succeeds_when_snapshots_fail() {
        struct FailingSnapshot;
        impl ScreenSnapshotPort for FailingSnapshot {
            fn capture_snapshot(
                &self,
                _max_dimension: u32,
                _jpeg_quality: u8,
            ) -> anyhow::Result<ScreenSnapshot> {
                bail!("no display");
            }
        }

        let grounder = Arc::new(MockGrounder::found(0.5, 0.5));
        let pointer = Arc::new(MockPointer::ok());
        let tool = ScrollScreenTool::new(
            Some(Arc::clone(&grounder) as Arc<dyn ScreenGrounder>),
            Arc::new(FailingSnapshot),
            Arc::clone(&pointer) as Arc<dyn PointerPort>,
        )
        .with_settle_delay(Duration::ZERO);

        let res = tool.execute(&json!({ "direction": "down" })).await;
        assert!(!res.failed);
        assert_eq!(res.response["verification"]["status"], "unavailable");
        assert!(res.post_action_frame.is_none());
        let obs = res.observation.unwrap();
        assert!(obs.mutates_desktop);
        assert_eq!(obs.screen_changed, None);
        assert!(grounder.calls().is_empty());
        assert_eq!(pointer.scrolls().len(), 1);
    }

    #[tokio::test]
    async fn scroll_with_target_and_grounder_locates_then_scrolls() {
        use std::collections::VecDeque;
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

        let before = make_test_jpeg_snapshot(320, 180, [30, 40, 50], None);
        let after_changed = make_test_jpeg_snapshot(
            320,
            180,
            [30, 40, 50],
            Some((125, 105, 10, 10, [240, 240, 240])),
        );

        let grounder = Arc::new(MockGrounder::found(0.4, 0.6));
        let pointer = Arc::new(MockPointer::ok());
        let tool = ScrollScreenTool::new(
            Some(Arc::clone(&grounder) as Arc<dyn ScreenGrounder>),
            Arc::new(SequenceSnapshot {
                results: Mutex::new(VecDeque::from([before.clone(), after_changed])),
            }),
            Arc::clone(&pointer) as Arc<dyn PointerPort>,
        )
        .with_settle_delay(Duration::ZERO);

        let res = tool
            .execute(&json!({
                "direction": "up",
                "amount": 5,
                "target": "chat list",
                "context": "left sidebar"
            }))
            .await;
        assert!(!res.failed);
        assert_eq!(res.response["ok"], true);
        assert_eq!(res.response["verified"], true);
        assert_eq!(res.response["direction"], "up");
        assert_eq!(res.response["amount"], 5);
        assert_eq!(res.response["target"], "chat list");
        assert_eq!(res.response["x"], 0.4);
        assert_eq!(res.response["y"], 0.6);
        assert_eq!(res.response["verification"]["status"], "changed");
        assert!(res.response["verification"]["local_diff_pct"].as_f64().unwrap() > 0.0);
        assert!(res.post_action_frame.is_some());
        assert_eq!(res.observation.unwrap().screen_changed, Some(true));
        assert_eq!(
            grounder.calls(),
            vec![("chat list".to_string(), Some("left sidebar".to_string()))]
        );
        assert_eq!(
            pointer.scrolls(),
            vec![(
                Some(NormalizedPoint { x: 0.4, y: 0.6 }),
                ScrollDirection::Up,
                5
            )]
        );

        let unchanged_tool = ScrollScreenTool::new(
            Some(Arc::new(MockGrounder::found(0.4, 0.6))),
            Arc::new(SequenceSnapshot {
                results: Mutex::new(VecDeque::from([before.clone(), before])),
            }),
            Arc::new(MockPointer::ok()),
        )
        .with_settle_delay(Duration::ZERO);
        let unchanged = unchanged_tool
            .execute(&json!({ "direction": "down", "target": "chat list" }))
            .await;
        assert!(!unchanged.failed);
        assert_eq!(unchanged.response["ok"], false);
        assert_eq!(unchanged.response["verified"], false);
        assert_eq!(unchanged.response["action_dispatched"], true);
        assert_eq!(unchanged.response["verification"]["status"], "unchanged");
        assert!(unchanged.response["verification"]["local_diff_pct"].as_f64().is_some());
        assert_eq!(unchanged.observation.unwrap().screen_changed, Some(false));
    }

    #[tokio::test]
    async fn scroll_with_target_and_no_grounder_fails_before_lock() {
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        let held = lock.lock().await;
        let snapshot = Arc::new(MockSnapshot::new());
        let pointer = Arc::new(MockPointer::ok());
        let tool = ScrollScreenTool::with_exec_lock(
            None,
            Arc::clone(&snapshot) as Arc<dyn ScreenSnapshotPort>,
            Arc::clone(&pointer) as Arc<dyn PointerPort>,
            Arc::clone(&lock),
        );

        let res = tool
            .execute(&json!({ "direction": "down", "target": "main panel" }))
            .await;
        assert!(res.failed);
        assert!(
            res.response["error"]
                .as_str()
                .unwrap()
                .contains("VLM grounding is not configured")
        );
        assert_eq!(snapshot.call_count(), 0);
        assert!(pointer.scrolls().is_empty());
        drop(held);
    }

    #[tokio::test]
    async fn invalid_direction_and_amount_rejected_before_lock() {
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        let held = lock.lock().await;
        let snapshot = Arc::new(MockSnapshot::new());
        let pointer = Arc::new(MockPointer::ok());
        let tool = ScrollScreenTool::with_exec_lock(
            Some(Arc::new(MockGrounder::found(0.5, 0.5))),
            Arc::clone(&snapshot) as Arc<dyn ScreenSnapshotPort>,
            Arc::clone(&pointer) as Arc<dyn PointerPort>,
            Arc::clone(&lock),
        );

        let invalid_cases = vec![
            json!({}),
            json!({ "direction": "diagonal" }),
            json!({ "direction": 1 }),
            json!({ "direction": "down", "amount": 0 }),
            json!({ "direction": "down", "amount": MAX_SCROLL_TICKS + 1 }),
            json!({ "direction": "down", "amount": -1 }),
            json!({ "direction": "down", "amount": 2.5 }),
            json!({ "direction": "down", "amount": "3" }),
        ];

        for args in invalid_cases {
            let outcome = tool.execute(&args).await;
            assert!(outcome.failed, "expected failure for args: {args}");
        }

        assert_eq!(snapshot.call_count(), 0);
        assert!(pointer.scrolls().is_empty());
        drop(held);
    }

    #[tokio::test]
    async fn vlm_not_found_skips_pointer() {
        let snapshot = Arc::new(MockSnapshot::new());
        let pointer = Arc::new(MockPointer::ok());
        let tool = ScrollScreenTool::new(
            Some(Arc::new(MockGrounder::not_found(Some("not visible")))),
            Arc::clone(&snapshot) as Arc<dyn ScreenSnapshotPort>,
            Arc::clone(&pointer) as Arc<dyn PointerPort>,
        );

        let res = tool
            .execute(&json!({ "direction": "left", "target": "code editor" }))
            .await;
        assert!(res.failed);
        assert!(res.response["error"].as_str().unwrap().contains("not visible"));
        assert!(pointer.scrolls().is_empty());
    }
}
