use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use gemini_live::protocol::{FunctionBehavior, FunctionDeclaration};
use live_session::tool::{BoxFuture, Tool, ToolOutcome};

pub const FILE_OPS_TOOL_NAME: &str = "file_ops";
pub const FILE_OPS_BUSY_STATUS_TEXT: &str = "Đang thao tác tệp tin...";
pub const FILE_OPS_ERROR_NOTICE_TEXT: &str =
    "Không thể thao tác tệp tin lúc này, trợ lý vẫn sẽ trả lời bạn.";

pub const MAX_FILE_PATH_CHARS: usize = 1_024;
pub const MAX_FILE_READ_BYTES: u64 = 1_048_576;
pub const MAX_FILE_READ_CHARS: usize = 16_000;
pub const MAX_FILE_WRITE_CHARS: usize = 200_000;
pub const DEFAULT_LIST_MAX_ENTRIES: usize = 100;
pub const MAX_LIST_ENTRIES: usize = 200;

const FILE_OPS_SYSTEM_INSTRUCTION: &str = "\
Use file_ops to read, write, append, or list files/directories to fulfill the user's current request. \
Writes and overwrites require user approval, and sensitive credential/system paths are blocked by policy. \
If an operation is denied or fails, report it briefly.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FileAction {
    Read,
    Write,
    Append,
    List,
}

impl FileAction {
    fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "read" => Some(Self::Read),
            "write" => Some(Self::Write),
            "append" => Some(Self::Append),
            "list" => Some(Self::List),
            _ => None,
        }
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct FileOpsTool;

impl FileOpsTool {
    pub fn new() -> Self {
        Self
    }
}

fn ensure_parent_dirs(path: &Path) -> std::io::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    Ok(())
}

fn truncate_chars(text: &str, max_chars: usize) -> (String, usize, bool) {
    let total_chars = text.chars().count();
    if total_chars <= max_chars {
        return (text.to_string(), total_chars, false);
    }
    let cut = text
        .char_indices()
        .nth(max_chars)
        .map_or(text.len(), |(idx, _)| idx);
    (text[..cut].to_string(), total_chars, true)
}

