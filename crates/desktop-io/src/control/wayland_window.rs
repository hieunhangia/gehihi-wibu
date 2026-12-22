//! Native Linux Wayland window management backends for wlroots compositors
//! (`zwlr_foreign_toplevel_manager_v1`), KDE Plasma (KWin D-Bus Scripting),
//! and GNOME/Mutter routing.

use std::env;
use std::fs::OpenOptions;
use std::io::{ErrorKind, Write};
use std::os::fd::AsFd;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};
use serde_json::Value;
use tokio::io::unix::AsyncFd;
use tokio::runtime::Builder;
use tokio::sync::{mpsc, oneshot};
use wayland_client::backend::WaylandError;
use wayland_client::protocol::wl_callback::{self, WlCallback};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::WlSeat;
use wayland_client::{Connection, Dispatch, QueueHandle};
use wayland_protocols_wlr::foreign_toplevel::v1::client::zwlr_foreign_toplevel_handle_v1::{
    self, ZwlrForeignToplevelHandleV1,
};
use wayland_protocols_wlr::foreign_toplevel::v1::client::zwlr_foreign_toplevel_manager_v1::{
    self, ZwlrForeignToplevelManagerV1,
};
use zbus::Proxy;

use super::WindowInfo;
use super::system::validate_wayland_window_id;

const KWIN_BUS: &str = "org.kde.KWin";
const KWIN_SCRIPTING_PATH: &str = "/Scripting";
const KWIN_SCRIPTING_IFACE: &str = "org.kde.kwin.Scripting";
const KWIN_SCRIPT_IFACE: &str = "org.kde.kwin.Script";
const KWIN_CALLBACK_IFACE: &str = "io.gehihi.KWinCallback";
const KWIN_CALLBACK_METHOD: &str = "Report";
const KWIN_SCRIPT_TIMEOUT: Duration = Duration::from_secs(5);
const WLR_TOPLEVEL_CMD_TIMEOUT: Duration = Duration::from_secs(5);

static KWIN_NONCE: AtomicU64 = AtomicU64::new(1);

pub(crate) const GNOME_UNSUPPORTED_MSG: &str = "Window listing and focusing via window_control is not supported on GNOME/Mutter Wayland due to compositor security restrictions; use press_hotkey (e.g. Alt+Tab or Super) or click_screen instead";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LinuxWindowBackendKind {
    Hyprland,
    Sway,
    Niri,
    KWin,
    WlrForeignToplevel,
    GnomeUnsupported,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KWinWindowAction {
    Focus,
    Close,
}

/// Selects the active Linux Wayland window management backend.
pub(crate) fn select_linux_window_backend(
    has_hyprland: bool,
    has_sway: bool,
    has_niri: bool,
    desktop_env: Option<&str>,
    has_wlr_foreign_toplevel: bool,
) -> LinuxWindowBackendKind {
    if has_hyprland {
        return LinuxWindowBackendKind::Hyprland;
    }
    if has_sway {
        return LinuxWindowBackendKind::Sway;
    }
    if has_niri {
        return LinuxWindowBackendKind::Niri;
    }

    if let Some(env_val) = desktop_env {
        let mut is_kde = false;
        let mut is_gnome = false;
        for tok in env_val.split(':') {
            let t = tok.trim().to_ascii_lowercase();
            if t == "kde" || t.contains("plasma") {
                is_kde = true;
            } else if t.contains("gnome") {
                is_gnome = true;
            }
        }
        if is_kde {
            return LinuxWindowBackendKind::KWin;
        }
        if is_gnome {
            return if has_wlr_foreign_toplevel {
                LinuxWindowBackendKind::WlrForeignToplevel
            } else {
                LinuxWindowBackendKind::GnomeUnsupported
            };
        }
    }

    if has_wlr_foreign_toplevel {
        LinuxWindowBackendKind::WlrForeignToplevel
    } else {
        LinuxWindowBackendKind::Unknown
    }
}

/// Parses the JSON array reported back from the KWin window-listing script.
pub(crate) fn parse_kwin_windows_json(json_str: &str) -> Result<Vec<WindowInfo>> {
    let val: Value = serde_json::from_str(json_str).context("Invalid JSON from KWin script")?;
    let Some(arr) = val.as_array() else {
        bail!("Expected JSON array from KWin window listing script");
    };

    let mut windows = Vec::with_capacity(arr.len());
    for obj in arr {
        let Some(id) = obj.get("id").and_then(Value::as_str) else {
            continue;
        };
        let id = id.trim();
        if id.is_empty() {
            continue;
        }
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
            id: id.to_string(),
            title,
            app_id,
            is_focused,
        });
    }

    Ok(windows)
}

