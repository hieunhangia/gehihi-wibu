use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;

use gemini_live::protocol::{FunctionBehavior, FunctionDeclaration};
use live_session::tool::{BoxFuture, Tool, ToolOutcome};

pub const RUN_SHELL_TOOL_NAME: &str = "run_shell";
pub const RUN_SHELL_BUSY_STATUS_TEXT: &str = "Đang chạy lệnh hệ thống...";
pub const RUN_SHELL_ERROR_NOTICE_TEXT: &str =
    "Không thể chạy lệnh hệ thống lúc này, trợ lý vẫn sẽ trả lời bạn.";

pub const MAX_SHELL_COMMAND_CHARS: usize = 4_000;
pub const MIN_SHELL_TIMEOUT_MS: u64 = 500;
pub const MAX_SHELL_TIMEOUT_MS: u64 = 60_000;
pub const DEFAULT_SHELL_TIMEOUT_MS: u64 = 15_000;
pub const MAX_SHELL_OUTPUT_CHARS: usize = 8_000;
const MAX_PIPE_CAPTURE_BYTES: usize = 256 * 1024;
const REDACTED_CHILD_ENV_VARS: &[&str] = &["GEMINI_API_KEY", "TAVILY_API_KEY", "VLM_API_KEY"];
const POST_EXIT_PIPE_DRAIN_TIMEOUT: Duration = Duration::from_millis(500);

const RUN_SHELL_SYSTEM_INSTRUCTION: &str = "\
Chỉ gọi run_shell khi người dùng trực tiếp yêu cầu chạy lệnh terminal hoặc cần kiểm tra hệ thống để thực hiện yêu cầu của họ; \
tuyệt đối không tự ý chạy lệnh phá hủy (`rm -rf`, format ổ đĩa, thay đổi quyền hệ thống, tải và thực thi script không rõ nguồn) khi người dùng chưa xác nhận rõ. \
Nếu lệnh lỗi hoặc hết thời gian chờ, hãy thông báo ngắn gọn bằng tiếng Việt.";

#[derive(Debug, Default, Clone, Copy)]
pub struct RunShellTool;

impl RunShellTool {
    pub fn new() -> Self {
        Self
    }
}

type PipeState = Arc<Mutex<(Vec<u8>, bool)>>;
type PipeTask = (tokio::task::JoinHandle<()>, PipeState);

fn build_shell_command(command: &str, cwd: Option<&str>) -> Command {
    #[cfg(target_os = "windows")]
    let mut cmd = {
        let mut c = Command::new("cmd");
        c.args(["/C", command]);
        c
    };
    #[cfg(not(target_os = "windows"))]
    let mut cmd = {
        let mut c = Command::new("sh");
        c.args(["-c", command]);
        c
    };

    for var in REDACTED_CHILD_ENV_VARS {
        cmd.env_remove(var);
    }
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    cmd
}

async fn read_pipe_bounded<R: AsyncRead + Unpin>(mut reader: R, state: PipeState) {
    let mut buf = [0u8; 8192];

    loop {
        match reader.read(&mut buf).await {
            Ok(0) => break,
            Ok(n) => {
                let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
                let (captured, truncated) = &mut *guard;
                if captured.len() < MAX_PIPE_CAPTURE_BYTES {
                    let remaining = MAX_PIPE_CAPTURE_BYTES - captured.len();
                    let take = n.min(remaining);
                    captured.extend_from_slice(&buf[..take]);
                    if take < n {
                        *truncated = true;
                    }
                } else {
                    *truncated = true;
                }
            }
            Err(_) => break,
        }
    }
}

async fn await_pipe_bounded(pipe: Option<PipeTask>, drain_timeout: Duration) -> (Vec<u8>, bool) {
    let Some((mut handle, state)) = pipe else {
        return (Vec::new(), false);
    };
    let timed_out = tokio::time::timeout(drain_timeout, &mut handle)
        .await
        .is_err();
    if timed_out {
        handle.abort();
        let _ = handle.await;
    }
    let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
    let captured = std::mem::take(&mut guard.0);
    let truncated = guard.1 || timed_out;
    (captured, truncated)
}

async fn abort_pipe(pipe: Option<PipeTask>) {
    if let Some((handle, _)) = pipe {
        handle.abort();
        let _ = handle.await;
    }
}

fn truncate_output_chars(bytes: &[u8], pipe_truncated: bool) -> (String, bool) {
    let text = String::from_utf8_lossy(bytes);
    if let Some((end, _)) = text.char_indices().nth(MAX_SHELL_OUTPUT_CHARS) {
        (text[..end].to_string(), true)
    } else {
        (text.into_owned(), pipe_truncated)
    }
}

