use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};

use crate::verification::{
    DEFAULT_INPUT_SETTLE_DELAY, POST_ACTION_FRAME_JPEG_QUALITY, POST_ACTION_FRAME_MAX_DIMENSION,
    apply_verification, capture_snapshot_best_effort, verify_post_action,
};
use desktop_io::control::{
    DeviceControlPort, DeviceNavAction, ScreenSnapshotPort, SettingsTarget,
    create_platform_device_control,
};
use gemini_live::protocol::FunctionDeclaration;
use live_session::tool::{BoxFuture, Tool, ToolObservation, ToolOutcome};

pub const DEVICE_CONTROL_TOOL_NAME: &str = "device_control";
pub const DEVICE_CONTROL_BUSY_STATUS_TEXT: &str = "Đang thao tác thiết bị...";
pub const DEVICE_CONTROL_ERROR_NOTICE_TEXT: &str =
    "Không thể thực hiện thao tác thiết bị lúc này, trợ lý vẫn sẽ trả lời bạn.";
pub const DEFAULT_LIST_APPS_LIMIT: usize = 50;
pub const MAX_LIST_APPS_LIMIT: usize = 100;

const DEVICE_CONTROL_SYSTEM_INSTRUCTION: &str = "\
Use device_control for phone navigation (back, home, recents, notifications, quick_settings, lock_screen), opening or listing installed apps, and opening settings panels. \
For toggling Wi-Fi or Bluetooth on Android, check system_control(action=\"get_status\") first, then open the wifi or bluetooth settings panel (or quick_settings) via device_control and tap the toggle via click_screen. \
Only use nav_action=\"lock_screen\" when explicitly requested by the user. \
For UI-mutating actions (navigate, open_app, open_settings), check verified (true/false/null), verification.status, verification.frame_sent, and the latest screen frame before claiming completion; never claim success when verified is false, and never pretend a post-action frame was seen when verification.frame_sent is false.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DeviceAction {
    Navigate,
    OpenApp,
    ListApps,
    OpenSettings,
}

impl DeviceAction {
    fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "navigate" => Some(Self::Navigate),
            "open_app" => Some(Self::OpenApp),
            "list_apps" => Some(Self::ListApps),
            "open_settings" => Some(Self::OpenSettings),
            _ => None,
        }
    }
}

pub struct DeviceControlTool {
    port: Arc<dyn DeviceControlPort>,
    exec_lock: Arc<tokio::sync::Mutex<()>>,
    snapshot: Option<Arc<dyn ScreenSnapshotPort>>,
    settle_delay: Duration,
}

impl DeviceControlTool {
    pub fn new(port: Arc<dyn DeviceControlPort>) -> Self {
        Self::with_exec_lock(port, Arc::new(tokio::sync::Mutex::new(())))
    }

    pub fn with_exec_lock(
        port: Arc<dyn DeviceControlPort>,
        exec_lock: Arc<tokio::sync::Mutex<()>>,
    ) -> Self {
        Self {
            port,
            exec_lock,
            snapshot: None,
            settle_delay: DEFAULT_INPUT_SETTLE_DELAY,
        }
    }

