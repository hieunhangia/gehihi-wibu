//! OS-independent URL/application launching and native window management ports.

use std::sync::Arc;

use anyhow::{Result, bail};
#[cfg(any(target_os = "linux", test))]
use serde_json::Value;

#[cfg(any(target_os = "linux", target_os = "windows"))]
const REDACTED_CHILD_ENV_VARS: &[&str] = &["GEMINI_API_KEY", "TAVILY_API_KEY", "VLM_API_KEY"];

pub const MAX_URL_CHARS: usize = 2_048;
pub const MAX_APP_CHARS: usize = 256;
pub const MAX_APP_ARGS: usize = 16;
pub const MAX_APP_ARG_CHARS: usize = 512;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowInfo {
    pub id: String,
    pub title: String,
    pub app_id: String,
    pub is_focused: bool,
}

/// Validates and trims an `http://` or `https://` URL before handing it to the OS opener.
pub fn validate_http_url(raw: &str) -> Result<String> {
    if raw.chars().any(|c| c.is_ascii_control()) {
        bail!("URL must not contain control characters or whitespace");
    }
    let url = raw.trim();
    if url.is_empty() {
        bail!("URL must not be empty");
    }
    if url.chars().count() > MAX_URL_CHARS {
        bail!("URL exceeds maximum length of {MAX_URL_CHARS} characters");
    }
    if url.chars().any(char::is_whitespace) {
        bail!("URL must not contain control characters or whitespace");
    }
    let rest = if url
        .get(..8)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("https://"))
    {
        &url[8..]
    } else if url
        .get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("http://"))
    {
        &url[7..]
    } else {
        bail!("URL must start with http:// or https://");
    };

    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    if host.is_empty() {
        bail!("URL must include a non-empty host");
    }

    Ok(url.to_string())
}

const ALLOWED_WINDOWS_SETTINGS_PAGES: &[&str] = &[
    "display",
    "sound",
    "network",
    "network-wifi",
    "bluetooth",
    "batterysaver",
    "powersleep",
    "personalization",
    "colors",
    "appsfeatures",
    "dateandtime",
    "regionlanguage",
    "privacy",
    "windowsupdate",
    "about",
    "notifications",
    "storage",
    "devices",
    "mousetouchpad",
    "typing",
    "defaultapps",
    "multitasking",
];

/// Validates a safe allowlisted `ms-settings:<page>` Windows Settings URI.
pub fn validate_windows_settings_uri(raw: &str) -> Result<String> {
    if raw.chars().any(|c| c.is_ascii_control()) {
        bail!("Settings URI must not contain control characters or whitespace");
    }
    let uri = raw.trim();
    if uri.is_empty() {
        bail!("Settings URI must not be empty");
    }
    if uri.chars().any(char::is_whitespace) {
        bail!("Settings URI must not contain control characters or whitespace");
    }
    let Some(prefix) = uri.get(..12) else {
        bail!("Settings URI must start with ms-settings:");
    };
    if !prefix.eq_ignore_ascii_case("ms-settings:") {
        bail!("Settings URI must start with ms-settings:");
    }
    let page = uri[12..].to_ascii_lowercase();
    if ALLOWED_WINDOWS_SETTINGS_PAGES.contains(&page.as_str()) {
        Ok(format!("ms-settings:{page}"))
    } else {
        bail!("Settings URI page '{page}' is not in the allowed ms-settings list");
    }
}

/// Validates either an `http://`/`https://` URL or an allowlisted `ms-settings:*` URI.
pub fn validate_open_url(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed
        .get(..12)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("ms-settings:"))
    {
        return validate_windows_settings_uri(raw);
    }
    validate_http_url(raw)
}

/// Validates and normalizes an application name/path and its argument list.
pub fn validate_launch_app(app: &str, args: &[String]) -> Result<(String, Vec<String>)> {
    if app.chars().any(|c| c.is_control() || c == '\0') {
        bail!("Application name must not contain control or NUL characters");
    }
    let app = app.trim();
    if app.is_empty() {
        bail!("Application name must not be empty");
    }
    if app.chars().count() > MAX_APP_CHARS {
        bail!("Application name exceeds maximum length of {MAX_APP_CHARS} characters");
    }
    if args.len() > MAX_APP_ARGS {
        bail!(
            "Too many application arguments: {} (max {MAX_APP_ARGS})",
            args.len()
        );
    }
    for (idx, arg) in args.iter().enumerate() {
        if arg.contains('\0') {
            bail!("Application argument at index {idx} contains a NUL character");
        }
        if arg.chars().count() > MAX_APP_ARG_CHARS {
            bail!(
                "Application argument at index {idx} exceeds maximum length of {MAX_APP_ARG_CHARS} characters"
            );
        }
    }

    Ok((app.to_string(), args.to_vec()))
}

