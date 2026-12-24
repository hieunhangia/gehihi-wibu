//! Native Linux Wayland typing and control backend using `xdg-desktop-portal` v2
//! (`org.freedesktop.portal.RemoteDesktop` + `ConnectToEIS` via `reis`, with optional `org.freedesktop.portal.Clipboard`).

use std::env;
use std::io::{ErrorKind, Read, Write};
use std::os::fd::OwnedFd;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use ashpd::desktop::clipboard::{Clipboard, SetSelectionOptions};
use ashpd::desktop::remote_desktop::{DeviceType, RemoteDesktop, SelectDevicesOptions};
#[cfg(feature = "control")]
use ashpd::desktop::screencast::{
    CursorMode, OpenPipeWireRemoteOptions, Screencast, SelectSourcesOptions, SourceType, Stream,
};
use ashpd::desktop::{PersistMode, ResponseError, Session, SessionPortal};
use futures_util::{Stream as FuturesStream, StreamExt};
use tokio::runtime::Builder;
use tokio::sync::{Mutex as AsyncMutex, mpsc, oneshot};

use crate::token_store::{clear_restore_token, load_restore_token, save_restore_token};
use crate::typing::wayland_eis::{EisClient, PortalStreamInfo};
use crate::typing::wayland_wlr::{
    WaylandBackendKind, WaylandWlrSession, probe_wayland_protocols, select_wayland_backend,
};
use crate::typing::{
    ClipboardPasteTyper, DEFAULT_PASTE_RESTORE_DELAY, key_code_to_evdev, send_key_combo_with,
};
use platform_ports::{
    ClipboardPort, KeyCombo, KeyboardPort, PasteShortcut, TextTyper, TypeTextResult,
    validate_printable_text,
};
#[cfg(feature = "control")]
use crate::control::wayland_pw::PipeWireSnapshotReceiver;
#[cfg(feature = "control")]
use crate::control::{
    DEFAULT_DRAG_STEPS, mouse_button_to_evdev, run_click_with, run_drag_with,
};
#[cfg(feature = "control")]
use platform_ports::{
    MouseButton, NormalizedPoint, PointerPort, ScreenSnapshot, ScreenSnapshotPort, ScrollDirection,
    validate_scroll_ticks,
};
#[cfg(feature = "control")]
use crate::screen::frame::encode_frame_jpeg;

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