    pub fn platform_default() -> Self {
        Self::new(create_platform_device_control())
    }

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

enum ParsedArgs {
    Navigate(DeviceNavAction),
    OpenApp(String),
    ListApps {
        filter: Option<String>,
        limit: usize,
    },
    OpenSettings(SettingsTarget),
}

fn parse_args(args: &Value) -> Result<ParsedArgs, String> {
    let Some(action_raw) = args.get("action").and_then(Value::as_str) else {
        return Err("Missing or invalid 'action' argument.".to_string());
    };
    let Some(action) = DeviceAction::parse(action_raw) else {
        return Err(format!("Invalid 'action' argument '{action_raw}'."));
    };

    match action {
        DeviceAction::Navigate => {
            let Some(nav_raw) = args.get("nav_action").and_then(Value::as_str) else {
                return Err(
                    "Missing or invalid 'nav_action' argument: expected back, home, recents, notifications, quick_settings, or lock_screen."
                        .to_string(),
                );
            };
            let Some(nav) = DeviceNavAction::parse(nav_raw) else {
                return Err(format!(
                    "Invalid 'nav_action' argument '{nav_raw}': expected back, home, recents, notifications, quick_settings, or lock_screen."
                ));
            };
            Ok(ParsedArgs::Navigate(nav))
        }
        DeviceAction::OpenApp => {
            let Some(app_raw) = args.get("app").and_then(Value::as_str) else {
                return Err(
                    "Missing or invalid 'app' argument: expected a non-empty app name or package name."
                        .to_string(),
                );
            };
            let trimmed = app_raw.trim();
            if trimmed.is_empty() {
                return Err(
                    "Invalid 'app' argument: expected a non-empty app name or package name."
                        .to_string(),
                );
            }
            Ok(ParsedArgs::OpenApp(trimmed.to_string()))
        }
        DeviceAction::ListApps => {
            let filter = match args.get("filter") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => {
                    let trimmed = s.trim();
                    if trimmed.is_empty() {
                        None
                    } else {
                        Some(trimmed.to_string())
                    }
                }
                Some(_) => {
                    return Err(
                        "Invalid 'filter' argument: expected a string or null.".to_string(),
                    );
                }
            };

            let limit = match args.get("limit") {
                None | Some(Value::Null) => DEFAULT_LIST_APPS_LIMIT,
                Some(val) => match val.as_u64() {
                    Some(n) if (1..=MAX_LIST_APPS_LIMIT as u64).contains(&n) => n as usize,
                    _ => {
                        return Err(format!(
                            "Invalid 'limit' argument: expected an integer between 1 and {MAX_LIST_APPS_LIMIT}."
                        ));
                    }
                },
            };

            Ok(ParsedArgs::ListApps { filter, limit })
        }
        DeviceAction::OpenSettings => {
            let Some(target_raw) = args.get("settings_target").and_then(Value::as_str) else {
                return Err(
                    "Missing or invalid 'settings_target' argument: expected wifi, internet, bluetooth, volume, display, battery, apps, location, notifications, or main."
                        .to_string(),
                );
            };
            let Some(target) = SettingsTarget::parse(target_raw) else {
                return Err(format!(
                    "Invalid 'settings_target' argument '{target_raw}': expected wifi, internet, bluetooth, volume, display, battery, apps, location, notifications, or main."
                ));
            };
            Ok(ParsedArgs::OpenSettings(target))
        }
    }
}

