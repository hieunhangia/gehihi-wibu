use std::sync::Arc;
use std::time::Duration;

use anyhow::bail;
use serde_json::{Value, json};

use crate::verification::{
    DEFAULT_APP_SETTLE_DELAY, POST_ACTION_FRAME_JPEG_QUALITY, POST_ACTION_FRAME_MAX_DIMENSION,
    apply_verification, capture_snapshot_best_effort, verify_post_action,
};
use desktop_io::control::{
    ScreenSnapshotPort, WindowControlPort, create_platform_window_control,
};
use gemini_live::protocol::FunctionDeclaration;
use live_session::tool::{BoxFuture, Tool, ToolObservation, ToolOutcome};

pub const WINDOW_CONTROL_TOOL_NAME: &str = "window_control";
pub const WINDOW_CONTROL_BUSY_STATUS_TEXT: &str = "Đang điều khiển cửa sổ...";
pub const WINDOW_CONTROL_ERROR_NOTICE_TEXT: &str =
    "Không thể điều khiển cửa sổ lúc này, trợ lý vẫn sẽ trả lời bạn.";
pub const MAX_LIST_WINDOWS: usize = 50;
const MAX_AMBIGUOUS_CANDIDATES: usize = 10;

const WINDOW_CONTROL_SYSTEM_INSTRUCTION: &str = "\
Use window_control to list, focus, or close windows directly or as an intermediate step for the user's current request. \
Closing windows may require user confirmation; do not close windows with unsaved data without explicit user request. \
To focus or close by app name, provide query or call list first to get the exact window_id. \
After focus or close, check verification.screen_changed and the latest screen frame to confirm the expected window change.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WindowAction {
    List,
    Focus,
    Close,
}

impl WindowAction {
    fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "list" => Some(Self::List),
            "focus" => Some(Self::Focus),
            "close" => Some(Self::Close),
            _ => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::List => "list",
            Self::Focus => "focus",
            Self::Close => "close",
        }
    }
}

pub struct WindowControlTool {
    windows: Arc<dyn WindowControlPort>,
    snapshot: Option<Arc<dyn ScreenSnapshotPort>>,
    exec_lock: Arc<tokio::sync::Mutex<()>>,
    settle_delay: Duration,
}

impl WindowControlTool {
    pub fn new(windows: Arc<dyn WindowControlPort>) -> Self {
        Self {
            windows,
            snapshot: None,
            exec_lock: Arc::new(tokio::sync::Mutex::new(())),
            settle_delay: DEFAULT_APP_SETTLE_DELAY,
        }
    }

    /// Share an execution mutex with other desktop-mutating tools so actions serialize cleanly.
    pub fn with_exec_lock(mut self, exec_lock: Arc<tokio::sync::Mutex<()>>) -> Self {
        self.exec_lock = exec_lock;
        self
    }

    /// Attach a [`ScreenSnapshotPort`] for best-effort post-action visual verification on `focus`/`close`.
    pub fn with_snapshot(mut self, snapshot: Arc<dyn ScreenSnapshotPort>) -> Self {
        self.snapshot = Some(snapshot);
        self
    }

    #[cfg(test)]
    pub(crate) fn with_settle_delay(mut self, delay: Duration) -> Self {
        self.settle_delay = delay;
        self
    }

    pub fn platform_default() -> Self {
        Self::new(create_platform_window_control())
    }
}

fn optional_trimmed_string(args: &Value, key: &str) -> Result<Option<String>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                Ok(Some(trimmed.to_string()))
            }
        }
        Some(_) => Err(format!("Invalid '{key}' argument: expected string.")),
    }
}