/// Builds a KWin JS script (Plasma 5 & 6 compatible) that reports open normal windows via D-Bus.
pub(crate) fn build_kwin_list_script(service: &str, path: &str, iface: &str, method: &str) -> String {
    let svc_lit = serde_json::to_string(service).expect("string JSON serialization");
    let path_lit = serde_json::to_string(path).expect("string JSON serialization");
    let iface_lit = serde_json::to_string(iface).expect("string JSON serialization");
    let method_lit = serde_json::to_string(method).expect("string JSON serialization");

    format!(
        r#"(function() {{
    var list = (typeof workspace.windowList === "function")
        ? workspace.windowList()
        : ((typeof workspace.clientList === "function") ? workspace.clientList() : []);
    var active = (typeof workspace.activeWindow !== "undefined")
        ? workspace.activeWindow
        : workspace.activeClient;
    var out = [];
    for (var i = 0; i < list.length; i++) {{
        var w = list[i];
        if (!w) continue;
        var isNormal = w.normalWindow || (!w.desktopWindow && !w.dock && !w.splash && !w.skipTaskbar);
        if (!isNormal) continue;
        out.push({{
            id: String(w.internalId || ""),
            title: String(w.caption || ""),
            app_id: String(w.desktopFileName || w.resourceClass || ""),
            is_focused: w === active
        }});
    }}
    callDBus({svc_lit}, {path_lit}, {iface_lit}, {method_lit}, JSON.stringify(out));
}})();"#
    )
}

/// Builds a KWin JS script (Plasma 5 & 6 compatible) to focus or close a specific window ID.
pub(crate) fn build_kwin_action_script(
    action: KWinWindowAction,
    window_id: &str,
    service: &str,
    path: &str,
    iface: &str,
    method: &str,
) -> Result<String> {
    let safe_id = validate_wayland_window_id("kwin", window_id)?;
    let target_lit = serde_json::to_string(&safe_id).context("Failed to serialize window id")?;
    let svc_lit = serde_json::to_string(service).context("Failed to serialize D-Bus service")?;
    let path_lit = serde_json::to_string(path).context("Failed to serialize D-Bus path")?;
    let iface_lit = serde_json::to_string(iface).context("Failed to serialize D-Bus interface")?;
    let method_lit = serde_json::to_string(method).context("Failed to serialize D-Bus method")?;

    let action_body = match action {
        KWinWindowAction::Focus => {
            r#"if (w.minimized) { w.minimized = false; }
        if (typeof workspace.activeWindow !== "undefined") {
            workspace.activeWindow = w;
        } else {
            workspace.activeClient = w;
        }
        status = "ok";"#
        }
        KWinWindowAction::Close => {
            r#"w.closeWindow();
        status = "ok";"#
        }
    };

    Ok(format!(
        r#"(function() {{
    var targetId = {target_lit};
    var list = (typeof workspace.windowList === "function")
        ? workspace.windowList()
        : ((typeof workspace.clientList === "function") ? workspace.clientList() : []);
    var status = "not_found";
    for (var i = 0; i < list.length; i++) {{
        var w = list[i];
        if (!w) continue;
        if (String(w.internalId || "") === targetId) {{
            {action_body}
            break;
        }}
    }}
    callDBus({svc_lit}, {path_lit}, {iface_lit}, {method_lit}, status);
}})();"#
    ))
}

/// Parses a `zwlr_foreign_toplevel_handle_v1::state` byte array of native-endian `u32`
/// values and returns `true` if `State::Activated` is present.
pub(crate) fn parse_wlr_toplevel_state_activated(state_bytes: &[u8]) -> bool {
    let activated = zwlr_foreign_toplevel_handle_v1::State::Activated as u32;
    state_bytes
        .as_chunks::<4>()
        .0
        .iter()
        .any(|&chunk| u32::from_ne_bytes(chunk) == activated)
}

#[derive(Default)]
struct WlrToplevelProbeState {
    has_manager: bool,
    has_seat: bool,
}

impl Dispatch<WlRegistry, ()> for WlrToplevelProbeState {
    fn event(
        state: &mut Self,
        _registry: &WlRegistry,
        event: wl_registry::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global { interface, .. } = event {
            match interface.as_str() {
                "zwlr_foreign_toplevel_manager_v1" => state.has_manager = true,
                "wl_seat" => state.has_seat = true,
                _ => {}
            }
        }
    }
}

/// Lightweight registry probe checking whether the active Wayland compositor exposes both
/// `zwlr_foreign_toplevel_manager_v1` and `wl_seat`.
pub(crate) fn probe_wlr_foreign_toplevel() -> bool {
    let Ok(conn) = Connection::connect_to_env() else {
        return false;
    };
    let display = conn.display();
    let mut event_queue = conn.new_event_queue::<WlrToplevelProbeState>();
    let qh = event_queue.handle();
    let mut state = WlrToplevelProbeState::default();
    let _registry = display.get_registry(&qh, ());
    if event_queue.roundtrip(&mut state).is_err() {
        return false;
    }
    state.has_manager && state.has_seat
}

struct TrackedToplevel {
    id: String,
    handle: ZwlrForeignToplevelHandleV1,
    pending_title: String,
    pending_app_id: String,
    pending_is_focused: bool,
    title: String,
    app_id: String,
    is_focused: bool,
}

struct WlrToplevelState {
    seat: Option<WlSeat>,
    manager: Option<ZwlrForeignToplevelManagerV1>,
    finished: bool,
    next_seq: u64,
    toplevels: Vec<TrackedToplevel>,
    pending_lists: Vec<(u64, std::sync::mpsc::SyncSender<Result<Vec<WindowInfo>>>)>,
    next_sync_id: u64,
}

