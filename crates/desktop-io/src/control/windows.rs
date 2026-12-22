//! Native Windows screen snapshot (`xcap`) and pointer control (`SendInput`) adapters.

use std::mem::size_of;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use windows_sys::Win32::Foundation::{BOOL, GetLastError, LPARAM, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN,
    MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE,
    MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL,
    MOUSEINPUT, SendInput,
};
use xcap::Monitor;

use crate::control::{
    DEFAULT_DRAG_STEPS, MouseButton, NormalizedPoint, PointerPort, ScreenRect, ScreenSnapshot,
    ScreenSnapshotPort, ScrollDirection, compute_virtual_desktop_bounds,
    normalized_to_win32_virtual_desktop, run_click_with, run_drag_with, validate_scroll_ticks,
};
use crate::screen::frame::{PixelFormat, RawFrame, encode_frame_jpeg};

const POINTER_SETTLE_DELAY: Duration = Duration::from_millis(20);
const POINTER_HOLD_DELAY: Duration = Duration::from_millis(15);
const DOUBLE_CLICK_GAP: Duration = Duration::from_millis(50);
const DRAG_STEP_DELAY: Duration = Duration::from_millis(15);

fn primary_monitor() -> Result<Monitor> {
    let monitors = Monitor::all().context("failed to enumerate Windows monitors")?;
    let mut iter = monitors.into_iter();
    let first = iter.next().context("no Windows monitor available")?;
    if first.is_primary().unwrap_or(false) {
        return Ok(first);
    }
    Ok(iter.find(|m| m.is_primary().unwrap_or(false)).unwrap_or(first))
}

fn primary_monitor_rect() -> Result<ScreenRect> {
    crate::init_windows_dpi_awareness();
    let monitor = primary_monitor()?;
    let x = monitor.x().context("failed to read monitor x")?;
    let y = monitor.y().context("failed to read monitor y")?;
    let width = monitor.width().context("failed to read monitor width")?;
    let height = monitor.height().context("failed to read monitor height")?;
    Ok(ScreenRect {
        x,
        y,
        width,
        height,
    })
}

unsafe extern "system" fn enum_monitors_proc(
    hmonitor: HMONITOR,
    _hdc: HDC,
    _clip_rect: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    // SAFETY: `lparam` points to the stack-allocated `Vec<ScreenRect>` created in
    // `virtual_desktop_rect` for the synchronous duration of `EnumDisplayMonitors`.
    let rects = unsafe { &mut *(lparam as *mut Vec<ScreenRect>) };
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        rcMonitor: RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        },
        rcWork: RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        },
        dwFlags: 0,
    };
    // SAFETY: `hmonitor` is valid during the callback and `info.cbSize` is initialized.
    if unsafe { GetMonitorInfoW(hmonitor, &mut info) } != 0 {
        let r = info.rcMonitor;
        let width = i64::from(r.right) - i64::from(r.left);
        let height = i64::from(r.bottom) - i64::from(r.top);
        if width > 0
            && height > 0
            && let (Ok(w), Ok(h)) = (u32::try_from(width), u32::try_from(height))
        {
            rects.push(ScreenRect {
                x: r.left,
                y: r.top,
                width: w,
                height: h,
            });
        }
    }
    1
}

fn virtual_desktop_rect() -> Result<ScreenRect> {
    crate::init_windows_dpi_awareness();
    let mut rects: Vec<ScreenRect> = Vec::new();
    // SAFETY: Passing NULL for HDC and clip rect enumerates all display monitors.
    // `rects` lives on the stack for the entire synchronous `EnumDisplayMonitors` call.
    let ok = unsafe {
        EnumDisplayMonitors(
            std::ptr::null_mut(),
            std::ptr::null(),
            Some(enum_monitors_proc),
            (&mut rects as *mut Vec<ScreenRect>) as LPARAM,
        )
    };
    if ok == 0 {
        // SAFETY: `GetLastError` reads the calling thread's last-error code.
        let err = unsafe { GetLastError() };
        bail!("EnumDisplayMonitors failed with Win32 error {err}");
    }
    compute_virtual_desktop_bounds(&rects)
}