impl Tool for WindowControlTool {
    fn name(&self) -> &'static str {
        WINDOW_CONTROL_TOOL_NAME
    }

    fn declaration(&self) -> FunctionDeclaration {
        FunctionDeclaration {
            name: WINDOW_CONTROL_TOOL_NAME.to_string(),
            description: "List, focus, or close open desktop windows.".to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["list", "focus", "close"]
                    },
                    "window_id": {
                        "type": "string",
                        "description": "Exact window ID returned by action='list' (used for 'focus' or 'close')."
                    },
                    "query": {
                        "type": "string",
                        "description": "Case-insensitive substring matching window title or app_id (alternative to window_id for 'focus' or 'close')."
                    }
                },
                "required": ["action"]
            }),
        }
    }

    fn system_instruction(&self) -> Option<&str> {
        Some(WINDOW_CONTROL_SYSTEM_INSTRUCTION)
    }

    fn busy_status_text(&self) -> &str {
        WINDOW_CONTROL_BUSY_STATUS_TEXT
    }

    fn error_notice_text(&self) -> &str {
        WINDOW_CONTROL_ERROR_NOTICE_TEXT
    }

    fn execute<'a>(&'a self, args: &'a Value) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move {
            let Some(action_raw) = args.get("action").and_then(Value::as_str) else {
                return ToolOutcome::err(
                    "Missing or invalid 'action' argument: expected 'list', 'focus', or 'close'.",
                );
            };
            let Some(action) = WindowAction::parse(action_raw) else {
                return ToolOutcome::err(format!(
                    "Invalid 'action' argument '{action_raw}': expected 'list', 'focus', or 'close'."
                ));
            };

            let window_id = match optional_trimmed_string(args, "window_id") {
                Ok(v) => v,
                Err(msg) => return ToolOutcome::err(msg),
            };
            let query = match optional_trimmed_string(args, "query") {
                Ok(v) => v,
                Err(msg) => return ToolOutcome::err(msg),
            };

            if matches!(action, WindowAction::Focus | WindowAction::Close)
                && window_id.is_none()
                && query.is_none()
            {
                return ToolOutcome::err(
                    "Either 'window_id' or 'query' is required for 'focus' and 'close'.",
                );
            }

            let _guard = self.exec_lock.lock().await;
            let before = if matches!(action, WindowAction::Focus | WindowAction::Close) {
                match &self.snapshot {
                    Some(snapshot) => {
                        capture_snapshot_best_effort(
                            snapshot,
                            POST_ACTION_FRAME_MAX_DIMENSION,
                            POST_ACTION_FRAME_JPEG_QUALITY,
                        )
                        .await
                    }
                    None => None,
                }
            } else {
                None
            };

            let windows_port = Arc::clone(&self.windows);
            let join_res = tokio::task::spawn_blocking(move || match action {
                WindowAction::List => {
                    let list = windows_port.list_windows()?;
                    let total = list.len();
                    let truncated = total > MAX_LIST_WINDOWS;
                    let windows: Vec<Value> = list
                        .into_iter()
                        .take(MAX_LIST_WINDOWS)
                        .map(|w| {
                            json!({
                                "id": w.id,
                                "title": w.title,
                                "app_id": w.app_id,
                                "is_focused": w.is_focused
                            })
                        })
                        .collect();
                    Ok(json!({
                        "ok": true,
                        "action": "list",
                        "total": total,
                        "truncated": truncated,
                        "windows": windows
                    }))
                }
                WindowAction::Focus | WindowAction::Close => {
                    if let Some(id) = window_id {
                        match action {
                            WindowAction::Focus => windows_port.focus_window(&id)?,
                            WindowAction::Close => windows_port.close_window(&id)?,
                            WindowAction::List => unreachable!(),
                        }
                        return Ok(json!({
                            "ok": true,
                            "action": action.as_str(),
                            "window_id": id
                        }));
                    }

                    let q = query.expect("validated query");
                    let needle = q.to_lowercase();
                    let matches: Vec<_> = windows_port
                        .list_windows()?
                        .into_iter()
                        .filter(|w| {
                            w.title.to_lowercase().contains(&needle)
                                || w.app_id.to_lowercase().contains(&needle)
                        })
                        .collect();

                    match matches.len() {
                        0 => bail!("No window matched query '{q}'"),
                        1 => {
                            let w = &matches[0];
                            match action {
                                WindowAction::Focus => windows_port.focus_window(&w.id)?,
                                WindowAction::Close => windows_port.close_window(&w.id)?,
                                WindowAction::List => unreachable!(),
                            }
                            Ok(json!({
                                "ok": true,
                                "action": action.as_str(),
                                "window_id": w.id,
                                "title": w.title,
                                "app_id": w.app_id
                            }))
                        }
                        count => {
                            let candidates: Vec<String> = matches
                                .iter()
                                .take(MAX_AMBIGUOUS_CANDIDATES)
                                .map(|w| {
                                    format!(
                                        "{} (title={:?}, app_id={:?})",
                                        w.id, w.title, w.app_id
                                    )
                                })
                                .collect();
                            bail!(
                                "Multiple windows ({count}) matched query '{q}'. Retry with exact window_id. Candidates: {}",
                                candidates.join("; ")
                            );
                        }
                    }
                }
            })
            .await;

            match join_res {
                Ok(Ok(val)) => {
                    let outcome = ToolOutcome::ok(val);
                    if matches!(action, WindowAction::Focus | WindowAction::Close) {
                        if let Some(snapshot) = &self.snapshot {
                            let verification =
                                verify_post_action(snapshot, before, None, self.settle_delay).await;
                            apply_verification(outcome, verification)
                        } else {
                            outcome.with_observation(ToolObservation {
                                mutates_desktop: true,
                                screen_changed: None,
                                screen_fingerprint: None,
                            })
                        }
                    } else {
                        outcome
                    }
                }
                Ok(Err(err)) => {
                    tracing::warn!(error = %err, "window_control tool failed");
                    ToolOutcome::err(format!("Failed to control window: {err:#}"))
                }
                Err(join_err) => {
                    tracing::error!(error = %join_err, "window_control blocking task failed");
                    ToolOutcome::err("Internal error while executing window_control.")
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use anyhow::bail;
    use desktop_io::control::WindowInfo;
    use live_session::tool::ToolRegistry;

    use super::*;

    struct MockWindows {
        list: Mutex<Vec<WindowInfo>>,
        ops: Mutex<Vec<String>>,
        fail_with: Option<String>,
    }

    impl MockWindows {
        fn new(list: Vec<WindowInfo>) -> Self {
            Self {
                list: Mutex::new(list),
                ops: Mutex::new(Vec::new()),
                fail_with: None,
            }
        }

        fn failing(msg: &str) -> Self {
            Self {
                list: Mutex::new(Vec::new()),
                ops: Mutex::new(Vec::new()),
                fail_with: Some(msg.to_string()),
            }
        }

        fn ops(&self) -> Vec<String> {
            self.ops.lock().unwrap().clone()
        }
    }

    impl WindowControlPort for MockWindows {
        fn list_windows(&self) -> anyhow::Result<Vec<WindowInfo>> {
            self.ops.lock().unwrap().push("list".to_string());
            if let Some(msg) = &self.fail_with {
                bail!("{msg}");
            }
            Ok(self.list.lock().unwrap().clone())
        }

        fn focus_window(&self, id: &str) -> anyhow::Result<()> {
            self.ops.lock().unwrap().push(format!("focus:{id}"));
            if let Some(msg) = &self.fail_with {
                bail!("{msg}");
            }
            Ok(())
        }

        fn close_window(&self, id: &str) -> anyhow::Result<()> {
            self.ops.lock().unwrap().push(format!("close:{id}"));
            if let Some(msg) = &self.fail_with {
                bail!("{msg}");
            }
            Ok(())
        }
    }

    fn sample_windows() -> Vec<WindowInfo> {
        vec![
            WindowInfo {
                id: "0x1".to_string(),
                title: "Visual Studio Code".to_string(),
                app_id: "code".to_string(),
                is_focused: true,
            },
            WindowInfo {
                id: "0x2".to_string(),
                title: "Firefox - Docs".to_string(),
                app_id: "firefox".to_string(),
                is_focused: false,
            },
            WindowInfo {
                id: "0x3".to_string(),
                title: "Firefox - Music".to_string(),
                app_id: "firefox".to_string(),
                is_focused: false,
            },
        ]
    }

    #[test]
    fn declaration_and_metadata_match_spec() {
        let tool = WindowControlTool::new(Arc::new(MockWindows::new(Vec::new())));
        assert_eq!(tool.name(), WINDOW_CONTROL_TOOL_NAME);

        let decl = tool.declaration();
        assert_eq!(decl.name, WINDOW_CONTROL_TOOL_NAME);
        assert_eq!(decl.parameters["required"], json!(["action"]));
        assert_eq!(
            decl.parameters["properties"]["action"]["enum"],
            json!(["list", "focus", "close"])
        );
        assert_eq!(tool.busy_status_text(), WINDOW_CONTROL_BUSY_STATUS_TEXT);
        assert_eq!(tool.error_notice_text(), WINDOW_CONTROL_ERROR_NOTICE_TEXT);
        assert!(tool.system_instruction().unwrap().contains("window_control"));

        let mut reg = ToolRegistry::new();
        reg.register(tool).unwrap();
    }

    #[tokio::test]
    async fn list_normal_and_truncated_over_50() {
        let normal_port = Arc::new(MockWindows::new(sample_windows()));
        let normal_tool =
            WindowControlTool::new(Arc::clone(&normal_port) as Arc<dyn WindowControlPort>);
        let res = normal_tool.execute(&json!({ "action": "list" })).await;
        assert!(!res.failed);
        assert_eq!(res.response["total"], 3);
        assert_eq!(res.response["truncated"], false);
        assert_eq!(res.response["windows"].as_array().unwrap().len(), 3);

        let many: Vec<WindowInfo> = (0..(MAX_LIST_WINDOWS + 5))
            .map(|i| WindowInfo {
                id: format!("0x{i:x}"),
                title: format!("Win {i}"),
                app_id: "app".to_string(),
                is_focused: i == 0,
            })
            .collect();
        let big_port = Arc::new(MockWindows::new(many));
        let big_tool = WindowControlTool::new(Arc::clone(&big_port) as Arc<dyn WindowControlPort>);
        let big_res = big_tool.execute(&json!({ "action": "list" })).await;
        assert!(!big_res.failed);
        assert_eq!(big_res.response["total"], MAX_LIST_WINDOWS + 5);
        assert_eq!(big_res.response["truncated"], true);
        assert_eq!(
            big_res.response["windows"].as_array().unwrap().len(),
            MAX_LIST_WINDOWS
        );
    }

    #[tokio::test]
    async fn focus_and_close_by_id_and_query() {
        let port = Arc::new(MockWindows::new(sample_windows()));
        let tool = WindowControlTool::new(Arc::clone(&port) as Arc<dyn WindowControlPort>);

        let f_id = tool
            .execute(&json!({ "action": "focus", "window_id": "0x2" }))
            .await;
        assert!(!f_id.failed);
        assert_eq!(
            f_id.response,
            json!({ "ok": true, "action": "focus", "window_id": "0x2" })
        );

        let c_id = tool
            .execute(&json!({ "action": "close", "window_id": "0x3" }))
            .await;
        assert!(!c_id.failed);
        assert_eq!(
            c_id.response,
            json!({ "ok": true, "action": "close", "window_id": "0x3" })
        );

        let f_q = tool
            .execute(&json!({ "action": "focus", "query": "studio code" }))
            .await;
        assert!(!f_q.failed);
        assert_eq!(
            f_q.response,
            json!({
                "ok": true,
                "action": "focus",
                "window_id": "0x1",
                "title": "Visual Studio Code",
                "app_id": "code"
            })
        );

        let c_q = tool
            .execute(&json!({ "action": "close", "query": "music" }))
            .await;
        assert!(!c_q.failed);
        assert_eq!(c_q.response["window_id"], "0x3");

        assert_eq!(
            port.ops(),
            vec![
                "focus:0x2",
                "close:0x3",
                "list",
                "focus:0x1",
                "list",
                "close:0x3"
            ]
        );
    }

    #[tokio::test]
    async fn ambiguous_and_zero_match_queries_error_without_acting() {
        let port = Arc::new(MockWindows::new(sample_windows()));
        let tool = WindowControlTool::new(Arc::clone(&port) as Arc<dyn WindowControlPort>);

        let amb = tool
            .execute(&json!({ "action": "close", "query": "firefox" }))
            .await;
        assert!(amb.failed);
        let err = amb.response["error"].as_str().unwrap();
        assert!(err.contains("0x2") && err.contains("0x3"));

        let none = tool
            .execute(&json!({ "action": "focus", "query": "nonexistent" }))
            .await;
        assert!(none.failed);
        assert!(
            none.response["error"]
                .as_str()
                .unwrap()
                .contains("nonexistent")
        );

        assert_eq!(port.ops(), vec!["list", "list"]);
    }

    #[tokio::test]
    async fn missing_target_rejected_before_port_and_backend_error() {
        let port = Arc::new(MockWindows::new(sample_windows()));
        let tool = WindowControlTool::new(Arc::clone(&port) as Arc<dyn WindowControlPort>);

        for bad in [
            json!({}),
            json!({ "action": "minimize" }),
            json!({ "action": "focus" }),
            json!({ "action": "close", "window_id": "  ", "query": "" }),
            json!({ "action": "focus", "window_id": 123 }),
            json!({ "action": "close", "query": true }),
        ] {
            assert!(tool.execute(&bad).await.failed, "expected error for {bad}");
        }
        assert!(port.ops().is_empty());

        let failing = Arc::new(MockWindows::failing("compositor unavailable"));
        let fail_tool =
            WindowControlTool::new(Arc::clone(&failing) as Arc<dyn WindowControlPort>);
        let res = fail_tool.execute(&json!({ "action": "list" })).await;
        assert!(res.failed);
        assert!(
            res.response["error"]
                .as_str()
                .unwrap()
                .contains("compositor unavailable")
        );
    }

    struct SequenceSnapshot {
        items: Mutex<std::collections::VecDeque<Result<desktop_io::control::ScreenSnapshot, String>>>,
        calls: std::sync::atomic::AtomicUsize,
    }

    impl SequenceSnapshot {
        fn new(items: Vec<Result<desktop_io::control::ScreenSnapshot, String>>) -> Arc<Self> {
            Arc::new(Self {
                items: Mutex::new(items.into()),
                calls: std::sync::atomic::AtomicUsize::new(0),
            })
        }

        fn call_count(&self) -> usize {
            self.calls.load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    impl ScreenSnapshotPort for SequenceSnapshot {
        fn capture_snapshot(
            &self,
            _max_dimension: u32,
            _jpeg_quality: u8,
        ) -> anyhow::Result<desktop_io::control::ScreenSnapshot> {
            self.calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            match self.items.lock().unwrap().pop_front() {
                Some(Ok(snap)) => Ok(snap),
                Some(Err(msg)) => bail!("{msg}"),
                None => bail!("no snapshot queued"),
            }
        }
    }

    #[tokio::test]
    async fn list_never_captures_snapshot_or_sets_observation() {
        let snap = SequenceSnapshot::new(vec![]);
        let tool = WindowControlTool::new(Arc::new(MockWindows::new(sample_windows())))
            .with_snapshot(Arc::clone(&snap) as Arc<dyn ScreenSnapshotPort>)
            .with_settle_delay(Duration::ZERO);
        let res = tool.execute(&json!({ "action": "list" })).await;
        assert!(!res.failed);
        assert_eq!(snap.call_count(), 0);
        assert!(res.response.get("verification").is_none());
        assert!(res.post_action_frame.is_none());
        assert!(res.observation.is_none());
    }

    #[tokio::test]
    async fn snapshot_none_sets_observation_only_for_focus_and_close() {
        let tool = WindowControlTool::new(Arc::new(MockWindows::new(sample_windows())));

        let list_res = tool.execute(&json!({ "action": "list" })).await;
        assert!(!list_res.failed);
        assert!(list_res.observation.is_none());

        for action in ["focus", "close"] {
            let outcome = tool
                .execute(&json!({ "action": action, "window_id": "0x2" }))
                .await;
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
    }

    #[tokio::test]
    async fn invalid_args_skip_before_snapshot() {
        let snap = SequenceSnapshot::new(vec![]);
        let tool = WindowControlTool::new(Arc::new(MockWindows::new(sample_windows())))
            .with_snapshot(Arc::clone(&snap) as Arc<dyn ScreenSnapshotPort>)
            .with_settle_delay(Duration::ZERO);
        assert!(tool.execute(&json!({ "action": "focus" })).await.failed);
        assert_eq!(snap.call_count(), 0);
    }

    #[tokio::test]
    async fn focus_and_close_verify_changed_and_unchanged() {
        use crate::verification::make_test_jpeg_snapshot;

        let before = make_test_jpeg_snapshot(160, 90, [20, 30, 40], None);
        let after_changed = make_test_jpeg_snapshot(160, 90, [220, 200, 180], None);
        let snap_changed = SequenceSnapshot::new(vec![Ok(before.clone()), Ok(after_changed)]);
        let tool_changed = WindowControlTool::new(Arc::new(MockWindows::new(sample_windows())))
            .with_snapshot(Arc::clone(&snap_changed) as Arc<dyn ScreenSnapshotPort>)
            .with_settle_delay(Duration::ZERO);
        let r_focus = tool_changed
            .execute(&json!({ "action": "focus", "window_id": "0x2" }))
            .await;
        assert!(!r_focus.failed);
        assert_eq!(r_focus.response["verification"]["status"], "changed");
        assert_eq!(r_focus.response["verification"]["screen_changed"], true);
        assert!(r_focus.post_action_frame.is_some());
        let obs = r_focus.observation.unwrap();
        assert!(obs.mutates_desktop);
        assert_eq!(obs.screen_changed, Some(true));
        assert!(obs.screen_fingerprint.is_some());
        assert_eq!(snap_changed.call_count(), 2);

        let snap_same = SequenceSnapshot::new(vec![Ok(before.clone()), Ok(before)]);
        let tool_same = WindowControlTool::new(Arc::new(MockWindows::new(sample_windows())))
            .with_snapshot(Arc::clone(&snap_same) as Arc<dyn ScreenSnapshotPort>)
            .with_settle_delay(Duration::ZERO);
        let r_close = tool_same
            .execute(&json!({ "action": "close", "window_id": "0x3" }))
            .await;
        assert!(!r_close.failed);
        assert_eq!(r_close.response["verification"]["status"], "unchanged");
        assert_eq!(r_close.response["verification"]["screen_changed"], false);
        assert!(r_close.post_action_frame.is_some());
        assert_eq!(r_close.observation.unwrap().screen_changed, Some(false));
        assert_eq!(snap_same.call_count(), 2);
    }

    #[tokio::test]
    async fn snapshot_failure_resilient_and_ambiguous_or_error_skips_after() {
        use crate::verification::make_test_jpeg_snapshot;

        let snap_fail = SequenceSnapshot::new(vec![
            Err("before failed".to_string()),
            Err("after failed".to_string()),
        ]);
        let tool_ok = WindowControlTool::new(Arc::new(MockWindows::new(sample_windows())))
            .with_snapshot(Arc::clone(&snap_fail) as Arc<dyn ScreenSnapshotPort>)
            .with_settle_delay(Duration::ZERO);
        let outcome = tool_ok
            .execute(&json!({ "action": "focus", "window_id": "0x2" }))
            .await;
        assert!(!outcome.failed);
        assert_eq!(outcome.response["verification"]["status"], "unavailable");
        assert!(outcome.post_action_frame.is_none());
        let obs = outcome.observation.unwrap();
        assert!(obs.mutates_desktop);
        assert_eq!(obs.screen_changed, None);

        let before = make_test_jpeg_snapshot(64, 64, [10, 20, 30], None);
        let snap_amb = SequenceSnapshot::new(vec![Ok(before.clone()), Ok(before.clone())]);
        let tool_amb = WindowControlTool::new(Arc::new(MockWindows::new(sample_windows())))
            .with_snapshot(Arc::clone(&snap_amb) as Arc<dyn ScreenSnapshotPort>)
            .with_settle_delay(Duration::ZERO);
        let amb_outcome = tool_amb
            .execute(&json!({ "action": "close", "query": "firefox" }))
            .await;
        assert!(amb_outcome.failed);
        assert_eq!(snap_amb.call_count(), 1);
        assert!(amb_outcome.post_action_frame.is_none());
        assert!(amb_outcome.observation.is_none());

        let snap_err = SequenceSnapshot::new(vec![Ok(before.clone()), Ok(before)]);
        let tool_err = WindowControlTool::new(Arc::new(MockWindows::failing("boom")))
            .with_snapshot(Arc::clone(&snap_err) as Arc<dyn ScreenSnapshotPort>)
            .with_settle_delay(Duration::ZERO);
        let err_outcome = tool_err
            .execute(&json!({ "action": "focus", "window_id": "0x1" }))
            .await;
        assert!(err_outcome.failed);
        assert_eq!(snap_err.call_count(), 1);
        assert!(err_outcome.post_action_frame.is_none());
        assert!(err_outcome.observation.is_none());
    }
}