impl WlrToplevelState {
    fn new() -> Self {
        Self {
            seat: None,
            manager: None,
            finished: false,
            next_seq: 1,
            toplevels: Vec::new(),
            pending_lists: Vec::new(),
            next_sync_id: 1,
        }
    }

    fn snapshot_windows(&self) -> Vec<WindowInfo> {
        self.toplevels
            .iter()
            .map(|t| WindowInfo {
                id: t.id.clone(),
                title: t.title.clone(),
                app_id: t.app_id.clone(),
                is_focused: t.is_focused,
            })
            .collect()
    }
}

impl Dispatch<WlRegistry, ()> for WlrToplevelState {
    fn event(
        state: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        _data: &(),
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            match interface.as_str() {
                "wl_seat" if state.seat.is_none() => {
                    state.seat = Some(registry.bind::<WlSeat, _, _>(name, version.min(7), qh, ()));
                }
                "zwlr_foreign_toplevel_manager_v1" if state.manager.is_none() => {
                    state.manager = Some(registry.bind::<ZwlrForeignToplevelManagerV1, _, _>(
                        name,
                        version.min(3),
                        qh,
                        (),
                    ));
                }
                _ => {}
            }
        }
    }
}

wayland_client::delegate_noop!(WlrToplevelState: ignore WlSeat);