fn execute_blocking(
    action: FileAction,
    path_str: String,
    content: Option<String>,
    create_dirs: bool,
    max_entries: usize,
) -> Result<Value, String> {
    let path = PathBuf::from(&path_str);

    match action {
        FileAction::Read => {
            let meta = fs::metadata(&path)
                .map_err(|err| format!("Failed to stat '{path_str}': {err}"))?;
            if !meta.is_file() {
                return Err(format!("Path '{path_str}' is not a regular file."));
            }
            if meta.len() > MAX_FILE_READ_BYTES {
                return Err(format!(
                    "File '{path_str}' exceeds maximum readable size of {MAX_FILE_READ_BYTES} bytes."
                ));
            }
            let file = fs::File::open(&path)
                .map_err(|err| format!("Failed to open '{path_str}': {err}"))?;
            let mut bytes = Vec::new();
            file.take(MAX_FILE_READ_BYTES + 1)
                .read_to_end(&mut bytes)
                .map_err(|err| format!("Failed to read '{path_str}': {err}"))?;
            if bytes.len() as u64 > MAX_FILE_READ_BYTES {
                return Err(format!(
                    "File '{path_str}' exceeds maximum readable size of {MAX_FILE_READ_BYTES} bytes."
                ));
            }
            let bytes_len = bytes.len();
            let text = String::from_utf8(bytes)
                .map_err(|_| "File is not valid UTF-8 text.".to_string())?;
            let (content, total_chars, truncated) = truncate_chars(&text, MAX_FILE_READ_CHARS);

            Ok(json!({
                "ok": true,
                "action": "read",
                "path": path_str,
                "bytes": bytes_len,
                "total_chars": total_chars,
                "truncated": truncated,
                "content": content
            }))
        }
        FileAction::Write => {
            let text = content.unwrap_or_default();
            if create_dirs {
                ensure_parent_dirs(&path)
                    .map_err(|err| format!("Failed to create parent directories: {err}"))?;
            }
            fs::write(&path, text.as_bytes())
                .map_err(|err| format!("Failed to write '{path_str}': {err}"))?;

            Ok(json!({
                "ok": true,
                "action": "write",
                "path": path_str,
                "bytes_written": text.len(),
                "chars_written": text.chars().count()
            }))
        }
        FileAction::Append => {
            let text = content.unwrap_or_default();
            if create_dirs {
                ensure_parent_dirs(&path)
                    .map_err(|err| format!("Failed to create parent directories: {err}"))?;
            }
            let mut file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
                .map_err(|err| format!("Failed to open '{path_str}' for append: {err}"))?;
            file.write_all(text.as_bytes())
                .map_err(|err| format!("Failed to append to '{path_str}': {err}"))?;

            Ok(json!({
                "ok": true,
                "action": "append",
                "path": path_str,
                "bytes_written": text.len(),
                "chars_written": text.chars().count()
            }))
        }
        FileAction::List => {
            let read_dir = fs::read_dir(&path)
                .map_err(|err| format!("Failed to list directory '{path_str}': {err}"))?;
            let mut entries = Vec::new();

            for entry_res in read_dir {
                let entry = entry_res
                    .map_err(|err| format!("Failed to read directory entry: {err}"))?;
                let name = entry.file_name().to_string_lossy().into_owned();
                let kind = match entry.file_type() {
                    Ok(ft) if ft.is_dir() => "dir",
                    Ok(ft) if ft.is_file() => "file",
                    Ok(ft) if ft.is_symlink() => "symlink",
                    _ => "other",
                };
                let size_bytes = if kind == "file" {
                    entry.metadata().ok().map(|m| m.len())
                } else {
                    None
                };
                entries.push((name, kind, size_bytes));
            }

            entries.sort_by(|a, b| a.0.cmp(&b.0));
            let total = entries.len();
            let truncated = total > max_entries;
            let entries_json: Vec<Value> = entries
                .into_iter()
                .take(max_entries)
                .map(|(name, kind, size_bytes)| {
                    json!({
                        "name": name,
                        "kind": kind,
                        "size_bytes": size_bytes
                    })
                })
                .collect();

            Ok(json!({
                "ok": true,
                "action": "list",
                "path": path_str,
                "total": total,
                "truncated": truncated,
                "entries": entries_json
            }))
        }
    }
}