/// Validates compositor window identifiers to prevent IPC command injection.
pub fn validate_wayland_window_id(backend: &str, id: &str) -> Result<String> {
    let id = id.trim();
    match backend {
        "hyprland" => {
            let Some(hex) = id.strip_prefix("0x") else {
                bail!("Hyprland window id must start with '0x' followed by 1..=32 hex digits");
            };
            if !(1..=32).contains(&hex.len()) || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                bail!("Hyprland window id must start with '0x' followed by 1..=32 hex digits");
            }
            Ok(id.to_string())
        }
        "sway" | "niri" => {
            if !(1..=20).contains(&id.len()) || !id.bytes().all(|b| b.is_ascii_digit()) {
                bail!("{backend} window id must contain 1..=20 ASCII digits");
            }
            Ok(id.to_string())
        }
        "wlr" => {
            let Some(digits) = id.strip_prefix("wlr-") else {
                bail!("wlr window id must match 'wlr-<1..=20 ASCII digits>'");
            };
            if !(1..=20).contains(&digits.len()) || !digits.bytes().all(|b| b.is_ascii_digit()) {
                bail!("wlr window id must match 'wlr-<1..=20 ASCII digits>'");
            }
            Ok(id.to_string())
        }
        "kwin" => {
            if !(1..=64).contains(&id.len())
                || !id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'{' | b'}'))
            {
                bail!(
                    "kwin window id must be 1..=64 chars containing only ASCII alphanumeric, '-', '_', '{{', '}}'"
                );
            }
            Ok(id.to_string())
        }
        other => bail!("Unsupported Wayland window backend '{other}'"),
    }
}

/// Parses a Win32 `HWND` encoded as decimal or `0x`/`0X` hexadecimal string.
pub fn parse_win32_hwnd_id(raw: &str) -> Result<isize> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        bail!("Window handle must not be empty");
    }
    let val = if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        if hex.is_empty() {
            bail!("Invalid hexadecimal window handle '{trimmed}'");
        }
        usize::from_str_radix(hex, 16)
            .map_err(|_| anyhow::anyhow!("Invalid hexadecimal window handle '{trimmed}'"))?
    } else {
        trimmed
            .parse::<usize>()
            .map_err(|_| anyhow::anyhow!("Invalid decimal window handle '{trimmed}'"))?
    };
    if val == 0 {
        bail!("Window handle must be non-zero");
    }
    Ok(val as isize)
}

/// Returns `true` only when `app` is a safe bare command or desktop ID for shell/launcher fallbacks.
pub(crate) fn is_safe_launcher_fallback_name(app: &str) -> bool {
    if app.is_empty() || app.starts_with('-') || app.contains("..") {
        return false;
    }
    app.chars().all(|c| {
        !c.is_control()
            && !c.is_whitespace()
            && !matches!(c, '/' | '\\' | ':')
            && (c.is_alphanumeric() || matches!(c, '.' | '_' | '-'))
    })
}

#[cfg(any(target_os = "linux", test))]
pub(crate) fn parse_hyprland_clients(json_str: &str) -> Result<Vec<WindowInfo>> {
    let val: Value = serde_json::from_str(json_str)?;
    let Some(arr) = val.as_array() else {
        bail!("Expected JSON array from hyprctl clients");
    };

    let mut windows = Vec::with_capacity(arr.len());
    for obj in arr {
        let Some(address) = obj.get("address").and_then(Value::as_str) else {
            continue;
        };
        let address = address.trim();
        if address.is_empty() {
            continue;
        }
        let title = obj
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let app_id = obj
            .get("class")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .or_else(|| obj.get("initialClass").and_then(Value::as_str))
            .unwrap_or("")
            .to_string();
        let is_focused = obj.get("focusHistoryID").and_then(Value::as_i64) == Some(0);

        windows.push(WindowInfo {
            id: address.to_string(),
            title,
            app_id,
            is_focused,
        });
    }

    Ok(windows)
}

#[cfg(any(target_os = "linux", test))]
fn collect_sway_windows(node: &Value, out: &mut Vec<WindowInfo>) {
    let node_type = node.get("type").and_then(Value::as_str).unwrap_or("");
    if matches!(node_type, "con" | "floating_con") {
        let has_pid = node.get("pid").is_some_and(|v| !v.is_null());
        let has_app_id = node.get("app_id").and_then(Value::as_str).is_some();
        let has_win_props = node
            .get("window_properties")
            .is_some_and(Value::is_object);
        let id_opt = node
            .get("id")
            .and_then(|v| v.as_i64().map(|n| n.to_string()).or_else(|| v.as_u64().map(|n| n.to_string())));

        if (has_pid || has_app_id || has_win_props)
            && let Some(id) = id_opt
        {
            let title = node
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let app_id = node
                .get("app_id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    node.get("window_properties")
                        .and_then(|wp| wp.get("class"))
                        .and_then(Value::as_str)
                })
                .unwrap_or("")
                .to_string();
            let is_focused = node.get("focused").and_then(Value::as_bool) == Some(true);

            out.push(WindowInfo {
                id,
                title,
                app_id,
                is_focused,
            });
        }
    }

    for key in ["nodes", "floating_nodes"] {
        if let Some(children) = node.get(key).and_then(Value::as_array) {
            for child in children {
                collect_sway_windows(child, out);
            }
        }
    }
}

#[cfg(any(target_os = "linux", test))]
pub(crate) fn parse_sway_tree(json_str: &str) -> Result<Vec<WindowInfo>> {
    let root: Value = serde_json::from_str(json_str)?;
    let mut windows = Vec::new();
    collect_sway_windows(&root, &mut windows);
    Ok(windows)
}