impl Dispatch<ZwlrForeignToplevelManagerV1, ()> for WlrToplevelState {
    fn event(
        state: &mut Self,
        _proxy: &ZwlrForeignToplevelManagerV1,
        event: zwlr_foreign_toplevel_manager_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_foreign_toplevel_manager_v1::Event::Toplevel { toplevel } => {
                let seq = state.next_seq;
                state.next_seq += 1;
                state.toplevels.push(TrackedToplevel {
                    id: format!("wlr-{seq}"),
                    handle: toplevel,
                    pending_title: String::new(),
                    pending_app_id: String::new(),
                    pending_is_focused: false,
                    title: String::new(),
                    app_id: String::new(),
                    is_focused: false,
                });
            }
            zwlr_foreign_toplevel_manager_v1::Event::Finished => {
                state.manager = None;
                state.finished = true;
            }
            _ => {}
        }
    }

    wayland_client::event_created_child!(WlrToplevelState, ZwlrForeignToplevelManagerV1, [
        zwlr_foreign_toplevel_manager_v1::EVT_TOPLEVEL_OPCODE => (ZwlrForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<ZwlrForeignToplevelHandleV1, ()> for WlrToplevelState {
    fn event(
        state: &mut Self,
        proxy: &ZwlrForeignToplevelHandleV1,
        event: zwlr_foreign_toplevel_handle_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_foreign_toplevel_handle_v1::Event::Title { title } => {
                if let Some(entry) = state.toplevels.iter_mut().find(|t| t.handle == *proxy) {
                    entry.pending_title = title;
                }
            }
            zwlr_foreign_toplevel_handle_v1::Event::AppId { app_id } => {
                if let Some(entry) = state.toplevels.iter_mut().find(|t| t.handle == *proxy) {
                    entry.pending_app_id = app_id;
                }
            }
            zwlr_foreign_toplevel_handle_v1::Event::State { state: raw } => {
                if let Some(entry) = state.toplevels.iter_mut().find(|t| t.handle == *proxy) {
                    entry.pending_is_focused = parse_wlr_toplevel_state_activated(&raw);
                }
            }
            zwlr_foreign_toplevel_handle_v1::Event::Done => {
                if let Some(entry) = state.toplevels.iter_mut().find(|t| t.handle == *proxy) {
                    entry.title = entry.pending_title.clone();
                    entry.app_id = entry.pending_app_id.clone();
                    entry.is_focused = entry.pending_is_focused;
                }
            }
            zwlr_foreign_toplevel_handle_v1::Event::Closed => {
                if let Some(idx) = state.toplevels.iter().position(|t| t.handle == *proxy) {
                    let removed = state.toplevels.remove(idx);
                    removed.handle.destroy();
                } else {
                    proxy.destroy();
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<WlCallback, u64> for WlrToplevelState {
    fn event(
        state: &mut Self,
        _proxy: &WlCallback,
        event: wl_callback::Event,
        sync_id: &u64,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        if matches!(event, wl_callback::Event::Done { .. })
            && let Some(idx) = state.pending_lists.iter().position(|(id, _)| id == sync_id)
        {
            let (_, reply) = state.pending_lists.swap_remove(idx);
            let _ = reply.try_send(Ok(state.snapshot_windows()));
        }
    }
}

enum WlrToplevelCommand {
    List {
        reply: std::sync::mpsc::SyncSender<Result<Vec<WindowInfo>>>,
    },
    Focus {
        id: String,
        reply: oneshot::Sender<Result<()>>,
    },
    Close {
        id: String,
        reply: oneshot::Sender<Result<()>>,
    },
    Shutdown,
}

fn flush_ignore_wouldblock(conn: &Connection) -> Result<()> {
    match conn.flush() {
        Ok(()) => Ok(()),
        Err(WaylandError::Io(err)) if err.kind() == ErrorKind::WouldBlock => Ok(()),
        Err(err) => Err(err).context("failed to flush Wayland toplevel connection"),
    }
}

struct WlrToplevelObjects {
    conn: Connection,
    event_queue: wayland_client::EventQueue<WlrToplevelState>,
    state: WlrToplevelState,
}

fn init_wlr_toplevel_objects() -> Result<WlrToplevelObjects> {
    let conn = Connection::connect_to_env()
        .context("failed to connect to Wayland display for foreign-toplevel manager")?;
    let display = conn.display();
    let mut event_queue = conn.new_event_queue::<WlrToplevelState>();
    let qh = event_queue.handle();

    let mut state = WlrToplevelState::new();
    let _registry = display.get_registry(&qh, ());
    event_queue
        .roundtrip(&mut state)
        .context("Wayland registry roundtrip failed for foreign-toplevel manager")?;

    if state.seat.is_none() {
        bail!("Wayland compositor did not advertise wl_seat");
    }
    if state.manager.is_none() {
        bail!("Wayland compositor did not advertise zwlr_foreign_toplevel_manager_v1");
    }

    // Receive initial toplevel list and Done events.
    event_queue
        .roundtrip(&mut state)
        .context("Wayland initial toplevel enumeration roundtrip failed")?;

    Ok(WlrToplevelObjects {
        conn,
        event_queue,
        state,
    })
}

async fn run_wlr_toplevel_loop(
    objs: WlrToplevelObjects,
    mut cmd_rx: mpsc::UnboundedReceiver<WlrToplevelCommand>,
    alive: Arc<AtomicBool>,
) -> Result<()> {
    let WlrToplevelObjects {
        conn,
        mut event_queue,
        mut state,
    } = objs;

    let qh = event_queue.handle();
    let owned_fd = conn
        .as_fd()
        .try_clone_to_owned()
        .context("failed to clone Wayland toplevel connection fd")?;
    // `AsyncFd::register` is unsafe; `owned_fd` is a freshly dup'd `OwnedFd`,
    // keeping this module strictly safe (zero `unsafe`).
    #[allow(deprecated)]
    let async_fd =
        AsyncFd::new(owned_fd).context("failed to wrap Wayland toplevel fd in AsyncFd")?;

    let result: Result<()> = loop {
        if let Err(err) = event_queue.dispatch_pending(&mut state) {
            break Err(err).context("Wayland toplevel dispatch_pending failed");
        }
        if state.finished {
            break Ok(());
        }
        if let Err(err) = flush_ignore_wouldblock(&conn) {
            break Err(err);
        }

        let Some(guard) = conn.prepare_read() else {
            continue;
        };

        tokio::select! {
            cmd = cmd_rx.recv() => {
                drop(guard);
                let Some(cmd) = cmd else {
                    break Ok(());
                };
                match cmd {
                    WlrToplevelCommand::List { reply } => {
                        let sync_id = state.next_sync_id;
                        state.next_sync_id += 1;
                        let _cb = conn.display().sync(&qh, sync_id);
                        if let Err(err) = flush_ignore_wouldblock(&conn) {
                            let _ = reply.try_send(Err(err));
                            continue;
                        }
                        state.pending_lists.push((sync_id, reply));
                    }
                    WlrToplevelCommand::Focus { id, reply } => {
                        let res = (|| -> Result<()> {
                            let seat = state
                                .seat
                                .as_ref()
                                .context("Wayland wl_seat is no longer available")?;
                            let entry = state
                                .toplevels
                                .iter()
                                .find(|t| t.id == id)
                                .with_context(|| format!("Wayland toplevel window '{id}' not found"))?;
                            entry.handle.activate(seat);
                            flush_ignore_wouldblock(&conn)
                        })();
                        let _ = reply.send(res);
                    }
                    WlrToplevelCommand::Close { id, reply } => {
                        let res = (|| -> Result<()> {
                            let entry = state
                                .toplevels
                                .iter()
                                .find(|t| t.id == id)
                                .with_context(|| format!("Wayland toplevel window '{id}' not found"))?;
                            entry.handle.close();
                            flush_ignore_wouldblock(&conn)
                        })();
                        let _ = reply.send(res);
                    }
                    WlrToplevelCommand::Shutdown => {
                        break Ok(());
                    }
                }
            }
            readable = async_fd.readable() => {
                match readable {
                    Ok(mut ready) => match guard.read() {
                        Ok(_) => {
                            if let Err(err) = event_queue.dispatch_pending(&mut state) {
                                break Err(err).context("Wayland toplevel dispatch_pending failed after read");
                            }
                            if state.finished {
                                break Ok(());
                            }
                        }
                        Err(WaylandError::Io(err)) if err.kind() == ErrorKind::WouldBlock => {
                            ready.clear_ready();
                        }
                        Err(err) => {
                            break Err(err).context("Wayland toplevel socket read failed");
                        }
                    },
                    Err(err) => {
                        drop(guard);
                        break Err(err).context("AsyncFd readability wait failed for toplevel loop");
                    }
                }
            }
        }
    };

    for (_, reply) in state.pending_lists.drain(..) {
        let _ = reply.try_send(Err(anyhow!("Wayland foreign-toplevel session closed")));
    }
    for entry in state.toplevels.drain(..) {
        entry.handle.destroy();
    }
    if let Some(mgr) = state.manager.take() {
        mgr.stop();
    }
    let _ = conn.flush();
    alive.store(false, Ordering::Release);
    result
}

pub(crate) struct WlrForeignToplevelSession {
    cmd_tx: mpsc::UnboundedSender<WlrToplevelCommand>,
    alive: Arc<AtomicBool>,
    worker: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl WlrForeignToplevelSession {
    pub(crate) fn connect() -> Result<Self> {
        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<Result<()>>(1);
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let alive = Arc::new(AtomicBool::new(true));
        let alive_worker = Arc::clone(&alive);

        let worker = std::thread::Builder::new()
            .name("wayland-wlr-toplevel".to_string())
            .spawn(move || {
                let objs = match init_wlr_toplevel_objects() {
                    Ok(objs) => objs,
                    Err(err) => {
                        alive_worker.store(false, Ordering::Release);
                        let _ = ready_tx.send(Err(err));
                        return;
                    }
                };

                let rt = match Builder::new_current_thread().enable_all().build() {
                    Ok(rt) => rt,
                    Err(err) => {
                        alive_worker.store(false, Ordering::Release);
                        let _ = ready_tx.send(Err(anyhow!("failed to create Tokio runtime: {err}")));
                        return;
                    }
                };

                let _ = ready_tx.send(Ok(()));
                if let Err(err) =
                    rt.block_on(run_wlr_toplevel_loop(objs, cmd_rx, Arc::clone(&alive_worker)))
                {
                    tracing::warn!(error = %err, "Wayland foreign-toplevel event loop terminated with error");
                }
                alive_worker.store(false, Ordering::Release);
            })
            .context("failed to spawn wayland-wlr-toplevel thread")?;

        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                cmd_tx,
                alive,
                worker: Mutex::new(Some(worker)),
            }),
            Ok(Err(err)) => {
                alive.store(false, Ordering::Release);
                let _ = worker.join();
                Err(err)
            }
            Err(_) => {
                alive.store(false, Ordering::Release);
                let _ = worker.join();
                bail!("Wayland foreign-toplevel worker thread terminated during startup");
            }
        }
    }

    pub(crate) fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }

    pub(crate) fn close(&self) {
        if self.alive.swap(false, Ordering::AcqRel) {
            let _ = self.cmd_tx.send(WlrToplevelCommand::Shutdown);
        }
        if let Ok(mut guard) = self.worker.lock()
            && let Some(handle) = guard.take()
        {
            let _ = handle.join();
        }
    }

    fn list_windows(&self) -> Result<Vec<WindowInfo>> {
        if !self.is_alive() {
            bail!("Wayland foreign-toplevel session is no longer active");
        }
        let (reply_tx, reply_rx) = std::sync::mpsc::sync_channel(1);
        self.cmd_tx
            .send(WlrToplevelCommand::List { reply: reply_tx })
            .map_err(|_| anyhow!("Wayland foreign-toplevel session channel closed"))?;
        match reply_rx.recv_timeout(WLR_TOPLEVEL_CMD_TIMEOUT) {
            Ok(res) => res,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                bail!("Timed out waiting for Wayland foreign-toplevel window list")
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                bail!("Wayland foreign-toplevel session dropped list reply")
            }
        }
    }

    fn focus_window(&self, id: &str) -> Result<()> {
        let id = validate_wayland_window_id("wlr", id)?;
        if !self.is_alive() {
            bail!("Wayland foreign-toplevel session is no longer active");
        }
        let (reply_tx, reply_rx) = oneshot::channel();
        self.cmd_tx
            .send(WlrToplevelCommand::Focus {
                id,
                reply: reply_tx,
            })
            .map_err(|_| anyhow!("Wayland foreign-toplevel session channel closed"))?;
        reply_rx
            .blocking_recv()
            .context("Wayland foreign-toplevel session dropped focus reply")?
    }

    fn close_window(&self, id: &str) -> Result<()> {
        let id = validate_wayland_window_id("wlr", id)?;
        if !self.is_alive() {
            bail!("Wayland foreign-toplevel session is no longer active");
        }
        let (reply_tx, reply_rx) = oneshot::channel();
        self.cmd_tx
            .send(WlrToplevelCommand::Close {
                id,
                reply: reply_tx,
            })
            .map_err(|_| anyhow!("Wayland foreign-toplevel session channel closed"))?;
        reply_rx
            .blocking_recv()
            .context("Wayland foreign-toplevel session dropped close reply")?
    }
}

impl Drop for WlrForeignToplevelSession {
    fn drop(&mut self) {
        self.close();
    }
}

pub(crate) struct LazyWlrForeignToplevel {
    session: Mutex<Option<Arc<WlrForeignToplevelSession>>>,
}

impl LazyWlrForeignToplevel {
    pub(crate) fn new() -> Self {
        Self {
            session: Mutex::new(None),
        }
    }

    fn get_or_connect(&self) -> Result<Arc<WlrForeignToplevelSession>> {
        let mut guard = self
            .session
            .lock()
            .map_err(|_| anyhow!("foreign-toplevel session mutex poisoned"))?;
        if let Some(existing) = guard.as_ref()
            && existing.is_alive()
        {
            return Ok(Arc::clone(existing));
        }
        let fresh = Arc::new(WlrForeignToplevelSession::connect()?);
        *guard = Some(Arc::clone(&fresh));
        Ok(fresh)
    }

    fn clear_if_dead(&self, candidate: &Arc<WlrForeignToplevelSession>) {
        if candidate.is_alive() {
            return;
        }
        if let Ok(mut guard) = self.session.lock()
            && guard
                .as_ref()
                .is_some_and(|cur| Arc::ptr_eq(cur, candidate))
        {
            *guard = None;
        }
    }

    pub(crate) fn list_windows(&self) -> Result<Vec<WindowInfo>> {
        let session = self.get_or_connect()?;
        let res = session.list_windows();
        if res.is_err() {
            self.clear_if_dead(&session);
        }
        res
    }

    pub(crate) fn focus_window(&self, id: &str) -> Result<()> {
        let session = self.get_or_connect()?;
        let res = session.focus_window(id);
        if res.is_err() {
            self.clear_if_dead(&session);
        }
        res
    }

    pub(crate) fn close_window(&self, id: &str) -> Result<()> {
        let session = self.get_or_connect()?;
        let res = session.close_window(id);
        if res.is_err() {
            self.clear_if_dead(&session);
        }
        res
    }
}

struct KWinCallback {
    tx: Mutex<Option<oneshot::Sender<String>>>,
}

#[zbus::interface(name = "io.gehihi.KWinCallback")]
impl KWinCallback {
    #[zbus(name = "Report")]
    fn report(&self, payload: String) {
        if let Ok(mut guard) = self.tx.lock()
            && let Some(tx) = guard.take()
        {
            let _ = tx.send(payload);
        }
    }
}

fn next_kwin_nonce() -> u64 {
    let seq = KWIN_NONCE.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as u64)
        .unwrap_or(0);
    (nanos << 16) ^ seq
}

fn create_temp_kwin_script(js: &str, nonce: u64) -> Result<(PathBuf, String)> {
    let pid = std::process::id();
    let plugin_name = format!("gehihi_kwin_{pid}_{nonce}");
    let path = env::temp_dir().join(format!("{plugin_name}.js"));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .with_context(|| format!("Failed to create temporary KWin script '{}'", path.display()))?;
    file.write_all(js.as_bytes())
        .with_context(|| format!("Failed to write temporary KWin script '{}'", path.display()))?;
    Ok((path, plugin_name))
}

fn is_unknown_object_error(err: &zbus::Error) -> bool {
    matches!(
        err,
        zbus::Error::MethodError(name, _, _)
            if name.as_str() == "org.freedesktop.DBus.Error.UnknownObject"
    )
}

async fn run_kwin_script_async<F>(build_js: F, timeout: Duration) -> Result<String>
where
    F: FnOnce(&str, &str, &str, &str) -> Result<String>,
{
    let conn = tokio::time::timeout(timeout, zbus::Connection::session())
        .await
        .context("Timed out connecting to D-Bus session bus for KWin scripting")?
        .context("Failed to connect to D-Bus session bus for KWin scripting")?;

    let service = conn
        .unique_name()
        .context("D-Bus session connection has no unique name")?
        .as_str()
        .to_string();
    let nonce = next_kwin_nonce();
    let cb_path = format!("/io/gehihi/KWinCallback/{nonce}");

    let (tx, rx) = oneshot::channel::<String>();
    let callback = KWinCallback {
        tx: Mutex::new(Some(tx)),
    };

    conn.object_server()
        .at(cb_path.as_str(), callback)
        .await
        .context("Failed to export KWin callback D-Bus object")?;

    let script_res = async {
        let js = build_js(&service, &cb_path, KWIN_CALLBACK_IFACE, KWIN_CALLBACK_METHOD)?;
        let (script_path, plugin_name) = create_temp_kwin_script(&js, nonce)?;
        let script_path_str = script_path.to_string_lossy().to_string();

        let inner: Result<String> = async {
            let scripting_proxy =
                Proxy::new(&conn, KWIN_BUS, KWIN_SCRIPTING_PATH, KWIN_SCRIPTING_IFACE)
                    .await
                    .context("Failed to create KWin Scripting D-Bus proxy")?;

            let script_id: i32 = scripting_proxy
                .call("loadScript", &(script_path_str.as_str(), plugin_name.as_str()))
                .await
                .context("KWin Scripting.loadScript failed")?;
            if script_id < 0 {
                bail!("KWin Scripting.loadScript returned invalid script id {script_id}");
            }

            let plasma6_path = format!("/Scripting/Script{script_id}");
            let plasma5_path = format!("/{script_id}");
            let mut active_script_path = plasma6_path.clone();

            let run_and_wait: Result<String> = async {
                let p6_proxy =
                    Proxy::new(&conn, KWIN_BUS, plasma6_path.as_str(), KWIN_SCRIPT_IFACE)
                        .await
                        .context("Failed to create KWin Script proxy")?;

                let run_res: std::result::Result<(), zbus::Error> = p6_proxy.call("run", &()).await;
                if let Err(err) = run_res {
                    if is_unknown_object_error(&err) {
                        active_script_path = plasma5_path.clone();
                        let p5_proxy =
                            Proxy::new(&conn, KWIN_BUS, plasma5_path.as_str(), KWIN_SCRIPT_IFACE)
                                .await
                                .context("Failed to create Plasma 5 KWin Script proxy")?;
                        p5_proxy
                            .call::<_, _, ()>("run", &())
                            .await
                            .context("Plasma 5 KWin Script.run failed")?;
                    } else {
                        return Err(err).context("KWin Script.run failed");
                    }
                }

                tokio::time::timeout(timeout, rx)
                    .await
                    .context("Timed out waiting for KWin script D-Bus callback")?
                    .context("KWin callback channel closed before reporting")
            }
            .await;

            // Best-effort script stop + unload always runs once loadScript succeeded.
            let cleanup_timeout = Duration::from_secs(2);
            let _ = tokio::time::timeout(cleanup_timeout, async {
                if let Ok(script_proxy) =
                    Proxy::new(&conn, KWIN_BUS, active_script_path.as_str(), KWIN_SCRIPT_IFACE)
                        .await
                {
                    let _ = script_proxy.call::<_, _, ()>("stop", &()).await;
                }
                let _ = scripting_proxy
                    .call::<_, _, bool>("unloadScript", &(plugin_name.as_str(),))
                    .await;
            })
            .await;

            run_and_wait
        }
        .await;

        let _ = std::fs::remove_file(&script_path);
        inner
    }
    .await;

    let _ = conn
        .object_server()
        .remove::<KWinCallback, _>(cb_path.as_str())
        .await;

    script_res
}

fn run_kwin_script<F>(build_js: F, timeout: Duration) -> Result<String>
where
    F: FnOnce(&str, &str, &str, &str) -> Result<String> + Send + 'static,
{
    let handle = std::thread::Builder::new()
        .name("kwin-dbus-script".to_string())
        .spawn(move || {
            let rt = Builder::new_current_thread()
                .enable_all()
                .build()
                .context("Failed to create Tokio runtime for KWin D-Bus script")?;
            rt.block_on(run_kwin_script_async(build_js, timeout))
        })
        .context("Failed to spawn KWin D-Bus script thread")?;

    handle
        .join()
        .map_err(|_| anyhow!("KWin D-Bus script thread panicked"))?
}

pub(crate) struct KWinWindowControl;

impl KWinWindowControl {
    pub(crate) fn list_windows(&self) -> Result<Vec<WindowInfo>> {
        let payload = run_kwin_script(
            |service, path, iface, method| {
                Ok(build_kwin_list_script(service, path, iface, method))
            },
            KWIN_SCRIPT_TIMEOUT,
        )?;
        parse_kwin_windows_json(&payload)
    }

    pub(crate) fn focus_window(&self, id: &str) -> Result<()> {
        let safe_id = validate_wayland_window_id("kwin", id)?;
        let status = run_kwin_script(
            move |service, path, iface, method| {
                build_kwin_action_script(
                    KWinWindowAction::Focus,
                    &safe_id,
                    service,
                    path,
                    iface,
                    method,
                )
            },
            KWIN_SCRIPT_TIMEOUT,
        )?;
        match status.as_str() {
            "ok" => Ok(()),
            "not_found" => bail!("KWin window '{id}' was not found"),
            other => bail!("Unexpected KWin focus callback response: '{other}'"),
        }
    }

    pub(crate) fn close_window(&self, id: &str) -> Result<()> {
        let safe_id = validate_wayland_window_id("kwin", id)?;
        let status = run_kwin_script(
            move |service, path, iface, method| {
                build_kwin_action_script(
                    KWinWindowAction::Close,
                    &safe_id,
                    service,
                    path,
                    iface,
                    method,
                )
            },
            KWIN_SCRIPT_TIMEOUT,
        )?;
        match status.as_str() {
            "ok" => Ok(()),
            "not_found" => bail!("KWin window '{id}' was not found"),
            other => bail!("Unexpected KWin close callback response: '{other}'"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn select_linux_window_backend_matrix() {
        assert_eq!(
            select_linux_window_backend(true, true, true, Some("KDE"), true),
            LinuxWindowBackendKind::Hyprland
        );
        assert_eq!(
            select_linux_window_backend(false, true, true, Some("GNOME"), false),
            LinuxWindowBackendKind::Sway
        );
        assert_eq!(
            select_linux_window_backend(false, false, true, None, true),
            LinuxWindowBackendKind::Niri
        );
        assert_eq!(
            select_linux_window_backend(false, false, false, Some("KDE"), true),
            LinuxWindowBackendKind::KWin
        );
        assert_eq!(
            select_linux_window_backend(false, false, false, Some("plasma:wayland"), false),
            LinuxWindowBackendKind::KWin
        );
        assert_eq!(
            select_linux_window_backend(false, false, false, Some("GNOME"), false),
            LinuxWindowBackendKind::GnomeUnsupported
        );
        assert_eq!(
            select_linux_window_backend(false, false, false, Some("ubuntu:GNOME"), false),
            LinuxWindowBackendKind::GnomeUnsupported
        );
        assert_eq!(
            select_linux_window_backend(false, false, false, Some("GNOME"), true),
            LinuxWindowBackendKind::WlrForeignToplevel
        );
        assert_eq!(
            select_linux_window_backend(false, false, false, Some("labwc"), true),
            LinuxWindowBackendKind::WlrForeignToplevel
        );
        assert_eq!(
            select_linux_window_backend(false, false, false, None, true),
            LinuxWindowBackendKind::WlrForeignToplevel
        );
        assert_eq!(
            select_linux_window_backend(false, false, false, Some("labwc"), false),
            LinuxWindowBackendKind::Unknown
        );
        assert_eq!(
            select_linux_window_backend(false, false, false, None, false),
            LinuxWindowBackendKind::Unknown
        );
    }

    #[test]
    fn parse_kwin_windows_json_parses_and_filters() {
        let json = r#"[
            {"id": "{11111111-1111-1111-1111-111111111111}", "title": "Konsole", "app_id": "org.kde.konsole", "is_focused": true},
            {"id": "win_2", "title": null, "is_focused": false},
            {"id": "", "title": "Empty id"},
            {"title": "Missing id"}
        ]"#;
        let wins = parse_kwin_windows_json(json).unwrap();
        assert_eq!(
            wins,
            vec![
                WindowInfo {
                    id: "{11111111-1111-1111-1111-111111111111}".to_string(),
                    title: "Konsole".to_string(),
                    app_id: "org.kde.konsole".to_string(),
                    is_focused: true,
                },
                WindowInfo {
                    id: "win_2".to_string(),
                    title: "".to_string(),
                    app_id: "".to_string(),
                    is_focused: false,
                },
            ]
        );
        assert!(parse_kwin_windows_json("{}").is_err());
        assert!(parse_kwin_windows_json("not json").is_err());
    }

    #[test]
    fn build_kwin_list_script_supports_plasma_5_and_6() {
        let js = build_kwin_list_script(":1.42", "/io/gehihi/KWinCallback/1", "io.gehihi.KWinCallback", "Report");
        assert!(js.contains("workspace.windowList()"));
        assert!(js.contains("workspace.clientList()"));
        assert!(js.contains("workspace.activeWindow"));
        assert!(js.contains("workspace.activeClient"));
        assert!(js.contains("callDBus(\":1.42\", \"/io/gehihi/KWinCallback/1\", \"io.gehihi.KWinCallback\", \"Report\", JSON.stringify(out))"));
        assert!(js.contains("w.normalWindow || (!w.desktopWindow && !w.dock && !w.splash && !w.skipTaskbar)"));
    }

    #[test]
    fn build_kwin_action_script_focus_close_and_injection_rejection() {
        let focus_js = build_kwin_action_script(
            KWinWindowAction::Focus,
            "{550e8400-e29b-41d4-a716-446655440000}",
            ":1.99",
            "/io/gehihi/KWinCallback/2",
            "io.gehihi.KWinCallback",
            "Report",
        )
        .unwrap();
        assert!(focus_js.contains("var targetId = \"{550e8400-e29b-41d4-a716-446655440000}\";"));
        assert!(focus_js.contains("workspace.windowList()"));
        assert!(focus_js.contains("workspace.clientList()"));
        assert!(focus_js.contains("w.minimized = false"));
        assert!(focus_js.contains("workspace.activeWindow = w"));
        assert!(focus_js.contains("workspace.activeClient = w"));
        assert!(focus_js.contains("callDBus(\":1.99\", \"/io/gehihi/KWinCallback/2\", \"io.gehihi.KWinCallback\", \"Report\", status)"));

        let close_js = build_kwin_action_script(
            KWinWindowAction::Close,
            "win_42",
            ":1.99",
            "/io/gehihi/KWinCallback/3",
            "io.gehihi.KWinCallback",
            "Report",
        )
        .unwrap();
        assert!(close_js.contains("var targetId = \"win_42\";"));
        assert!(close_js.contains("w.closeWindow();"));

        assert!(
            build_kwin_action_script(
                KWinWindowAction::Focus,
                "abc\"; evil(); //",
                ":1.99",
                "/cb",
                "io.gehihi.KWinCallback",
                "Report",
            )
            .is_err()
        );
    }

    #[test]
    fn parse_wlr_toplevel_state_activated_handles_valid_and_misaligned() {
        let mut activated_bytes = Vec::new();
        activated_bytes.extend_from_slice(&0u32.to_ne_bytes());
        activated_bytes.extend_from_slice(&(zwlr_foreign_toplevel_handle_v1::State::Activated as u32).to_ne_bytes());
        assert!(parse_wlr_toplevel_state_activated(&activated_bytes));

        let mut not_activated = Vec::new();
        not_activated.extend_from_slice(&0u32.to_ne_bytes());
        not_activated.extend_from_slice(&1u32.to_ne_bytes());
        assert!(!parse_wlr_toplevel_state_activated(&not_activated));

        assert!(!parse_wlr_toplevel_state_activated(&[]));

        let mut trailing = Vec::new();
        trailing.extend_from_slice(&2u32.to_ne_bytes());
        trailing.extend_from_slice(&[0xff, 0x01]);
        assert!(parse_wlr_toplevel_state_activated(&trailing));

        assert!(!parse_wlr_toplevel_state_activated(&[2, 0, 0]));
    }
}
