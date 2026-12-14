use std::env;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio::sync::watch;
use x11rb::connection::Connection;
use x11rb::protocol::xproto::ConnectionExt as _;

use crate::cursor::{
    CURSOR_POLL_INTERVAL, CursorCoordinateSpace, GlobalCursorSample, cursor_sample_changed,
};

const HYPRLAND_IPC_TIMEOUT: Duration = Duration::from_millis(150);
const MONITORS_REFRESH_INTERVAL: Duration = Duration::from_secs(3);

/// Parses Hyprland `j/cursorpos` JSON (`{"x": ..., "y": ...}`).
pub fn parse_hyprland_cursorpos_json(json_str: &str) -> Option<(f32, f32)> {
    let val: Value = serde_json::from_str(json_str).ok()?;
    let x = val.get("x")?.as_f64()? as f32;
    let y = val.get("y")?.as_f64()? as f32;
    if x.is_finite() && y.is_finite() {
        Some((x, y))
    } else {
        None
    }
}

/// Parses Hyprland `j/monitors` JSON and returns the virtual desktop bounding box
/// `(min_x, min_y, total_width, total_height)` in logical coordinates.
pub fn parse_hyprland_monitors_bounds_json(json_str: &str) -> Option<(f32, f32, f32, f32)> {
    let arr = serde_json::from_str::<Value>(json_str).ok()?.as_array()?.clone();
    if arr.is_empty() {
        return None;
    }

    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;

    for m in &arr {
        let x = m.get("x")?.as_f64()? as f32;
        let y = m.get("y")?.as_f64()? as f32;
        let width = m.get("width")?.as_f64()? as f32;
        let height = m.get("height")?.as_f64()? as f32;
        if !x.is_finite() || !y.is_finite() || width <= 0.0 || height <= 0.0 {
            continue;
        }
        let scale = m
            .get("scale")
            .and_then(Value::as_f64)
            .map(|s| s as f32)
            .filter(|s| s.is_finite() && *s > 0.0)
            .map(|s| s.max(0.25));

        let logical_w = match scale {
            Some(s) => width / s,
            None => width,
        };
        let logical_h = match scale {
            Some(s) => height / s,
            None => height,
        };

        min_x = min_x.min(x);
        min_y = min_y.min(y);
        max_x = max_x.max(x + logical_w);
        max_y = max_y.max(y + logical_h);
    }

    let total_w = max_x - min_x;
    let total_h = max_y - min_y;
    if min_x.is_finite() && min_y.is_finite() && total_w > 0.0 && total_h > 0.0 {
        Some((min_x, min_y, total_w, total_h))
    } else {
        None
    }
}

fn hyprland_socket_path() -> Option<PathBuf> {
    let sig = env::var("HYPRLAND_INSTANCE_SIGNATURE")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())?;

    if let Ok(runtime_dir) = env::var("XDG_RUNTIME_DIR")
        && !runtime_dir.trim().is_empty()
    {
        let p = PathBuf::from(runtime_dir)
            .join("hypr")
            .join(&sig)
            .join(".socket.sock");
        if p.exists() {
            return Some(p);
        }
    }

    let fallback = PathBuf::from("/tmp/hypr").join(sig).join(".socket.sock");
    if fallback.exists() {
        Some(fallback)
    } else {
        None
    }
}

fn query_hyprland_ipc(socket_path: &Path, command: &str) -> Option<String> {
    let mut stream = UnixStream::connect(socket_path).ok()?;
    let _ = stream.set_read_timeout(Some(HYPRLAND_IPC_TIMEOUT));
    let _ = stream.set_write_timeout(Some(HYPRLAND_IPC_TIMEOUT));
    stream.write_all(command.as_bytes()).ok()?;

    let mut resp = String::new();
    stream.read_to_string(&mut resp).ok()?;
    Some(resp)
}

fn is_x11_session() -> bool {
    let has_wayland = env::var("WAYLAND_DISPLAY")
        .ok()
        .is_some_and(|v| !v.trim().is_empty());
    let has_x11 = env::var("DISPLAY")
        .ok()
        .is_some_and(|v| !v.trim().is_empty());
    !has_wayland && has_x11
}