#[cfg(any(target_os = "linux", test))]
pub(crate) fn parse_niri_windows(json_str: &str) -> Result<Vec<WindowInfo>> {
    let val: Value = serde_json::from_str(json_str)?;
    let Some(arr) = val.as_array() else {
        bail!("Expected JSON array from niri msg -j windows");
    };

    let mut windows = Vec::with_capacity(arr.len());
    for obj in arr {
        let Some(id) = obj
            .get("id")
            .and_then(|v| v.as_i64().map(|n| n.to_string()).or_else(|| v.as_u64().map(|n| n.to_string())))
        else {
            continue;
        };
        let title = obj
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let app_id = obj
            .get("app_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let is_focused = obj.get("is_focused").and_then(Value::as_bool) == Some(true);

        windows.push(WindowInfo {
            id,
            title,
            app_id,
            is_focused,
        });
    }

    Ok(windows)
}

pub trait TargetOpenerPort: Send + Sync {
    fn open_url(&self, url: &str) -> Result<()>;
    fn launch_app(&self, app: &str, args: &[String]) -> Result<()>;
}

pub trait WindowControlPort: Send + Sync {
    fn list_windows(&self) -> Result<Vec<WindowInfo>>;
    fn focus_window(&self, id: &str) -> Result<()>;
    fn close_window(&self, id: &str) -> Result<()>;
}

#[cfg(target_os = "linux")]
mod linux_impl {
    use std::env;
    use std::io::ErrorKind;
    use std::process::{Command, Stdio};

    use anyhow::{Context, Result, bail};

    use super::super::wayland_window::{
        GNOME_UNSUPPORTED_MSG, KWinWindowControl, LazyWlrForeignToplevel, LinuxWindowBackendKind,
        probe_wlr_foreign_toplevel, select_linux_window_backend,
    };
    use super::{
        REDACTED_CHILD_ENV_VARS, TargetOpenerPort, WindowControlPort, WindowInfo,
        is_safe_launcher_fallback_name, parse_hyprland_clients, parse_niri_windows,
        parse_sway_tree, validate_http_url, validate_launch_app, validate_wayland_window_id,
    };

    fn detect_window_backend() -> LinuxWindowBackendKind {
        let has_non_empty = |key: &str| env::var(key).ok().is_some_and(|v| !v.trim().is_empty());
        let has_hyprland = has_non_empty("HYPRLAND_INSTANCE_SIGNATURE");
        let has_sway = has_non_empty("SWAYSOCK");
        let has_niri = has_non_empty("NIRI_SOCKET");
        let desktop_env = env::var("XDG_CURRENT_DESKTOP")
            .ok()
            .filter(|v| !v.trim().is_empty());

        let has_wlr_foreign_toplevel = if has_hyprland || has_sway || has_niri {
            false
        } else {
            let is_kde = desktop_env.as_deref().is_some_and(|val| {
                val.split(':').any(|tok| {
                    let t = tok.trim().to_ascii_lowercase();
                    t == "kde" || t.contains("plasma")
                })
            });
            if is_kde {
                false
            } else {
                probe_wlr_foreign_toplevel()
            }
        };

        select_linux_window_backend(
            has_hyprland,
            has_sway,
            has_niri,
            desktop_env.as_deref(),
            has_wlr_foreign_toplevel,
        )
    }

    fn spawn_detached(program: &str, args: &[String]) -> std::io::Result<()> {
        let mut cmd = Command::new(program);
        for key in REDACTED_CHILD_ENV_VARS {
            cmd.env_remove(key);
        }
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(|_| ())
    }

    fn run_command_stdout(program: &str, args: &[&str]) -> Result<String> {
        let output = Command::new(program)
            .args(args)
            .output()
            .with_context(|| format!("Failed to execute '{program}'"))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            bail!(
                "'{program}' failed with status {}: {}",
                output.status,
                stderr.trim()
            );
        }
        String::from_utf8(output.stdout)
            .with_context(|| format!("'{program}' produced non-UTF-8 output"))
    }

    fn run_command_checked(program: &str, args: &[String]) -> Result<()> {
        let output = Command::new(program)
            .args(args)
            .output()
            .with_context(|| format!("Failed to execute '{program}'"))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            bail!(
                "'{program}' failed with status {}: {}",
                output.status,
                stderr.trim()
            );
        }
        Ok(())
    }

    pub struct LinuxTargetOpener;

    impl TargetOpenerPort for LinuxTargetOpener {
        fn open_url(&self, url: &str) -> Result<()> {
            if super::validate_windows_settings_uri(url).is_ok() {
                bail!("ms-settings: URIs are only supported on Windows");
            }
            let url = validate_http_url(url)?;
            spawn_detached("xdg-open", &[url])
                .context("Failed to launch URL via xdg-open")
        }

        fn launch_app(&self, app: &str, args: &[String]) -> Result<()> {
            let (app, args) = validate_launch_app(app, args)?;
            match spawn_detached(&app, &args) {
                Ok(()) => Ok(()),
                Err(err)
                    if err.kind() == ErrorKind::NotFound
                        && args.is_empty()
                        && is_safe_launcher_fallback_name(&app) =>
                {
                    spawn_detached("gtk-launch", &[app])
                        .context("Failed to launch application via gtk-launch fallback")
                }
                Err(err) => Err(err).with_context(|| format!("Failed to launch '{app}'")),
            }
        }
    }

    pub struct LinuxWindowControl {
        wlr: LazyWlrForeignToplevel,
        kwin: KWinWindowControl,
    }

    impl LinuxWindowControl {
        pub fn new() -> Self {
            Self {
                wlr: LazyWlrForeignToplevel::new(),
                kwin: KWinWindowControl,
            }
        }
    }

    impl WindowControlPort for LinuxWindowControl {
        fn list_windows(&self) -> Result<Vec<WindowInfo>> {
            match detect_window_backend() {
                LinuxWindowBackendKind::Hyprland => {
                    let json = run_command_stdout("hyprctl", &["clients", "-j"])?;
                    parse_hyprland_clients(&json)
                }
                LinuxWindowBackendKind::Sway => {
                    let json = run_command_stdout("swaymsg", &["-t", "get_tree"])?;
                    parse_sway_tree(&json)
                }
                LinuxWindowBackendKind::Niri => {
                    let json = run_command_stdout("niri", &["msg", "-j", "windows"])?;
                    parse_niri_windows(&json)
                }
                LinuxWindowBackendKind::KWin => self.kwin.list_windows(),
                LinuxWindowBackendKind::WlrForeignToplevel => self.wlr.list_windows(),
                LinuxWindowBackendKind::GnomeUnsupported => bail!("{GNOME_UNSUPPORTED_MSG}"),
                LinuxWindowBackendKind::Unknown => bail!(
                    "No supported native Wayland compositor detected (supported: Hyprland, Sway, Niri, KDE Plasma/KWin, or wlroots compositors with zwlr_foreign_toplevel_manager_v1)"
                ),
            }
        }

        fn focus_window(&self, id: &str) -> Result<()> {
            match detect_window_backend() {
                LinuxWindowBackendKind::Hyprland => {
                    let id = validate_wayland_window_id("hyprland", id)?;
                    run_command_checked(
                        "hyprctl",
                        &[
                            "dispatch".to_string(),
                            "focuswindow".to_string(),
                            format!("address:{id}"),
                        ],
                    )
                }
                LinuxWindowBackendKind::Sway => {
                    let id = validate_wayland_window_id("sway", id)?;
                    run_command_checked(
                        "swaymsg",
                        &[format!("[con_id={id}]"), "focus".to_string()],
                    )
                }
                LinuxWindowBackendKind::Niri => {
                    let id = validate_wayland_window_id("niri", id)?;
                    run_command_checked(
                        "niri",
                        &[
                            "msg".to_string(),
                            "action".to_string(),
                            "focus-window".to_string(),
                            "--id".to_string(),
                            id,
                        ],
                    )
                }
                LinuxWindowBackendKind::KWin => self.kwin.focus_window(id),
                LinuxWindowBackendKind::WlrForeignToplevel => self.wlr.focus_window(id),
                LinuxWindowBackendKind::GnomeUnsupported => bail!("{GNOME_UNSUPPORTED_MSG}"),
                LinuxWindowBackendKind::Unknown => bail!(
                    "No supported native Wayland compositor detected (supported: Hyprland, Sway, Niri, KDE Plasma/KWin, or wlroots compositors with zwlr_foreign_toplevel_manager_v1)"
                ),
            }
        }

        fn close_window(&self, id: &str) -> Result<()> {
            match detect_window_backend() {
                LinuxWindowBackendKind::Hyprland => {
                    let id = validate_wayland_window_id("hyprland", id)?;
                    run_command_checked(
                        "hyprctl",
                        &[
                            "dispatch".to_string(),
                            "closewindow".to_string(),
                            format!("address:{id}"),
                        ],
                    )
                }
                LinuxWindowBackendKind::Sway => {
                    let id = validate_wayland_window_id("sway", id)?;
                    run_command_checked(
                        "swaymsg",
                        &[format!("[con_id={id}]"), "kill".to_string()],
                    )
                }
                LinuxWindowBackendKind::Niri => {
                    let id = validate_wayland_window_id("niri", id)?;
                    run_command_checked(
                        "niri",
                        &[
                            "msg".to_string(),
                            "action".to_string(),
                            "close-window".to_string(),
                            "--id".to_string(),
                            id,
                        ],
                    )
                }
                LinuxWindowBackendKind::KWin => self.kwin.close_window(id),
                LinuxWindowBackendKind::WlrForeignToplevel => self.wlr.close_window(id),
                LinuxWindowBackendKind::GnomeUnsupported => bail!("{GNOME_UNSUPPORTED_MSG}"),
                LinuxWindowBackendKind::Unknown => bail!(
                    "No supported native Wayland compositor detected (supported: Hyprland, Sway, Niri, KDE Plasma/KWin, or wlroots compositors with zwlr_foreign_toplevel_manager_v1)"
                ),
            }
        }
    }
}

