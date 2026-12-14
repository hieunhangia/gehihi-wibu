use std::env;
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};

const APP_STATE_DIR: &str = "gehihi-talking-desktop-wibu";
const TOKEN_FILE_NAME: &str = "wayland_restore_token";

pub fn default_restore_token_path() -> Option<PathBuf> {
    if let Some(xdg_state) = env::var_os("XDG_STATE_HOME")
        && !xdg_state.is_empty()
    {
        return Some(
            PathBuf::from(xdg_state)
                .join(APP_STATE_DIR)
                .join(TOKEN_FILE_NAME),
        );
    }

    env::var_os("HOME")
        .filter(|home| !home.is_empty())
        .map(|home| {
            PathBuf::from(home)
                .join(".local")
                .join("state")
                .join(APP_STATE_DIR)
                .join(TOKEN_FILE_NAME)
        })
}

pub fn load_restore_token(path: &Path) -> Option<String> {
    let raw = fs::read_to_string(path).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

pub fn save_restore_token(path: &Path, token: &str) -> Result<()> {
    let trimmed = token.trim();
    if trimmed.is_empty() {
        return Ok(());
    }

    let parent = path
        .parent()
        .context("restore token path must have a parent directory")?;
    fs::create_dir_all(parent)
        .with_context(|| format!("failed to create token directory {}", parent.display()))?;

    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(TOKEN_FILE_NAME);
    let tmp_path = parent.join(format!(".{file_name}.tmp.{}.{nonce}", std::process::id()));

    {
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }

        let mut file = opts
            .open(&tmp_path)
            .with_context(|| format!("failed to create temp token file {}", tmp_path.display()))?;
        file.write_all(trimmed.as_bytes())
            .and_then(|_| file.sync_all())
            .with_context(|| format!("failed to write temp token file {}", tmp_path.display()))?;
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600))
            .with_context(|| format!("failed to set permissions on {}", tmp_path.display()))?;
    }

    fs::rename(&tmp_path, path).with_context(|| {
        format!(
            "failed to atomically rename {} to {}",
            tmp_path.display(),
            path.display()
        )
    })?;

    Ok(())
}

pub fn clear_restore_token(path: &Path) {
    if let Err(err) = fs::remove_file(path)
        && err.kind() != ErrorKind::NotFound
    {
        tracing::warn!(path = %path.display(), error = %err, "failed to clear Wayland restore token");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_test_dir(name: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        env::temp_dir().join(format!(
            "gehihi_token_store_test_{name}_{}_{nonce}",
            std::process::id()
        ))
    }

    #[test]
    fn save_reload_rotate_and_clear_token() {
        let dir = unique_test_dir("lifecycle");
        let path = dir.join("nested").join("wayland_restore_token");

        assert_eq!(load_restore_token(&path), None);

        save_restore_token(&path, "  token-alpha  \n").expect("save should succeed");
        assert_eq!(load_restore_token(&path).as_deref(), Some("token-alpha"));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        save_restore_token(&path, "token-beta").expect("overwrite/rotate should succeed");
        assert_eq!(load_restore_token(&path).as_deref(), Some("token-beta"));

        clear_restore_token(&path);
        assert_eq!(load_restore_token(&path), None);
        // Clearing an already-missing file should not panic.
        clear_restore_token(&path);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn blank_file_returns_none_and_blank_save_is_noop() {
        let dir = unique_test_dir("blank");
        let path = dir.join("wayland_restore_token");
        fs::create_dir_all(&dir).unwrap();
        fs::write(&path, "   \n\t  ").unwrap();

        assert_eq!(load_restore_token(&path), None);

        let missing = dir.join("not_created");
        save_restore_token(&missing, "   ").expect("blank token save is a clean no-op");
        assert!(!missing.exists());

        let _ = fs::remove_dir_all(&dir);
    }
}
