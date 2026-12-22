//! Native Linux Wayland typing and control backend using `xdg-desktop-portal` v2
//! (`org.freedesktop.portal.RemoteDesktop` + `ConnectToEIS` via `reis`, with optional `org.freedesktop.portal.Clipboard`).

use std::collections::HashMap;
use std::env;
use std::io::{ErrorKind, Read, Write};
use std::os::fd::OwnedFd;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use futures_util::StreamExt;
use tokio::runtime::Builder;
use tokio::sync::{Mutex as AsyncMutex, mpsc, oneshot};
use zbus::zvariant::{OwnedFd as ZOwnedFd, OwnedObjectPath, OwnedValue, Str, Value};
use zbus::{Connection, Proxy};

use crate::token_store::{clear_restore_token, load_restore_token, save_restore_token};
use crate::typing::wayland_eis::{EisClient, PortalStreamInfo};
use crate::typing::wayland_wlr::{
    WaylandBackendKind, WaylandWlrSession, probe_wayland_protocols, select_wayland_backend,
};
use crate::typing::{
    ClipboardPasteTyper, ClipboardPort, DEFAULT_PASTE_RESTORE_DELAY, KeyCombo, KeyboardPort,
    PasteShortcut, TextTyper, TypeTextResult, send_key_combo_with, validate_printable_text,
};
#[cfg(feature = "control")]
use crate::control::wayland_pw::PipeWireSnapshotReceiver;
#[cfg(feature = "control")]
use crate::control::{
    DEFAULT_DRAG_STEPS, MouseButton, NormalizedPoint, PointerPort, ScreenSnapshot,
    ScreenSnapshotPort, ScrollDirection, run_click_with, run_drag_with, validate_scroll_ticks,
};
#[cfg(feature = "control")]
use crate::screen::frame::encode_frame_jpeg;

const PORTAL_BUS: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const REMOTE_DESKTOP_IFACE: &str = "org.freedesktop.portal.RemoteDesktop";
const CLIPBOARD_IFACE: &str = "org.freedesktop.portal.Clipboard";
const REQUEST_IFACE: &str = "org.freedesktop.portal.Request";
const SESSION_IFACE: &str = "org.freedesktop.portal.Session";

const PORTAL_DEVICE_KEYBOARD: u32 = 1;
#[cfg(feature = "control")]
const PORTAL_DEVICE_POINTER: u32 = 2;
#[cfg(feature = "control")]
pub(crate) const SCREENCAST_IFACE: &str = "org.freedesktop.portal.ScreenCast";
pub(crate) const PORTAL_PERSIST_UNTIL_REVOKED: u32 = 2;

pub(crate) const ADVERTISED_TEXT_MIMES: &[&str] = &[
    "text/plain;charset=utf-8",
    "text/plain",
    "UTF8_STRING",
    "STRING",
];

pub(crate) const MAX_CLIPBOARD_BYTES: usize = 16 * 1024 * 1024;
pub(crate) const DEFAULT_CLIPBOARD_TIMEOUT: Duration = Duration::from_secs(5);
pub(crate) const DEFAULT_PORTAL_START_TIMEOUT: Duration = Duration::from_secs(60);
pub(crate) const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const SESSION_CLOSE_TIMEOUT: Duration = Duration::from_secs(2);
pub(crate) const TRANSFER_WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const SELECTION_WRITE_DONE_TIMEOUT: Duration = Duration::from_secs(2);
const KEY_HOLD_DELAY: Duration = Duration::from_millis(10);
const CLIPBOARD_UNSUPPORTED_MSG: &str =
    "Wayland portal clipboard is not supported or not granted by the active compositor portal";
#[cfg(feature = "control")]
const POINTER_SETTLE_DELAY: Duration = Duration::from_millis(20);
#[cfg(feature = "control")]
const POINTER_HOLD_DELAY: Duration = Duration::from_millis(15);
#[cfg(feature = "control")]
const DOUBLE_CLICK_GAP: Duration = Duration::from_millis(50);
#[cfg(feature = "control")]
const DRAG_STEP_DELAY: Duration = Duration::from_millis(15);
#[cfg(feature = "control")]
const SNAPSHOT_TIMEOUT: Duration = Duration::from_secs(3);

const APP_STATE_DIR: &str = "gehihi-wibu";
const TYPING_TOKEN_FILE_NAME: &str = "wayland_typing_restore_token";
#[cfg(feature = "control")]
const CONTROL_TOKEN_FILE_NAME: &str = "wayland_control_restore_token";

static TOKEN_COUNTER: AtomicU64 = AtomicU64::new(1);

fn is_wayland_env(xdg_session_type: Option<&str>, wayland_display: Option<&str>) -> bool {
    let is_xdg_wayland = xdg_session_type
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("wayland"));
    let has_wayland_display = wayland_display.is_some_and(|v| !v.trim().is_empty());
    is_xdg_wayland || has_wayland_display
}

/// Returns `true` when the current process environment indicates a native Wayland session.
pub fn is_native_wayland() -> bool {
    let xdg = env::var("XDG_SESSION_TYPE").ok();
    let wayland_display = env::var("WAYLAND_DISPLAY").ok();
    is_wayland_env(xdg.as_deref(), wayland_display.as_deref())
}

pub(crate) fn restore_token_path(file_name: &str) -> Option<PathBuf> {
    if let Some(xdg_state) = env::var_os("XDG_STATE_HOME")
        && !xdg_state.is_empty()
    {
        return Some(
            PathBuf::from(xdg_state)
                .join(APP_STATE_DIR)
                .join(file_name),
        );
    }

    env::var_os("HOME")
        .filter(|home| !home.is_empty())
        .map(|home| {
            PathBuf::from(home)
                .join(".local")
                .join("state")
                .join(APP_STATE_DIR)
                .join(file_name)
        })
}

fn typing_restore_token_path() -> Option<PathBuf> {
    restore_token_path(TYPING_TOKEN_FILE_NAME)
}

#[cfg(feature = "control")]
fn control_restore_token_path() -> Option<PathBuf> {
    restore_token_path(CONTROL_TOKEN_FILE_NAME)
}

fn expected_request_path(unique_name: &str, token: &str) -> String {
    let sender = unique_name.trim_start_matches(':').replace('.', "_");
    format!("/org/freedesktop/portal/desktop/request/{sender}/{token}")
}

pub(crate) fn next_portal_token(prefix: &str) -> String {
    let seq = TOKEN_COUNTER.fetch_add(1, Ordering::Relaxed);
    let sanitized: String = prefix
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
        .collect();
    format!("{sanitized}_{}_{seq}", std::process::id())
}

fn unwrap_value<'a>(mut val: &'a Value<'a>) -> &'a Value<'a> {
    while let Value::Value(inner) = val {
        val = inner.as_ref();
    }
    val
}

fn extract_bool_value(owned: &OwnedValue) -> bool {
    let val: &Value<'_> = owned;
    matches!(unwrap_value(val), Value::Bool(true))
}

pub(crate) fn extract_string_value(owned: &OwnedValue) -> Option<String> {
    let val: &Value<'_> = owned;
    match unwrap_value(val) {
        Value::Str(s) => Some(s.as_str().to_string()),
        Value::ObjectPath(p) => Some(p.as_str().to_string()),
        _ => None,
    }
}

fn extract_string_array(val: &Value<'_>) -> Option<Vec<String>> {
    match unwrap_value(val) {
        Value::Array(arr) => {
            let mut out = Vec::with_capacity(arr.len());
            for item in arr.iter() {
                if let Value::Str(s) = unwrap_value(item) {
                    out.push(s.as_str().to_string());
                }
            }
            Some(out)
        }
        _ => None,
    }
}

fn extract_portal_mime_types(owned: &OwnedValue) -> Vec<String> {
    let val: &Value<'_> = owned;
    match unwrap_value(val) {
        Value::Structure(s) => s
            .fields()
            .first()
            .and_then(extract_string_array)
            .unwrap_or_default(),
        other => extract_string_array(other).unwrap_or_default(),
    }
}