#[cfg(feature = "control")]
fn stream_to_portal_info(stream: &Stream) -> PortalStreamInfo {
    let logical_size = stream.size().and_then(|(w, h)| {
        if w > 0 && h > 0 {
            Some((w as u32, h as u32))
        } else {
            None
        }
    });
    let mapping_id = stream
        .mapping_id()
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    PortalStreamInfo {
        node_id: stream.pipe_wire_node_id(),
        logical_size,
        position: stream.position(),
        mapping_id,
    }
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

pub(crate) fn encode_clipboard_bytes(mime: &str, text: &str) -> Vec<u8> {
    if mime == "STRING" {
        text.chars()
            .map(|c| if (c as u32) <= 0xFF { c as u8 } else { b'?' })
            .collect()
    } else {
        text.as_bytes().to_vec()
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
    TypeTextUtf8 {
        text: String,
        reply: oneshot::Sender<Result<bool>>,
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

pub(crate) async fn close_portal_session<T: SessionPortal>(session: &Session<T>) {
    if tokio::time::timeout(SESSION_CLOSE_TIMEOUT, session.close())
        .await
        .is_err()
    {
        tracing::warn!("timed out closing Wayland portal session");
    }
}

#[cfg(feature = "control")]
struct ControlStreamState {
    pw_receiver: PipeWireSnapshotReceiver,
}

pub(crate) fn is_portal_cancelled_error(err: &anyhow::Error) -> bool {
    err.chain().any(|cause| {
        matches!(
            cause.downcast_ref::<ashpd::Error>(),
            Some(ashpd::Error::Response(ResponseError::Cancelled))
        )
    })
}

async fn run_portal_worker(
    include_control: bool,
    #[cfg(feature = "control")]
    ready_tx: std::sync::mpsc::SyncSender<Result<Option<ControlStreamState>>>,
    #[cfg(not(feature = "control"))]
    ready_tx: std::sync::mpsc::SyncSender<Result<()>>,
    cmd_rx: mpsc::UnboundedReceiver<PortalCommand>,
    alive: Arc<AtomicBool>,
) {
    #[cfg(feature = "control")]
    let token_path = if include_control {
        control_restore_token_path()
    } else {
        typing_restore_token_path()
    };
    #[cfg(not(feature = "control"))]
    let token_path = typing_restore_token_path();

    let saved_token = token_path.as_ref().and_then(|p| load_restore_token(p));
    let retry_cmd_rx = match try_connect_and_run_portal(
        include_control,
        saved_token.as_deref(),
        &ready_tx,
        cmd_rx,
        &alive,
    )
    .await
    {
        Ok(()) => return,
        Err((err, cmd_rx)) => {
            if saved_token.is_some() && !is_portal_cancelled_error(&err) {
                if let Some(ref path) = token_path {
                    clear_restore_token(path);
                }
                tracing::warn!(
                    error = %err,
                    include_control,
                    "Wayland portal handshake with restore token failed; cleared stale token and retrying once"
                );
                Some(cmd_rx)
            } else {
                alive.store(false, Ordering::Release);
                let _ = ready_tx.send(Err(err));
                return;
            }
        }
    };

    if let Some(cmd_rx) = retry_cmd_rx
        && let Err((err, _)) =
            try_connect_and_run_portal(include_control, None, &ready_tx, cmd_rx, &alive).await
    {
        alive.store(false, Ordering::Release);
        let _ = ready_tx.send(Err(err));
    }
}

/// Extract the exact D-Bus object path from an `ashpd::desktop::Session` via its
/// `serde::Serialize` impl (which delegates directly to `ObjectPath::serialize`).
fn session_object_path<T: SessionPortal>(session: &Session<T>) -> Option<String> {
    struct PathCapture;
    #[derive(Debug)]
    struct CaptureError;
    impl std::fmt::Display for CaptureError {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("unexpected non-string serialization for Session object path")
        }
    }
    impl std::error::Error for CaptureError {}
    impl serde::ser::Error for CaptureError {
        fn custom<M: std::fmt::Display>(_msg: M) -> Self {
            Self
        }
    }
    impl serde::Serializer for PathCapture {
        type Ok = String;
        type Error = CaptureError;
        type SerializeSeq = serde::ser::Impossible<String, CaptureError>;
        type SerializeTuple = serde::ser::Impossible<String, CaptureError>;
        type SerializeTupleStruct = serde::ser::Impossible<String, CaptureError>;
        type SerializeTupleVariant = serde::ser::Impossible<String, CaptureError>;
        type SerializeMap = serde::ser::Impossible<String, CaptureError>;
        type SerializeStruct = serde::ser::Impossible<String, CaptureError>;
        type SerializeStructVariant = serde::ser::Impossible<String, CaptureError>;

        fn serialize_str(self, v: &str) -> std::result::Result<String, CaptureError> {
            Ok(v.to_string())
        }
        fn serialize_bool(self, _v: bool) -> std::result::Result<String, CaptureError> { Err(CaptureError) }
        fn serialize_i8(self, _v: i8) -> std::result::Result<String, CaptureError> { Err(CaptureError) }
        fn serialize_i16(self, _v: i16) -> std::result::Result<String, CaptureError> { Err(CaptureError) }
        fn serialize_i32(self, _v: i32) -> std::result::Result<String, CaptureError> { Err(CaptureError) }
        fn serialize_i64(self, _v: i64) -> std::result::Result<String, CaptureError> { Err(CaptureError) }
        fn serialize_u8(self, _v: u8) -> std::result::Result<String, CaptureError> { Err(CaptureError) }
        fn serialize_u16(self, _v: u16) -> std::result::Result<String, CaptureError> { Err(CaptureError) }
        fn serialize_u32(self, _v: u32) -> std::result::Result<String, CaptureError> { Err(CaptureError) }
        fn serialize_u64(self, _v: u64) -> std::result::Result<String, CaptureError> { Err(CaptureError) }
        fn serialize_f32(self, _v: f32) -> std::result::Result<String, CaptureError> { Err(CaptureError) }
        fn serialize_f64(self, _v: f64) -> std::result::Result<String, CaptureError> { Err(CaptureError) }
        fn serialize_char(self, _v: char) -> std::result::Result<String, CaptureError> { Err(CaptureError) }
        fn serialize_bytes(self, _v: &[u8]) -> std::result::Result<String, CaptureError> { Err(CaptureError) }
        fn serialize_none(self) -> std::result::Result<String, CaptureError> { Err(CaptureError) }
        fn serialize_some<V: ?Sized + serde::Serialize>(self, _v: &V) -> std::result::Result<String, CaptureError> { Err(CaptureError) }
        fn serialize_unit(self) -> std::result::Result<String, CaptureError> { Err(CaptureError) }
        fn serialize_unit_struct(self, _name: &'static str) -> std::result::Result<String, CaptureError> { Err(CaptureError) }
        fn serialize_unit_variant(self, _name: &'static str, _idx: u32, _var: &'static str) -> std::result::Result<String, CaptureError> { Err(CaptureError) }
        fn serialize_newtype_struct<V: ?Sized + serde::Serialize>(self, _name: &'static str, v: &V) -> std::result::Result<String, CaptureError> { v.serialize(self) }
        fn serialize_newtype_variant<V: ?Sized + serde::Serialize>(self, _name: &'static str, _idx: u32, _var: &'static str, _v: &V) -> std::result::Result<String, CaptureError> { Err(CaptureError) }
        fn serialize_seq(self, _len: Option<usize>) -> std::result::Result<Self::SerializeSeq, CaptureError> { Err(CaptureError) }
        fn serialize_tuple(self, _len: usize) -> std::result::Result<Self::SerializeTuple, CaptureError> { Err(CaptureError) }
        fn serialize_tuple_struct(self, _name: &'static str, _len: usize) -> std::result::Result<Self::SerializeTupleStruct, CaptureError> { Err(CaptureError) }
        fn serialize_tuple_variant(self, _name: &'static str, _idx: u32, _var: &'static str, _len: usize) -> std::result::Result<Self::SerializeTupleVariant, CaptureError> { Err(CaptureError) }
        fn serialize_map(self, _len: Option<usize>) -> std::result::Result<Self::SerializeMap, CaptureError> { Err(CaptureError) }
        fn serialize_struct(self, _name: &'static str, _len: usize) -> std::result::Result<Self::SerializeStruct, CaptureError> { Err(CaptureError) }
        fn serialize_struct_variant(self, _name: &'static str, _idx: u32, _var: &'static str, _len: usize) -> std::result::Result<Self::SerializeStructVariant, CaptureError> { Err(CaptureError) }
    }
    serde::Serialize::serialize(session, PathCapture).ok()
}

async fn try_connect_and_run_portal(
    include_control: bool,
    saved_token: Option<&str>,
    #[cfg(feature = "control")]
    ready_tx: &std::sync::mpsc::SyncSender<Result<Option<ControlStreamState>>>,
    #[cfg(not(feature = "control"))]
    ready_tx: &std::sync::mpsc::SyncSender<Result<()>>,
    cmd_rx: mpsc::UnboundedReceiver<PortalCommand>,
    alive: &Arc<AtomicBool>,
) -> std::result::Result<(), (anyhow::Error, mpsc::UnboundedReceiver<PortalCommand>)> {
    macro_rules! try_or_return {
        ($expr:expr) => {
            match $expr {
                Ok(val) => val,
                Err(err) => return Err((err, cmd_rx)),
            }
        };
    }

    let conn = try_or_return!(
        tokio::time::timeout(HANDSHAKE_TIMEOUT, ashpd::zbus::Connection::session())
            .await
            .context("timed out connecting to D-Bus session bus")
            .and_then(|r| r.context("failed to connect to D-Bus session bus"))
    );

    let remote_desktop = try_or_return!(
        tokio::time::timeout(
            HANDSHAKE_TIMEOUT,
            RemoteDesktop::with_connection(conn.clone()),
        )
        .await
        .context("timed out creating RemoteDesktop portal proxy")
        .and_then(|r| r.context("failed to create RemoteDesktop portal proxy"))
    );

    let clipboard = Arc::new(try_or_return!(
        tokio::time::timeout(HANDSHAKE_TIMEOUT, Clipboard::with_connection(conn.clone()))
            .await
            .context("timed out creating Clipboard portal proxy")
            .and_then(|r| r.context("failed to create Clipboard portal proxy"))
    ));

    #[cfg(feature = "control")]
    let screencast = if include_control {
        Some(try_or_return!(
            tokio::time::timeout(HANDSHAKE_TIMEOUT, Screencast::with_connection(conn.clone()))
                .await
                .context("timed out creating ScreenCast portal proxy")
                .and_then(|r| r.context("failed to create ScreenCast portal proxy"))
        ))
    } else {
        None
    };

    let session = Arc::new(try_or_return!(
        tokio::time::timeout(
            HANDSHAKE_TIMEOUT,
            remote_desktop.create_session(Default::default()),
        )
        .await
        .context("timed out calling RemoteDesktop.CreateSession")
        .and_then(|r| r.context("RemoteDesktop.CreateSession failed"))
    ));

    macro_rules! try_or_close {
        ($expr:expr) => {
            match $expr {
                Ok(val) => val,
                Err(err) => {
                    close_portal_session(&session).await;
                    return Err((err, cmd_rx));
                }
            }
        };
    }

    // Subscribe to Session.Closed right after creating the session so no early close is missed.
    let mut session_closed = Box::pin(try_or_close!(
        session
            .receive_closed()
            .await
            .context("failed to subscribe to Session.Closed")
    ));

    #[cfg(feature = "control")]
    let device_types = if include_control {
        DeviceType::KEYBOARD | DeviceType::POINTER
    } else {
        DeviceType::KEYBOARD
    };
    #[cfg(not(feature = "control"))]
    let device_types = DeviceType::KEYBOARD;

    let select_devices_req = try_or_close!(
        tokio::time::timeout(
            HANDSHAKE_TIMEOUT,
            remote_desktop.select_devices(
                &session,
                SelectDevicesOptions::default()
                    .set_devices(device_types)
                    .set_persist_mode(PersistMode::ExplicitlyRevoked)
                    .set_restore_token(saved_token),
            ),
        )
        .await
        .context("timed out calling RemoteDesktop.SelectDevices")
        .and_then(|r| r.context("RemoteDesktop.SelectDevices failed"))
    );
    try_or_close!(
        select_devices_req
            .response()
            .context("RemoteDesktop.SelectDevices response failed")
    );

    #[cfg(feature = "control")]
    if let Some(ref sc) = screencast {
        let select_sources_req = try_or_close!(
            tokio::time::timeout(
                HANDSHAKE_TIMEOUT,
                sc.select_sources(
                    &session,
                    SelectSourcesOptions::default()
                        .set_sources(SourceType::MONITOR)
                        .set_multiple(false)
                        .set_cursor_mode(CursorMode::EMBEDDED),
                ),
            )
            .await
            .context("timed out calling ScreenCast.SelectSources")
            .and_then(|r| r.context("ScreenCast.SelectSources failed"))
        );
        try_or_close!(
            select_sources_req
                .response()
                .context("ScreenCast.SelectSources response failed")
        );
    }

    let clipboard_requested = match tokio::time::timeout(
        HANDSHAKE_TIMEOUT,
        clipboard.request(&session, Default::default()),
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

    // Subscribe to clipboard signals BEFORE calling Start so no initial SelectionOwnerChanged is missed.
    let (mut owner_changed, mut transfer_req) = if clipboard_requested {
        let oc = Box::pin(try_or_close!(
            clipboard
                .receive_selection_owner_changed::<RemoteDesktop>()
                .await
                .context("failed to subscribe to Clipboard.SelectionOwnerChanged")
        ));
        let tr = Box::pin(try_or_close!(
            clipboard
                .receive_selection_transfer::<RemoteDesktop>()
                .await
                .context("failed to subscribe to Clipboard.SelectionTransfer")
        ));
        (Some(oc), Some(tr))
    } else {
        (None, None)
    };

    let start_req = try_or_close!(
        tokio::time::timeout(
            DEFAULT_PORTAL_START_TIMEOUT,
            remote_desktop.start(&session, None, Default::default()),
        )
        .await
        .context("timed out waiting for RemoteDesktop.Start portal dialog")
        .and_then(|r| r.context("RemoteDesktop.Start request failed"))
    );

    let start_response = try_or_close!(
        start_req
            .response()
            .context("RemoteDesktop.Start response failed")
    );

    let clipboard_enabled = clipboard_requested && start_response.is_clipboard_enabled();
    if !clipboard_enabled {
        owner_changed = None;
        transfer_req = None;
        tracing::warn!(
            clipboard_requested,
            "Wayland portal clipboard is disabled for this session; keyboard/pointer input will continue without clipboard"
        );
    }

    if let Some(new_token) = start_response
        .restore_token()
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
            && let Err(err) = save_restore_token(&path, new_token)
        {
            tracing::debug!(error = %err, "failed to persist Wayland restore token");
        }
    }

    #[cfg(feature = "control")]
    let (control_stream, stream_info) = if let Some(sc) = screencast {
        let first_stream = try_or_close!(
            start_response
                .streams()
                .first()
                .context("RemoteDesktop.Start did not return any ScreenCast streams")
        );
        let info = stream_to_portal_info(first_stream);

        let pw_fd: OwnedFd = try_or_close!(
            tokio::time::timeout(
                HANDSHAKE_TIMEOUT,
                sc.open_pipe_wire_remote(&session, OpenPipeWireRemoteOptions::default()),
            )
            .await
            .context("timed out calling ScreenCast.OpenPipeWireRemote")
            .and_then(|r| r.context("ScreenCast.OpenPipeWireRemote failed"))
        );
        let pw_receiver = try_or_close!(PipeWireSnapshotReceiver::start(pw_fd, info.node_id));
        (Some(ControlStreamState { pw_receiver }), Some(info))
    } else {
        (None, None)
    };
    #[cfg(not(feature = "control"))]
    let stream_info: Option<PortalStreamInfo> = None;

    let eis_fd: OwnedFd = try_or_close!(
        tokio::time::timeout(
            HANDSHAKE_TIMEOUT,
            remote_desktop.connect_to_eis(&session, Default::default()),
        )
        .await
        .context("timed out calling RemoteDesktop.ConnectToEIS")
        .and_then(|r| r.context(
            "RemoteDesktop.ConnectToEIS failed; compositor portal must support XDG RemoteDesktop Portal v2 with EIS",
        ))
    );
    let mut eis = try_or_close!(
        EisClient::connect(eis_fd, include_control, stream_info, HANDSHAKE_TIMEOUT)
            .await
            .context("failed to establish EIS input session")
    );

    let session_path = try_or_close!(
        session_object_path(&session)
            .context("failed to extract D-Bus object path from RemoteDesktop session")
    );

    #[cfg(feature = "control")]
    let _ = ready_tx.send(Ok(control_stream));
    #[cfg(not(feature = "control"))]
    let _ = ready_tx.send(Ok(()));

    let state = Arc::new(AsyncMutex::new(ClipboardState::default()));
    let mut cmd_rx = cmd_rx;

    loop {
        tokio::select! {
            cmd = cmd_rx.recv() => {
                let Some(cmd) = cmd else {
                    break;
                };
                match cmd {
                    PortalCommand::KeyboardKeycode { keycode, pressed, reply } => {
                        let res = eis.send_key(keycode, pressed);
                        let _ = reply.send(res);
                    }
                    PortalCommand::TypeTextUtf8 { text, reply } => {
                        let res = eis.send_text_utf8(&text);
                        let _ = reply.send(res);
                    }
                    #[cfg(feature = "control")]
                    PortalCommand::PointerMotionAbsolute { point, reply } => {
                        let res = eis.send_pointer_motion_absolute(point);
                        let _ = reply.send(res);
                    }
                    #[cfg(feature = "control")]
                    PortalCommand::PointerButton { button, pressed, reply } => {
                        let res = eis.send_pointer_button(button, pressed);
                        let _ = reply.send(res);
                    }
                    #[cfg(feature = "control")]
                    PortalCommand::PointerScrollDiscrete { direction, ticks, reply } => {
                        let res = eis.send_pointer_scroll_discrete(direction, ticks);
                        let _ = reply.send(res);
                    }
                    PortalCommand::ClipboardGetText { timeout, reply } => {
                        if !clipboard_enabled {
                            let _ = reply.send(Err(anyhow!("{CLIPBOARD_UNSUPPORTED_MSG}")));
                            continue;
                        }
                        let clipboard = Arc::clone(&clipboard);
                        let session = Arc::clone(&session);
                        let state = Arc::clone(&state);
                        tokio::spawn(async move {
                            let res = handle_clipboard_get_text(clipboard, session, state, timeout).await;
                            let _ = reply.send(res);
                        });
                    }
                    PortalCommand::ClipboardSetText { text, timeout, reply } => {
                        if !clipboard_enabled {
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

                        let res = tokio::time::timeout(
                            timeout,
                            clipboard.set_selection(
                                &session,
                                SetSelectionOptions::default().set_mime_types(ADVERTISED_TEXT_MIMES),
                            ),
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
                        if !clipboard_enabled {
                            let _ = reply.send(Err(anyhow!("{CLIPBOARD_UNSUPPORTED_MSG}")));
                            continue;
                        }
                        {
                            let mut guard = state.lock().await;
                            guard.owned_text = None;
                            guard.session_is_owner = false;
                            guard.available_mimes.clear();
                        }

                        let res = tokio::time::timeout(
                            timeout,
                            clipboard.set_selection(
                                &session,
                                SetSelectionOptions::default().set_mime_types(&[]),
                            ),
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
            closed = session_closed.next() => {
                tracing::info!(
                    has_details = closed.is_some(),
                    "Wayland RemoteDesktop portal session was closed by the compositor/user"
                );
                break;
            }
            eis_res = eis.next_event_and_handle() => {
                if let Err(err) = eis_res {
                    tracing::warn!(error = %err, "Wayland EIS event stream terminated");
                    break;
                }
            }
            sig = next_optional_signal(&mut owner_changed) => {
                let Some((sig_session, details)) = sig else {
                    break;
                };
                if session_object_path(&sig_session).as_deref() == Some(session_path.as_str()) {
                    let is_owner = details.session_is_owner().unwrap_or(false);
                    let mimes = details.mime_types().to_vec();
                    let mut guard = state.lock().await;
                    guard.session_is_owner = is_owner;
                    guard.available_mimes = mimes;
                    if !is_owner {
                        guard.owned_text = None;
                    }
                }
            }
            sig = next_optional_signal(&mut transfer_req) => {
                let Some((sig_session, mime_type, serial)) = sig else {
                    break;
                };
                if session_object_path(&sig_session).as_deref() == Some(session_path.as_str()) {
                    let clipboard = Arc::clone(&clipboard);
                    let session = Arc::clone(&session);
                    let state = Arc::clone(&state);
                    tokio::spawn(async move {
                        handle_selection_transfer(clipboard, session, state, mime_type, serial).await;
                    });
                }
            }
        }
    }

    drop(session_closed);
    drop(owner_changed);
    drop(transfer_req);
    eis.shutdown();
    alive.store(false, Ordering::Release);
    close_portal_session(&session).await;
    Ok(())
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
    clipboard: Arc<Clipboard>,
    session: Arc<Session<RemoteDesktop>>,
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
        let call = clipboard.selection_read(&session, mime.as_str());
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
    clipboard: Arc<Clipboard>,
    session: Arc<Session<RemoteDesktop>>,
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
            clipboard.selection_write_done(&session, serial, false),
        )
        .await;
        return;
    };

    let write_res = tokio::time::timeout(
        TRANSFER_WRITE_TIMEOUT,
        clipboard.selection_write(&session, serial),
    )
    .await;

    let success = match write_res {
        Ok(Ok(zfd)) => {
            let std_fd: OwnedFd = zfd.into();
            let encoded = encode_clipboard_bytes(&mime_type, &text);
            write_owned_fd_with_timeout(std_fd, encoded, TRANSFER_WRITE_TIMEOUT)
                .await
                .is_ok()
        }
        _ => false,
    };

    let _: std::result::Result<_, _> = tokio::time::timeout(
        SELECTION_WRITE_DONE_TIMEOUT,
        clipboard.selection_write_done(&session, serial, success),
    )
    .await;
}

async fn next_optional_signal<S: FuturesStream>(stream: &mut Option<Pin<Box<S>>>) -> Option<S::Item> {
    match stream {
        Some(s) => s.next().await,
        None => std::future::pending().await,
    }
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
                    run_portal_worker(include_control, ready_tx, cmd_rx, alive_worker).await;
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

    /// Opportunistically inject UTF-8 text via EIS `ei_text.utf8`.
    /// Returns `Ok(true)` if handled, or `Ok(false)` if the compositor did not advertise `ei::Text`.
    pub fn try_type_text_utf8(&self, text: &str) -> Result<bool> {
        if !self.is_alive() {
            bail!("Wayland portal session is no longer active");
        }
        let (reply_tx, reply_rx) = oneshot::channel();
        self.cmd_tx
            .send(PortalCommand::TypeTextUtf8 {
                text: text.to_string(),
                reply: reply_tx,
            })
            .map_err(|_| anyhow!("Wayland portal session channel closed"))?;
        reply_rx
            .blocking_recv()
            .context("Wayland portal session dropped text utf8 reply")?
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
            .map(|&k| key_code_to_evdev(k))
            .collect();
        let key = key_code_to_evdev(combo.key);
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
        let evdev = mouse_button_to_evdev(button) as u32;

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
        let evdev = mouse_button_to_evdev(button) as u32;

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
        let chars_typed = validate_printable_text(text)?;

        if !is_native_wayland() {
            bail!("Text typing on Linux is only supported on native Wayland (X11 is not supported)");
        }

        let session = self.get_or_connect_session()?;
        if let WaylandSessionBackend::Portal(ref portal) = session {
            match portal.try_type_text_utf8(text) {
                Ok(true) => return Ok(TypeTextResult { chars_typed }),
                Ok(false) => {}
                Err(err) => {
                    tracing::debug!(error = %err, "EIS TextUtf8 failed; falling back to clipboard paste");
                }
            }
        }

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
        let chars_typed = validate_printable_text(text)?;

        if !is_native_wayland() {
            bail!("Text typing on Linux is only supported on native Wayland (X11 is not supported)");
        }

        let session = self.get_or_connect_session()?;
        if let WaylandSessionBackend::Portal(ref portal) = session {
            match portal.try_type_text_utf8(text) {
                Ok(true) => return Ok(TypeTextResult { chars_typed }),
                Ok(false) => {}
                Err(err) => {
                    tracing::debug!(error = %err, "EIS TextUtf8 failed; falling back to clipboard paste");
                }
            }
        }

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
    fn encode_clipboard_bytes_handles_utf8_and_latin1_string() {
        assert_eq!(
            encode_clipboard_bytes("STRING", "café 😊"),
            vec![b'c', b'a', b'f', 0xE9, b' ', b'?']
        );
        let vn = "Xin chào Việt Nam! 😊";
        assert_eq!(
            encode_clipboard_bytes("text/plain;charset=utf-8", vn),
            vn.as_bytes()
        );
        assert_eq!(encode_clipboard_bytes("UTF8_STRING", vn), vn.as_bytes());
        assert_eq!(encode_clipboard_bytes("text/plain", vn), vn.as_bytes());
    }

    #[test]
    fn is_portal_cancelled_error_detects_ashpd_cancelled() {
        let cancelled = anyhow::Error::new(ashpd::Error::Response(ResponseError::Cancelled))
            .context("RemoteDesktop.Start response failed");
        assert!(is_portal_cancelled_error(&cancelled));

        let other_resp = anyhow::Error::new(ashpd::Error::Response(ResponseError::Other));
        assert!(!is_portal_cancelled_error(&other_resp));

        let generic = anyhow!("some unrelated portal error");
        assert!(!is_portal_cancelled_error(&generic));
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
    fn lazy_wayland_control_validates_args_before_portal() {
        let ctrl = LazyWaylandControl::new();
        assert!(ctrl.type_text("bad\ntext", PasteShortcut::CtrlV).is_err());
        assert!(ctrl.type_text("", PasteShortcut::CtrlV).is_err());
        assert!(ctrl.scroll(None, ScrollDirection::Down, 0).is_err());
        assert!(ctrl.scroll(None, ScrollDirection::Up, 21).is_err());
        assert!(ctrl.capture_snapshot(0, 85).is_err());
    }
}