#[cfg(target_os = "windows")]
mod windows_impl {
    use std::ffi::OsStr;
    use std::io::ErrorKind;
    use std::iter::once;
    use std::mem::size_of;
    use std::os::windows::ffi::OsStrExt;
    use std::process::{Command, Stdio};
    use std::ptr::{null, null_mut};

    use anyhow::{Context, Result, bail};
    use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM, RPC_E_CHANGED_MODE, S_FALSE, S_OK};
    use windows_sys::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
    use windows_sys::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
    };
    use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, EnumWindows, GWL_EXSTYLE, GetClassNameW, GetForegroundWindow,
        GetWindowLongW, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow,
        IsWindowVisible, PostMessageW, SW_RESTORE, SW_SHOWNORMAL, SetForegroundWindow, ShowWindow,
        WM_CLOSE, WS_EX_TOOLWINDOW,
    };

    use super::{
        REDACTED_CHILD_ENV_VARS, TargetOpenerPort, WindowControlPort, WindowInfo,
        is_safe_launcher_fallback_name, parse_win32_hwnd_id, validate_launch_app,
    };

    struct ComInitGuard {
        should_uninit: bool,
    }

    impl ComInitGuard {
        fn init_sta() -> Result<Self> {
            // SAFETY: `CoInitializeEx` with a NULL reserved pointer initializes COM on the
            // calling thread as single-threaded apartment (STA) with OLE1 DDE disabled.
            let hr = unsafe {
                CoInitializeEx(
                    null(),
                    (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
                )
            };
            if hr == S_OK || hr == S_FALSE {
                Ok(Self {
                    should_uninit: true,
                })
            } else if hr == RPC_E_CHANGED_MODE {
                Ok(Self {
                    should_uninit: false,
                })
            } else {
                bail!("CoInitializeEx failed with HRESULT {hr:#010X}");
            }
        }
    }

    impl Drop for ComInitGuard {
        fn drop(&mut self) {
            if self.should_uninit {
                // SAFETY: `should_uninit` is only true when `CoInitializeEx` returned
                // `S_OK` or `S_FALSE` on this thread, so it must be balanced once.
                unsafe {
                    CoUninitialize();
                }
            }
        }
    }

    struct ThreadInputAttachGuard {
        cur_tid: u32,
        fg_tid: u32,
        attached: bool,
    }

    impl ThreadInputAttachGuard {
        fn attach(cur_tid: u32, fg_tid: u32) -> Self {
            // SAFETY: Attaches the calling thread's input queue to the foreground thread
            // for the duration of this guard; `Drop` unconditionally detaches if attached.
            let attached = unsafe { AttachThreadInput(cur_tid, fg_tid, 1) } != 0;
            Self {
                cur_tid,
                fg_tid,
                attached,
            }
        }
    }

    impl Drop for ThreadInputAttachGuard {
        fn drop(&mut self) {
            if self.attached {
                // SAFETY: Balances the successful `AttachThreadInput(..., 1)` call in `attach`.
                unsafe {
                    AttachThreadInput(self.cur_tid, self.fg_tid, 0);
                }
            }
        }
    }

    fn to_wide_null(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(once(0)).collect()
    }

    fn shell_execute_open(target: &str) -> Result<()> {
        let _com = ComInitGuard::init_sta()?;
        let verb = to_wide_null("open");
        let file = to_wide_null(target);
        // SAFETY: `verb` and `file` are NUL-terminated UTF-16 buffers that outlive the call;
        // COM is initialized on the calling thread by `_com`.
        let ret = unsafe {
            ShellExecuteW(
                null_mut(),
                verb.as_ptr(),
                file.as_ptr(),
                null(),
                null(),
                SW_SHOWNORMAL,
            )
        };
        if (ret as isize) <= 32 {
            bail!("ShellExecuteW failed with code {}", ret as isize);
        }
        Ok(())
    }

    struct EnumState {
        foreground: HWND,
        windows: Vec<WindowInfo>,
    }

    unsafe extern "system" fn enum_windows_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: `lparam` points to the stack-allocated `EnumState` in `list_windows`.
        let state = unsafe { &mut *(lparam as *mut EnumState) };
        // SAFETY: `hwnd` is provided by `EnumWindows` during enumeration.
        if unsafe { IsWindowVisible(hwnd) } == 0 {
            return 1;
        }
        let mut cloaked: u32 = 0;
        // SAFETY: `cloaked` is a valid `u32` buffer matching `size_of::<u32>()`.
        // Non-zero HRESULT is treated as not cloaked so valid windows are not hidden.
        let dwm_hr = unsafe {
            DwmGetWindowAttribute(
                hwnd,
                DWMWA_CLOAKED as u32,
                (&mut cloaked as *mut u32).cast(),
                size_of::<u32>() as u32,
            )
        };
        if dwm_hr == 0 && cloaked != 0 {
            return 1;
        }
        // SAFETY: Queries extended window style flags for the enumerated `hwnd`.
        let ex_style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
        if (ex_style & WS_EX_TOOLWINDOW) != 0 {
            return 1;
        }
        let mut title_buf = [0u16; 512];
        // SAFETY: `title_buf` has capacity for `title_buf.len()` UTF-16 code units.
        let title_len =
            unsafe { GetWindowTextW(hwnd, title_buf.as_mut_ptr(), title_buf.len() as i32) };
        if title_len <= 0 {
            return 1;
        }
        let title_len = (title_len as usize).min(title_buf.len());
        let title = String::from_utf16_lossy(&title_buf[..title_len]);
        let mut class_buf = [0u16; 256];
        // SAFETY: `class_buf` has capacity for `class_buf.len()` UTF-16 code units.
        let class_len =
            unsafe { GetClassNameW(hwnd, class_buf.as_mut_ptr(), class_buf.len() as i32) };
        let app_id = if class_len > 0 {
            let class_len = (class_len as usize).min(class_buf.len());
            String::from_utf16_lossy(&class_buf[..class_len])
        } else {
            String::new()
        };
        state.windows.push(WindowInfo {
            id: format!("0x{:x}", hwnd as usize),
            title,
            app_id,
            is_focused: hwnd == state.foreground,
        });
        1
    }

    pub struct WindowsTargetOpener;

    impl TargetOpenerPort for WindowsTargetOpener {
        fn open_url(&self, url: &str) -> Result<()> {
            let url = super::validate_open_url(url)?;
            shell_execute_open(&url)
        }

        fn launch_app(&self, app: &str, args: &[String]) -> Result<()> {
            let (app, args) = validate_launch_app(app, args)?;
            let mut cmd = Command::new(&app);
            for key in REDACTED_CHILD_ENV_VARS {
                cmd.env_remove(key);
            }
            match cmd
                .args(&args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            {
                Ok(_) => Ok(()),
                Err(err)
                    if err.kind() == ErrorKind::NotFound
                        && args.is_empty()
                        && is_safe_launcher_fallback_name(&app) =>
                {
                    shell_execute_open(&app)
                }
                Err(err) => Err(err).with_context(|| format!("Failed to launch '{app}'")),
            }
        }
    }

    pub struct WindowsWindowControl;

    impl WindowControlPort for WindowsWindowControl {
        fn list_windows(&self) -> Result<Vec<WindowInfo>> {
            let mut state = EnumState {
                // SAFETY: `GetForegroundWindow` takes no arguments and returns an `HWND` or NULL.
                foreground: unsafe { GetForegroundWindow() },
                windows: Vec::new(),
            };
            // SAFETY: `state` remains on the stack for the synchronous `EnumWindows` call.
            unsafe {
                EnumWindows(
                    Some(enum_windows_proc),
                    (&mut state as *mut EnumState) as LPARAM,
                );
            }
            Ok(state.windows)
        }

        fn focus_window(&self, id: &str) -> Result<()> {
            let hwnd = parse_win32_hwnd_id(id)? as HWND;
            // SAFETY: `IsWindow` validates whether `hwnd` currently identifies a window.
            if unsafe { IsWindow(hwnd) } == 0 {
                bail!("Window '{id}' does not exist");
            }
            // SAFETY: `hwnd` was validated by `IsWindow` above.
            if unsafe { GetForegroundWindow() } == hwnd {
                if unsafe { IsIconic(hwnd) } != 0 {
                    unsafe {
                        ShowWindow(hwnd, SW_RESTORE);
                    }
                }
                return Ok(());
            }
            // SAFETY: Restore minimized window before requesting foreground activation.
            if unsafe { IsIconic(hwnd) } != 0 {
                unsafe {
                    ShowWindow(hwnd, SW_RESTORE);
                }
            }
            // SAFETY: `hwnd` is a valid window handle; attempt direct foreground activation first.
            if unsafe { SetForegroundWindow(hwnd) } != 0 {
                return Ok(());
            }

            // SAFETY: Query foreground and current thread IDs to attempt a guarded input attach.
            let fg = unsafe { GetForegroundWindow() };
            let fg_tid = if !fg.is_null() {
                unsafe { GetWindowThreadProcessId(fg, null_mut()) }
            } else {
                0
            };
            let cur_tid = unsafe { GetCurrentThreadId() };
            let set_ok = if fg_tid != 0 && fg_tid != cur_tid {
                let _attach = ThreadInputAttachGuard::attach(cur_tid, fg_tid);
                // SAFETY: `hwnd` is validated; input attach is reverted when `_attach` drops.
                unsafe {
                    BringWindowToTop(hwnd);
                    SetForegroundWindow(hwnd)
                }
            } else {
                // SAFETY: `hwnd` is validated; retry activation without attaching to self.
                unsafe {
                    BringWindowToTop(hwnd);
                    SetForegroundWindow(hwnd)
                }
            };
            // SAFETY: Verify whether `hwnd` actually became the foreground window.
            if set_ok == 0 && unsafe { GetForegroundWindow() } != hwnd {
                bail!(
                    "Failed to focus window '{id}' (Windows focus-stealing restriction or target window may be elevated/UIPI-protected)"
                );
            }
            Ok(())
        }

        fn close_window(&self, id: &str) -> Result<()> {
            let hwnd = parse_win32_hwnd_id(id)? as HWND;
            // SAFETY: `IsWindow` validates whether `hwnd` currently identifies a window.
            if unsafe { IsWindow(hwnd) } == 0 {
                bail!("Window '{id}' does not exist");
            }
            // SAFETY: Posts `WM_CLOSE` asynchronously to the validated window handle.
            if unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) } == 0 {
                bail!("Failed to send WM_CLOSE to window '{id}'");
            }
            Ok(())
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
mod unsupported_impl {
    use anyhow::{Result, bail};

    use super::{
        TargetOpenerPort, WindowControlPort, WindowInfo, validate_http_url, validate_launch_app,
    };

    pub struct UnsupportedTargetOpener;

    impl TargetOpenerPort for UnsupportedTargetOpener {
        fn open_url(&self, url: &str) -> Result<()> {
            validate_http_url(url)?;
            bail!("Opening URLs is only supported on native Linux Wayland and Windows");
        }

        fn launch_app(&self, app: &str, args: &[String]) -> Result<()> {
            validate_launch_app(app, args)?;
            bail!("Launching applications is only supported on native Linux Wayland and Windows");
        }
    }

    pub struct UnsupportedWindowControl;

    impl WindowControlPort for UnsupportedWindowControl {
        fn list_windows(&self) -> Result<Vec<WindowInfo>> {
            bail!("Window control is only supported on native Linux Wayland and Windows");
        }

        fn focus_window(&self, _id: &str) -> Result<()> {
            bail!("Window control is only supported on native Linux Wayland and Windows");
        }

        fn close_window(&self, _id: &str) -> Result<()> {
            bail!("Window control is only supported on native Linux Wayland and Windows");
        }
    }
}

pub fn create_platform_target_opener() -> Arc<dyn TargetOpenerPort> {
    #[cfg(target_os = "linux")]
    {
        Arc::new(linux_impl::LinuxTargetOpener)
    }
    #[cfg(target_os = "windows")]
    {
        Arc::new(windows_impl::WindowsTargetOpener)
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        Arc::new(unsupported_impl::UnsupportedTargetOpener)
    }
}

pub fn create_platform_window_control() -> Arc<dyn WindowControlPort> {
    #[cfg(target_os = "linux")]
    {
        Arc::new(linux_impl::LinuxWindowControl::new())
    }
    #[cfg(target_os = "windows")]
    {
        Arc::new(windows_impl::WindowsWindowControl)
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        Arc::new(unsupported_impl::UnsupportedWindowControl)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_http_url_accepts_valid_and_rejects_invalid() {
        assert_eq!(
            validate_http_url("  https://example.com/path?a=1#h  ").unwrap(),
            "https://example.com/path?a=1#h"
        );
        assert_eq!(
            validate_http_url("HTTP://localhost:8080").unwrap(),
            "HTTP://localhost:8080"
        );
        assert_eq!(
            validate_http_url("Https://Example.COM/foo").unwrap(),
            "Https://Example.COM/foo"
        );

        let too_long = format!("https://example.com/{}", "a".repeat(MAX_URL_CHARS));
        for bad in [
            "",
            "   ",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "ftp://example.com",
            "https://",
            "http:///path",
            "https://?a=1",
            "https://#frag",
            "https://ex ample.com",
            "https://a.com\n",
            "https://a.com\r\nb",
            "https://a.com\0",
            too_long.as_str(),
        ] {
            assert!(validate_http_url(bad).is_err(), "expected error for {bad:?}");
        }
    }

    #[test]
    fn validate_windows_settings_uri_and_open_url_enforce_allowlist() {
        assert_eq!(
            validate_windows_settings_uri("  MS-SETTINGS:Display  ").unwrap(),
            "ms-settings:display"
        );
        assert_eq!(
            validate_open_url("ms-settings:sound").unwrap(),
            "ms-settings:sound"
        );
        assert_eq!(
            validate_open_url("https://example.com").unwrap(),
            "https://example.com"
        );

        for bad in [
            "ms-settings:",
            "ms-settings:developers",
            "ms-settings:../../bad",
            "ms-settings:display?foo=1",
            "ms-settings:display\n",
            "ms-msdt:/id PCWDiagnostic",
            "search-ms:query=secret",
            "file:///etc/passwd",
            "javascript:alert(1)",
        ] {
            assert!(
                validate_open_url(bad).is_err(),
                "expected validate_open_url error for {bad:?}"
            );
        }
    }

    #[test]
    fn validate_launch_app_checks_app_and_args() {
        let (app, args) =
            validate_launch_app("  firefox  ", &["--new-tab".to_string()]).unwrap();
        assert_eq!(app, "firefox");
        assert_eq!(args, vec!["--new-tab"]);

        assert!(validate_launch_app("", &[]).is_err());
        assert!(validate_launch_app("   ", &[]).is_err());
        assert!(validate_launch_app("app\n", &[]).is_err());
        assert!(validate_launch_app("app\0", &[]).is_err());
        assert!(validate_launch_app(&"a".repeat(MAX_APP_CHARS + 1), &[]).is_err());

        let too_many_args: Vec<String> = (0..=MAX_APP_ARGS).map(|i| format!("arg{i}")).collect();
        assert!(validate_launch_app("app", &too_many_args).is_err());
        assert!(validate_launch_app("app", &["ok\0bad".to_string()]).is_err());
        assert!(
            validate_launch_app("app", &["x".repeat(MAX_APP_ARG_CHARS + 1)]).is_err()
        );
    }

    #[test]
    fn is_safe_launcher_fallback_name_accepts_app_ids_and_rejects_unsafe_inputs() {
        for ok in ["firefox", "org.mozilla.firefox", "notepad", "my-app_2"] {
            assert!(
                is_safe_launcher_fallback_name(ok),
                "expected safe fallback name for {ok:?}"
            );
        }
        for bad in [
            "",
            "-x",
            "--help",
            "file:///etc/passwd",
            "ms-msdt:/id",
            r"C:\Windows\cmd.exe",
            r"\\server\share\a.exe",
            "../evil",
            "foo/bar",
            "a b",
            "app\tname",
            "app\n",
            "foo;bar",
        ] {
            assert!(
                !is_safe_launcher_fallback_name(bad),
                "expected unsafe fallback name rejection for {bad:?}"
            );
        }
    }

    #[test]
    fn validate_wayland_window_id_blocks_injection() {
        assert_eq!(
            validate_wayland_window_id("hyprland", " 0x55a1b2c3 ").unwrap(),
            "0x55a1b2c3"
        );
        assert!(validate_wayland_window_id("hyprland", "0x").is_err());
        assert!(validate_wayland_window_id("hyprland", "55a1b2c3").is_err());
        assert!(validate_wayland_window_id("hyprland", "0x123; exec rm").is_err());
        assert!(validate_wayland_window_id("hyprland", &format!("0x{}", "a".repeat(33))).is_err());

        assert_eq!(validate_wayland_window_id("sway", " 42 ").unwrap(), "42");
        assert_eq!(validate_wayland_window_id("niri", "999").unwrap(), "999");
        assert!(validate_wayland_window_id("sway", "12] kill").is_err());
        assert!(validate_wayland_window_id("niri", "12] kill").is_err());
        assert!(validate_wayland_window_id("sway", "").is_err());
        assert!(validate_wayland_window_id("niri", &"1".repeat(21)).is_err());

        assert_eq!(validate_wayland_window_id("wlr", "wlr-1").unwrap(), "wlr-1");
        assert_eq!(
            validate_wayland_window_id("wlr", " wlr-42 ").unwrap(),
            "wlr-42"
        );
        assert!(validate_wayland_window_id("wlr", "wlr-").is_err());
        assert!(validate_wayland_window_id("wlr", "42").is_err());
        assert!(validate_wayland_window_id("wlr", "wlr-abc").is_err());
        assert!(validate_wayland_window_id("wlr", "wlr-1;kill").is_err());
        assert!(validate_wayland_window_id("wlr", &format!("wlr-{}", "1".repeat(21))).is_err());

        assert_eq!(
            validate_wayland_window_id("kwin", "{550e8400-e29b-41d4-a716-446655440000}").unwrap(),
            "{550e8400-e29b-41d4-a716-446655440000}"
        );
        assert_eq!(
            validate_wayland_window_id("kwin", "win_123").unwrap(),
            "win_123"
        );
        assert!(validate_wayland_window_id("kwin", "").is_err());
        assert!(validate_wayland_window_id("kwin", "win\"id").is_err());
        assert!(validate_wayland_window_id("kwin", "win;id").is_err());
        assert!(validate_wayland_window_id("kwin", "win\nid").is_err());
        assert!(validate_wayland_window_id("kwin", "win id").is_err());
        assert!(validate_wayland_window_id("kwin", &"a".repeat(65)).is_err());

        assert!(validate_wayland_window_id("unknown", "123").is_err());
    }

    #[test]
    fn parse_win32_hwnd_id_supports_hex_and_decimal() {
        assert_eq!(parse_win32_hwnd_id("0x1a2b").unwrap(), 0x1a2b);
        assert_eq!(parse_win32_hwnd_id(" 0XFF ").unwrap(), 0xff);
        assert_eq!(parse_win32_hwnd_id("12345").unwrap(), 12345);
        assert!(parse_win32_hwnd_id("0").is_err());
        assert!(parse_win32_hwnd_id("0x0").is_err());
        assert!(parse_win32_hwnd_id("0x").is_err());
        assert!(parse_win32_hwnd_id("").is_err());
        assert!(parse_win32_hwnd_id("abc").is_err());
    }

    #[test]
    fn parse_hyprland_clients_extracts_fields_and_fallbacks() {
        let json = r#"[
            {"address": "0x111", "title": "Editor", "class": "code", "initialClass": "Code", "focusHistoryID": 0},
            {"address": "0x222", "title": "Browser", "class": "", "initialClass": "firefox", "focusHistoryID": 1},
            {"address": "", "title": "Ignored"},
            {"title": "Missing address"}
        ]"#;
        let wins = parse_hyprland_clients(json).unwrap();
        assert_eq!(
            wins,
            vec![
                WindowInfo {
                    id: "0x111".to_string(),
                    title: "Editor".to_string(),
                    app_id: "code".to_string(),
                    is_focused: true,
                },
                WindowInfo {
                    id: "0x222".to_string(),
                    title: "Browser".to_string(),
                    app_id: "firefox".to_string(),
                    is_focused: false,
                },
            ]
        );
    }

    #[test]
    fn parse_sway_tree_traverses_nested_and_floating_nodes() {
        let json = r#"{
            "id": 1,
            "type": "root",
            "nodes": [
                {
                    "id": 2,
                    "type": "output",
                    "nodes": [
                        {
                            "id": 3,
                            "type": "workspace",
                            "nodes": [
                                {
                                    "id": 10,
                                    "type": "con",
                                    "name": "Split Container",
                                    "nodes": [
                                        {
                                            "id": 11,
                                            "type": "con",
                                            "name": "Terminal",
                                            "pid": 1234,
                                            "app_id": "foot",
                                            "focused": true
                                        }
                                    ]
                                }
                            ],
                            "floating_nodes": [
                                {
                                    "id": 22,
                                    "type": "floating_con",
                                    "name": "Legacy App",
                                    "window_properties": {"class": "XTerm"},
                                    "focused": false
                                }
                            ]
                        }
                    ]
                }
            ]
        }"#;
        let wins = parse_sway_tree(json).unwrap();
        assert_eq!(
            wins,
            vec![
                WindowInfo {
                    id: "11".to_string(),
                    title: "Terminal".to_string(),
                    app_id: "foot".to_string(),
                    is_focused: true,
                },
                WindowInfo {
                    id: "22".to_string(),
                    title: "Legacy App".to_string(),
                    app_id: "XTerm".to_string(),
                    is_focused: false,
                },
            ]
        );
    }

    #[test]
    fn parse_niri_windows_extracts_windows() {
        let json = r#"[
            {"id": 7, "title": "Docs", "app_id": "org.mozilla.firefox", "is_focused": true},
            {"id": 8, "title": null, "app_id": null, "is_focused": false},
            {"title": "No id"}
        ]"#;
        let wins = parse_niri_windows(json).unwrap();
        assert_eq!(
            wins,
            vec![
                WindowInfo {
                    id: "7".to_string(),
                    title: "Docs".to_string(),
                    app_id: "org.mozilla.firefox".to_string(),
                    is_focused: true,
                },
                WindowInfo {
                    id: "8".to_string(),
                    title: "".to_string(),
                    app_id: "".to_string(),
                    is_focused: false,
                },
            ]
        );
    }
}
