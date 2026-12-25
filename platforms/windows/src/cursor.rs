use std::mem::size_of;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use tokio::sync::watch;
use windows_sys::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows_sys::core::BOOL;
use windows_sys::Win32::Graphics::Dwm::{
    DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute,
};
use windows_sys::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint, MonitorFromWindow,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GW_OWNER, GetCursorPos, GetSystemMetrics, GetWindow, GetWindowRect,
    GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, SM_CXSCREEN, SM_CXVIRTUALSCREEN,
    SM_CYSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

use platform_desktop_common::cursor::{
    CURSOR_POLL_INTERVAL, GlobalCursorSample, build_physical_cursor_sample, cursor_sample_changed,
};

const WINDOW_LOOKUP_RETRY_INTERVAL: Duration = Duration::from_millis(500);

struct EnumState {
    target_pid: u32,
    best_unowned: Option<(HWND, i64)>,
    best_any: Option<(HWND, i64)>,
}

fn query_visible_window_rect(hwnd: HWND) -> Option<RECT> {
    let mut cloaked: u32 = 0;
    // SAFETY: `hwnd` is a valid window handle and `cloaked` is a stack-allocated `u32`.
    let cloaked_hr = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED as u32,
            (&mut cloaked as *mut u32).cast(),
            size_of::<u32>() as u32,
        )
    };
    if cloaked_hr == 0 && cloaked != 0 {
        return None;
    }

    let mut rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: `hwnd` is a valid window handle and `rect` is a stack-allocated `RECT`.
    let bounds_hr = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS as u32,
            (&mut rect as *mut RECT).cast(),
            size_of::<RECT>() as u32,
        )
    };
    if bounds_hr == 0 {
        return Some(rect);
    }

    // SAFETY: `hwnd` is valid and `rect` is stack-allocated.
    if unsafe { GetWindowRect(hwnd, &mut rect) } != 0 {
        Some(rect)
    } else {
        None
    }
}

unsafe extern "system" fn enum_windows_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    if hwnd.is_null() || lparam == 0 {
        return 1;
    }

    // SAFETY: `lparam` points to a stack-allocated `EnumState` valid for the duration of `EnumWindows`.
    let state = unsafe { &mut *(lparam as *mut EnumState) };

    let mut pid: u32 = 0;
    // SAFETY: `hwnd` is a valid window handle provided by `EnumWindows`, `pid` is stack-allocated.
    unsafe {
        GetWindowThreadProcessId(hwnd, &mut pid);
    }
    if pid != state.target_pid {
        return 1;
    }

    // SAFETY: `hwnd` is a valid window handle.
    let visible_and_unminimized = unsafe { IsWindowVisible(hwnd) != 0 && IsIconic(hwnd) == 0 };
    if !visible_and_unminimized {
        return 1;
    }

    let Some(rect) = query_visible_window_rect(hwnd) else {
        return 1;
    };

    let w = i64::from(rect.right) - i64::from(rect.left);
    let h = i64::from(rect.bottom) - i64::from(rect.top);
    if w < 64 || h < 64 {
        return 1;
    }

    let area = w.saturating_mul(h);
    // SAFETY: `hwnd` is valid.
    let is_unowned = unsafe { GetWindow(hwnd, GW_OWNER) }.is_null();
    let slot = if is_unowned {
        &mut state.best_unowned
    } else {
        &mut state.best_any
    };
    if slot.is_none_or(|(_, best_area)| area > best_area) {
        *slot = Some((hwnd, area));
    }

    1
}

fn find_app_window() -> Option<HWND> {
    let mut state = EnumState {
        target_pid: std::process::id(),
        best_unowned: None,
        best_any: None,
    };
    // SAFETY: `enum_windows_proc` only accesses `state` synchronously during `EnumWindows`.
    unsafe {
        EnumWindows(
            Some(enum_windows_proc),
            (&mut state as *mut EnumState) as LPARAM,
        );
    }
    state.best_unowned.or(state.best_any).map(|(h, _)| h)
}

fn query_virtual_screen_rect() -> Option<(i32, i32, i32, i32)> {
    // SAFETY: `GetSystemMetrics` is thread-safe and takes integer metric constants.
    let (vx, vy, vw, vh) = unsafe {
        let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        if vw <= 0 || vh <= 0 {
            (0, 0, GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN))
        } else {
            (vx, vy, vw, vh)
        }
    };

    if vw <= 0 || vh <= 0 {
        return None;
    }

    Some((vx, vy, vx.saturating_add(vw), vy.saturating_add(vh)))
}

fn query_monitor_rect_for_point(pt: POINT) -> Option<(i32, i32, i32, i32)> {
    // SAFETY: `MonitorFromPoint` takes `POINT` by value and returns a monitor handle or NULL.
    let hmon = unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) };
    if hmon.is_null() {
        return None;
    }
    let mut mi = MONITORINFO {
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
    // SAFETY: `hmon` is non-null and `mi.cbSize` is initialized.
    if unsafe { GetMonitorInfoW(hmon, &mut mi) } != 0
        && mi.rcMonitor.right > mi.rcMonitor.left
        && mi.rcMonitor.bottom > mi.rcMonitor.top
    {
        Some((
            mi.rcMonitor.left,
            mi.rcMonitor.top,
            mi.rcMonitor.right,
            mi.rcMonitor.bottom,
        ))
    } else {
        None
    }
}