pub(crate) fn start_native_poller(
    tx: watch::Sender<Option<GlobalCursorSample>>,
    running: Arc<AtomicBool>,
) -> Option<JoinHandle<()>> {
    // 1. Hyprland IPC backend
    if let Some(socket_path) = hyprland_socket_path()
        && let Some(initial_monitors) = query_hyprland_ipc(&socket_path, "j/monitors")
        && let Some(initial_bounds) = parse_hyprland_monitors_bounds_json(&initial_monitors)
    {
        let hypr_tx = tx.clone();
        let hypr_running = Arc::clone(&running);
        let handle = thread::Builder::new()
            .name("cursor-hyprland".to_string())
            .spawn(move || {
                let mut bounds = initial_bounds;
                let mut last_monitors_at = Instant::now();
                let mut last_sample: Option<GlobalCursorSample> = None;

                while hypr_running.load(Ordering::Acquire) {
                    if last_monitors_at.elapsed() >= MONITORS_REFRESH_INTERVAL {
                        if let Some(monitors_json) = query_hyprland_ipc(&socket_path, "j/monitors")
                            && let Some(updated) =
                                parse_hyprland_monitors_bounds_json(&monitors_json)
                        {
                            bounds = updated;
                        }
                        last_monitors_at = Instant::now();
                    }

                    if let Some(cursor_json) = query_hyprland_ipc(&socket_path, "j/cursorpos")
                        && let Some((cx, cy)) = parse_hyprland_cursorpos_json(&cursor_json)
                    {
                        let sample = GlobalCursorSample {
                            x: cx - bounds.0,
                            y: cy - bounds.1,
                            screen_width: bounds.2,
                            screen_height: bounds.3,
                            coord_space: CursorCoordinateSpace::Logical,
                            window_rect: None,
                        };
                        if cursor_sample_changed(last_sample, sample) {
                            last_sample = Some(sample);
                            let _ = hypr_tx.send(Some(sample));
                        }
                    }

                    thread::sleep(CURSOR_POLL_INTERVAL);
                }
            });

        if let Ok(handle) = handle {
            tracing::info!("Global cursor tracker: using Hyprland IPC");
            return Some(handle);
        }
    }

    // 2. X11 backend
    if is_x11_session()
        && let Ok((conn, screen_num)) = x11rb::connect(None)
        && let Some(screen) = conn.setup().roots.get(screen_num).cloned()
    {
        let handle = thread::Builder::new()
            .name("cursor-x11".to_string())
            .spawn(move || {
                let mut last_sample: Option<GlobalCursorSample> = None;
                let screen_width = f32::from(screen.width_in_pixels);
                let screen_height = f32::from(screen.height_in_pixels);

                while running.load(Ordering::Acquire) {
                    if let Ok(cookie) = conn.query_pointer(screen.root)
                        && let Ok(reply) = cookie.reply()
                    {
                        let sample = GlobalCursorSample {
                            x: f32::from(reply.root_x),
                            y: f32::from(reply.root_y),
                            screen_width,
                            screen_height,
                            coord_space: CursorCoordinateSpace::Physical,
                            window_rect: None,
                        };
                        if cursor_sample_changed(last_sample, sample) {
                            last_sample = Some(sample);
                            let _ = tx.send(Some(sample));
                        }
                    }
                    thread::sleep(CURSOR_POLL_INTERVAL);
                }
            });

        if let Ok(handle) = handle {
            tracing::info!("Global cursor tracker: using X11 query_pointer");
            return Some(handle);
        }
    }

    // 3. Non-Hyprland native Wayland fallback: no native poller
    tracing::info!(
        "Global cursor tracker: no standalone Wayland poller; will use PipeWire cursor metadata during active screen sharing and window-local cursor while idle"
    );
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_hyprland_cursorpos_json_handles_valid_and_invalid() {
        assert_eq!(
            parse_hyprland_cursorpos_json(r#"{"x": 1234, "y": 567.5}"#),
            Some((1234.0, 567.5))
        );
        assert_eq!(
            parse_hyprland_cursorpos_json(r#"{"x": -120, "y": 0}"#),
            Some((-120.0, 0.0))
        );
        assert_eq!(parse_hyprland_cursorpos_json("not json"), None);
        assert_eq!(parse_hyprland_cursorpos_json(r#"{"x": "10", "y": 20}"#), None);
        assert_eq!(parse_hyprland_cursorpos_json(r#"{"x": 10}"#), None);
    }

    #[test]
    fn parse_hyprland_monitors_bounds_json_computes_virtual_bounds() {
        let single = r#"[{
            "id": 0,
            "x": 0,
            "y": 0,
            "width": 2560,
            "height": 1440,
            "scale": 1.25
        }]"#;
        let bounds = parse_hyprland_monitors_bounds_json(single).unwrap();
        assert!((bounds.0 - 0.0).abs() < 1e-4);
        assert!((bounds.1 - 0.0).abs() < 1e-4);
        assert!((bounds.2 - 2048.0).abs() < 1e-3);
        assert!((bounds.3 - 1152.0).abs() < 1e-3);

        let multi = r#"[
            {"id": 0, "x": -1920, "y": 0, "width": 1920, "height": 1080, "scale": 1.0},
            {"id": 1, "x": 0, "y": 0, "width": 3840, "height": 2160, "scale": 2.0}
        ]"#;
        let multi_bounds = parse_hyprland_monitors_bounds_json(multi).unwrap();
        assert_eq!(multi_bounds, (-1920.0, 0.0, 3840.0, 1080.0));

        assert_eq!(parse_hyprland_monitors_bounds_json("[]"), None);
        assert_eq!(parse_hyprland_monitors_bounds_json("invalid"), None);
    }
}
