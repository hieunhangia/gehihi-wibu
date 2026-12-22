use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};

use crate::verification::{
    DEFAULT_APP_SETTLE_DELAY, POST_ACTION_FRAME_JPEG_QUALITY, POST_ACTION_FRAME_MAX_DIMENSION,
    apply_verification, capture_snapshot_best_effort, verify_post_action,
};
use desktop_io::control::{
    ScreenSnapshotPort, TargetOpenerPort, create_platform_target_opener, validate_launch_app,
    validate_open_url,
};
use gemini_live::protocol::FunctionDeclaration;
use live_session::tool::{BoxFuture, Tool, ToolObservation, ToolOutcome};

pub const OPEN_TARGET_TOOL_NAME: &str = "open_target";
pub const OPEN_TARGET_BUSY_STATUS_TEXT: &str = "Đang mở ứng dụng/liên kết...";
pub const OPEN_TARGET_ERROR_NOTICE_TEXT: &str =
    "Không thể mở ứng dụng hoặc liên kết lúc này, trợ lý vẫn sẽ trả lời bạn.";

const OPEN_TARGET_SYSTEM_INSTRUCTION: &str = "\
Call open_target directly or as an intermediate step to open a webpage, launch an app, or open safe system settings (e.g. ms-settings:* on Windows) for the user's current request. \
Use target_type: \"url\" for http/https URLs or allowed ms-settings:* URIs, and target_type: \"app\" for app names. \
If opening fails, report it briefly. \
After calling, check verification.screen_changed and the latest screen frame; use wait or window_control if the app starts slowly.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TargetType {
    Url,
    App,
}

impl TargetType {
    fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "url" => Some(Self::Url),
            "app" => Some(Self::App),
            _ => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Url => "url",
            Self::App => "app",
        }
    }
}

pub struct OpenTargetTool {
    opener: Arc<dyn TargetOpenerPort>,
    snapshot: Option<Arc<dyn ScreenSnapshotPort>>,
    exec_lock: Arc<tokio::sync::Mutex<()>>,
    settle_delay: Duration,
}