fn query_window_and_monitor(hwnd: HWND) -> Option<((i32, i32, i32, i32), (i32, i32, i32, i32))> {
    if hwnd.is_null() {
        return None;
    }
    // SAFETY: `hwnd` is checked non-null and validated by `IsWindow`.
    let valid = unsafe { IsWindow(hwnd) != 0 && IsWindowVisible(hwnd) != 0 && IsIconic(hwnd) == 0 };
    if !valid {
        return None;
    }

    let win_rect = query_visible_window_rect(hwnd)?;
    let w = i64::from(win_rect.right) - i64::from(win_rect.left);
    let h = i64::from(win_rect.bottom) - i64::from(win_rect.top);
    if w < 64 || h < 64 {
        return None;
    }

    let mut monitor_rect = None;
    // SAFETY: `hwnd` is a valid window.
    let hmon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    if !hmon.is_null() {
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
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
        // SAFETY: `hmon` is non-null and `mi.cbSize` is initialized.
        if unsafe { GetMonitorInfoW(hmon, &mut mi) } != 0
            && mi.rcMonitor.right > mi.rcMonitor.left
            && mi.rcMonitor.bottom > mi.rcMonitor.top
        {
            monitor_rect = Some((
                mi.rcMonitor.left,
                mi.rcMonitor.top,
                mi.rcMonitor.right,
                mi.rcMonitor.bottom,
            ));
        }
    }

    let monitor_rect = monitor_rect.or_else(query_virtual_screen_rect)?;
    Some((
        monitor_rect,
        (win_rect.left, win_rect.top, win_rect.right, win_rect.bottom),
    ))
}

pub(crate) fn poll_cursor_sample_with_hwnd(
    cached_hwnd: &mut Option<HWND>,
    last_lookup_at: &mut Option<Instant>,
) -> Option<GlobalCursorSample> {
    let mut pt = POINT { x: 0, y: 0 };
    // SAFETY: `pt` is a valid mutable stack-allocated `POINT`.
    if unsafe { GetCursorPos(&mut pt) } == 0 {
        return None;
    }

    if let Some(hwnd) = *cached_hwnd {
        if let Some((mon_rect, win_rect)) = query_window_and_monitor(hwnd) {
            return build_physical_cursor_sample(pt.x, pt.y, mon_rect, Some(win_rect));
        }
        *cached_hwnd = None;
    }

    let lookup_due = last_lookup_at
        .is_none_or(|prev| prev.elapsed() >= WINDOW_LOOKUP_RETRY_INTERVAL);
    if lookup_due {
        *last_lookup_at = Some(Instant::now());
        if let Some(hwnd) = find_app_window() {
            *cached_hwnd = Some(hwnd);
            if let Some((mon_rect, win_rect)) = query_window_and_monitor(hwnd) {
                return build_physical_cursor_sample(pt.x, pt.y, mon_rect, Some(win_rect));
            }
            *cached_hwnd = None;
        }
    }

    let mon_rect = query_monitor_rect_for_point(pt).or_else(query_virtual_screen_rect)?;
    build_physical_cursor_sample(pt.x, pt.y, mon_rect, None)
}

pub fn start_native_poller(
    tx: watch::Sender<Option<GlobalCursorSample>>,
    running: Arc<AtomicBool>,
) -> Option<JoinHandle<()>> {
    crate::init_windows_dpi_awareness();
    match thread::Builder::new()
        .name("cursor-windows".to_string())
        .spawn(move || {
            let mut last_sample: Option<GlobalCursorSample> = None;
            let mut cached_hwnd: Option<HWND> = None;
            let mut last_lookup_at: Option<Instant> = None;
            while running.load(Ordering::Acquire) {
                if let Some(sample) =
                    poll_cursor_sample_with_hwnd(&mut cached_hwnd, &mut last_lookup_at)
                    && cursor_sample_changed(last_sample, sample)
                {
                    last_sample = Some(sample);
                    let _ = tx.send(Some(sample));
                }
                thread::sleep(CURSOR_POLL_INTERVAL);
            }
        }) {
        Ok(handle) => Some(handle),
        Err(err) => {
            tracing::warn!(error = %err, "Failed to spawn Windows cursor poller thread");
            None
        }
    }
}

pub struct PlatformPointerProbe;

impl Default for PlatformPointerProbe {
    fn default() -> Self {
        Self::new()
    }
}

impl PlatformPointerProbe {
    pub fn new() -> Self {
        crate::init_windows_dpi_awareness();
        Self
    }

    pub fn is_supported(&self) -> bool {
        true
    }

    pub fn query_physical(&self) -> Option<(i32, i32)> {
        let mut pt = POINT { x: 0, y: 0 };
        // SAFETY: `pt` is a valid stack-allocated `POINT`.
        if unsafe { GetCursorPos(&mut pt) } != 0 {
            Some((pt.x, pt.y))
        } else {
            None
        }
    }
}
