//! OS-independent pointer control, on-demand screen snapshots, and unified desktop control ports.

pub mod sys_ctrl;
pub mod system;
pub mod verify;
#[cfg(target_os = "linux")]
pub mod wayland_pw;
#[cfg(target_os = "linux")]
mod wayland_window;
#[cfg(target_os = "windows")]
pub mod windows;

pub use sys_ctrl::{
    BatteryInfo, BrightnessInfo, MediaAction, SystemControlPort, SystemStatus, VolumeInfo,
    clamp_delta_percent, create_platform_system_control,
};
pub use system::{
    MAX_APP_ARG_CHARS, MAX_APP_ARGS, MAX_APP_CHARS, MAX_URL_CHARS, TargetOpenerPort,
    WindowControlPort, WindowInfo, create_platform_target_opener, create_platform_window_control,
    validate_http_url, validate_launch_app, validate_open_url, validate_windows_settings_uri,
};
pub use verify::{
    DEFAULT_GLOBAL_CHANGE_THRESHOLD, DEFAULT_LOCAL_CHANGE_THRESHOLD, DEFAULT_PIXEL_CHANNEL_DELTA,
    DEFAULT_ROI_HALF_EXTENT, VisualDiff, compare_snapshots, compute_snapshot_fingerprint,
};

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use bytes::Bytes;

use crate::typing::{ClipboardPort, KeyboardPort, TextTyper};
#[cfg(not(any(target_os = "linux", target_os = "windows")))]
use crate::typing::{KeyCombo, PasteShortcut, TypeTextResult, validate_printable_text};

pub const DEFAULT_VLM_MAX_DIMENSION: u32 = 1280;
pub const DEFAULT_VLM_JPEG_QUALITY: u8 = 85;
pub const MAX_SCROLL_TICKS: u32 = 20;
pub const DEFAULT_DRAG_STEPS: usize = 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MouseButton {
    #[default]
    Left,
    Right,
    Middle,
}