impl Tool for RunShellTool {
    fn name(&self) -> &'static str {
        RUN_SHELL_TOOL_NAME
    }

    fn declaration(&self) -> FunctionDeclaration {
        FunctionDeclaration {
            name: RUN_SHELL_TOOL_NAME.to_string(),
            description: "Execute a shell command with timeout and bounded stdout/stderr capture."
                .to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "command": {
                        "type": "string",
                        "description": "Shell command to execute (1..=4000 chars, no NUL)."
                    },
                    "cwd": {
                        "type": "string",
                        "description": "Optional working directory path (must exist and be a directory)."
                    },
                    "timeout_ms": {
                        "type": "integer",
                        "minimum": MIN_SHELL_TIMEOUT_MS,
                        "maximum": MAX_SHELL_TIMEOUT_MS,
                        "default": DEFAULT_SHELL_TIMEOUT_MS,
                        "description": "Command timeout in milliseconds (500..=60000, default 15000)."
                    }
                },
                "required": ["command"]
            }),
            behavior: Some(FunctionBehavior::Blocking),
        }
    }

    fn system_instruction(&self) -> Option<&str> {
        Some(RUN_SHELL_SYSTEM_INSTRUCTION)
    }

    fn busy_status_text(&self) -> &str {
        RUN_SHELL_BUSY_STATUS_TEXT
    }

    fn error_notice_text(&self) -> &str {
        RUN_SHELL_ERROR_NOTICE_TEXT
    }

    fn execute<'a>(&'a self, args: &'a Value) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move {
            let Some(command_raw) = args.get("command").and_then(Value::as_str) else {
                return ToolOutcome::err(
                    "Missing or invalid 'command' argument: expected non-empty string.",
                );
            };
            if command_raw.contains('\0') {
                return ToolOutcome::err(
                    "Invalid 'command' argument: NUL characters are not allowed.",
                );
            }
            let command = command_raw.trim();
            if command.is_empty() {
                return ToolOutcome::err(
                    "Invalid 'command' argument: command must not be empty.",
                );
            }
            if command.chars().count() > MAX_SHELL_COMMAND_CHARS {
                return ToolOutcome::err(format!(
                    "Invalid 'command' argument: exceeds maximum length of {MAX_SHELL_COMMAND_CHARS} characters."
                ));
            }

            let cwd = match args.get("cwd") {
                None | Some(Value::Null) => None,
                Some(Value::String(raw)) => {
                    if raw.contains('\0') {
                        return ToolOutcome::err(
                            "Invalid 'cwd' argument: NUL characters are not allowed.",
                        );
                    }
                    let trimmed = raw.trim();
                    if trimmed.is_empty() {
                        None
                    } else {
                        if !Path::new(trimmed).is_dir() {
                            return ToolOutcome::err(format!(
                                "Invalid 'cwd' argument: directory does not exist or is not a directory: '{trimmed}'."
                            ));
                        }
                        Some(trimmed.to_string())
                    }
                }
                Some(_) => {
                    return ToolOutcome::err("Invalid 'cwd' argument: expected string.");
                }
            };

            let timeout_ms = match args.get("timeout_ms") {
                None | Some(Value::Null) => DEFAULT_SHELL_TIMEOUT_MS,
                Some(v) => {
                    let Some(ms) = v.as_u64() else {
                        return ToolOutcome::err(format!(
                            "Invalid 'timeout_ms' argument: expected integer between {MIN_SHELL_TIMEOUT_MS} and {MAX_SHELL_TIMEOUT_MS}."
                        ));
                    };
                    if !(MIN_SHELL_TIMEOUT_MS..=MAX_SHELL_TIMEOUT_MS).contains(&ms) {
                        return ToolOutcome::err(format!(
                            "Invalid 'timeout_ms' argument {ms}: must be between {MIN_SHELL_TIMEOUT_MS} and {MAX_SHELL_TIMEOUT_MS}."
                        ));
                    }
                    ms
                }
            };

            let mut cmd = build_shell_command(command, cwd.as_deref());

            let mut child = match cmd.spawn() {
                Ok(child) => child,
                Err(err) => {
                    tracing::warn!(error = %err, "run_shell failed to spawn command");
                    return ToolOutcome::err(format!("Failed to spawn shell command: {err}"));
                }
            };

            let stdout_pipe = child.stdout.take().map(|out| {
                let state: PipeState = Arc::new(Mutex::new((Vec::new(), false)));
                let handle = tokio::spawn(read_pipe_bounded(out, Arc::clone(&state)));
                (handle, state)
            });
            let stderr_pipe = child.stderr.take().map(|err| {
                let state: PipeState = Arc::new(Mutex::new((Vec::new(), false)));
                let handle = tokio::spawn(read_pipe_bounded(err, Arc::clone(&state)));
                (handle, state)
            });

            let deadline = Instant::now() + Duration::from_millis(timeout_ms);
            let wait_result =
                tokio::time::timeout(Duration::from_millis(timeout_ms), child.wait()).await;

            match wait_result {
                Err(_) => {
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                    abort_pipe(stdout_pipe).await;
                    abort_pipe(stderr_pipe).await;
                    ToolOutcome::err(format!("Command timed out after {timeout_ms} ms."))
                }
                Ok(Err(err)) => {
                    abort_pipe(stdout_pipe).await;
                    abort_pipe(stderr_pipe).await;
                    tracing::warn!(error = %err, "run_shell failed while waiting for command");
                    ToolOutcome::err(format!("Failed while waiting for shell command: {err}"))
                }
                Ok(Ok(status)) => {
                    let drain_timeout = deadline
                        .saturating_duration_since(Instant::now())
                        .min(POST_EXIT_PIPE_DRAIN_TIMEOUT);
                    let (
                        (stdout_bytes, stdout_pipe_truncated),
                        (stderr_bytes, stderr_pipe_truncated),
                    ) = tokio::join!(
                        await_pipe_bounded(stdout_pipe, drain_timeout),
                        await_pipe_bounded(stderr_pipe, drain_timeout),
                    );

                    let (stdout, stdout_truncated) =
                        truncate_output_chars(&stdout_bytes, stdout_pipe_truncated);
                    let (stderr, stderr_truncated) =
                        truncate_output_chars(&stderr_bytes, stderr_pipe_truncated);

                    ToolOutcome::ok(json!({
                        "ok": true,
                        "success": status.success(),
                        "exit_code": status.code(),
                        "stdout": stdout,
                        "stderr": stderr,
                        "stdout_truncated": stdout_truncated,
                        "stderr_truncated": stderr_truncated
                    }))
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use live_session::tool::ToolRegistry;

    use super::*;

    static NEXT_ID: AtomicU64 = AtomicU64::new(0);

    struct TempDirGuard(PathBuf);

    impl TempDirGuard {
        fn new(prefix: &str) -> Self {
            let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "gehihi-wibu-run-shell-{prefix}-{}-{id}",
                std::process::id()
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn declaration_and_metadata_match_spec() {
        let tool = RunShellTool::new();
        assert_eq!(tool.name(), RUN_SHELL_TOOL_NAME);

        let decl = tool.declaration();
        assert_eq!(decl.name, RUN_SHELL_TOOL_NAME);
        assert_eq!(decl.behavior, Some(FunctionBehavior::Blocking));
        assert_eq!(decl.parameters["required"], json!(["command"]));
        assert_eq!(
            decl.parameters["properties"]["timeout_ms"]["minimum"],
            json!(MIN_SHELL_TIMEOUT_MS)
        );
        assert_eq!(
            decl.parameters["properties"]["timeout_ms"]["maximum"],
            json!(MAX_SHELL_TIMEOUT_MS)
        );
        assert_eq!(
            decl.parameters["properties"]["timeout_ms"]["default"],
            json!(DEFAULT_SHELL_TIMEOUT_MS)
        );
        assert_eq!(tool.busy_status_text(), RUN_SHELL_BUSY_STATUS_TEXT);
        assert_eq!(tool.error_notice_text(), RUN_SHELL_ERROR_NOTICE_TEXT);
        assert!(tool.system_instruction().unwrap().contains("run_shell"));

        let mut reg = ToolRegistry::new();
        reg.register(tool).unwrap();
    }

    #[tokio::test]
    async fn captures_stdout_stderr_and_exit_code_zero() {
        let tool = RunShellTool::new();
        #[cfg(target_os = "windows")]
        let cmd = "echo hello-out & echo hello-err 1>&2";
        #[cfg(not(target_os = "windows"))]
        let cmd = "echo hello-out; echo hello-err >&2";

        let outcome = tool.execute(&json!({ "command": cmd })).await;
        assert!(!outcome.failed);
        assert_eq!(outcome.response["ok"], json!(true));
        assert_eq!(outcome.response["success"], json!(true));
        assert_eq!(outcome.response["exit_code"], json!(0));
        assert!(
            outcome.response["stdout"]
                .as_str()
                .unwrap()
                .contains("hello-out")
        );
        assert!(
            outcome.response["stderr"]
                .as_str()
                .unwrap()
                .contains("hello-err")
        );
        assert_eq!(outcome.response["stdout_truncated"], json!(false));
        assert_eq!(outcome.response["stderr_truncated"], json!(false));
    }

    #[tokio::test]
    async fn nonzero_exit_returns_ok_with_success_false() {
        let tool = RunShellTool::new();
        #[cfg(target_os = "windows")]
        let cmd = "echo boom 1>&2 & exit /b 42";
        #[cfg(not(target_os = "windows"))]
        let cmd = "echo boom >&2; exit 42";

        let outcome = tool.execute(&json!({ "command": cmd })).await;
        assert!(!outcome.failed);
        assert_eq!(outcome.response["ok"], json!(true));
        assert_eq!(outcome.response["success"], json!(false));
        assert_eq!(outcome.response["exit_code"], json!(42));
        assert!(
            outcome.response["stderr"]
                .as_str()
                .unwrap()
                .contains("boom")
        );
    }

    #[tokio::test]
    async fn executes_in_requested_cwd() {
        let dir = TempDirGuard::new("cwd");
        let tool = RunShellTool::new();
        #[cfg(target_os = "windows")]
        let cmd = "cd";
        #[cfg(not(target_os = "windows"))]
        let cmd = "pwd";

        let outcome = tool
            .execute(&json!({
                "command": cmd,
                "cwd": dir.0.to_string_lossy()
            }))
            .await;
        assert!(!outcome.failed);
        assert_eq!(outcome.response["success"], json!(true));
        let printed = outcome.response["stdout"].as_str().unwrap().trim();
        assert_eq!(
            fs::canonicalize(printed).unwrap(),
            fs::canonicalize(&dir.0).unwrap()
        );
    }

    #[tokio::test]
    async fn timeout_kills_slow_command_and_returns_err() {
        let tool = RunShellTool::new();
        #[cfg(target_os = "windows")]
        let cmd = "ping -n 6 127.0.0.1 >nul";
        #[cfg(not(target_os = "windows"))]
        let cmd = "sleep 5";

        let outcome = tool
            .execute(&json!({
                "command": cmd,
                "timeout_ms": 500
            }))
            .await;
        assert!(outcome.failed);
        assert!(
            outcome.response["error"]
                .as_str()
                .unwrap()
                .contains("timed out after 500 ms")
        );
    }

    #[tokio::test]
    async fn truncates_stdout_beyond_max_chars() {
        let tool = RunShellTool::new();
        #[cfg(target_os = "windows")]
        let cmd = "powershell -NoProfile -Command \"Write-Output ('a' * 10000)\"";
        #[cfg(not(target_os = "windows"))]
        let cmd = "printf '%10000s' '' | tr ' ' 'a'";

        let outcome = tool.execute(&json!({ "command": cmd })).await;
        assert!(!outcome.failed);
        assert_eq!(outcome.response["stdout_truncated"], json!(true));
        assert_eq!(
            outcome.response["stdout"].as_str().unwrap().chars().count(),
            MAX_SHELL_OUTPUT_CHARS
        );
    }

    #[tokio::test]
    async fn rejects_invalid_arguments() {
        let dir = TempDirGuard::new("bad-cwd");
        let file_path = dir.0.join("not-a-dir.txt");
        fs::write(&file_path, "hello").unwrap();
        let missing_dir = dir.0.join("does-not-exist");

        let tool = RunShellTool::new();
        let too_long = "x".repeat(MAX_SHELL_COMMAND_CHARS + 1);

        for bad in [
            json!({}),
            json!({ "command": "" }),
            json!({ "command": "   " }),
            json!({ "command": "echo hi\0there" }),
            json!({ "command": too_long }),
            json!({ "command": "echo ok", "cwd": missing_dir.to_string_lossy() }),
            json!({ "command": "echo ok", "cwd": file_path.to_string_lossy() }),
            json!({ "command": "echo ok", "timeout_ms": 499 }),
            json!({ "command": "echo ok", "timeout_ms": 60_001 }),
            json!({ "command": "echo ok", "timeout_ms": -1 }),
            json!({ "command": "echo ok", "timeout_ms": 1000.5 }),
            json!({ "command": "echo ok", "timeout_ms": "1000" }),
        ] {
            let outcome = tool.execute(&bad).await;
            assert!(outcome.failed, "expected error for {bad}");
        }
    }

    #[test]
    fn build_shell_command_strips_secret_env_vars() {
        let cmd = build_shell_command("echo ok", None);
        let envs: Vec<_> = cmd.as_std().get_envs().collect();
        for key in REDACTED_CHILD_ENV_VARS {
            assert!(
                envs.iter().any(|(k, v)| *k == *key && v.is_none()),
                "expected {key} to be removed from child env"
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn background_grandchild_holding_stdout_does_not_hang() {
        let tool = RunShellTool::new();
        let started = Instant::now();
        let outcome = tool
            .execute(&json!({
                "command": "echo done; (sleep 5) &",
                "timeout_ms": 4_000
            }))
            .await;
        let elapsed = started.elapsed();

        assert!(!outcome.failed, "unexpected failure: {}", outcome.response);
        assert!(
            elapsed < Duration::from_millis(1_500),
            "expected prompt return, took {elapsed:?}"
        );
        assert!(
            outcome.response["stdout"]
                .as_str()
                .unwrap()
                .contains("done")
        );
        assert_eq!(outcome.response["stdout_truncated"], json!(true));
    }
}