#[cfg(feature = "control")]
pub(crate) fn parse_portal_streams(owned: &OwnedValue) -> Option<PortalStreamInfo> {
    let val: &Value<'_> = owned;
    let Value::Array(arr) = unwrap_value(val) else {
        return None;
    };
    let first = arr.iter().next()?;
    let Value::Structure(s) = unwrap_value(first) else {
        return None;
    };
    let fields = s.fields();
    let node_id = match unwrap_value(fields.first()?) {
        Value::U32(id) => *id,
        _ => return None,
    };

    let (logical_size, position, mapping_id) = match fields.get(1).map(unwrap_value) {
        Some(Value::Dict(dict)) => {
            let logical_size = dict
                .get::<Str<'_>, Value<'_>>(&Str::from("size"))
                .ok()
                .flatten()
                .and_then(|size_val| {
                    let Value::Structure(sz) = unwrap_value(&size_val) else {
                        return None;
                    };
                    let sz_fields = sz.fields();
                    let w = match unwrap_value(sz_fields.first()?) {
                        Value::I32(v) if *v > 0 => *v as u32,
                        Value::U32(v) if *v > 0 => *v,
                        _ => return None,
                    };
                    let h = match unwrap_value(sz_fields.get(1)?) {
                        Value::I32(v) if *v > 0 => *v as u32,
                        Value::U32(v) if *v > 0 => *v,
                        _ => return None,
                    };
                    Some((w, h))
                });

            let position = dict
                .get::<Str<'_>, Value<'_>>(&Str::from("position"))
                .ok()
                .flatten()
                .and_then(|pos_val| {
                    let Value::Structure(pos) = unwrap_value(&pos_val) else {
                        return None;
                    };
                    let pos_fields = pos.fields();
                    let x = match unwrap_value(pos_fields.first()?) {
                        Value::I32(v) => *v,
                        _ => return None,
                    };
                    let y = match unwrap_value(pos_fields.get(1)?) {
                        Value::I32(v) => *v,
                        _ => return None,
                    };
                    Some((x, y))
                });

            let mapping_id = dict
                .get::<Str<'_>, Value<'_>>(&Str::from("mapping_id"))
                .ok()
                .flatten()
                .and_then(|mid_val| match unwrap_value(&mid_val) {
                    Value::Str(s) if !s.as_str().is_empty() => Some(s.as_str().to_string()),
                    _ => None,
                });

            (logical_size, position, mapping_id)
        }
        _ => (None, None, None),
    };

    Some(PortalStreamInfo {
        node_id,
        logical_size,
        position,
        mapping_id,
    })
}

pub(crate) fn select_preferred_text_mime(available: &[String]) -> Option<&str> {
    for &preferred in ADVERTISED_TEXT_MIMES {
        if let Some(found) = available.iter().find(|m| m.as_str() == preferred) {
            return Some(found.as_str());
        }
    }
    available
        .iter()
        .find(|m| m.starts_with("text/plain"))
        .map(|m| m.as_str())
}

pub(crate) fn decode_clipboard_bytes(mime: &str, bytes: &[u8]) -> String {
    if mime == "STRING" {
        bytes.iter().map(|&b| char::from(b)).collect()
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    }
}

fn read_bounded_bytes<R: Read>(mut reader: R, max_bytes: usize) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut chunk = [0u8; 64 * 1024];

    loop {
        match reader.read(&mut chunk) {
            Ok(0) => return Ok(out),
            Ok(n) => {
                if out.len().saturating_add(n) > max_bytes {
                    bail!("clipboard payload exceeds maximum size of {max_bytes} bytes");
                }
                out.extend_from_slice(&chunk[..n]);
            }
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(err) => return Err(err).context("failed reading clipboard stream"),
        }
    }
}

fn write_all_bytes<W: Write>(mut writer: W, payload: &[u8]) -> Result<()> {
    let mut written = 0usize;
    while written < payload.len() {
        match writer.write(&payload[written..]) {
            Ok(0) => {
                return Err(std::io::Error::new(
                    ErrorKind::WriteZero,
                    "write returned 0 bytes before payload finished",
                )
                .into());
            }
            Ok(n) => written += n,
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(err) => return Err(err).context("failed writing clipboard stream"),
        }
    }

    loop {
        match writer.flush() {
            Ok(()) => return Ok(()),
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(err) => return Err(err).context("failed flushing clipboard stream"),
        }
    }
}

pub(crate) async fn read_owned_fd_with_timeout(
    fd: OwnedFd,
    timeout: Duration,
    max_bytes: usize,
) -> Result<Vec<u8>> {
    let join = tokio::task::spawn_blocking(move || {
        let file = std::fs::File::from(fd);
        read_bounded_bytes(file, max_bytes)
    });

    tokio::time::timeout(timeout, join)
        .await
        .context("timed out reading clipboard fd")?
        .context("clipboard fd reader task panicked")?
}

pub(crate) async fn write_owned_fd_with_timeout(
    fd: OwnedFd,
    payload: Vec<u8>,
    timeout: Duration,
) -> Result<()> {
    let join = tokio::task::spawn_blocking(move || {
        let mut file = std::fs::File::from(fd);
        let res = write_all_bytes(&mut file, &payload);
        // Explicitly close the write end so the peer observes EOF before SelectionWriteDone.
        drop(file);
        res
    });

    tokio::time::timeout(timeout, join)
        .await
        .context("timed out writing clipboard fd")?
        .context("clipboard fd writer task panicked")?
}

#[derive(Default)]
struct ClipboardState {
    owned_text: Option<String>,
    session_is_owner: bool,
    available_mimes: Vec<String>,
}

enum PortalCommand {
    KeyboardKeycode {
        keycode: u32,
        pressed: bool,
        reply: oneshot::Sender<Result<()>>,
    },
    #[cfg(feature = "control")]
    PointerMotionAbsolute {
        point: NormalizedPoint,
        reply: oneshot::Sender<Result<()>>,
    },
    #[cfg(feature = "control")]
    PointerButton {
        button: u32,
        pressed: bool,
        reply: oneshot::Sender<Result<()>>,
    },
    #[cfg(feature = "control")]
    PointerScrollDiscrete {
        direction: ScrollDirection,
        ticks: u32,
        reply: oneshot::Sender<Result<()>>,
    },
    ClipboardGetText {
        timeout: Duration,
        reply: oneshot::Sender<Result<Option<String>>>,
    },
    ClipboardSetText {
        text: String,
        timeout: Duration,
        reply: oneshot::Sender<Result<()>>,
    },
    ClipboardClear {
        timeout: Duration,
        reply: oneshot::Sender<Result<()>>,
    },
    Shutdown,
}

pub(crate) async fn call_portal_request(
    conn: &Connection,
    proxy: &Proxy<'_>,
    method: &str,
    body: &(impl serde::Serialize + zbus::zvariant::DynamicType),
    handle_token: &str,
    timeout: Duration,
) -> Result<HashMap<String, OwnedValue>> {
    let unique_name = conn
        .unique_name()
        .context("D-Bus session connection lacks a unique name")?;
    let req_path = expected_request_path(unique_name.as_str(), handle_token);
    let req_proxy = Proxy::new(conn, PORTAL_BUS, req_path.as_str(), REQUEST_IFACE)
        .await
        .with_context(|| format!("failed to create portal request proxy at {req_path}"))?;
    let mut responses = req_proxy
        .receive_signal("Response")
        .await
        .context("failed to subscribe to portal Request.Response")?;

    let returned_path: OwnedObjectPath = tokio::time::timeout(timeout, proxy.call(method, body))
        .await
        .with_context(|| format!("timed out calling {method}"))?
        .with_context(|| format!("portal call {method} failed"))?;

    if returned_path.as_str() != req_path {
        let actual_proxy = Proxy::new(conn, PORTAL_BUS, returned_path.as_str(), REQUEST_IFACE)
            .await
            .context("failed to create portal request proxy for returned path")?;
        responses = actual_proxy
            .receive_signal("Response")
            .await
            .context("failed to subscribe to returned portal Request.Response")?;
    }

    let msg = tokio::time::timeout(timeout, responses.next())
        .await
        .with_context(|| format!("timed out waiting for {method} portal response"))?
        .with_context(|| format!("portal response stream ended for {method}"))?;

    let (code, results): (u32, HashMap<String, OwnedValue>) = msg
        .body()
        .deserialize()
        .with_context(|| format!("failed to deserialize {method} portal response"))?;

    match code {
        0 => Ok(results),
        1 => bail!("Wayland portal request {method} was cancelled or denied by the user"),
        other => bail!("Wayland portal request {method} failed with response code {other}"),
    }
}

pub(crate) async fn close_portal_session(conn: &Connection, session_path: &OwnedObjectPath) {
    if let Ok(session_proxy) = Proxy::new(conn, PORTAL_BUS, session_path.as_str(), SESSION_IFACE).await
    {
        let _: std::result::Result<_, _> =
            tokio::time::timeout(SESSION_CLOSE_TIMEOUT, session_proxy.call::<_, _, ()>("Close", &()))
                .await;
    }
}

#[cfg(feature = "control")]
struct ControlStreamState {
    pw_receiver: PipeWireSnapshotReceiver,
}

pub(crate) fn is_portal_cancelled_error(err: &anyhow::Error) -> bool {
    let msg = format!("{err:#}");
    msg.contains("cancelled or denied")
}

struct PortalHandles {
    conn: Connection,
    session_path: OwnedObjectPath,
    eis: EisClient,
    clipboard: Proxy<'static>,
    clipboard_enabled: bool,
    owner_changed: Option<zbus::proxy::SignalStream<'static>>,
    transfer_req: Option<zbus::proxy::SignalStream<'static>>,
    #[cfg(feature = "control")]
    control_stream: Option<ControlStreamState>,
}

async fn connect_portal_session(include_control: bool) -> Result<PortalHandles> {
    #[cfg(feature = "control")]
    let token_path = if include_control {
        control_restore_token_path()
    } else {
        typing_restore_token_path()
    };
    #[cfg(not(feature = "control"))]
    let token_path = typing_restore_token_path();

    let saved_token = token_path.as_ref().and_then(|p| load_restore_token(p));
    match try_connect_portal_session(include_control, saved_token.as_deref()).await {
        Ok(handles) => Ok(handles),
        Err(err) => {
            if saved_token.is_some() && !is_portal_cancelled_error(&err) {
                if let Some(ref path) = token_path {
                    clear_restore_token(path);
                }
                tracing::warn!(
                    error = %err,
                    include_control,
                    "Wayland portal handshake with restore token failed; cleared stale token and retrying once"
                );
                return try_connect_portal_session(include_control, None).await;
            }
            Err(err)
        }
    }
}