impl OpenTargetTool {
    pub fn new(opener: Arc<dyn TargetOpenerPort>) -> Self {
        Self {
            opener,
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

    pub fn platform_default() -> Self {
        Self::new(create_platform_target_opener())
    }
}

impl Tool for OpenTargetTool {
    fn name(&self) -> &'static str {
        OPEN_TARGET_TOOL_NAME
    }

    fn declaration(&self) -> FunctionDeclaration {
        FunctionDeclaration {
            name: OPEN_TARGET_TOOL_NAME.to_string(),
            description: "Open an HTTP/HTTPS URL (or allowlisted Windows ms-settings:* page) in the default browser/OS handler, or launch an application."
                .to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "target_type": {
                        "type": "string",
                        "enum": ["url", "app"],
                        "description": "Whether to open an HTTP/HTTPS URL / allowlisted ms-settings:* URI ('url') or launch an 'app'."
                    },
                    "target": {
                        "type": "string",
                        "description": "HTTP/HTTPS URL or allowlisted ms-settings:* page (when target_type='url'), or executable/desktop app name (when target_type='app')."
                    },
                    "args": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional command arguments (allowed only when target_type='app', max 16 args)."
                    }
                },
                "required": ["target_type", "target"]
            }),
        }
    }

    fn system_instruction(&self) -> Option<&str> {
        Some(OPEN_TARGET_SYSTEM_INSTRUCTION)
    }

    fn busy_status_text(&self) -> &str {
        OPEN_TARGET_BUSY_STATUS_TEXT
    }

    fn error_notice_text(&self) -> &str {
        OPEN_TARGET_ERROR_NOTICE_TEXT
    }

    fn execute<'a>(&'a self, args: &'a Value) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move {
            let Some(type_raw) = args.get("target_type").and_then(Value::as_str) else {
                return ToolOutcome::err(
                    "Missing or invalid 'target_type' argument: expected 'url' or 'app'.",
                );
            };
            let Some(target_type) = TargetType::parse(type_raw) else {
                return ToolOutcome::err(format!(
                    "Invalid 'target_type' argument '{type_raw}': expected 'url' or 'app'."
                ));
            };

            let Some(target_raw) = args.get("target").and_then(Value::as_str) else {
                return ToolOutcome::err("Missing or invalid 'target' argument: expected string.");
            };

            let parsed_args: Vec<String> = match args.get("args") {
                None | Some(Value::Null) => Vec::new(),
                Some(Value::Array(items)) => {
                    let mut out = Vec::with_capacity(items.len());
                    for (idx, item) in items.iter().enumerate() {
                        let Some(s) = item.as_str() else {
                            return ToolOutcome::err(format!(
                                "Invalid 'args[{idx}]': expected string."
                            ));
                        };
                        out.push(s.to_string());
                    }
                    out
                }
                Some(_) => {
                    return ToolOutcome::err("Invalid 'args' argument: expected array of strings.");
                }
            };

            let (validated_target, validated_args) = match target_type {
                TargetType::Url => {
                    if !parsed_args.is_empty() {
                        return ToolOutcome::err(
                            "Invalid 'args' argument: arguments are not allowed when target_type is 'url'.",
                        );
                    }
                    match validate_open_url(target_raw) {
                        Ok(url) => (url, Vec::new()),
                        Err(err) => return ToolOutcome::err(format!("Invalid URL: {err:#}")),
                    }
                }
                TargetType::App => match validate_launch_app(target_raw, &parsed_args) {
                    Ok((app, app_args)) => (app, app_args),
                    Err(err) => {
                        return ToolOutcome::err(format!("Invalid app launch request: {err:#}"));
                    }
                },
            };

            let _guard = self.exec_lock.lock().await;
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

            let opener = Arc::clone(&self.opener);
            let target_for_task = validated_target.clone();
            let join_res = tokio::task::spawn_blocking(move || match target_type {
                TargetType::Url => opener.open_url(&target_for_task),
                TargetType::App => opener.launch_app(&target_for_task, &validated_args),
            })
            .await;

            match join_res {
                Ok(Ok(())) => {
                    let outcome = ToolOutcome::ok(json!({
                        "ok": true,
                        "target_type": target_type.as_str(),
                        "target": validated_target
                    }));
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
                }
                Ok(Err(err)) => {
                    tracing::warn!(error = %err, "open_target tool failed");
                    ToolOutcome::err(format!("Failed to open target: {err:#}"))
                }
                Err(join_err) => {
                    tracing::error!(error = %join_err, "open_target blocking task failed");
                    ToolOutcome::err("Internal error while executing open_target.")
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use anyhow::bail;
    use desktop_io::control::MAX_APP_ARGS;
    use live_session::tool::ToolRegistry;

    use super::*;

    struct MockOpener {
        calls: Mutex<Vec<String>>,
        fail_with: Option<String>,
    }

    impl MockOpener {
        fn new() -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                fail_with: None,
            }
        }

        fn failing(msg: &str) -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                fail_with: Some(msg.to_string()),
            }
        }

        fn calls(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl TargetOpenerPort for MockOpener {
        fn open_url(&self, url: &str) -> anyhow::Result<()> {
            self.calls.lock().unwrap().push(format!("url:{url}"));
            if let Some(msg) = &self.fail_with {
                bail!("{msg}");
            }
            Ok(())
        }

        fn launch_app(&self, app: &str, args: &[String]) -> anyhow::Result<()> {
            self.calls
                .lock()
                .unwrap()
                .push(format!("app:{app}:{}", args.join(",")));
            if let Some(msg) = &self.fail_with {
                bail!("{msg}");
            }
            Ok(())
        }
    }

    #[test]
    fn declaration_and_metadata_match_spec() {
        let tool = OpenTargetTool::new(Arc::new(MockOpener::new()));
        assert_eq!(tool.name(), OPEN_TARGET_TOOL_NAME);

        let decl = tool.declaration();
        assert_eq!(decl.name, OPEN_TARGET_TOOL_NAME);
        assert_eq!(decl.parameters["required"], json!(["target_type", "target"]));
        assert_eq!(
            decl.parameters["properties"]["target_type"]["enum"],
            json!(["url", "app"])
        );
        assert_eq!(tool.busy_status_text(), OPEN_TARGET_BUSY_STATUS_TEXT);
        assert_eq!(tool.error_notice_text(), OPEN_TARGET_ERROR_NOTICE_TEXT);
        assert!(tool.system_instruction().unwrap().contains("open_target"));

        let mut reg = ToolRegistry::new();
        reg.register(tool).unwrap();
    }

    #[tokio::test]
    async fn opens_valid_url_and_apps_with_and_without_args() {
        let opener = Arc::new(MockOpener::new());
        let tool = OpenTargetTool::new(Arc::clone(&opener) as Arc<dyn TargetOpenerPort>);

        let url_res = tool
            .execute(&json!({
                "target_type": "url",
                "target": " https://example.com/docs "
            }))
            .await;
        assert!(!url_res.failed);
        assert_eq!(
            url_res.response,
            json!({
                "ok": true,
                "target_type": "url",
                "target": "https://example.com/docs"
            })
        );

        let app_no_args = tool
            .execute(&json!({
                "target_type": "app",
                "target": "firefox"
            }))
            .await;
        assert!(!app_no_args.failed);
        assert_eq!(
            app_no_args.response,
            json!({
                "ok": true,
                "target_type": "app",
                "target": "firefox"
            })
        );

        let app_with_args = tool
            .execute(&json!({
                "target_type": "app",
                "target": "code",
                "args": ["--new-window", "/tmp"]
            }))
            .await;
        assert!(!app_with_args.failed);
        assert_eq!(
            opener.calls(),
            vec![
                "url:https://example.com/docs",
                "app:firefox:",
                "app:code:--new-window,/tmp"
            ]
        );
    }

    #[tokio::test]
    async fn rejects_invalid_inputs_before_calling_opener() {
        let opener = Arc::new(MockOpener::new());
        let tool = OpenTargetTool::new(Arc::clone(&opener) as Arc<dyn TargetOpenerPort>);

        let too_many_args: Vec<String> = (0..=MAX_APP_ARGS).map(|i| format!("a{i}")).collect();
        for bad in [
            json!({}),
            json!({ "target_type": "shell", "target": "ls" }),
            json!({ "target_type": "url", "target": "file:///etc/passwd" }),
            json!({ "target_type": "url", "target": "https://example.com", "args": ["--incognito"] }),
            json!({ "target_type": "app", "target": "   " }),
            json!({ "target_type": "app", "target": "code", "args": too_many_args }),
            json!({ "target_type": "app", "target": "code", "args": [123] }),
            json!({ "target_type": "app", "target": "code", "args": "not-an-array" }),
        ] {
            let outcome = tool.execute(&bad).await;
            assert!(outcome.failed, "expected error for {bad}");
        }
        assert!(opener.calls().is_empty());
    }

    #[tokio::test]
    async fn backend_failure_returns_failed_outcome() {
        let opener = Arc::new(MockOpener::failing("xdg-open missing"));
        let tool = OpenTargetTool::new(Arc::clone(&opener) as Arc<dyn TargetOpenerPort>);

        let outcome = tool
            .execute(&json!({ "target_type": "url", "target": "https://example.com" }))
            .await;
        assert!(outcome.failed);
        assert!(
            outcome.response["error"]
                .as_str()
                .unwrap()
                .contains("xdg-open missing")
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
    async fn snapshot_none_sets_observation_without_verification() {
        let tool = OpenTargetTool::new(Arc::new(MockOpener::new()));
        let outcome = tool
            .execute(&json!({ "target_type": "url", "target": "https://example.com" }))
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

    #[tokio::test]
    async fn invalid_args_skip_before_snapshot() {
        let snap = SequenceSnapshot::new(vec![]);
        let tool = OpenTargetTool::new(Arc::new(MockOpener::new()))
            .with_snapshot(Arc::clone(&snap) as Arc<dyn ScreenSnapshotPort>)
            .with_settle_delay(Duration::ZERO);
        let outcome = tool
            .execute(&json!({ "target_type": "url", "target": "file:///etc/passwd" }))
            .await;
        assert!(outcome.failed);
        assert_eq!(snap.call_count(), 0);
    }

    #[tokio::test]
    async fn verification_reports_changed_and_unchanged() {
        use crate::verification::make_test_jpeg_snapshot;

        let before = make_test_jpeg_snapshot(160, 90, [20, 30, 40], None);
        let after_changed = make_test_jpeg_snapshot(160, 90, [200, 220, 180], None);
        let snap_changed = SequenceSnapshot::new(vec![Ok(before.clone()), Ok(after_changed)]);
        let tool_changed = OpenTargetTool::new(Arc::new(MockOpener::new()))
            .with_snapshot(Arc::clone(&snap_changed) as Arc<dyn ScreenSnapshotPort>)
            .with_settle_delay(Duration::ZERO);
        let r_changed = tool_changed
            .execute(&json!({ "target_type": "app", "target": "firefox" }))
            .await;
        assert!(!r_changed.failed);
        assert_eq!(r_changed.response["verification"]["status"], "changed");
        assert_eq!(r_changed.response["verification"]["screen_changed"], true);
        assert!(r_changed.post_action_frame.is_some());
        let obs = r_changed.observation.unwrap();
        assert!(obs.mutates_desktop);
        assert_eq!(obs.screen_changed, Some(true));
        assert!(obs.screen_fingerprint.is_some());
        assert_eq!(snap_changed.call_count(), 2);

        let snap_same = SequenceSnapshot::new(vec![Ok(before.clone()), Ok(before)]);
        let tool_same = OpenTargetTool::new(Arc::new(MockOpener::new()))
            .with_snapshot(Arc::clone(&snap_same) as Arc<dyn ScreenSnapshotPort>)
            .with_settle_delay(Duration::ZERO);
        let r_same = tool_same
            .execute(&json!({ "target_type": "url", "target": "https://example.com" }))
            .await;
        assert!(!r_same.failed);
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
        let tool_ok = OpenTargetTool::new(Arc::new(MockOpener::new()))
            .with_snapshot(Arc::clone(&snap_fail) as Arc<dyn ScreenSnapshotPort>)
            .with_settle_delay(Duration::ZERO);
        let outcome = tool_ok
            .execute(&json!({ "target_type": "url", "target": "https://example.com" }))
            .await;
        assert!(!outcome.failed);
        assert_eq!(outcome.response["verification"]["status"], "unavailable");
        assert!(outcome.post_action_frame.is_none());
        let obs = outcome.observation.unwrap();
        assert!(obs.mutates_desktop);
        assert_eq!(obs.screen_changed, None);

        let before = make_test_jpeg_snapshot(64, 64, [10, 20, 30], None);
        let snap_err = SequenceSnapshot::new(vec![Ok(before.clone()), Ok(before)]);
        let tool_err = OpenTargetTool::new(Arc::new(MockOpener::failing("boom")))
            .with_snapshot(Arc::clone(&snap_err) as Arc<dyn ScreenSnapshotPort>)
            .with_settle_delay(Duration::ZERO);
        let err_outcome = tool_err
            .execute(&json!({ "target_type": "url", "target": "https://example.com" }))
            .await;
        assert!(err_outcome.failed);
        assert_eq!(snap_err.call_count(), 1);
        assert!(err_outcome.post_action_frame.is_none());
        assert!(err_outcome.observation.is_none());
    }
}