impl MouseButton {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "left" => Some(Self::Left),
            "right" => Some(Self::Right),
            "middle" => Some(Self::Middle),
            _ => None,
        }
    }

    pub fn canonical_name(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::Middle => "middle",
        }
    }

    pub fn to_evdev_button(self) -> i32 {
        match self {
            Self::Left => 0x110,
            Self::Right => 0x111,
            Self::Middle => 0x112,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollDirection {
    Up,
    Down,
    Left,
    Right,
}

impl ScrollDirection {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "up" => Some(Self::Up),
            "down" => Some(Self::Down),
            "left" => Some(Self::Left),
            "right" => Some(Self::Right),
            _ => None,
        }
    }

    pub fn canonical_name(self) -> &'static str {
        match self {
            Self::Up => "up",
            Self::Down => "down",
            Self::Left => "left",
            Self::Right => "right",
        }
    }

    pub fn to_wayland_axis_steps(self, ticks: u32) -> (u32, i32) {
        let steps = ticks as i32;
        match self {
            Self::Up => (0, -steps),
            Self::Down => (0, steps),
            Self::Left => (1, -steps),
            Self::Right => (1, steps),
        }
    }

    pub fn to_win32_wheel(self, ticks: u32) -> (bool, i32) {
        let delta = ticks as i32 * 120;
        match self {
            Self::Up => (false, delta),
            Self::Down => (false, -delta),
            Self::Left => (true, -delta),
            Self::Right => (true, delta),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NormalizedPoint {
    pub x: f64,
    pub y: f64,
}

impl NormalizedPoint {
    pub fn new(x: f64, y: f64) -> Result<Self> {
        if !x.is_finite() || !y.is_finite() {
            bail!("normalized coordinates must be finite (got x={x}, y={y})");
        }
        if !(0.0..=1.0).contains(&x) || !(0.0..=1.0).contains(&y) {
            bail!("normalized coordinates must be within 0.0..=1.0 (got x={x}, y={y})");
        }
        Ok(Self { x, y })
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NormalizedRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl NormalizedRect {
    /// Returns `true` when `point` lies inside this rectangle expanded by `pad` on each side.
    pub fn contains_with_padding(self, point: NormalizedPoint, pad: f64) -> bool {
        if !self.x.is_finite()
            || !self.y.is_finite()
            || !self.width.is_finite()
            || !self.height.is_finite()
            || self.width <= 0.0
            || self.height <= 0.0
        {
            return false;
        }
        let safe_pad = if pad.is_finite() { pad.max(0.0) } else { 0.0 };
        let x0 = self.x - safe_pad;
        let y0 = self.y - safe_pad;
        let x1 = self.x + self.width + safe_pad;
        let y1 = self.y + self.height + safe_pad;
        point.x >= x0 && point.x <= x1 && point.y >= y0 && point.y <= y1
    }
}

/// Shared normalized bounding rectangle of the assistant's own HUD overlay window,
/// used to prevent pointer tools from clicking inside the assistant's approval UI.
pub type SelfWindowRegion = Arc<std::sync::RwLock<Option<NormalizedRect>>>;

pub fn new_self_window_region() -> SelfWindowRegion {
    Arc::new(std::sync::RwLock::new(None))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenSnapshot {
    pub mime_type: &'static str,
    pub data: Bytes,
    pub width: u32,
    pub height: u32,
    pub source_width: u32,
    pub source_height: u32,
}

pub fn validate_scroll_ticks(ticks: u32) -> Result<u32> {
    if !(1..=MAX_SCROLL_TICKS).contains(&ticks) {
        bail!("scroll ticks must be in 1..={MAX_SCROLL_TICKS} (got {ticks})");
    }
    Ok(ticks)
}

pub fn normalized_to_stream_coords(
    point: NormalizedPoint,
    width: u32,
    height: u32,
) -> Result<(f64, f64)> {
    if width == 0 || height == 0 {
        bail!("stream dimensions must be non-zero (got {width}x{height})");
    }
    Ok((
        point.x * (width - 1) as f64,
        point.y * (height - 1) as f64,
    ))
}

/// Compute the exact bounding union of one or more non-empty monitor rectangles
/// using checked `i64` arithmetic.
pub fn compute_virtual_desktop_bounds(rects: &[ScreenRect]) -> Result<ScreenRect> {
    if rects.is_empty() {
        bail!("at least one monitor rectangle is required");
    }

    let mut min_x = i64::MAX;
    let mut min_y = i64::MAX;
    let mut max_right = i64::MIN;
    let mut max_bottom = i64::MIN;

    for r in rects {
        if r.width == 0 || r.height == 0 {
            bail!(
                "monitor rectangle dimensions must be non-zero (got {}x{})",
                r.width,
                r.height
            );
        }
        let left = i64::from(r.x);
        let top = i64::from(r.y);
        let right = left
            .checked_add(i64::from(r.width))
            .context("monitor rectangle right edge overflow")?;
        let bottom = top
            .checked_add(i64::from(r.height))
            .context("monitor rectangle bottom edge overflow")?;

        min_x = min_x.min(left);
        min_y = min_y.min(top);
        max_right = max_right.max(right);
        max_bottom = max_bottom.max(bottom);
    }

    let width_i64 = max_right
        .checked_sub(min_x)
        .context("virtual desktop width overflow")?;
    let height_i64 = max_bottom
        .checked_sub(min_y)
        .context("virtual desktop height overflow")?;

    let x = i32::try_from(min_x).context("virtual desktop origin x out of i32 range")?;
    let y = i32::try_from(min_y).context("virtual desktop origin y out of i32 range")?;
    let width = u32::try_from(width_i64).context("virtual desktop width out of u32 range")?;
    let height = u32::try_from(height_i64).context("virtual desktop height out of u32 range")?;

    Ok(ScreenRect {
        x,
        y,
        width,
        height,
    })
}

pub fn normalized_to_win32_virtual_desktop(
    point: NormalizedPoint,
    monitor: ScreenRect,
    virtual_desktop: ScreenRect,
) -> Result<(i32, i32)> {
    if monitor.width == 0 || monitor.height == 0 {
        bail!(
            "monitor dimensions must be non-zero (got {}x{})",
            monitor.width,
            monitor.height
        );
    }
    if virtual_desktop.width == 0 || virtual_desktop.height == 0 {
        bail!(
            "virtual desktop dimensions must be non-zero (got {}x{})",
            virtual_desktop.width,
            virtual_desktop.height
        );
    }

    let px = monitor.x as f64 + point.x * (monitor.width - 1) as f64;
    let py = monitor.y as f64 + point.y * (monitor.height - 1) as f64;

    let vw = (virtual_desktop.width - 1).max(1) as f64;
    let vh = (virtual_desktop.height - 1).max(1) as f64;

    let abs_x = (((px - virtual_desktop.x as f64) * 65535.0) / vw)
        .round()
        .clamp(0.0, 65535.0) as i32;
    let abs_y = (((py - virtual_desktop.y as f64) * 65535.0) / vh)
        .round()
        .clamp(0.0, 65535.0) as i32;

    Ok((abs_x, abs_y))
}

pub fn interpolate_drag_points(
    from: NormalizedPoint,
    to: NormalizedPoint,
    steps: usize,
) -> Vec<NormalizedPoint> {
    let steps = steps.max(1);
    let mut out = Vec::with_capacity(steps);
    for i in 1..=steps {
        if i == steps {
            out.push(to);
        } else {
            let t = i as f64 / steps as f64;
            out.push(NormalizedPoint {
                x: from.x + (to.x - from.x) * t,
                y: from.y + (to.y - from.y) * t,
            });
        }
    }
    out
}

pub fn run_click_with<M, B>(
    point: NormalizedPoint,
    double_click: bool,
    settle_delay: Duration,
    hold_delay: Duration,
    double_gap: Duration,
    mut move_to: M,
    mut set_button: B,
) -> Result<()>
where
    M: FnMut(NormalizedPoint) -> Result<()>,
    B: FnMut(bool) -> Result<()>,
{
    move_to(point)?;
    if !settle_delay.is_zero() {
        std::thread::sleep(settle_delay);
    }

    let clicks = if double_click { 2 } else { 1 };
    for i in 0..clicks {
        if i > 0 && !double_gap.is_zero() {
            std::thread::sleep(double_gap);
        }
        set_button(true)?;
        if !hold_delay.is_zero() {
            std::thread::sleep(hold_delay);
        }
        set_button(false)?;
    }

    Ok(())
}

pub fn run_drag_with<M, B>(
    from: NormalizedPoint,
    to: NormalizedPoint,
    steps: usize,
    settle_delay: Duration,
    step_delay: Duration,
    mut move_to: M,
    mut set_button: B,
) -> Result<()>
where
    M: FnMut(NormalizedPoint) -> Result<()>,
    B: FnMut(bool) -> Result<()>,
{
    move_to(from)?;
    if !settle_delay.is_zero() {
        std::thread::sleep(settle_delay);
    }

    set_button(true)?;
    for pt in interpolate_drag_points(from, to, steps) {
        if !step_delay.is_zero() {
            std::thread::sleep(step_delay);
        }
        if let Err(err) = move_to(pt) {
            let _ = set_button(false);
            return Err(err);
        }
    }

    if !settle_delay.is_zero() {
        std::thread::sleep(settle_delay);
    }
    set_button(false)?;
    Ok(())
}

pub trait PointerPort: Send + Sync {
    fn click(&self, point: NormalizedPoint, button: MouseButton, double_click: bool) -> Result<()>;
    fn scroll(
        &self,
        point: Option<NormalizedPoint>,
        direction: ScrollDirection,
        ticks: u32,
    ) -> Result<()>;
    fn drag(&self, from: NormalizedPoint, to: NormalizedPoint, button: MouseButton) -> Result<()>;
}

pub trait ScreenSnapshotPort: Send + Sync {
    fn capture_snapshot(&self, max_dimension: u32, jpeg_quality: u8) -> Result<ScreenSnapshot>;
}

#[derive(Clone)]
pub struct DesktopControlPorts {
    pub typer: Arc<dyn TextTyper>,
    pub keyboard: Arc<dyn KeyboardPort>,
    pub clipboard: Arc<dyn ClipboardPort>,
    pub pointer: Arc<dyn PointerPort>,
    pub snapshot: Arc<dyn ScreenSnapshotPort>,
}

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
struct UnsupportedPlatformControl;

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
impl TextTyper for UnsupportedPlatformControl {
    fn type_text(&self, text: &str, _paste_shortcut: PasteShortcut) -> Result<TypeTextResult> {
        validate_printable_text(text)?;
        bail!("Text typing is only supported on native Linux Wayland and Windows");
    }
}

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
impl KeyboardPort for UnsupportedPlatformControl {
    fn press_combo(&self, _combo: &KeyCombo) -> Result<()> {
        bail!("Keyboard hotkey injection is only supported on native Linux Wayland and Windows");
    }
}

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
impl ClipboardPort for UnsupportedPlatformControl {
    fn get_text(&self) -> Result<Option<String>> {
        bail!("Clipboard access is only supported on native Linux Wayland and Windows");
    }

    fn set_text(&self, _text: &str) -> Result<()> {
        bail!("Clipboard access is only supported on native Linux Wayland and Windows");
    }

    fn clear(&self) -> Result<()> {
        bail!("Clipboard access is only supported on native Linux Wayland and Windows");
    }
}

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
impl PointerPort for UnsupportedPlatformControl {
    fn click(
        &self,
        _point: NormalizedPoint,
        _button: MouseButton,
        _double_click: bool,
    ) -> Result<()> {
        bail!("Pointer control is only supported on native Linux Wayland and Windows");
    }

    fn scroll(
        &self,
        _point: Option<NormalizedPoint>,
        _direction: ScrollDirection,
        ticks: u32,
    ) -> Result<()> {
        validate_scroll_ticks(ticks)?;
        bail!("Pointer control is only supported on native Linux Wayland and Windows");
    }

    fn drag(
        &self,
        _from: NormalizedPoint,
        _to: NormalizedPoint,
        _button: MouseButton,
    ) -> Result<()> {
        bail!("Pointer control is only supported on native Linux Wayland and Windows");
    }
}

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
impl ScreenSnapshotPort for UnsupportedPlatformControl {
    fn capture_snapshot(&self, max_dimension: u32, _jpeg_quality: u8) -> Result<ScreenSnapshot> {
        if max_dimension == 0 {
            bail!("max_dimension must be greater than zero");
        }
        bail!("Screen snapshots are only supported on native Linux Wayland and Windows");
    }
}

pub fn create_platform_control_ports() -> DesktopControlPorts {
    #[cfg(target_os = "linux")]
    {
        let ctrl = Arc::new(crate::typing::wayland::LazyWaylandControl::new());
        DesktopControlPorts {
            typer: Arc::clone(&ctrl) as Arc<dyn TextTyper>,
            keyboard: Arc::clone(&ctrl) as Arc<dyn KeyboardPort>,
            clipboard: Arc::clone(&ctrl) as Arc<dyn ClipboardPort>,
            pointer: Arc::clone(&ctrl) as Arc<dyn PointerPort>,
            snapshot: ctrl as Arc<dyn ScreenSnapshotPort>,
        }
    }
    #[cfg(target_os = "windows")]
    {
        let clipboard = Arc::new(crate::typing::windows::WindowsClipboard);
        let keyboard = Arc::new(crate::typing::windows::WindowsKeyboard);
        let typer = Arc::new(crate::typing::windows::WindowsTyper::new());
        let pointer = Arc::new(windows::WindowsPointer);
        let snapshot = Arc::new(windows::WindowsSnapshot);
        DesktopControlPorts {
            typer: typer as Arc<dyn TextTyper>,
            keyboard: keyboard as Arc<dyn KeyboardPort>,
            clipboard: clipboard as Arc<dyn ClipboardPort>,
            pointer: pointer as Arc<dyn PointerPort>,
            snapshot: snapshot as Arc<dyn ScreenSnapshotPort>,
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        let ctrl = Arc::new(UnsupportedPlatformControl);
        DesktopControlPorts {
            typer: Arc::clone(&ctrl) as Arc<dyn TextTyper>,
            keyboard: Arc::clone(&ctrl) as Arc<dyn KeyboardPort>,
            clipboard: Arc::clone(&ctrl) as Arc<dyn ClipboardPort>,
            pointer: Arc::clone(&ctrl) as Arc<dyn PointerPort>,
            snapshot: ctrl as Arc<dyn ScreenSnapshotPort>,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mouse_button_parse_canonical_and_evdev() {
        assert_eq!(MouseButton::parse("left"), Some(MouseButton::Left));
        assert_eq!(MouseButton::parse(" RIGHT "), Some(MouseButton::Right));
        assert_eq!(MouseButton::parse("Middle"), Some(MouseButton::Middle));
        assert_eq!(MouseButton::parse("extra"), None);
        assert_eq!(MouseButton::parse(""), None);

        assert_eq!(MouseButton::Left.canonical_name(), "left");
        assert_eq!(MouseButton::Right.canonical_name(), "right");
        assert_eq!(MouseButton::Middle.canonical_name(), "middle");

        assert_eq!(MouseButton::Left.to_evdev_button(), 272);
        assert_eq!(MouseButton::Right.to_evdev_button(), 273);
        assert_eq!(MouseButton::Middle.to_evdev_button(), 274);
    }

    #[test]
    fn scroll_direction_parse_and_mappings() {
        assert_eq!(ScrollDirection::parse("up"), Some(ScrollDirection::Up));
        assert_eq!(
            ScrollDirection::parse(" Down "),
            Some(ScrollDirection::Down)
        );
        assert_eq!(ScrollDirection::parse("LEFT"), Some(ScrollDirection::Left));
        assert_eq!(
            ScrollDirection::parse("right"),
            Some(ScrollDirection::Right)
        );
        assert_eq!(ScrollDirection::parse("diagonal"), None);

        assert_eq!(ScrollDirection::Up.to_wayland_axis_steps(3), (0, -3));
        assert_eq!(ScrollDirection::Down.to_wayland_axis_steps(3), (0, 3));
        assert_eq!(ScrollDirection::Left.to_wayland_axis_steps(2), (1, -2));
        assert_eq!(ScrollDirection::Right.to_wayland_axis_steps(2), (1, 2));

        assert_eq!(ScrollDirection::Up.to_win32_wheel(2), (false, 240));
        assert_eq!(ScrollDirection::Down.to_win32_wheel(2), (false, -240));
        assert_eq!(ScrollDirection::Left.to_win32_wheel(3), (true, -360));
        assert_eq!(ScrollDirection::Right.to_win32_wheel(3), (true, 360));
    }

    #[test]
    fn normalized_point_bounds_and_nan() {
        assert_eq!(
            NormalizedPoint::new(0.0, 0.0).unwrap(),
            NormalizedPoint { x: 0.0, y: 0.0 }
        );
        assert_eq!(
            NormalizedPoint::new(1.0, 1.0).unwrap(),
            NormalizedPoint { x: 1.0, y: 1.0 }
        );
        assert!(NormalizedPoint::new(-0.01, 0.5).is_err());
        assert!(NormalizedPoint::new(0.5, 1.01).is_err());
        assert!(NormalizedPoint::new(f64::NAN, 0.5).is_err());
        assert!(NormalizedPoint::new(0.5, f64::INFINITY).is_err());
        assert!(NormalizedPoint::new(f64::NEG_INFINITY, 0.5).is_err());
    }

    #[test]
    fn normalized_rect_contains_with_padding() {
        let rect = NormalizedRect {
            x: 0.7,
            y: 0.6,
            width: 0.25,
            height: 0.3,
        };
        assert!(rect.contains_with_padding(NormalizedPoint::new(0.8, 0.75).unwrap(), 0.0));
        assert!(!rect.contains_with_padding(NormalizedPoint::new(0.69, 0.75).unwrap(), 0.0));
        assert!(rect.contains_with_padding(NormalizedPoint::new(0.695, 0.75).unwrap(), 0.01));
        assert!(!rect.contains_with_padding(NormalizedPoint::new(0.1, 0.1).unwrap(), 0.05));
    }

    #[test]
    fn validate_scroll_ticks_bounds() {
        assert!(validate_scroll_ticks(0).is_err());
        assert_eq!(validate_scroll_ticks(1).unwrap(), 1);
        assert_eq!(validate_scroll_ticks(MAX_SCROLL_TICKS).unwrap(), 20);
        assert!(validate_scroll_ticks(MAX_SCROLL_TICKS + 1).is_err());
    }

    #[test]
    fn normalized_to_stream_coords_maps_edges_and_rejects_zero() {
        let p0 = NormalizedPoint::new(0.0, 0.0).unwrap();
        let p1 = NormalizedPoint::new(1.0, 1.0).unwrap();
        let pm = NormalizedPoint::new(0.5, 0.5).unwrap();

        assert_eq!(normalized_to_stream_coords(p0, 1920, 1080).unwrap(), (0.0, 0.0));
        assert_eq!(
            normalized_to_stream_coords(p1, 1920, 1080).unwrap(),
            (1919.0, 1079.0)
        );
        assert_eq!(
            normalized_to_stream_coords(pm, 101, 201).unwrap(),
            (50.0, 100.0)
        );
        assert!(normalized_to_stream_coords(p0, 0, 1080).is_err());
        assert!(normalized_to_stream_coords(p0, 1920, 0).is_err());
    }

    #[test]
    fn compute_virtual_desktop_bounds_handles_single_multi_negative_and_errors() {
        let single = ScreenRect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        };
        assert_eq!(compute_virtual_desktop_bounds(&[single]).unwrap(), single);

        let left_monitor = ScreenRect {
            x: -1920,
            y: -200,
            width: 1920,
            height: 1200,
        };
        let bounds = compute_virtual_desktop_bounds(&[single, left_monitor]).unwrap();
        assert_eq!(
            bounds,
            ScreenRect {
                x: -1920,
                y: -200,
                width: 3840,
                height: 1280,
            }
        );

        assert!(compute_virtual_desktop_bounds(&[]).is_err());

        let zero_w = ScreenRect {
            x: 0,
            y: 0,
            width: 0,
            height: 1080,
        };
        let zero_h = ScreenRect {
            x: 0,
            y: 0,
            width: 1920,
            height: 0,
        };
        assert!(compute_virtual_desktop_bounds(&[zero_w]).is_err());
        assert!(compute_virtual_desktop_bounds(&[single, zero_h]).is_err());
    }

    #[test]
    fn normalized_to_win32_virtual_desktop_handles_single_multi_hidpi_and_zero() {
        let p0 = NormalizedPoint::new(0.0, 0.0).unwrap();
        let p1 = NormalizedPoint::new(1.0, 1.0).unwrap();
        let pm = NormalizedPoint::new(0.5, 0.5).unwrap();

        // Single monitor
        let single = ScreenRect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        };
        assert_eq!(
            normalized_to_win32_virtual_desktop(p0, single, single).unwrap(),
            (0, 0)
        );
        assert_eq!(
            normalized_to_win32_virtual_desktop(p1, single, single).unwrap(),
            (65535, 65535)
        );

        // Multi-monitor with secondary monitor to the left/above primary (negative origin)
        let primary = ScreenRect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        };
        let virtual_desktop = ScreenRect {
            x: -1920,
            y: -200,
            width: 3840,
            height: 1280,
        };
        let (x0, y0) = normalized_to_win32_virtual_desktop(p0, primary, virtual_desktop).unwrap();
        assert!((32760..=32785).contains(&x0), "got x0={x0}");
        assert!((10240..=10255).contains(&y0), "got y0={y0}");
        let (x1, y1) = normalized_to_win32_virtual_desktop(p1, primary, virtual_desktop).unwrap();
        assert_eq!(x1, 65535);
        assert_eq!(y1, 65535);

        // HiDPI 4K primary
        let hidpi = ScreenRect {
            x: 0,
            y: 0,
            width: 3840,
            height: 2160,
        };
        let (xm, ym) = normalized_to_win32_virtual_desktop(pm, hidpi, hidpi).unwrap();
        assert!((32767..=32768).contains(&xm));
        assert!((32767..=32768).contains(&ym));

        // Zero dimensions rejected
        let zero = ScreenRect {
            x: 0,
            y: 0,
            width: 0,
            height: 1080,
        };
        assert!(normalized_to_win32_virtual_desktop(p0, zero, single).is_err());
        assert!(normalized_to_win32_virtual_desktop(p0, single, zero).is_err());
    }

    #[test]
    fn interpolate_drag_points_reaches_exact_target() {
        let from = NormalizedPoint::new(0.1, 0.2).unwrap();
        let to = NormalizedPoint::new(0.9, 0.6).unwrap();

        let pts = interpolate_drag_points(from, to, 4);
        assert_eq!(pts.len(), 4);
        assert_eq!(pts.last().copied(), Some(to));
        assert!((pts[1].x - 0.5).abs() < 1e-9);
        assert!((pts[1].y - 0.4).abs() < 1e-9);

        let one = interpolate_drag_points(from, to, 0);
        assert_eq!(one, vec![to]);
    }

    #[test]
    fn run_click_with_single_double_and_error() {
        let p = NormalizedPoint::new(0.25, 0.75).unwrap();
        let events = std::cell::RefCell::new(Vec::new());
        run_click_with(
            p,
            false,
            Duration::ZERO,
            Duration::ZERO,
            Duration::ZERO,
            |pt| {
                events
                    .borrow_mut()
                    .push(format!("move:{:.2},{:.2}", pt.x, pt.y));
                Ok(())
            },
            |down| {
                events
                    .borrow_mut()
                    .push(if down { "down" } else { "up" }.to_string());
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(*events.borrow(), vec!["move:0.25,0.75", "down", "up"]);

        let events2 = std::cell::RefCell::new(Vec::new());
        run_click_with(
            p,
            true,
            Duration::ZERO,
            Duration::ZERO,
            Duration::ZERO,
            |pt| {
                events2
                    .borrow_mut()
                    .push(format!("move:{:.2},{:.2}", pt.x, pt.y));
                Ok(())
            },
            |down| {
                events2
                    .borrow_mut()
                    .push(if down { "down" } else { "up" }.to_string());
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(
            *events2.borrow(),
            vec!["move:0.25,0.75", "down", "up", "down", "up"]
        );

        let mut events_err = Vec::new();
        let res = run_click_with(
            p,
            true,
            Duration::ZERO,
            Duration::ZERO,
            Duration::ZERO,
            |_| Ok(()),
            |down| {
                events_err.push(down);
                if down {
                    bail!("button down failed");
                }
                Ok(())
            },
        );
        assert!(res.is_err());
        assert_eq!(events_err, vec![true]);
    }

    #[test]
    fn run_drag_with_normal_and_rollback_on_mid_drag_error() {
        let from = NormalizedPoint::new(0.0, 0.0).unwrap();
        let to = NormalizedPoint::new(1.0, 1.0).unwrap();

        let events = std::cell::RefCell::new(Vec::new());
        run_drag_with(
            from,
            to,
            3,
            Duration::ZERO,
            Duration::ZERO,
            |pt| {
                events.borrow_mut().push(format!("move:{:.2}", pt.x));
                Ok(())
            },
            |down| {
                events
                    .borrow_mut()
                    .push(if down { "down" } else { "up" }.to_string());
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(
            *events.borrow(),
            vec!["move:0.00", "down", "move:0.33", "move:0.67", "move:1.00", "up"]
        );

        // Rollback test: fail on 2nd intermediate move
        let mut moves = 0usize;
        let mut btn_events = Vec::new();
        let res = run_drag_with(
            from,
            to,
            3,
            Duration::ZERO,
            Duration::ZERO,
            |_pt| {
                moves += 1;
                if moves == 3 {
                    bail!("mid-drag move failed");
                }
                Ok(())
            },
            |down| {
                btn_events.push(down);
                Ok(())
            },
        );
        assert!(res.is_err());
        assert!(format!("{:#}", res.unwrap_err()).contains("mid-drag move failed"));
        assert_eq!(btn_events, vec![true, false]);
    }
}