async fn try_connect_portal_session(
    include_control: bool,
    saved_token: Option<&str>,
) -> Result<PortalHandles> {
    let conn = tokio::time::timeout(HANDSHAKE_TIMEOUT, Connection::session())
        .await
        .context("timed out connecting to D-Bus session bus")?
        .context("failed to connect to D-Bus session bus")?;

    let remote_desktop = Proxy::new(&conn, PORTAL_BUS, PORTAL_PATH, REMOTE_DESKTOP_IFACE)
        .await
        .context("failed to create RemoteDesktop portal proxy")?;
    let clipboard = Proxy::new(&conn, PORTAL_BUS, PORTAL_PATH, CLIPBOARD_IFACE)
        .await
        .context("failed to create Clipboard portal proxy")?;

    #[cfg(feature = "control")]
    let prefix = if include_control { "ctrl" } else { "typing" };
    #[cfg(not(feature = "control"))]
    let prefix = {
        let _ = include_control;
        "typing"
    };

    let create_token = next_portal_token(&format!("{prefix}_req"));
    let session_token = next_portal_token(&format!("{prefix}_sess"));
    let mut create_opts: HashMap<&str, Value<'_>> = HashMap::new();
    create_opts.insert("handle_token", Value::from(create_token.as_str()));
    create_opts.insert("session_handle_token", Value::from(session_token.as_str()));

    let create_results = call_portal_request(
        &conn,
        &remote_desktop,
        "CreateSession",
        &(create_opts,),
        &create_token,
        HANDSHAKE_TIMEOUT,
    )
    .await?;

    let session_handle_str = create_results
        .get("session_handle")
        .and_then(extract_string_value)
        .context("RemoteDesktop.CreateSession did not return a session_handle")?;
    let session_path = OwnedObjectPath::try_from(session_handle_str)
        .context("invalid RemoteDesktop session_handle object path")?;

    struct InitHandles {
        eis: EisClient,
        clipboard_enabled: bool,
        owner_changed: Option<zbus::proxy::SignalStream<'static>>,
        transfer_req: Option<zbus::proxy::SignalStream<'static>>,
        #[cfg(feature = "control")]
        control_stream: Option<ControlStreamState>,
    }

    let init_res: Result<InitHandles> = async {
        let select_token = next_portal_token(&format!("{prefix}_sel"));
        #[cfg(feature = "control")]
        let device_types = if include_control {
            PORTAL_DEVICE_KEYBOARD | PORTAL_DEVICE_POINTER
        } else {
            PORTAL_DEVICE_KEYBOARD
        };
        #[cfg(not(feature = "control"))]
        let device_types = PORTAL_DEVICE_KEYBOARD;

        let mut select_opts: HashMap<&str, Value<'_>> = HashMap::new();
        select_opts.insert("handle_token", Value::from(select_token.as_str()));
        select_opts.insert("types", Value::from(device_types));
        select_opts.insert("persist_mode", Value::from(PORTAL_PERSIST_UNTIL_REVOKED));
        if let Some(tok) = saved_token {
            select_opts.insert("restore_token", Value::from(tok));
        }

        call_portal_request(
            &conn,
            &remote_desktop,
            "SelectDevices",
            &(&session_path, select_opts),
            &select_token,
            HANDSHAKE_TIMEOUT,
        )
        .await?;

        #[cfg(feature = "control")]
        let screencast_proxy = if include_control {
            let sc = Proxy::new(&conn, PORTAL_BUS, PORTAL_PATH, SCREENCAST_IFACE)
                .await
                .context("failed to create ScreenCast portal proxy")?;
            let sc_select_token = next_portal_token("ctrl_sc_sel");
            let mut sc_select_opts: HashMap<&str, Value<'_>> = HashMap::new();
            sc_select_opts.insert("handle_token", Value::from(sc_select_token.as_str()));
            sc_select_opts.insert("types", Value::from(1u32)); // MONITOR
            sc_select_opts.insert("multiple", Value::from(false));
            sc_select_opts.insert("cursor_mode", Value::from(2u32)); // EMBEDDED
            call_portal_request(
                &conn,
                &sc,
                "SelectSources",
                &(&session_path, sc_select_opts),
                &sc_select_token,
                HANDSHAKE_TIMEOUT,
            )
            .await?;
            Some(sc)
        } else {
            None
        };

        let clip_opts: HashMap<&str, Value<'_>> = HashMap::new();
        let clipboard_requested = match tokio::time::timeout(
            HANDSHAKE_TIMEOUT,
            clipboard.call::<_, _, ()>("RequestClipboard", &(&session_path, clip_opts)),
        )
        .await
        {
            Ok(Ok(())) => true,
            Ok(Err(err)) => {
                tracing::warn!(
                    error = %err,
                    "Clipboard.RequestClipboard is not supported by the active portal; continuing without portal clipboard"
                );
                false
            }
            Err(_) => {
                tracing::warn!(
                    "timed out calling Clipboard.RequestClipboard; continuing without portal clipboard"
                );
                false
            }
        };

        let start_token = next_portal_token(&format!("{prefix}_start"));
        let mut start_opts: HashMap<&str, Value<'_>> = HashMap::new();
        start_opts.insert("handle_token", Value::from(start_token.as_str()));

        let start_results = call_portal_request(
            &conn,
            &remote_desktop,
            "Start",
            &(&session_path, "", start_opts),
            &start_token,
            DEFAULT_PORTAL_START_TIMEOUT,
        )
        .await?;

        let clipboard_enabled = clipboard_requested
            && start_results
                .get("clipboard_enabled")
                .is_some_and(extract_bool_value);
        if !clipboard_enabled {
            tracing::warn!(
                clipboard_requested,
                "Wayland portal clipboard is disabled for this session; keyboard/pointer input will continue without clipboard"
            );
        }

        if let Some(new_token) = start_results
            .get("restore_token")
            .and_then(extract_string_value)
            .filter(|t| !t.trim().is_empty())
        {
            #[cfg(feature = "control")]
            let token_path = if include_control {
                control_restore_token_path()
            } else {
                typing_restore_token_path()
            };
            #[cfg(not(feature = "control"))]
            let token_path = typing_restore_token_path();

            if let Some(path) = token_path
                && let Err(err) = save_restore_token(&path, &new_token)
            {
                tracing::debug!(error = %err, "failed to persist Wayland restore token");
            }
        }

        #[cfg(feature = "control")]
        let (control_stream, stream_info) = if let Some(sc) = screencast_proxy {
            let info = start_results
                .get("streams")
                .and_then(parse_portal_streams)
                .context("RemoteDesktop.Start did not return any ScreenCast streams")?;

            let empty_opts: HashMap<&str, Value<'_>> = HashMap::new();
            let zfd: ZOwnedFd = tokio::time::timeout(
                HANDSHAKE_TIMEOUT,
                sc.call("OpenPipeWireRemote", &(&session_path, empty_opts)),
            )
            .await
            .context("timed out calling ScreenCast.OpenPipeWireRemote")?
            .context("ScreenCast.OpenPipeWireRemote failed")?;
            let pw_fd: OwnedFd = zfd.into();
            let pw_receiver = PipeWireSnapshotReceiver::start(pw_fd, info.node_id)?;
            (Some(ControlStreamState { pw_receiver }), Some(info))
        } else {
            (None, None)
        };
        #[cfg(not(feature = "control"))]
        let stream_info: Option<PortalStreamInfo> = None;

        let eis_opts: HashMap<&str, Value<'_>> = HashMap::new();
        let eis_zfd: ZOwnedFd = tokio::time::timeout(
            HANDSHAKE_TIMEOUT,
            remote_desktop.call("ConnectToEIS", &(&session_path, eis_opts)),
        )
        .await
        .context("timed out calling RemoteDesktop.ConnectToEIS")?
        .context(
            "RemoteDesktop.ConnectToEIS failed; compositor portal must support XDG RemoteDesktop Portal v2 with EIS",
        )?;
        let eis_fd: OwnedFd = eis_zfd.into();
        let eis = EisClient::connect(eis_fd, include_control, stream_info, HANDSHAKE_TIMEOUT)
            .await
            .context("failed to establish EIS input session")?;

        let (owner_changed, transfer_req) = if clipboard_enabled {
            let oc = clipboard
                .receive_signal("SelectionOwnerChanged")
                .await
                .context("failed to subscribe to Clipboard.SelectionOwnerChanged")?;
            let tr = clipboard
                .receive_signal("SelectionTransfer")
                .await
                .context("failed to subscribe to Clipboard.SelectionTransfer")?;
            (Some(oc), Some(tr))
        } else {
            (None, None)
        };

        Ok(InitHandles {
            eis,
            clipboard_enabled,
            owner_changed,
            transfer_req,
            #[cfg(feature = "control")]
            control_stream,
        })
    }
    .await;

    match init_res {
        Ok(init) => Ok(PortalHandles {
            conn,
            session_path,
            eis: init.eis,
            clipboard,
            clipboard_enabled: init.clipboard_enabled,
            owner_changed: init.owner_changed,
            transfer_req: init.transfer_req,
            #[cfg(feature = "control")]
            control_stream: init.control_stream,
        }),
        Err(err) => {
            close_portal_session(&conn, &session_path).await;
            Err(err)
        }
    }
}