impl Tool for FileOpsTool {
    fn name(&self) -> &'static str {
        FILE_OPS_TOOL_NAME
    }

    fn declaration(&self) -> FunctionDeclaration {
        FunctionDeclaration {
            name: FILE_OPS_TOOL_NAME.to_string(),
            description: "Read, write, append UTF-8 text files or list directory entries."
                .to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["read", "write", "append", "list"]
                    },
                    "path": {
                        "type": "string",
                        "description": "Target file or directory path (no NUL)."
                    },
                    "content": {
                        "type": "string",
                        "description": "UTF-8 text content (required when action is 'write' or 'append', max 200000 chars)."
                    },
                    "create_dirs": {
                        "type": "boolean",
                        "description": "Create missing parent directories before writing/appending (default false)."
                    },
                    "max_entries": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": MAX_LIST_ENTRIES,
                        "default": DEFAULT_LIST_MAX_ENTRIES,
                        "description": "Maximum directory entries returned when action is 'list'."
                    }
                },
                "required": ["action", "path"]
            }),
            behavior: Some(FunctionBehavior::Blocking),
        }
    }

    fn system_instruction(&self) -> Option<&str> {
        Some(FILE_OPS_SYSTEM_INSTRUCTION)
    }

    fn busy_status_text(&self) -> &str {
        FILE_OPS_BUSY_STATUS_TEXT
    }

    fn error_notice_text(&self) -> &str {
        FILE_OPS_ERROR_NOTICE_TEXT
    }

    fn execute<'a>(&'a self, args: &'a Value) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move {
            let Some(action_raw) = args.get("action").and_then(Value::as_str) else {
                return ToolOutcome::err(
                    "Missing or invalid 'action' argument: expected 'read', 'write', 'append', or 'list'.",
                );
            };
            let Some(action) = FileAction::parse(action_raw) else {
                return ToolOutcome::err(format!(
                    "Invalid 'action' argument '{action_raw}': expected 'read', 'write', 'append', or 'list'."
                ));
            };

            let Some(path_raw) = args.get("path").and_then(Value::as_str) else {
                return ToolOutcome::err(
                    "Missing or invalid 'path' argument: expected non-empty string.",
                );
            };
            if path_raw.contains('\0') {
                return ToolOutcome::err(
                    "Invalid 'path' argument: NUL characters are not allowed.",
                );
            }
            let path_trimmed = path_raw.trim();
            if path_trimmed.is_empty() {
                return ToolOutcome::err("Invalid 'path' argument: path must not be empty.");
            }
            if path_trimmed.chars().count() > MAX_FILE_PATH_CHARS {
                return ToolOutcome::err(format!(
                    "Invalid 'path' argument: exceeds maximum length of {MAX_FILE_PATH_CHARS} characters."
                ));
            }

            let content = match action {
                FileAction::Write | FileAction::Append => {
                    let Some(s) = args.get("content").and_then(Value::as_str) else {
                        return ToolOutcome::err(
                            "Missing or invalid 'content' argument: expected string for write/append.",
                        );
                    };
                    if s.chars().count() > MAX_FILE_WRITE_CHARS {
                        return ToolOutcome::err(format!(
                            "Invalid 'content' argument: exceeds maximum length of {MAX_FILE_WRITE_CHARS} characters."
                        ));
                    }
                    Some(s.to_string())
                }
                FileAction::Read | FileAction::List => None,
            };

            let create_dirs = match args.get("create_dirs") {
                None | Some(Value::Null) => false,
                Some(Value::Bool(b)) => *b,
                Some(_) => {
                    return ToolOutcome::err("Invalid 'create_dirs' argument: expected boolean.");
                }
            };

            let max_entries = match args.get("max_entries") {
                None | Some(Value::Null) => DEFAULT_LIST_MAX_ENTRIES,
                Some(v) => {
                    let Some(n) = v.as_u64() else {
                        return ToolOutcome::err(format!(
                            "Invalid 'max_entries' argument: expected integer between 1 and {MAX_LIST_ENTRIES}."
                        ));
                    };
                    if !(1..=MAX_LIST_ENTRIES as u64).contains(&n) {
                        return ToolOutcome::err(format!(
                            "Invalid 'max_entries' argument {n}: must be between 1 and {MAX_LIST_ENTRIES}."
                        ));
                    }
                    n as usize
                }
            };

            let path_for_task = path_trimmed.to_string();
            let join_res = tokio::task::spawn_blocking(move || {
                execute_blocking(action, path_for_task, content, create_dirs, max_entries)
            })
            .await;

            match join_res {
                Ok(Ok(payload)) => ToolOutcome::ok(payload),
                Ok(Err(msg)) => ToolOutcome::err(msg),
                Err(join_err) => {
                    tracing::error!(error = %join_err, "file_ops blocking task failed");
                    ToolOutcome::err("Internal error while executing file_ops.")
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use live_session::tool::ToolRegistry;

    use super::*;

    static NEXT_ID: AtomicU64 = AtomicU64::new(0);

    struct TempDirGuard(PathBuf);

    impl TempDirGuard {
        fn new(prefix: &str) -> Self {
            let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "gehihi-wibu-file-ops-{prefix}-{}-{id}",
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
        let tool = FileOpsTool::new();
        assert_eq!(tool.name(), FILE_OPS_TOOL_NAME);

        let decl = tool.declaration();
        assert_eq!(decl.name, FILE_OPS_TOOL_NAME);
        assert_eq!(decl.behavior, Some(FunctionBehavior::Blocking));
        assert_eq!(decl.parameters["required"], json!(["action", "path"]));
        assert_eq!(
            decl.parameters["properties"]["action"]["enum"],
            json!(["read", "write", "append", "list"])
        );
        assert_eq!(
            decl.parameters["properties"]["max_entries"]["default"],
            json!(DEFAULT_LIST_MAX_ENTRIES)
        );
        assert_eq!(tool.busy_status_text(), FILE_OPS_BUSY_STATUS_TEXT);
        assert_eq!(tool.error_notice_text(), FILE_OPS_ERROR_NOTICE_TEXT);
        assert!(tool.system_instruction().unwrap().contains("file_ops"));

        let mut reg = ToolRegistry::new();
        reg.register(tool).unwrap();
    }

    #[tokio::test]
    async fn write_append_and_read_vietnamese_utf8() {
        let dir = TempDirGuard::new("rw");
        let tool = FileOpsTool::new();

        let missing_parent = dir.0.join("nested").join("deep").join("note.txt");
        let err_no_dirs = tool
            .execute(&json!({
                "action": "write",
                "path": missing_parent.to_string_lossy(),
                "content": "Xin chào!"
            }))
            .await;
        assert!(err_no_dirs.failed);

        let write_ok = tool
            .execute(&json!({
                "action": "write",
                "path": missing_parent.to_string_lossy(),
                "content": "Xin chào, thế giới!",
                "create_dirs": true
            }))
            .await;
        assert!(!write_ok.failed);
        assert_eq!(write_ok.response["ok"], json!(true));
        assert_eq!(write_ok.response["action"], json!("write"));
        assert_eq!(
            write_ok.response["chars_written"],
            json!("Xin chào, thế giới!".chars().count())
        );

        let append_ok = tool
            .execute(&json!({
                "action": "append",
                "path": missing_parent.to_string_lossy(),
                "content": " Hôm nay trời đẹp."
            }))
            .await;
        assert!(!append_ok.failed);
        assert_eq!(append_ok.response["action"], json!("append"));

        let read_ok = tool
            .execute(&json!({
                "action": "read",
                "path": missing_parent.to_string_lossy()
            }))
            .await;
        assert!(!read_ok.failed);
        assert_eq!(read_ok.response["action"], json!("read"));
        assert_eq!(read_ok.response["truncated"], json!(false));
        assert_eq!(
            read_ok.response["content"],
            json!("Xin chào, thế giới! Hôm nay trời đẹp.")
        );
    }

    #[tokio::test]
    async fn read_truncates_utf8_safely_and_rejects_invalid_targets() {
        let dir = TempDirGuard::new("read-edges");
        let tool = FileOpsTool::new();

        let long_path = dir.0.join("long-vi.txt");
        let long_text = "ế".repeat(MAX_FILE_READ_CHARS + 500);
        fs::write(&long_path, &long_text).unwrap();

        let long_res = tool
            .execute(&json!({
                "action": "read",
                "path": long_path.to_string_lossy()
            }))
            .await;
        assert!(!long_res.failed);
        assert_eq!(long_res.response["truncated"], json!(true));
        assert_eq!(
            long_res.response["total_chars"],
            json!(MAX_FILE_READ_CHARS + 500)
        );
        assert_eq!(
            long_res.response["content"]
                .as_str()
                .unwrap()
                .chars()
                .count(),
            MAX_FILE_READ_CHARS
        );

        let big_path = dir.0.join("too-big.txt");
        let f = fs::File::create(&big_path).unwrap();
        f.set_len(MAX_FILE_READ_BYTES + 1).unwrap();
        let big_res = tool
            .execute(&json!({
                "action": "read",
                "path": big_path.to_string_lossy()
            }))
            .await;
        assert!(big_res.failed);

        let bin_path = dir.0.join("binary.bin");
        fs::write(&bin_path, [0xFFu8, 0xFE, 0x00, 0x80]).unwrap();
        let bin_res = tool
            .execute(&json!({
                "action": "read",
                "path": bin_path.to_string_lossy()
            }))
            .await;
        assert!(bin_res.failed);
        assert!(
            bin_res.response["error"]
                .as_str()
                .unwrap()
                .contains("valid UTF-8")
        );

        let dir_res = tool
            .execute(&json!({
                "action": "read",
                "path": dir.0.to_string_lossy()
            }))
            .await;
        assert!(dir_res.failed);

        let missing_res = tool
            .execute(&json!({
                "action": "read",
                "path": dir.0.join("missing.txt").to_string_lossy()
            }))
            .await;
        assert!(missing_res.failed);
    }

    #[tokio::test]
    async fn list_sorts_entries_and_respects_max_entries() {
        let dir = TempDirGuard::new("list");
        let tool = FileOpsTool::new();

        fs::write(dir.0.join("c.txt"), "123").unwrap();
        fs::write(dir.0.join("a.txt"), "1").unwrap();
        fs::create_dir(dir.0.join("b-dir")).unwrap();

        let full = tool
            .execute(&json!({
                "action": "list",
                "path": dir.0.to_string_lossy()
            }))
            .await;
        assert!(!full.failed);
        assert_eq!(full.response["total"], json!(3));
        assert_eq!(full.response["truncated"], json!(false));
        let entries = full.response["entries"].as_array().unwrap();
        assert_eq!(entries[0]["name"], json!("a.txt"));
        assert_eq!(entries[0]["kind"], json!("file"));
        assert_eq!(entries[0]["size_bytes"], json!(1));
        assert_eq!(entries[1]["name"], json!("b-dir"));
        assert_eq!(entries[1]["kind"], json!("dir"));
        assert_eq!(entries[1]["size_bytes"], Value::Null);
        assert_eq!(entries[2]["name"], json!("c.txt"));
        assert_eq!(entries[2]["size_bytes"], json!(3));

        let limited = tool
            .execute(&json!({
                "action": "list",
                "path": dir.0.to_string_lossy(),
                "max_entries": 2
            }))
            .await;
        assert!(!limited.failed);
        assert_eq!(limited.response["total"], json!(3));
        assert_eq!(limited.response["truncated"], json!(true));
        assert_eq!(limited.response["entries"].as_array().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn rejects_invalid_arguments() {
        let tool = FileOpsTool::new();
        let too_long_path = "a".repeat(MAX_FILE_PATH_CHARS + 1);
        let too_long_content = "x".repeat(MAX_FILE_WRITE_CHARS + 1);

        for bad in [
            json!({}),
            json!({ "action": "delete", "path": "/tmp/foo" }),
            json!({ "action": "read", "path": "" }),
            json!({ "action": "read", "path": "   " }),
            json!({ "action": "read", "path": "bad\0path" }),
            json!({ "action": "read", "path": too_long_path }),
            json!({ "action": "write", "path": "/tmp/foo" }),
            json!({ "action": "append", "path": "/tmp/foo", "content": 123 }),
            json!({ "action": "write", "path": "/tmp/foo", "content": too_long_content }),
            json!({ "action": "write", "path": "/tmp/foo", "content": "ok", "create_dirs": "yes" }),
            json!({ "action": "list", "path": "/tmp", "max_entries": 0 }),
            json!({ "action": "list", "path": "/tmp", "max_entries": MAX_LIST_ENTRIES + 1 }),
            json!({ "action": "list", "path": "/tmp", "max_entries": "10" }),
        ] {
            let outcome = tool.execute(&bad).await;
            assert!(outcome.failed, "expected error for {bad}");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn read_rejects_special_file_dev_zero_immediately() {
        let tool = FileOpsTool::new();
        let outcome = tool
            .execute(&json!({
                "action": "read",
                "path": "/dev/zero"
            }))
            .await;
        assert!(outcome.failed);
        assert!(
            outcome.response["error"]
                .as_str()
                .unwrap()
                .contains("not a regular file")
        );
    }
}
