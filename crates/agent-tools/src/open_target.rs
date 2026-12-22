use std::sync::Arc;

use serde_json::{Value, json};

use desktop_io::control::{
    TargetOpenerPort, create_platform_target_opener, validate_http_url, validate_launch_app,
};
use gemini_live::protocol::{FunctionBehavior, FunctionDeclaration};
use live_session::tool::{BoxFuture, Tool, ToolOutcome};

pub const OPEN_TARGET_TOOL_NAME: &str = "open_target";
pub const OPEN_TARGET_BUSY_STATUS_TEXT: &str = "Đang mở ứng dụng/liên kết...";
pub const OPEN_TARGET_ERROR_NOTICE_TEXT: &str =
    "Không thể mở ứng dụng hoặc liên kết lúc này, trợ lý vẫn sẽ trả lời bạn.";

const OPEN_TARGET_SYSTEM_INSTRUCTION: &str = "\
Chỉ gọi open_target khi người dùng yêu cầu mở trang web hoặc khởi chạy ứng dụng; luôn dùng target_type: \"url\" cho đường dẫn http:// hoặc https:// và target_type: \"app\" cho tên ứng dụng. \
Nếu thất bại, hãy thông báo ngắn gọn bằng tiếng Việt.";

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
}

impl OpenTargetTool {
    pub fn new(opener: Arc<dyn TargetOpenerPort>) -> Self {
        Self { opener }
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
            description: "Open an HTTP/HTTPS URL in the default browser or launch an application."
                .to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "target_type": {
                        "type": "string",
                        "enum": ["url", "app"],
                        "description": "Whether to open an HTTP/HTTPS 'url' in the default browser or launch an 'app'."
                    },
                    "target": {
                        "type": "string",
                        "description": "HTTP/HTTPS URL (when target_type='url') or executable/desktop app name (when target_type='app')."
                    },
                    "args": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional command arguments (allowed only when target_type='app', max 16 args)."
                    }
                },
                "required": ["target_type", "target"]
            }),
            behavior: Some(FunctionBehavior::Blocking),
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
                    match validate_http_url(target_raw) {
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

            let opener = Arc::clone(&self.opener);
            let target_for_task = validated_target.clone();
            let join_res = tokio::task::spawn_blocking(move || match target_type {
                TargetType::Url => opener.open_url(&target_for_task),
                TargetType::App => opener.launch_app(&target_for_task, &validated_args),
            })
            .await;

            match join_res {
                Ok(Ok(())) => ToolOutcome::ok(json!({
                    "ok": true,
                    "target_type": target_type.as_str(),
                    "target": validated_target
                })),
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
        assert_eq!(decl.behavior, Some(FunctionBehavior::Blocking));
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
}