fn advertised_mime_value() -> Value<'static> {
    let items: Vec<Str<'static>> = ADVERTISED_TEXT_MIMES.iter().map(|&m| Str::from(m)).collect();
    Value::from(items)
}

fn resolve_clipboard_read_candidates(available_mimes: &[String]) -> Option<(bool, Vec<String>)> {
    if !available_mimes.is_empty() {
        select_preferred_text_mime(available_mimes).map(|mime| (true, vec![mime.to_string()]))
    } else {
        Some((
            false,
            ADVERTISED_TEXT_MIMES.iter().map(|&m| m.to_string()).collect(),
        ))
    }
}

async fn handle_clipboard_get_text(
    clipboard: Proxy<'static>,
    session_path: OwnedObjectPath,
    state: Arc<AsyncMutex<ClipboardState>>,
    timeout: Duration,
) -> Result<Option<String>> {
    let (had_known_mimes, candidates) = {
        let guard = state.lock().await;
        if let Some(ref owned) = guard.owned_text {
            return Ok(Some(owned.clone()));
        }
        match resolve_clipboard_read_candidates(&guard.available_mimes) {
            Some(pair) => pair,
            None => return Ok(None),
        }
    };

    for mime in candidates {
        let args = (&session_path, mime.as_str());
        let call = clipboard.call::<_, _, ZOwnedFd>("SelectionRead", &args);
        let Ok(res) = tokio::time::timeout(timeout, call).await else {
            bail!("timed out calling Clipboard.SelectionRead");
        };
        let zfd = match res {
            Ok(zfd) => zfd,
            Err(dbus_err) => {
                if had_known_mimes {
                    return Err(dbus_err)
                        .with_context(|| format!("Wayland SelectionRead('{mime}') failed"));
                }
                tracing::debug!(
                    mime = %mime,
                    error = %dbus_err,
                    "Wayland SelectionRead fallback probe failed"
                );
                continue;
            }
        };
        let std_fd: OwnedFd = zfd.into();
        let bytes = read_owned_fd_with_timeout(std_fd, timeout, MAX_CLIPBOARD_BYTES).await?;
        return Ok(Some(decode_clipboard_bytes(&mime, &bytes)));
    }

    Ok(None)
}

async fn handle_selection_transfer(
    clipboard: Proxy<'static>,
    session_path: OwnedObjectPath,
    state: Arc<AsyncMutex<ClipboardState>>,
    mime_type: String,
    serial: u32,
) {
    let payload_opt = {
        let guard = state.lock().await;
        if guard.session_is_owner && ADVERTISED_TEXT_MIMES.contains(&mime_type.as_str()) {
            guard.owned_text.clone()
        } else {
            None
        }
    };

    let Some(text) = payload_opt else {
        let _: std::result::Result<_, _> = tokio::time::timeout(
            SELECTION_WRITE_DONE_TIMEOUT,
            clipboard.call::<_, _, ()>("SelectionWriteDone", &(&session_path, serial, false)),
        )
        .await;
        return;
    };

    let write_res = tokio::time::timeout(
        TRANSFER_WRITE_TIMEOUT,
        clipboard.call::<_, _, ZOwnedFd>("SelectionWrite", &(&session_path, serial)),
    )
    .await;

    let success = match write_res {
        Ok(Ok(zfd)) => {
            let std_fd: OwnedFd = zfd.into();
            write_owned_fd_with_timeout(std_fd, text.into_bytes(), TRANSFER_WRITE_TIMEOUT)
                .await
                .is_ok()
        }
        _ => false,
    };

    let _: std::result::Result<_, _> = tokio::time::timeout(
        SELECTION_WRITE_DONE_TIMEOUT,
        clipboard.call::<_, _, ()>("SelectionWriteDone", &(&session_path, serial, success)),
    )
    .await;
}

async fn next_optional_signal(
    stream: &mut Option<zbus::proxy::SignalStream<'static>>,
) -> Option<zbus::Message> {
    match stream {
        Some(s) => s.next().await,
        None => std::future::pending().await,
    }
}