fn send_mouse_input(dx: i32, dy: i32, mouse_data: u32, flags: u32) -> Result<()> {
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: mouse_data,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    // SAFETY: `&input` points to a single initialized `INPUT` struct of size `size_of::<INPUT>()`.
    let sent = unsafe { SendInput(1, &input, size_of::<INPUT>() as i32) };
    if sent != 1 {
        // SAFETY: `GetLastError` reads the calling thread's last-error code.
        let err = unsafe { GetLastError() };
        if err == 0 || err == 5 {
            bail!(
                "SendInput mouse event failed (flags={flags:#X}, Win32 error {err}; possible UIPI block: target window may be elevated/Administrator)"
            );
        }
        bail!("SendInput mouse event failed (flags={flags:#X}, Win32 error {err})");
    }
    Ok(())
}

fn move_to_normalized(point: NormalizedPoint) -> Result<()> {
    let monitor = primary_monitor_rect()?;
    let virtual_desktop = virtual_desktop_rect()?;
    let (dx, dy) = normalized_to_win32_virtual_desktop(point, monitor, virtual_desktop)?;
    send_mouse_input(
        dx,
        dy,
        0,
        MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
    )
}

fn button_flag(button: MouseButton, pressed: bool) -> u32 {
    match (button, pressed) {
        (MouseButton::Left, true) => MOUSEEVENTF_LEFTDOWN,
        (MouseButton::Left, false) => MOUSEEVENTF_LEFTUP,
        (MouseButton::Right, true) => MOUSEEVENTF_RIGHTDOWN,
        (MouseButton::Right, false) => MOUSEEVENTF_RIGHTUP,
        (MouseButton::Middle, true) => MOUSEEVENTF_MIDDLEDOWN,
        (MouseButton::Middle, false) => MOUSEEVENTF_MIDDLEUP,
    }
}

pub struct WindowsSnapshot;

impl ScreenSnapshotPort for WindowsSnapshot {
    fn capture_snapshot(&self, max_dimension: u32, jpeg_quality: u8) -> Result<ScreenSnapshot> {
        if max_dimension == 0 {
            bail!("max_dimension must be greater than zero");
        }
        let monitor = primary_monitor()?;
        let image = monitor
            .capture_image()
            .context("failed to capture Windows monitor image")?;
        let width = image.width();
        let height = image.height();
        let stride = width as usize * 4;
        let raw = RawFrame {
            width,
            height,
            stride,
            format: PixelFormat::Rgba,
            data: image.into_raw(),
        };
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

pub struct WindowsPointer;

impl PointerPort for WindowsPointer {
    fn click(
        &self,
        point: NormalizedPoint,
        button: MouseButton,
        double_click: bool,
    ) -> Result<()> {
        run_click_with(
            point,
            double_click,
            POINTER_SETTLE_DELAY,
            POINTER_HOLD_DELAY,
            DOUBLE_CLICK_GAP,
            move_to_normalized,
            |pressed| send_mouse_input(0, 0, 0, button_flag(button, pressed)),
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
            move_to_normalized(pt)?;
            std::thread::sleep(POINTER_SETTLE_DELAY);
        }
        let (is_horizontal, delta) = direction.to_win32_wheel(ticks);
        let flag = if is_horizontal {
            MOUSEEVENTF_HWHEEL
        } else {
            MOUSEEVENTF_WHEEL
        };
        send_mouse_input(0, 0, delta as u32, flag)
    }

    fn drag(&self, from: NormalizedPoint, to: NormalizedPoint, button: MouseButton) -> Result<()> {
        run_drag_with(
            from,
            to,
            DEFAULT_DRAG_STEPS,
            POINTER_SETTLE_DELAY,
            DRAG_STEP_DELAY,
            move_to_normalized,
            |pressed| send_mouse_input(0, 0, 0, button_flag(button, pressed)),
        )
    }
}