impl Tool for DeviceControlTool {
    fn name(&self) -> &'static str {
        DEVICE_CONTROL_TOOL_NAME
    }

    fn declaration(&self) -> FunctionDeclaration {
        FunctionDeclaration {
            name: DEVICE_CONTROL_TOOL_NAME.to_string(),
            description: "Control device navigation, launch or list installed apps, and open system settings panels.".to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["navigate", "open_app", "list_apps", "open_settings"]
                    },
                    "nav_action": {
                        "type": "string",
                        "enum": [
                            "back",
                            "home",
                            "recents",
                            "notifications",
                            "quick_settings",
                            "lock_screen"
                        ],
                        "description": "Navigation command when action='navigate'."
                    },
                    "app": {
                        "type": "string",
                        "description": "App display name or package name when action='open_app'."
                    },
                    "filter": {
                        "type": "string",
                        "description": "Optional search filter when action='list_apps'."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": MAX_LIST_APPS_LIMIT,
                        "description": "Maximum number of apps to return when action='list_apps' (1..=100, default 50)."
                    },
                    "settings_target": {
                        "type": "string",
                        "enum": [
                            "wifi",
                            "internet",
                            "bluetooth",
                            "volume",
                            "display",
                            "battery",
                            "apps",
                            "location",
                            "notifications",
                            "main"
                        ],
                        "description": "Settings panel to open when action='open_settings'."
                    }
                },
                "required": ["action"]
            }),
        }
    }

    fn system_instruction(&self) -> Option<&str> {
        Some(DEVICE_CONTROL_SYSTEM_INSTRUCTION)
    }

    fn busy_status_text(&self) -> &str {
        DEVICE_CONTROL_BUSY_STATUS_TEXT
    }

    fn error_notice_text(&self) -> &str {
        DEVICE_CONTROL_ERROR_NOTICE_TEXT
    }

    fn execute<'a>(&'a self, args: &'a Value) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move {
            let parsed = match parse_args(args) {
                Ok(p) => p,
                Err(err) => return ToolOutcome::err(err),
            };

            // Read-only path: no exec_lock, no snapshot/verification.
            if let ParsedArgs::ListApps { filter, limit } = parsed {
                let port = Arc::clone(&self.port);
                let res = tokio::task::spawn_blocking(move || {
                    port.list_apps(filter.as_deref(), limit)
                })
                .await;
                return match res {
                    Ok(Ok(apps)) => {
                        let count = apps.len();
                        ToolOutcome::ok(json!({
                            "ok": true,
                            "action": "list_apps",
                            "apps": apps,
                            "count": count
                        }))
                    }
                    Ok(Err(err)) => {
                        tracing::warn!(error = %err, "device_control list_apps failed");
                        ToolOutcome::err(format!("Device control failed: {err:#}"))
                    }
                    Err(join_err) => {
                        tracing::error!(error = %join_err, "device_control blocking task failed");
                        ToolOutcome::err("Internal error while executing device_control.")
                    }
                };
            }

            let exec_lock = Arc::clone(&self.exec_lock);
            let port = Arc::clone(&self.port);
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
                let res = match parsed {
                    ParsedArgs::Navigate(nav) => port.navigate(nav).map(|()| {
                        json!({
                            "ok": true,
                            "action": "navigate",
                            "nav_action": nav.canonical_name()
                        })
                    }),
                    ParsedArgs::OpenApp(query) => port.open_app(&query).map(|launched| {
                        json!({
                            "ok": true,
                            "action": "open_app",
                            "app": launched
                        })
                    }),
                    ParsedArgs::OpenSettings(target) => port.open_settings(target).map(|()| {
                        json!({
                            "ok": true,
                            "action": "open_settings",
                            "settings_target": target.canonical_name()
                        })
                    }),
                    ParsedArgs::ListApps { .. } => unreachable!("handled above"),
                };
                (owned_guard, res)
            })
            .await;

            match join_res {
                Ok((owned_guard, Ok(payload))) => {
                    let outcome = ToolOutcome::ok(payload);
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
                    tracing::warn!(error = %err, "device_control tool failed");
                    ToolOutcome::err(format!("Device control failed: {err:#}"))
                }
                Err(join_err) => {
                    tracing::error!(error = %join_err, "device_control blocking task failed");
                    ToolOutcome::err("Internal error while executing device_control.")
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

    use anyhow::bail;
    use desktop_io::control::{InstalledAppInfo, LaunchedAppInfo, ScreenSnapshot};
    use gemini_live::protocol::FunctionBehavior;
    use live_session::tool::ToolRegistry;

    use super::*;

    struct MockDeviceControl {
        nav_calls: Mutex<Vec<DeviceNavAction>>,
        open_app_calls: Mutex<Vec<String>>,
        list_apps_calls: Mutex<Vec<(Option<String>, usize)>>,
        settings_calls: Mutex<Vec<SettingsTarget>>,
        fail_with: Option<String>,
        delay: Duration,
        active: AtomicUsize,
        max_active: AtomicUsize,
    }

    impl MockDeviceControl {
        fn ok() -> Self {
            Self {
                nav_calls: Mutex::new(Vec::new()),
                open_app_calls: Mutex::new(Vec::new()),
                list_apps_calls: Mutex::new(Vec::new()),
                settings_calls: Mutex::new(Vec::new()),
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

        fn max_active(&self) -> usize {
            self.max_active.load(Ordering::SeqCst)
        }

        fn enter(&self) {
            let cur = self.active.fetch_add(1, Ordering::SeqCst) + 1;
            self.max_active.fetch_max(cur, Ordering::SeqCst);
            if !self.delay.is_zero() {
                std::thread::sleep(self.delay);
            }
        }

        fn exit(&self) {
            self.active.fetch_sub(1, Ordering::SeqCst);
        }
    }

    impl DeviceControlPort for MockDeviceControl {
        fn navigate(&self, action: DeviceNavAction) -> anyhow::Result<()> {
            self.enter();
            self.nav_calls.lock().unwrap().push(action);
            self.exit();
            if let Some(msg) = &self.fail_with {
                bail!("{msg}");
            }
            Ok(())
        }

        fn open_app(&self, query: &str) -> anyhow::Result<LaunchedAppInfo> {
            self.enter();
            self.open_app_calls.lock().unwrap().push(query.to_string());
            self.exit();
            if let Some(msg) = &self.fail_with {
                bail!("{msg}");
            }
            Ok(LaunchedAppInfo {
                package_name: format!("com.example.{}", query.to_ascii_lowercase()),
                label: query.to_string(),
            })
        }

        fn list_apps(
            &self,
            filter: Option<&str>,
            limit: usize,
        ) -> anyhow::Result<Vec<InstalledAppInfo>> {
            self.enter();
            self.list_apps_calls
                .lock()
                .unwrap()
                .push((filter.map(str::to_string), limit));
            self.exit();
            if let Some(msg) = &self.fail_with {
                bail!("{msg}");
            }
            Ok(vec![
                InstalledAppInfo {
                    package_name: "com.android.settings".to_string(),
                    label: "Settings".to_string(),
                },
                InstalledAppInfo {
                    package_name: "com.android.chrome".to_string(),
                    label: "Chrome".to_string(),
                },
            ])
        }

        fn open_settings(&self, target: SettingsTarget) -> anyhow::Result<()> {
            self.enter();
            self.settings_calls.lock().unwrap().push(target);
            self.exit();
            if let Some(msg) = &self.fail_with {
                bail!("{msg}");
            }
            Ok(())
        }
    }

    struct SequenceSnapshot {
        items: Mutex<VecDeque<Result<ScreenSnapshot, String>>>,
        calls: AtomicUsize,
    }

    impl SequenceSnapshot {
        fn new(items: Vec<Result<ScreenSnapshot, String>>) -> Arc<Self> {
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
        ) -> anyhow::Result<ScreenSnapshot> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            match self.items.lock().unwrap().pop_front() {
                Some(Ok(snap)) => Ok(snap),
                Some(Err(msg)) => bail!("{msg}"),
                None => bail!("no snapshot queued"),
            }
        }
    }

    #[test]
    fn declaration_and_metadata_match_spec() {
        let tool = DeviceControlTool::new(Arc::new(MockDeviceControl::ok()));
        assert_eq!(tool.name(), DEVICE_CONTROL_TOOL_NAME);

        let decl = tool.declaration();
        assert_eq!(decl.name, DEVICE_CONTROL_TOOL_NAME);
        assert_eq!(decl.parameters["type"], "object");
        assert_eq!(decl.parameters["required"], json!(["action"]));

        let props = decl.parameters["properties"].as_object().unwrap();
        assert_eq!(
            props["action"]["enum"],
            json!(["navigate", "open_app", "list_apps", "open_settings"])
        );
        assert_eq!(
            props["nav_action"]["enum"],
            json!([
                "back",
                "home",
                "recents",
                "notifications",
                "quick_settings",
                "lock_screen"
            ])
        );
        assert_eq!(props["limit"]["minimum"], 1);
        assert_eq!(props["limit"]["maximum"], MAX_LIST_APPS_LIMIT);
        assert_eq!(
            props["settings_target"]["enum"],
            json!([
                "wifi",
                "internet",
                "bluetooth",
                "volume",
                "display",
                "battery",
                "apps",
                "location",
                "notifications",
                "main"
            ])
        );

        let instruction = tool.system_instruction().unwrap();
        assert!(instruction.contains("device_control"));
        assert!(instruction.contains("system_control"));
        assert!(instruction.contains("lock_screen"));
        assert!(instruction.contains("verification.frame_sent"));

        assert_eq!(tool.busy_status_text(), DEVICE_CONTROL_BUSY_STATUS_TEXT);
        assert_eq!(tool.error_notice_text(), DEVICE_CONTROL_ERROR_NOTICE_TEXT);

        let mut reg = ToolRegistry::new();
        reg.register(tool).unwrap();
        assert_eq!(
            reg.resolve_behavior(DEVICE_CONTROL_TOOL_NAME, None),
            FunctionBehavior::Blocking
        );
        assert_eq!(reg.resolve_scheduling(DEVICE_CONTROL_TOOL_NAME, None), None);
    }

    #[tokio::test]
    async fn executes_all_four_actions() {
        let mock = Arc::new(MockDeviceControl::ok());
        let snap = SequenceSnapshot::new(vec![]);
        let tool = DeviceControlTool::new(Arc::clone(&mock) as Arc<dyn DeviceControlPort>)
            .with_snapshot(Arc::clone(&snap) as Arc<dyn ScreenSnapshotPort>)
            .with_settle_delay(Duration::ZERO);

        // list_apps is read-only and skips snapshot
        let list_res = tool
            .execute(&json!({ "action": "list_apps", "filter": "   ", "limit": null }))
            .await;
        assert!(!list_res.failed);
        assert_eq!(list_res.response["ok"], true);
        assert_eq!(list_res.response["action"], "list_apps");
        assert_eq!(list_res.response["count"], 2);
        assert!(list_res.observation.is_none());
        assert_eq!(snap.call_count(), 0);
        assert_eq!(
            *mock.list_apps_calls.lock().unwrap(),
            vec![(None, DEFAULT_LIST_APPS_LIMIT)]
        );

        let list_filtered = tool
            .execute(&json!({ "action": "list_apps", "filter": "chrome", "limit": 10 }))
            .await;
        assert!(!list_filtered.failed);
        assert_eq!(
            *mock.list_apps_calls.lock().unwrap(),
            vec![
                (None, DEFAULT_LIST_APPS_LIMIT),
                (Some("chrome".to_string()), 10)
            ]
        );

        let tool_no_snap = DeviceControlTool::new(Arc::clone(&mock) as Arc<dyn DeviceControlPort>);

        let nav_res = tool_no_snap
            .execute(&json!({ "action": "navigate", "nav_action": "quicksettings" }))
            .await;
        assert!(!nav_res.failed);
        assert_eq!(
            nav_res.response,
            json!({ "ok": true, "action": "navigate", "nav_action": "quick_settings" })
        );
        assert_eq!(
            nav_res.observation,
            Some(ToolObservation {
                mutates_desktop: true,
                screen_changed: None,
                screen_fingerprint: None,
            })
        );

        let app_res = tool_no_snap
            .execute(&json!({ "action": "open_app", "app": " Chrome " }))
            .await;
        assert!(!app_res.failed);
        assert_eq!(app_res.response["action"], "open_app");
        assert_eq!(app_res.response["app"]["package_name"], "com.example.chrome");
        assert_eq!(app_res.response["app"]["label"], "Chrome");

        let settings_res = tool_no_snap
            .execute(&json!({ "action": "open_settings", "settings_target": "wi-fi" }))
            .await;
        assert!(!settings_res.failed);
        assert_eq!(
            settings_res.response,
            json!({ "ok": true, "action": "open_settings", "settings_target": "wifi" })
        );
    }

    #[tokio::test]
    async fn invalid_args_rejected_before_lock_and_snapshot() {
        let mock = Arc::new(MockDeviceControl::ok());
        let snap = SequenceSnapshot::new(vec![]);
        let tool = DeviceControlTool::new(Arc::clone(&mock) as Arc<dyn DeviceControlPort>)
            .with_snapshot(Arc::clone(&snap) as Arc<dyn ScreenSnapshotPort>)
            .with_settle_delay(Duration::ZERO);

        for bad in [
            json!({}),
            json!({ "action": "reboot" }),
            json!({ "action": "navigate" }),
            json!({ "action": "navigate", "nav_action": "power_off" }),
            json!({ "action": "open_app" }),
            json!({ "action": "open_app", "app": "" }),
            json!({ "action": "open_app", "app": "   " }),
            json!({ "action": "open_app", "app": 42 }),
            json!({ "action": "list_apps", "filter": 123 }),
            json!({ "action": "list_apps", "limit": 0 }),
            json!({ "action": "list_apps", "limit": 101 }),
            json!({ "action": "list_apps", "limit": -1 }),
            json!({ "action": "list_apps", "limit": 1.5 }),
            json!({ "action": "list_apps", "limit": "5" }),
            json!({ "action": "open_settings" }),
            json!({ "action": "open_settings", "settings_target": "developer" }),
        ] {
            let outcome = tool.execute(&bad).await;
            assert!(outcome.failed, "expected error for {bad}");
        }

        assert_eq!(snap.call_count(), 0);
        assert!(mock.nav_calls.lock().unwrap().is_empty());
        assert!(mock.open_app_calls.lock().unwrap().is_empty());
        assert!(mock.list_apps_calls.lock().unwrap().is_empty());
        assert!(mock.settings_calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn concurrent_mutating_calls_are_serialized() {
        let mock = Arc::new(MockDeviceControl::slow(Duration::from_millis(30)));
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        let tool = Arc::new(DeviceControlTool::with_exec_lock(
            Arc::clone(&mock) as Arc<dyn DeviceControlPort>,
            lock,
        ));

        let t1 = Arc::clone(&tool);
        let t2 = Arc::clone(&tool);
        let (r1, r2) = tokio::join!(
            async move {
                t1.execute(&json!({ "action": "navigate", "nav_action": "home" }))
                    .await
            },
            async move {
                t2.execute(&json!({ "action": "open_settings", "settings_target": "wifi" }))
                    .await
            },
        );

        assert!(!r1.failed);
        assert!(!r2.failed);
        assert_eq!(mock.max_active(), 1);
    }

    #[tokio::test]
    async fn verification_changed_unchanged_unavailable_and_backend_error() {
        use crate::verification::make_test_jpeg_snapshot;

        let before = make_test_jpeg_snapshot(160, 90, [20, 30, 40], None);
        let after_changed = make_test_jpeg_snapshot(160, 90, [220, 180, 160], None);

        let snap_changed = SequenceSnapshot::new(vec![Ok(before.clone()), Ok(after_changed)]);
        let tool_changed = DeviceControlTool::new(Arc::new(MockDeviceControl::ok()))
            .with_snapshot(Arc::clone(&snap_changed) as Arc<dyn ScreenSnapshotPort>)
            .with_settle_delay(Duration::ZERO);
        let r_changed = tool_changed
            .execute(&json!({ "action": "navigate", "nav_action": "home" }))
            .await;
        assert!(!r_changed.failed);
        assert_eq!(r_changed.response["verified"], true);
        assert_eq!(r_changed.response["verification"]["status"], "changed");
        assert!(r_changed.post_action_frame.is_some());
        assert_eq!(r_changed.observation.unwrap().screen_changed, Some(true));
        assert_eq!(snap_changed.call_count(), 2);

        let snap_same = SequenceSnapshot::new(vec![Ok(before.clone()), Ok(before.clone())]);
        let tool_same = DeviceControlTool::new(Arc::new(MockDeviceControl::ok()))
            .with_snapshot(Arc::clone(&snap_same) as Arc<dyn ScreenSnapshotPort>)
            .with_settle_delay(Duration::ZERO);
        let r_same = tool_same
            .execute(&json!({ "action": "open_settings", "settings_target": "bluetooth" }))
            .await;
        assert!(!r_same.failed);
        assert_eq!(r_same.response["ok"], false);
        assert_eq!(r_same.response["verified"], false);
        assert_eq!(r_same.response["verification"]["status"], "unchanged");
        assert!(r_same.post_action_frame.is_some());
        assert_eq!(r_same.observation.unwrap().screen_changed, Some(false));
        assert_eq!(snap_same.call_count(), 2);

        let snap_fail = SequenceSnapshot::new(vec![
            Err("before failed".to_string()),
            Err("after failed".to_string()),
        ]);
        let tool_unavail = DeviceControlTool::new(Arc::new(MockDeviceControl::ok()))
            .with_snapshot(Arc::clone(&snap_fail) as Arc<dyn ScreenSnapshotPort>)
            .with_settle_delay(Duration::ZERO);
        let r_unavail = tool_unavail
            .execute(&json!({ "action": "open_app", "app": "Settings" }))
            .await;
        assert!(!r_unavail.failed);
        assert_eq!(r_unavail.response["verification"]["status"], "unavailable");
        assert!(r_unavail.post_action_frame.is_none());
        assert_eq!(r_unavail.observation.unwrap().screen_changed, None);

        let snap_err = SequenceSnapshot::new(vec![Ok(before.clone()), Ok(before)]);
        let tool_err = DeviceControlTool::new(Arc::new(MockDeviceControl::failing("boom")))
            .with_snapshot(Arc::clone(&snap_err) as Arc<dyn ScreenSnapshotPort>)
            .with_settle_delay(Duration::ZERO);
        let r_err = tool_err
            .execute(&json!({ "action": "navigate", "nav_action": "back" }))
            .await;
        assert!(r_err.failed);
        assert_eq!(snap_err.call_count(), 1);
        assert!(r_err.post_action_frame.is_none());
        assert!(r_err.observation.is_none());
    }
}