async fn run_portal_loop(
    mut handles: PortalHandles,
    mut cmd_rx: mpsc::UnboundedReceiver<PortalCommand>,
    alive: Arc<AtomicBool>,
) {
    let state = Arc::new(AsyncMutex::new(ClipboardState::default()));

    loop {
        tokio::select! {
            cmd = cmd_rx.recv() => {
                let Some(cmd) = cmd else {
                    break;
                };
                match cmd {
                    PortalCommand::KeyboardKeycode { keycode, pressed, reply } => {
                        let res = handles.eis.send_key(keycode, pressed);
                        let _ = reply.send(res);
                    }
                    #[cfg(feature = "control")]
                    PortalCommand::PointerMotionAbsolute { point, reply } => {
                        let res = handles.eis.send_pointer_motion_absolute(point);
                        let _ = reply.send(res);
                    }
                    #[cfg(feature = "control")]
                    PortalCommand::PointerButton { button, pressed, reply } => {
                        let res = handles.eis.send_pointer_button(button, pressed);
                        let _ = reply.send(res);
                    }
                    #[cfg(feature = "control")]
                    PortalCommand::PointerScrollDiscrete { direction, ticks, reply } => {
                        let res = handles.eis.send_pointer_scroll_discrete(direction, ticks);
                        let _ = reply.send(res);
                    }
                    PortalCommand::ClipboardGetText { timeout, reply } => {
                        if !handles.clipboard_enabled {
                            let _ = reply.send(Err(anyhow!("{CLIPBOARD_UNSUPPORTED_MSG}")));
                            continue;
                        }
                        let clipboard = handles.clipboard.clone();
                        let session_path = handles.session_path.clone();
                        let state = Arc::clone(&state);
                        tokio::spawn(async move {
                            let res = handle_clipboard_get_text(clipboard, session_path, state, timeout).await;
                            let _ = reply.send(res);
                        });
                    }
                    PortalCommand::ClipboardSetText { text, timeout, reply } => {
                        if !handles.clipboard_enabled {
                            let _ = reply.send(Err(anyhow!("{CLIPBOARD_UNSUPPORTED_MSG}")));
                            continue;
                        }
                        let prev_state = {
                            let mut guard = state.lock().await;
                            let prev = (guard.owned_text.clone(), guard.session_is_owner, guard.available_mimes.clone());
                            guard.owned_text = Some(text);
                            guard.session_is_owner = true;
                            guard.available_mimes = ADVERTISED_TEXT_MIMES.iter().map(|&m| m.to_string()).collect();
                            prev
                        };

                        let mut opts: HashMap<&str, Value<'_>> = HashMap::new();
                        opts.insert("mime_types", advertised_mime_value());
                        let res = tokio::time::timeout(
                            timeout,
                            handles.clipboard.call::<_, _, ()>("SetSelection", &(&handles.session_path, opts)),
                        )
                        .await
                        .context("timed out calling Clipboard.SetSelection")
                        .and_then(|r| r.context("Clipboard.SetSelection failed"));

                        if res.is_err() {
                            let mut guard = state.lock().await;
                            guard.owned_text = prev_state.0;
                            guard.session_is_owner = prev_state.1;
                            guard.available_mimes = prev_state.2;
                        }
                        let _ = reply.send(res);
                    }
                    PortalCommand::ClipboardClear { timeout, reply } => {
                        if !handles.clipboard_enabled {
                            let _ = reply.send(Err(anyhow!("{CLIPBOARD_UNSUPPORTED_MSG}")));
                            continue;
                        }
                        {
                            let mut guard = state.lock().await;
                            guard.owned_text = None;
                            guard.session_is_owner = false;
                            guard.available_mimes.clear();
                        }

                        let mut opts: HashMap<&str, Value<'_>> = HashMap::new();
                        opts.insert("mime_types", Value::from(Vec::<Str<'_>>::new()));
                        let res = tokio::time::timeout(
                            timeout,
                            handles.clipboard.call::<_, _, ()>("SetSelection", &(&handles.session_path, opts)),
                        )
                        .await
                        .context("timed out clearing Clipboard.SetSelection")
                        .and_then(|r| r.context("Clipboard.SetSelection clear failed"));
                        let _ = reply.send(res);
                    }
                    PortalCommand::Shutdown => {
                        break;
                    }
                }
            }
            eis_res = handles.eis.next_event_and_handle() => {
                if let Err(err) = eis_res {
                    tracing::warn!(error = %err, "Wayland EIS event stream terminated");
                    break;
                }
            }
            sig = next_optional_signal(&mut handles.owner_changed) => {
                let Some(msg) = sig else {
                    break;
                };
                if let Ok((sig_session, opts)) = msg.body().deserialize::<(OwnedObjectPath, HashMap<String, OwnedValue>)>()
                    && sig_session == handles.session_path
                {
                    let is_owner = opts.get("session_is_owner").is_some_and(extract_bool_value);
                    let mimes = opts.get("mime_types").map(extract_portal_mime_types).unwrap_or_default();
                    let mut guard = state.lock().await;
                    guard.session_is_owner = is_owner;
                    guard.available_mimes = mimes;
                    if !is_owner {
                        guard.owned_text = None;
                    }
                }
            }
            sig = next_optional_signal(&mut handles.transfer_req) => {
                let Some(msg) = sig else {
                    break;
                };
                if let Ok((sig_session, mime_type, serial)) = msg.body().deserialize::<(OwnedObjectPath, String, u32)>()
                    && sig_session == handles.session_path
                {
                    let clipboard = handles.clipboard.clone();
                    let session_path = handles.session_path.clone();
                    let state = Arc::clone(&state);
                    tokio::spawn(async move {
                        handle_selection_transfer(clipboard, session_path, state, mime_type, serial).await;
                    });
                }
            }
        }
    }

    handles.eis.shutdown();
    alive.store(false, Ordering::Release);
    close_portal_session(&handles.conn, &handles.session_path).await;
}

/// Active Wayland `xdg-desktop-portal` session actor backing clipboard, keyboard,
/// and (with feature `control`) pointer and PipeWire snapshot operations.
pub struct WaylandPortalSession {
    cmd_tx: mpsc::UnboundedSender<PortalCommand>,
    alive: Arc<AtomicBool>,
    worker: Mutex<Option<std::thread::JoinHandle<()>>>,
    #[cfg(feature = "control")]
    control_stream: Option<ControlStreamState>,
}

impl WaylandPortalSession {
    /// Connect to `xdg-desktop-portal` and start the background portal event loop.
    pub fn connect() -> Result<Self> {
        Self::connect_with_mode(false)
    }

    /// Connect to `xdg-desktop-portal` with keyboard, pointer, clipboard, and screencast enabled.
    #[cfg(feature = "control")]
    pub fn connect_control() -> Result<Self> {
        Self::connect_with_mode(true)
    }

    fn connect_with_mode(include_control: bool) -> Result<Self> {
        #[cfg(feature = "control")]
        let (ready_tx, ready_rx) =
            std::sync::mpsc::sync_channel::<Result<Option<ControlStreamState>>>(1);
        #[cfg(not(feature = "control"))]
        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<Result<()>>(1);

        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let alive = Arc::new(AtomicBool::new(true));
        let alive_worker = Arc::clone(&alive);

        let thread_name = if include_control {
            "wayland-control-portal"
        } else {
            "wayland-typing-portal"
        };

        let worker = std::thread::Builder::new()
            .name(thread_name.to_string())
            .spawn(move || {
                let rt = match Builder::new_current_thread().enable_all().build() {
                    Ok(rt) => rt,
                    Err(err) => {
                        alive_worker.store(false, Ordering::Release);
                        let _ = ready_tx.send(Err(anyhow!("failed to create Tokio runtime: {err}")));
                        return;
                    }
                };

                rt.block_on(async move {
                    match connect_portal_session(include_control).await {
                        #[allow(unused_mut)]
                        Ok(mut handles) => {
                            #[cfg(feature = "control")]
                            let control_stream = handles.control_stream.take();
                            #[cfg(feature = "control")]
                            let _ = ready_tx.send(Ok(control_stream));
                            #[cfg(not(feature = "control"))]
                            let _ = ready_tx.send(Ok(()));
                            run_portal_loop(handles, cmd_rx, alive_worker).await;
                        }
                        Err(err) => {
                            alive_worker.store(false, Ordering::Release);
                            let _ = ready_tx.send(Err(err));
                        }
                    }
                });
            })
            .context("failed to spawn wayland portal thread")?;

        match ready_rx.recv() {
            Ok(Ok(_ready_payload)) => Ok(Self {
                cmd_tx,
                alive,
                worker: Mutex::new(Some(worker)),
                #[cfg(feature = "control")]
                control_stream: _ready_payload,
            }),
            Ok(Err(err)) => {
                alive.store(false, Ordering::Release);
                let _ = worker.join();
                Err(err)
            }
            Err(_) => {
                alive.store(false, Ordering::Release);
                let _ = worker.join();
                bail!("Wayland portal worker thread terminated during startup");
            }
        }
    }

    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }

    pub fn close(&self) {
        #[cfg(feature = "control")]
        if let Some(ref stream) = self.control_stream {
            stream.pw_receiver.stop();
        }
        if self.alive.swap(false, Ordering::AcqRel) {
            let _ = self.cmd_tx.send(PortalCommand::Shutdown);
        }
        if let Ok(mut guard) = self.worker.lock()
            && let Some(handle) = guard.take()
        {
            let _ = handle.join();
        }
    }

    fn send_key(&self, keycode: i32, pressed: bool) -> Result<()> {
        if !self.is_alive() {
            bail!("Wayland portal session is no longer active");
        }
        let (reply_tx, reply_rx) = oneshot::channel();
        self.cmd_tx
            .send(PortalCommand::KeyboardKeycode {
                keycode: keycode as u32,
                pressed,
                reply: reply_tx,
            })
            .map_err(|_| anyhow!("Wayland portal session channel closed"))?;
        reply_rx
            .blocking_recv()
            .context("Wayland portal session dropped keyboard reply")?
    }

    #[cfg(feature = "control")]
    fn require_control_stream(&self) -> Result<&ControlStreamState> {
        self.control_stream
            .as_ref()
            .context("Wayland portal session was not initialized with control stream")
    }

    #[cfg(feature = "control")]
    fn send_pointer_motion(&self, point: NormalizedPoint) -> Result<()> {
        if !self.is_alive() {
            bail!("Wayland portal session is no longer active");
        }
        let (reply_tx, reply_rx) = oneshot::channel();
        self.cmd_tx
            .send(PortalCommand::PointerMotionAbsolute {
                point,
                reply: reply_tx,
            })
            .map_err(|_| anyhow!("Wayland portal session channel closed"))?;
        reply_rx
            .blocking_recv()
            .context("Wayland portal session dropped pointer motion reply")?
    }

    #[cfg(feature = "control")]
    fn send_pointer_button(&self, button: u32, pressed: bool) -> Result<()> {
        if !self.is_alive() {
            bail!("Wayland portal session is no longer active");
        }
        let (reply_tx, reply_rx) = oneshot::channel();
        self.cmd_tx
            .send(PortalCommand::PointerButton {
                button,
                pressed,
                reply: reply_tx,
            })
            .map_err(|_| anyhow!("Wayland portal session channel closed"))?;
        reply_rx
            .blocking_recv()
            .context("Wayland portal session dropped pointer button reply")?
    }

    #[cfg(feature = "control")]
    fn send_pointer_scroll_discrete(
        &self,
        direction: ScrollDirection,
        ticks: u32,
    ) -> Result<()> {
        if !self.is_alive() {
            bail!("Wayland portal session is no longer active");
        }
        let (reply_tx, reply_rx) = oneshot::channel();
        self.cmd_tx
            .send(PortalCommand::PointerScrollDiscrete {
                direction,
                ticks,
                reply: reply_tx,
            })
            .map_err(|_| anyhow!("Wayland portal session channel closed"))?;
        reply_rx
            .blocking_recv()
            .context("Wayland portal session dropped pointer scroll reply")?
    }
}

impl Drop for WaylandPortalSession {
    fn drop(&mut self) {
        self.close();
    }
}

impl ClipboardPort for WaylandPortalSession {
    fn get_text(&self) -> Result<Option<String>> {
        if !self.is_alive() {
            bail!("Wayland portal session is no longer active");
        }
        let (reply_tx, reply_rx) = oneshot::channel();
        self.cmd_tx
            .send(PortalCommand::ClipboardGetText {
                timeout: DEFAULT_CLIPBOARD_TIMEOUT,
                reply: reply_tx,
            })
            .map_err(|_| anyhow!("Wayland portal session channel closed"))?;
        reply_rx
            .blocking_recv()
            .context("Wayland portal session dropped clipboard read reply")?
    }

    fn set_text(&self, text: &str) -> Result<()> {
        if !self.is_alive() {
            bail!("Wayland portal session is no longer active");
        }
        let (reply_tx, reply_rx) = oneshot::channel();
        self.cmd_tx
            .send(PortalCommand::ClipboardSetText {
                text: text.to_string(),
                timeout: DEFAULT_CLIPBOARD_TIMEOUT,
                reply: reply_tx,
            })
            .map_err(|_| anyhow!("Wayland portal session channel closed"))?;
        reply_rx
            .blocking_recv()
            .context("Wayland portal session dropped clipboard write reply")?
    }

    fn clear(&self) -> Result<()> {
        if !self.is_alive() {
            bail!("Wayland portal session is no longer active");
        }
        let (reply_tx, reply_rx) = oneshot::channel();
        self.cmd_tx
            .send(PortalCommand::ClipboardClear {
                timeout: DEFAULT_CLIPBOARD_TIMEOUT,
                reply: reply_tx,
            })
            .map_err(|_| anyhow!("Wayland portal session channel closed"))?;
        reply_rx
            .blocking_recv()
            .context("Wayland portal session dropped clipboard clear reply")?
    }
}

impl KeyboardPort for WaylandPortalSession {
    fn press_combo(&self, combo: &KeyCombo) -> Result<()> {
        let modifiers: Vec<i32> = combo
            .modifiers
            .iter()
            .map(|k| k.to_evdev_keycode())
            .collect();
        let key = combo.key.to_evdev_keycode();
        send_key_combo_with(&modifiers, key, KEY_HOLD_DELAY, |keycode, pressed| {
            self.send_key(keycode, pressed)
        })
    }
}

#[cfg(feature = "control")]
impl PointerPort for WaylandPortalSession {
    fn click(
        &self,
        point: NormalizedPoint,
        button: MouseButton,
        double_click: bool,
    ) -> Result<()> {
        let evdev = button.to_evdev_button() as u32;

        run_click_with(
            point,
            double_click,
            POINTER_SETTLE_DELAY,
            POINTER_HOLD_DELAY,
            DOUBLE_CLICK_GAP,
            |pt| self.send_pointer_motion(pt),
            |pressed| self.send_pointer_button(evdev, pressed),
        )
    }

    fn scroll(
        &self,
        point: Option<NormalizedPoint>,
        direction: ScrollDirection,
        ticks: u32,
    ) -> Result<()> {
        let ticks = validate_scroll_ticks(ticks)?;
        if let Some(pt) = point {
            self.send_pointer_motion(pt)?;
            std::thread::sleep(POINTER_SETTLE_DELAY);
        }
        self.send_pointer_scroll_discrete(direction, ticks)
    }

    fn drag(&self, from: NormalizedPoint, to: NormalizedPoint, button: MouseButton) -> Result<()> {
        let evdev = button.to_evdev_button() as u32;

        run_drag_with(
            from,
            to,
            DEFAULT_DRAG_STEPS,
            POINTER_SETTLE_DELAY,
            DRAG_STEP_DELAY,
            |pt| self.send_pointer_motion(pt),
            |pressed| self.send_pointer_button(evdev, pressed),
        )
    }
}

#[cfg(feature = "control")]
impl ScreenSnapshotPort for WaylandPortalSession {
    fn capture_snapshot(&self, max_dimension: u32, jpeg_quality: u8) -> Result<ScreenSnapshot> {
        if max_dimension == 0 {
            bail!("max_dimension must be greater than zero");
        }
        let stream = self.require_control_stream()?;
        let raw = stream.pw_receiver.capture_frame(SNAPSHOT_TIMEOUT)?;
        let encoded = encode_frame_jpeg(&raw, max_dimension, jpeg_quality)?;
        Ok(ScreenSnapshot {
            mime_type: encoded.mime_type,
            data: encoded.data,
            width: encoded.width,
            height: encoded.height,
            source_width: raw.width,
            source_height: raw.height,
        })
    }
}

enum WaylandSessionBackend {
    Portal(Arc<WaylandPortalSession>),
    Wlr(Arc<WaylandWlrSession>),
}

impl WaylandSessionBackend {
    fn is_alive(&self) -> bool {
        match self {
            Self::Portal(s) => s.is_alive(),
            Self::Wlr(s) => s.is_alive(),
        }
    }

    fn as_clipboard(&self) -> Arc<dyn ClipboardPort> {
        match self {
            Self::Portal(s) => Arc::clone(s) as Arc<dyn ClipboardPort>,
            Self::Wlr(s) => Arc::clone(s) as Arc<dyn ClipboardPort>,
        }
    }

    fn as_keyboard(&self) -> Arc<dyn KeyboardPort> {
        match self {
            Self::Portal(s) => Arc::clone(s) as Arc<dyn KeyboardPort>,
            Self::Wlr(s) => Arc::clone(s) as Arc<dyn KeyboardPort>,
        }
    }

    fn ptr_eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Portal(a), Self::Portal(b)) => Arc::ptr_eq(a, b),
            (Self::Wlr(a), Self::Wlr(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}

impl Clone for WaylandSessionBackend {
    fn clone(&self) -> Self {
        match self {
            Self::Portal(s) => Self::Portal(Arc::clone(s)),
            Self::Wlr(s) => Self::Wlr(Arc::clone(s)),
        }
    }
}

impl ClipboardPort for WaylandSessionBackend {
    fn get_text(&self) -> Result<Option<String>> {
        match self {
            Self::Portal(s) => s.get_text(),
            Self::Wlr(s) => s.get_text(),
        }
    }

    fn set_text(&self, text: &str) -> Result<()> {
        match self {
            Self::Portal(s) => s.set_text(text),
            Self::Wlr(s) => s.set_text(text),
        }
    }

    fn clear(&self) -> Result<()> {
        match self {
            Self::Portal(s) => s.clear(),
            Self::Wlr(s) => s.clear(),
        }
    }
}

impl KeyboardPort for WaylandSessionBackend {
    fn press_combo(&self, combo: &KeyCombo) -> Result<()> {
        match self {
            Self::Portal(s) => s.press_combo(combo),
            Self::Wlr(s) => s.press_combo(combo),
        }
    }
}

#[cfg(feature = "control")]
impl PointerPort for WaylandSessionBackend {
    fn click(
        &self,
        point: NormalizedPoint,
        button: MouseButton,
        double_click: bool,
    ) -> Result<()> {
        match self {
            Self::Portal(s) => s.click(point, button, double_click),
            Self::Wlr(s) => s.click(point, button, double_click),
        }
    }

    fn scroll(
        &self,
        point: Option<NormalizedPoint>,
        direction: ScrollDirection,
        ticks: u32,
    ) -> Result<()> {
        match self {
            Self::Portal(s) => s.scroll(point, direction, ticks),
            Self::Wlr(s) => s.scroll(point, direction, ticks),
        }
    }

    fn drag(&self, from: NormalizedPoint, to: NormalizedPoint, button: MouseButton) -> Result<()> {
        match self {
            Self::Portal(s) => s.drag(from, to, button),
            Self::Wlr(s) => s.drag(from, to, button),
        }
    }
}

#[cfg(feature = "control")]
impl ScreenSnapshotPort for WaylandSessionBackend {
    fn capture_snapshot(&self, max_dimension: u32, jpeg_quality: u8) -> Result<ScreenSnapshot> {
        match self {
            Self::Portal(s) => s.capture_snapshot(max_dimension, jpeg_quality),
            Self::Wlr(s) => s.capture_snapshot(max_dimension, jpeg_quality),
        }
    }
}

fn select_backend_for_env(include_control: bool) -> WaylandBackendKind {
    match probe_wayland_protocols() {
        Ok(support) => {
            let kind = select_wayland_backend(&support, include_control);
            tracing::info!(
                backend = ?kind,
                include_control,
                has_virtual_keyboard = support.has_virtual_keyboard,
                has_virtual_pointer = support.has_virtual_pointer,
                has_ext_data_control = support.has_ext_data_control,
                has_wlr_data_control = support.has_wlr_data_control,
                desktop_env = ?support.desktop_env,
                "Selected Wayland input/control backend"
            );
            kind
        }
        Err(err) => {
            tracing::warn!(
                error = %err,
                include_control,
                "Failed to probe Wayland compositor protocols; defaulting to PortalEis"
            );
            WaylandBackendKind::PortalEis
        }
    }
}

/// Lazily initialized native Wayland input adapter sharing a single backend session
/// for [`TextTyper`], [`KeyboardPort`], and [`ClipboardPort`].
pub struct LazyWaylandInput {
    session: Mutex<Option<WaylandSessionBackend>>,
    paste_restore_delay: Duration,
}

impl LazyWaylandInput {
    /// Create a [`LazyWaylandInput`] with [`DEFAULT_PASTE_RESTORE_DELAY`].
    pub fn new() -> Self {
        Self {
            session: Mutex::new(None),
            paste_restore_delay: DEFAULT_PASTE_RESTORE_DELAY,
        }
    }

    fn get_or_connect_session(&self) -> Result<WaylandSessionBackend> {
        let mut guard = self
            .session
            .lock()
            .map_err(|_| anyhow!("Wayland input session mutex poisoned"))?;

        if let Some(existing) = guard.as_ref()
            && existing.is_alive()
        {
            return Ok(existing.clone());
        }

        let created = match select_backend_for_env(false) {
            WaylandBackendKind::Wlr => WaylandSessionBackend::Wlr(Arc::new(WaylandWlrSession::connect()?)),
            WaylandBackendKind::PortalEis => {
                WaylandSessionBackend::Portal(Arc::new(WaylandPortalSession::connect()?))
            }
        };
        *guard = Some(created.clone());
        Ok(created)
    }

    fn clear_if_dead(&self, session: &WaylandSessionBackend) {
        if session.is_alive() {
            return;
        }
        if let Ok(mut guard) = self.session.lock()
            && let Some(cached) = guard.as_ref()
            && cached.ptr_eq(session)
        {
            *guard = None;
        }
    }
}

impl Default for LazyWaylandInput {
    fn default() -> Self {
        Self::new()
    }
}

impl TextTyper for LazyWaylandInput {
    fn type_text(&self, text: &str, paste_shortcut: PasteShortcut) -> Result<TypeTextResult> {
        validate_printable_text(text)?;

        if !is_native_wayland() {
            bail!("Text typing on Linux is only supported on native Wayland (X11 is not supported)");
        }

        let session = self.get_or_connect_session()?;
        let typer = ClipboardPasteTyper::with_delay(
            session.as_clipboard(),
            session.as_keyboard(),
            self.paste_restore_delay,
        );

        let res = typer.type_text(text, paste_shortcut);
        if res.is_err() {
            self.clear_if_dead(&session);
        }
        res
    }
}

impl KeyboardPort for LazyWaylandInput {
    fn press_combo(&self, combo: &KeyCombo) -> Result<()> {
        if !is_native_wayland() {
            bail!(
                "Keyboard hotkey injection on Linux is only supported on native Wayland (X11 is not supported)"
            );
        }

        let session = self.get_or_connect_session()?;
        let res = session.press_combo(combo);
        if res.is_err() {
            self.clear_if_dead(&session);
        }
        res
    }
}

impl ClipboardPort for LazyWaylandInput {
    fn get_text(&self) -> Result<Option<String>> {
        if !is_native_wayland() {
            bail!(
                "Clipboard access on Linux is only supported on native Wayland (X11 is not supported)"
            );
        }

        let session = self.get_or_connect_session()?;
        let res = session.get_text();
        if res.is_err() {
            self.clear_if_dead(&session);
        }
        res
    }

    fn set_text(&self, text: &str) -> Result<()> {
        if !is_native_wayland() {
            bail!(
                "Clipboard access on Linux is only supported on native Wayland (X11 is not supported)"
            );
        }

        let session = self.get_or_connect_session()?;
        let res = session.set_text(text);
        if res.is_err() {
            self.clear_if_dead(&session);
        }
        res
    }

    fn clear(&self) -> Result<()> {
        if !is_native_wayland() {
            bail!(
                "Clipboard access on Linux is only supported on native Wayland (X11 is not supported)"
            );
        }

        let session = self.get_or_connect_session()?;
        let res = session.clear();
        if res.is_err() {
            self.clear_if_dead(&session);
        }
        res
    }
}

/// Lazily initialized unified native Wayland control adapter sharing a single backend session
/// for [`TextTyper`], [`KeyboardPort`], [`ClipboardPort`], [`PointerPort`], and [`ScreenSnapshotPort`].
#[cfg(feature = "control")]
pub struct LazyWaylandControl {
    session: Mutex<Option<WaylandSessionBackend>>,
    paste_restore_delay: Duration,
}

#[cfg(feature = "control")]
impl LazyWaylandControl {
    pub fn new() -> Self {
        Self {
            session: Mutex::new(None),
            paste_restore_delay: DEFAULT_PASTE_RESTORE_DELAY,
        }
    }

    fn get_or_connect_session(&self) -> Result<WaylandSessionBackend> {
        let mut guard = self
            .session
            .lock()
            .map_err(|_| anyhow!("Wayland control session mutex poisoned"))?;

        if let Some(existing) = guard.as_ref()
            && existing.is_alive()
        {
            return Ok(existing.clone());
        }

        let created = match select_backend_for_env(true) {
            WaylandBackendKind::Wlr => {
                WaylandSessionBackend::Wlr(Arc::new(WaylandWlrSession::connect_control()?))
            }
            WaylandBackendKind::PortalEis => {
                WaylandSessionBackend::Portal(Arc::new(WaylandPortalSession::connect_control()?))
            }
        };
        *guard = Some(created.clone());
        Ok(created)
    }

    fn clear_if_dead(&self, session: &WaylandSessionBackend) {
        if session.is_alive() {
            return;
        }
        if let Ok(mut guard) = self.session.lock()
            && let Some(cached) = guard.as_ref()
            && cached.ptr_eq(session)
        {
            *guard = None;
        }
    }
}

#[cfg(feature = "control")]
impl Default for LazyWaylandControl {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(feature = "control")]
impl TextTyper for LazyWaylandControl {
    fn type_text(&self, text: &str, paste_shortcut: PasteShortcut) -> Result<TypeTextResult> {
        validate_printable_text(text)?;

        if !is_native_wayland() {
            bail!("Text typing on Linux is only supported on native Wayland (X11 is not supported)");
        }

        let session = self.get_or_connect_session()?;
        let typer = ClipboardPasteTyper::with_delay(
            session.as_clipboard(),
            session.as_keyboard(),
            self.paste_restore_delay,
        );

        let res = typer.type_text(text, paste_shortcut);
        if res.is_err() {
            self.clear_if_dead(&session);
        }
        res
    }
}

#[cfg(feature = "control")]
impl KeyboardPort for LazyWaylandControl {
    fn press_combo(&self, combo: &KeyCombo) -> Result<()> {
        if !is_native_wayland() {
            bail!(
                "Keyboard hotkey injection on Linux is only supported on native Wayland (X11 is not supported)"
            );
        }

        let session = self.get_or_connect_session()?;
        let res = session.press_combo(combo);
        if res.is_err() {
            self.clear_if_dead(&session);
        }
        res
    }
}

#[cfg(feature = "control")]
impl ClipboardPort for LazyWaylandControl {
    fn get_text(&self) -> Result<Option<String>> {
        if !is_native_wayland() {
            bail!(
                "Clipboard access on Linux is only supported on native Wayland (X11 is not supported)"
            );
        }

        let session = self.get_or_connect_session()?;
        let res = session.get_text();
        if res.is_err() {
            self.clear_if_dead(&session);
        }
        res
    }

    fn set_text(&self, text: &str) -> Result<()> {
        if !is_native_wayland() {
            bail!(
                "Clipboard access on Linux is only supported on native Wayland (X11 is not supported)"
            );
        }

        let session = self.get_or_connect_session()?;
        let res = session.set_text(text);
        if res.is_err() {
            self.clear_if_dead(&session);
        }
        res
    }

    fn clear(&self) -> Result<()> {
        if !is_native_wayland() {
            bail!(
                "Clipboard access on Linux is only supported on native Wayland (X11 is not supported)"
            );
        }

        let session = self.get_or_connect_session()?;
        let res = session.clear();
        if res.is_err() {
            self.clear_if_dead(&session);
        }
        res
    }
}

#[cfg(feature = "control")]
impl PointerPort for LazyWaylandControl {
    fn click(
        &self,
        point: NormalizedPoint,
        button: MouseButton,
        double_click: bool,
    ) -> Result<()> {
        if !is_native_wayland() {
            bail!(
                "Pointer control on Linux is only supported on native Wayland (X11 is not supported)"
            );
        }

        let session = self.get_or_connect_session()?;
        let res = session.click(point, button, double_click);
        if res.is_err() {
            self.clear_if_dead(&session);
        }
        res
    }

    fn scroll(
        &self,
        point: Option<NormalizedPoint>,
        direction: ScrollDirection,
        ticks: u32,
    ) -> Result<()> {
        validate_scroll_ticks(ticks)?;

        if !is_native_wayland() {
            bail!(
                "Pointer control on Linux is only supported on native Wayland (X11 is not supported)"
            );
        }

        let session = self.get_or_connect_session()?;
        let res = session.scroll(point, direction, ticks);
        if res.is_err() {
            self.clear_if_dead(&session);
        }
        res
    }

    fn drag(&self, from: NormalizedPoint, to: NormalizedPoint, button: MouseButton) -> Result<()> {
        if !is_native_wayland() {
            bail!(
                "Pointer control on Linux is only supported on native Wayland (X11 is not supported)"
            );
        }

        let session = self.get_or_connect_session()?;
        let res = session.drag(from, to, button);
        if res.is_err() {
            self.clear_if_dead(&session);
        }
        res
    }
}

#[cfg(feature = "control")]
impl ScreenSnapshotPort for LazyWaylandControl {
    fn capture_snapshot(&self, max_dimension: u32, jpeg_quality: u8) -> Result<ScreenSnapshot> {
        if max_dimension == 0 {
            bail!("max_dimension must be greater than zero");
        }

        if !is_native_wayland() {
            bail!(
                "Screen snapshots on Linux are only supported on native Wayland (X11 is not supported)"
            );
        }

        let session = self.get_or_connect_session()?;
        let res = session.capture_snapshot(max_dimension, jpeg_quality);
        if res.is_err() {
            self.clear_if_dead(&session);
        }
        res
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn is_wayland_env_detects_wayland_and_rejects_x11() {
        assert!(is_wayland_env(Some("wayland"), None));
        assert!(is_wayland_env(Some(" Wayland "), None));
        assert!(is_wayland_env(Some("WAYLAND"), None));
        assert!(is_wayland_env(None, Some("wayland-0")));
        assert!(is_wayland_env(Some("x11"), Some("wayland-0")));

        assert!(!is_wayland_env(Some("x11"), None));
        assert!(!is_wayland_env(Some("x11"), Some("   ")));
        assert!(!is_wayland_env(None, None));
        assert!(!is_wayland_env(Some(""), Some("")));
    }

    #[test]
    fn expected_request_path_formats_sender_and_token() {
        assert_eq!(
            expected_request_path(":1.42", "typing_req_1"),
            "/org/freedesktop/portal/desktop/request/1_42/typing_req_1"
        );
        assert_eq!(
            expected_request_path("1.99", "tok"),
            "/org/freedesktop/portal/desktop/request/1_99/tok"
        );
    }

    #[test]
    fn extract_portal_values_handles_variants_and_tuples() {
        let bool_true = OwnedValue::from(true);
        let bool_false = OwnedValue::from(false);
        assert!(extract_bool_value(&bool_true));
        assert!(!extract_bool_value(&bool_false));

        let str_val = OwnedValue::from(Str::from("/org/freedesktop/portal/session/1"));
        assert_eq!(
            extract_string_value(&str_val).as_deref(),
            Some("/org/freedesktop/portal/session/1")
        );

        let obj_path = OwnedObjectPath::try_from("/org/freedesktop/portal/session/2").unwrap();
        let path_val = OwnedValue::try_from(Value::from(obj_path)).unwrap();
        assert_eq!(
            extract_string_value(&path_val).as_deref(),
            Some("/org/freedesktop/portal/session/2")
        );

        // Plain `as` array
        let plain_arr = Value::from(vec![Str::from("text/plain;charset=utf-8"), Str::from("STRING")]);
        let plain_owned = OwnedValue::try_from(plain_arr).unwrap();
        assert_eq!(
            extract_portal_mime_types(&plain_owned),
            vec!["text/plain;charset=utf-8", "STRING"]
        );

        // `(as)` tuple structure
        let tuple_val = Value::from((vec![Str::from("UTF8_STRING"), Str::from("text/plain")],));
        let tuple_owned = OwnedValue::try_from(tuple_val).unwrap();
        assert_eq!(
            extract_portal_mime_types(&tuple_owned),
            vec!["UTF8_STRING", "text/plain"]
        );
    }

    #[test]
    fn select_preferred_text_mime_prefers_utf8_over_string() {
        let available = vec![
            "image/png".to_string(),
            "STRING".to_string(),
            "text/plain;charset=utf-8".to_string(),
        ];
        assert_eq!(
            select_preferred_text_mime(&available),
            Some("text/plain;charset=utf-8")
        );

        let fallback = vec!["text/plain;charset=iso-8859-1".to_string()];
        assert_eq!(
            select_preferred_text_mime(&fallback),
            Some("text/plain;charset=iso-8859-1")
        );

        assert_eq!(select_preferred_text_mime(&[]), None);
        assert_eq!(
            select_preferred_text_mime(&["image/png".to_string(), "application/pdf".to_string()]),
            None
        );
    }

    #[test]
    fn decode_clipboard_bytes_handles_latin1_and_utf8() {
        // Latin-1 0xE9 ('é') under STRING
        assert_eq!(decode_clipboard_bytes("STRING", &[0x63, 0x61, 0x66, 0xE9]), "café");

        // Vietnamese UTF-8
        let vn = "Xin chào Việt Nam!";
        assert_eq!(
            decode_clipboard_bytes("text/plain;charset=utf-8", vn.as_bytes()),
            vn
        );

        // Invalid UTF-8 replacement
        let lossy = decode_clipboard_bytes("UTF8_STRING", &[0x61, 0xFF, 0x62]);
        assert!(lossy.starts_with('a'));
        assert!(lossy.ends_with('b'));
        assert!(lossy.contains('\u{FFFD}'));
    }

    struct ZeroWriter;
    impl Write for ZeroWriter {
        fn write(&mut self, _buf: &[u8]) -> std::io::Result<usize> {
            Ok(0)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn read_bounded_bytes_and_write_all_bytes_handle_limits_and_errors() {
        assert_eq!(read_bounded_bytes(Cursor::new(b""), 10).unwrap(), b"");
        assert_eq!(read_bounded_bytes(Cursor::new(b"abc"), 3).unwrap(), b"abc");
        assert!(read_bounded_bytes(Cursor::new(b"abcd"), 3).is_err());

        let mut sink = Vec::new();
        write_all_bytes(&mut sink, b"hello").unwrap();
        assert_eq!(sink, b"hello");

        assert!(write_all_bytes(ZeroWriter, b"hello").is_err());
    }

    #[test]
    fn resolve_clipboard_read_candidates_handles_known_non_text_text_and_empty() {
        // Non-empty non-text MIME list -> None (do not fall back to probing)
        assert_eq!(
            resolve_clipboard_read_candidates(&["image/png".to_string()]),
            None
        );

        // Non-empty list with text MIME -> (true, [preferred])
        assert_eq!(
            resolve_clipboard_read_candidates(&[
                "STRING".to_string(),
                "text/plain;charset=utf-8".to_string(),
            ]),
            Some((true, vec!["text/plain;charset=utf-8".to_string()]))
        );

        // Empty list -> (false, ADVERTISED_TEXT_MIMES)
        let expected_fallback: Vec<String> =
            ADVERTISED_TEXT_MIMES.iter().map(|&m| m.to_string()).collect();
        assert_eq!(
            resolve_clipboard_read_candidates(&[]),
            Some((false, expected_fallback))
        );
    }

    #[tokio::test]
    async fn owned_fd_pipe_round_trip_and_timeout() {
        let (rx, tx) = std::io::pipe().unwrap();
        let read_fd: OwnedFd = rx.into();
        let write_fd: OwnedFd = tx.into();
        let payload = b"Xin chao pipe!".to_vec();

        let writer = write_owned_fd_with_timeout(write_fd, payload.clone(), Duration::from_secs(2));
        let reader = read_owned_fd_with_timeout(read_fd, Duration::from_secs(2), 1024);

        let (write_res, read_res) = tokio::join!(writer, reader);
        write_res.unwrap();
        assert_eq!(read_res.unwrap(), payload);

        // Timeout when write end remains open and sends nothing
        let (rx2, _tx2) = std::io::pipe().unwrap();
        let read_fd2: OwnedFd = rx2.into();
        let err = read_owned_fd_with_timeout(read_fd2, Duration::from_millis(30), 1024)
            .await
            .unwrap_err();
        assert!(format!("{err:#}").contains("timed out"));
    }

    #[test]
    fn lazy_wayland_input_rejects_invalid_text_before_portal() {
        let input = LazyWaylandInput::new();
        assert!(input.type_text("a\nb", PasteShortcut::CtrlV).is_err());
        assert!(input.type_text("", PasteShortcut::CtrlShiftV).is_err());
        assert!(input.type_text("   ", PasteShortcut::ShiftInsert).is_err());
    }

    #[cfg(feature = "control")]
    #[test]
    fn parse_portal_streams_handles_all_partial_empty_and_malformed() {
        // Stream with size, position, and mapping_id
        let mut props_full: HashMap<String, Value<'_>> = HashMap::new();
        props_full.insert("size".to_string(), Value::from((1920i32, 1080i32)));
        props_full.insert("position".to_string(), Value::from((-1920i32, 0i32)));
        props_full.insert("mapping_id".to_string(), Value::from("DP-2"));
        let streams_full = Value::from(vec![(42u32, props_full)]);
        let owned_full = OwnedValue::try_from(streams_full).unwrap();
        assert_eq!(
            parse_portal_streams(&owned_full),
            Some(PortalStreamInfo {
                node_id: 42,
                logical_size: Some((1920, 1080)),
                position: Some((-1920, 0)),
                mapping_id: Some("DP-2".to_string()),
            })
        );

        // Stream with partial fields (only u32 size, empty mapping_id ignored)
        let mut props_partial: HashMap<String, Value<'_>> = HashMap::new();
        props_partial.insert("size".to_string(), Value::from((2560u32, 1440u32)));
        props_partial.insert("mapping_id".to_string(), Value::from(""));
        let streams_partial = Value::from(vec![(55u32, props_partial)]);
        let owned_partial = OwnedValue::try_from(streams_partial).unwrap();
        assert_eq!(
            parse_portal_streams(&owned_partial),
            Some(PortalStreamInfo {
                node_id: 55,
                logical_size: Some((2560, 1440)),
                position: None,
                mapping_id: None,
            })
        );

        // Stream without dict entries
        let props_empty: HashMap<String, Value<'_>> = HashMap::new();
        let streams_no_size = Value::from(vec![(77u32, props_empty)]);
        let owned_no_size = OwnedValue::try_from(streams_no_size).unwrap();
        assert_eq!(
            parse_portal_streams(&owned_no_size),
            Some(PortalStreamInfo {
                node_id: 77,
                logical_size: None,
                position: None,
                mapping_id: None,
            })
        );

        // Empty array -> None
        let empty: Vec<(u32, HashMap<String, Value<'_>>)> = Vec::new();
        let owned_empty = OwnedValue::try_from(Value::from(empty)).unwrap();
        assert_eq!(parse_portal_streams(&owned_empty), None);

        // Malformed structure -> None
        let malformed = OwnedValue::from(123u32);
        assert_eq!(parse_portal_streams(&malformed), None);
    }

    #[cfg(feature = "control")]
    #[test]
    fn lazy_wayland_control_validates_args_before_portal() {
        let ctrl = LazyWaylandControl::new();
        assert!(ctrl.type_text("bad\ntext", PasteShortcut::CtrlV).is_err());
        assert!(ctrl.type_text("", PasteShortcut::CtrlV).is_err());
        assert!(ctrl.scroll(None, ScrollDirection::Down, 0).is_err());
        assert!(ctrl.scroll(None, ScrollDirection::Up, 21).is_err());
        assert!(ctrl.capture_snapshot(0, 85).is_err());
    }
}
