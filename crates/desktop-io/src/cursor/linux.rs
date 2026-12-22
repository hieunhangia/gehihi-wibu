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
    CURSOR_POLL_INTERVAL, CursorCoordinateSpace, GlobalCursorSample, WindowScreenRect,
    cursor_sample_changed,
};

const HYPRLAND_IPC_TIMEOUT: Duration = Duration::from_millis(150);
const MONITORS_REFRESH_INTERVAL: Duration = Duration::from_secs(3);
const LAYERS_REFRESH_INTERVAL: Duration = Duration::from_millis(500);
const LAYER_NAMESPACE: &str = "gehihi-wibu";

#[derive(Debug, Clone, PartialEq)]
pub struct HyprlandMonitor {
    pub name: String,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub focused: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HyprlandLayerGeometry {
    pub monitor_name: String,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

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

/// Parses Hyprland `j/monitors` JSON into a list of logical monitor geometries,
/// accounting for `transform` rotation (90°/270°) and fractional `scale`.
pub fn parse_hyprland_monitors_json(json_str: &str) -> Vec<HyprlandMonitor> {
    let Ok(val) = serde_json::from_str::<Value>(json_str) else {
        return Vec::new();
    };
    let Some(arr) = val.as_array() else {
        return Vec::new();
    };

    let mut monitors = Vec::with_capacity(arr.len());
    for m in arr {
        let Some(x) = m.get("x").and_then(Value::as_f64).map(|v| v as f32) else {
            continue;
        };
        let Some(y) = m.get("y").and_then(Value::as_f64).map(|v| v as f32) else {
            continue;
        };
        let Some(width) = m.get("width").and_then(Value::as_f64).map(|v| v as f32) else {
            continue;
        };
        let Some(height) = m.get("height").and_then(Value::as_f64).map(|v| v as f32) else {
            continue;
        };
        if !x.is_finite() || !y.is_finite() || !width.is_finite() || !height.is_finite() {
            continue;
        }
        if width <= 0.0 || height <= 0.0 {
            continue;
        }

        let name = m
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let focused = m.get("focused").and_then(Value::as_bool).unwrap_or(false);

        let transform = m.get("transform").and_then(Value::as_i64).unwrap_or(0);
        let (raw_w, raw_h) = if transform.rem_euclid(2) == 1 {
            (height, width)
        } else {
            (width, height)
        };

        let scale = m
            .get("scale")
            .and_then(Value::as_f64)
            .map(|s| s as f32)
            .filter(|s| s.is_finite() && *s > 0.0)
            .map(|s| s.max(0.25));

        let (logical_w, logical_h) = match scale {
            Some(s) => (raw_w / s, raw_h / s),
            None => (raw_w, raw_h),
        };

        if logical_w.is_finite() && logical_h.is_finite() && logical_w > 0.0 && logical_h > 0.0 {
            monitors.push(HyprlandMonitor {
                name,
                x,
                y,
                width: logical_w,
                height: logical_h,
                focused,
            });
        }
    }

    monitors
}

/// Parses Hyprland `j/monitors` JSON and returns the virtual desktop bounding box
/// `(min_x, min_y, total_width, total_height)` in logical coordinates.
#[allow(dead_code)]
pub fn parse_hyprland_monitors_bounds_json(json_str: &str) -> Option<(f32, f32, f32, f32)> {
    let monitors = parse_hyprland_monitors_json(json_str);
    virtual_monitors_bounds(&monitors)
}

fn virtual_monitors_bounds(monitors: &[HyprlandMonitor]) -> Option<(f32, f32, f32, f32)> {
    if monitors.is_empty() {
        return None;
    }

    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;

    for m in monitors {
        min_x = min_x.min(m.x);
        min_y = min_y.min(m.y);
        max_x = max_x.max(m.x + m.width);
        max_y = max_y.max(m.y + m.height);
    }

    let total_w = max_x - min_x;
    let total_h = max_y - min_y;
    if min_x.is_finite() && min_y.is_finite() && total_w > 0.0 && total_h > 0.0 {
        Some((min_x, min_y, total_w, total_h))
    } else {
        None
    }
}

/// Parses Hyprland `j/layers` JSON and extracts the first layer-shell surface matching `namespace`.
pub fn parse_hyprland_layer_geometry_json(
    json_str: &str,
    namespace: &str,
) -> Option<HyprlandLayerGeometry> {
    let root: Value = serde_json::from_str(json_str).ok()?;
    let monitors_obj = root.as_object()?;

    for (monitor_name, mon_val) in monitors_obj {
        let Some(levels_obj) = mon_val.get("levels").and_then(Value::as_object) else {
            continue;
        };
        for layers_val in levels_obj.values() {
            let Some(layers_arr) = layers_val.as_array() else {
                continue;
            };
            for layer in layers_arr {
                let Some(ns) = layer.get("namespace").and_then(Value::as_str) else {
                    continue;
                };
                if ns != namespace {
                    continue;
                }
                let Some(x) = layer.get("x").and_then(Value::as_f64).map(|v| v as f32) else {
                    continue;
                };
                let Some(y) = layer.get("y").and_then(Value::as_f64).map(|v| v as f32) else {
                    continue;
                };
                let Some(w) = layer.get("w").and_then(Value::as_f64).map(|v| v as f32) else {
                    continue;
                };
                let Some(h) = layer.get("h").and_then(Value::as_f64).map(|v| v as f32) else {
                    continue;
                };
                if x.is_finite()
                    && y.is_finite()
                    && w.is_finite()
                    && h.is_finite()
                    && w > 0.0
                    && h > 0.0
                {
                    return Some(HyprlandLayerGeometry {
                        monitor_name: monitor_name.clone(),
                        x,
                        y,
                        width: w,
                        height: h,
                    });
                }
            }
        }
    }

    None
}

/// Builds a logical `GlobalCursorSample` relative to the monitor hosting the overlay (when found),
/// falling back to the focused monitor or virtual desktop bounding box.
pub fn build_hyprland_cursor_sample(
    cursor_x: f32,
    cursor_y: f32,
    monitors: &[HyprlandMonitor],
    layer: Option<&HyprlandLayerGeometry>,
) -> Option<GlobalCursorSample> {
    if !cursor_x.is_finite() || !cursor_y.is_finite() || monitors.is_empty() {
        return None;
    }

    if let Some(l) = layer
        && !l.monitor_name.is_empty()
        && let Some(m) = monitors.iter().find(|m| m.name == l.monitor_name)
    {
        let rel_x = if l.x >= m.x - 2.0 && l.x < m.x + m.width {
            l.x - m.x
        } else if l.x >= -2.0 && l.x < m.width {
            l.x
        } else {
            l.x - m.x
        };
        let rel_y = if l.y >= m.y - 2.0 && l.y < m.y + m.height {
            l.y - m.y
        } else if l.y >= -2.0 && l.y < m.height {
            l.y
        } else {
            l.y - m.y
        };

        return Some(GlobalCursorSample {
            x: cursor_x - m.x,
            y: cursor_y - m.y,
            screen_width: m.width,
            screen_height: m.height,
            coord_space: CursorCoordinateSpace::Logical,
            window_rect: Some(WindowScreenRect {
                x: rel_x,
                y: rel_y,
                width: l.width,
                height: l.height,
            }),
        });
    }

    if let Some(m) = monitors.iter().find(|m| m.focused) {
        return Some(GlobalCursorSample {
            x: cursor_x - m.x,
            y: cursor_y - m.y,
            screen_width: m.width,
            screen_height: m.height,
            coord_space: CursorCoordinateSpace::Logical,
            window_rect: None,
        });
    }

    let (min_x, min_y, total_w, total_h) = virtual_monitors_bounds(monitors)?;
    Some(GlobalCursorSample {
        x: cursor_x - min_x,
        y: cursor_y - min_y,
        screen_width: total_w,
        screen_height: total_h,
        coord_space: CursorCoordinateSpace::Logical,
        window_rect: None,
    })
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
        && let Some(initial_monitors_json) = query_hyprland_ipc(&socket_path, "j/monitors")
        && let initial_monitors = parse_hyprland_monitors_json(&initial_monitors_json)
        && !initial_monitors.is_empty()
    {
        let initial_layer = query_hyprland_ipc(&socket_path, "j/layers")
            .and_then(|j| parse_hyprland_layer_geometry_json(&j, LAYER_NAMESPACE));
        let hypr_tx = tx.clone();
        let hypr_running = Arc::clone(&running);
        let handle = thread::Builder::new()
            .name("cursor-hyprland".to_string())
            .spawn(move || {
                let mut monitors = initial_monitors;
                let mut layer_geom = initial_layer;
                let mut last_monitors_at = Instant::now();
                let mut last_layers_at = Instant::now();
                let mut last_sample: Option<GlobalCursorSample> = None;

                while hypr_running.load(Ordering::Acquire) {
                    if last_monitors_at.elapsed() >= MONITORS_REFRESH_INTERVAL {
                        if let Some(monitors_json) = query_hyprland_ipc(&socket_path, "j/monitors") {
                            let updated = parse_hyprland_monitors_json(&monitors_json);
                            if !updated.is_empty() {
                                monitors = updated;
                            }
                        }
                        last_monitors_at = Instant::now();
                    }

                    if last_layers_at.elapsed() >= LAYERS_REFRESH_INTERVAL {
                        if let Some(layers_json) = query_hyprland_ipc(&socket_path, "j/layers") {
                            layer_geom =
                                parse_hyprland_layer_geometry_json(&layers_json, LAYER_NAMESPACE);
                        }
                        last_layers_at = Instant::now();
                    }

                    if let Some(cursor_json) = query_hyprland_ipc(&socket_path, "j/cursorpos")
                        && let Some((cx, cy)) = parse_hyprland_cursorpos_json(&cursor_json)
                        && let Some(sample) =
                            build_hyprland_cursor_sample(cx, cy, &monitors, layer_geom.as_ref())
                        && cursor_sample_changed(last_sample, sample)
                    {
                        last_sample = Some(sample);
                        let _ = hypr_tx.send(Some(sample));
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

pub(crate) struct PlatformPointerProbe {
    x11: Option<(x11rb::rust_connection::RustConnection, u32)>,
}

impl PlatformPointerProbe {
    pub(crate) fn new() -> Self {
        let x11 = if is_x11_session() {
            x11rb::connect(None).ok().and_then(|(conn, screen_num)| {
                use x11rb::connection::Connection as _;
                let root = conn.setup().roots.get(screen_num)?.root;
                Some((conn, root))
            })
        } else {
            None
        };
        Self { x11 }
    }

    pub(crate) fn is_supported(&self) -> bool {
        self.x11.is_some()
    }

    pub(crate) fn query_physical(&self) -> Option<(i32, i32)> {
        let (conn, root) = self.x11.as_ref()?;
        let reply = x11rb::protocol::xproto::query_pointer(conn, *root)
            .ok()?
            .reply()
            .ok()?;
        Some((i32::from(reply.root_x), i32::from(reply.root_y)))
    }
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

    #[test]
    fn parse_hyprland_monitors_json_handles_rotation_and_fractional_scale() {
        let json = r#"[
            {
                "name": "DP-1",
                "x": 0,
                "y": 0,
                "width": 1920,
                "height": 1080,
                "scale": 1.25,
                "transform": 1,
                "focused": false
            },
            {
                "name": "eDP-1",
                "x": 864,
                "y": 0,
                "width": 2560,
                "height": 1440,
                "scale": 1.5,
                "transform": 3,
                "focused": true
            }
        ]"#;
        let monitors = parse_hyprland_monitors_json(json);
        assert_eq!(monitors.len(), 2);

        // transform 1 (90 deg): raw (1080, 1920) / 1.25 = (864.0, 1536.0)
        assert_eq!(monitors[0].name, "DP-1");
        assert!(!monitors[0].focused);
        assert!((monitors[0].width - 864.0).abs() < 1e-3);
        assert!((monitors[0].height - 1536.0).abs() < 1e-3);

        // transform 3 (270 deg): raw (1440, 2560) / 1.5 = (960.0, 1706.6667)
        assert_eq!(monitors[1].name, "eDP-1");
        assert!(monitors[1].focused);
        assert!((monitors[1].width - 960.0).abs() < 1e-3);
        assert!((monitors[1].height - (2560.0 / 1.5)).abs() < 1e-2);
    }

    #[test]
    fn parse_hyprland_layer_geometry_json_finds_matching_namespace_across_monitors_and_levels() {
        let layers_json = r#"{
            "DP-1": {
                "levels": {
                    "0": [{"address": "0x1", "x": 0, "y": 0, "w": 1920, "h": 1080, "namespace": "wallpaper"}],
                    "2": [{"address": "0x2", "x": 10, "y": 10, "w": 300, "h": 40, "namespace": "waybar"}]
                }
            },
            "eDP-1": {
                "levels": {
                    "1": [],
                    "3": [
                        {"address": "0x3", "x": 1650, "y": 10, "w": 260, "h": 320, "namespace": "gehihi-wibu"}
                    ]
                }
            }
        }"#;
        let geom = parse_hyprland_layer_geometry_json(layers_json, LAYER_NAMESPACE)
            .expect("should find overlay layer");
        assert_eq!(
            geom,
            HyprlandLayerGeometry {
                monitor_name: "eDP-1".to_string(),
                x: 1650.0,
                y: 10.0,
                width: 260.0,
                height: 320.0,
            }
        );

        assert_eq!(
            parse_hyprland_layer_geometry_json(layers_json, "nonexistent-ns"),
            None
        );
        assert_eq!(
            parse_hyprland_layer_geometry_json("invalid json", LAYER_NAMESPACE),
            None
        );
    }

    #[test]
    fn build_hyprland_cursor_sample_handles_global_and_local_layer_coords_across_monitors() {
        let monitors = vec![
            HyprlandMonitor {
                name: "DP-1".to_string(),
                x: -1920.0,
                y: 0.0,
                width: 1920.0,
                height: 1080.0,
                focused: true,
            },
            HyprlandMonitor {
                name: "DP-2".to_string(),
                x: 1920.0,
                y: 0.0,
                width: 1706.6667,
                height: 960.0,
                focused: false,
            },
        ];

        // Case A: Layer coordinates are global (e.g. 1920 + 1436.6667 = 3356.6667)
        let global_layer = HyprlandLayerGeometry {
            monitor_name: "DP-2".to_string(),
            x: 3356.0,
            y: 10.0,
            width: 260.0,
            height: 320.0,
        };
        let s_global = build_hyprland_cursor_sample(2500.0, 400.0, &monitors, Some(&global_layer))
            .expect("sample expected");
        assert_eq!(s_global.coord_space, CursorCoordinateSpace::Logical);
        assert!((s_global.x - 580.0).abs() < 1e-3);
        assert!((s_global.y - 400.0).abs() < 1e-3);
        assert!((s_global.screen_width - 1706.6667).abs() < 1e-3);
        assert_eq!(
            s_global.window_rect,
            Some(WindowScreenRect {
                x: 1436.0,
                y: 10.0,
                width: 260.0,
                height: 320.0,
            })
        );

        // Case B: Layer coordinates are already monitor-local (e.g. x = 1436.0 on DP-2 at x = 1920.0)
        let local_layer = HyprlandLayerGeometry {
            monitor_name: "DP-2".to_string(),
            x: 1436.0,
            y: 10.0,
            width: 260.0,
            height: 320.0,
        };
        let s_local = build_hyprland_cursor_sample(2500.0, 400.0, &monitors, Some(&local_layer))
            .expect("sample expected");
        assert_eq!(
            s_local.window_rect,
            Some(WindowScreenRect {
                x: 1436.0,
                y: 10.0,
                width: 260.0,
                height: 320.0,
            })
        );

        // Case C: Missing layer falls back to focused monitor (DP-1 at x = -1920)
        let s_fallback =
            build_hyprland_cursor_sample(-960.0, 540.0, &monitors, None).expect("fallback");
        assert_eq!(s_fallback.window_rect, None);
        assert_eq!(s_fallback.x, 960.0);
        assert_eq!(s_fallback.y, 540.0);
        assert_eq!(s_fallback.screen_width, 1920.0);
    }
}
