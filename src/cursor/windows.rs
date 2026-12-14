use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};

use tokio::sync::watch;
use windows_sys::Win32::Foundation::POINT;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetSystemMetrics, SM_CXSCREEN, SM_CXVIRTUALSCREEN, SM_CYSCREEN,
    SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

use crate::cursor::{CURSOR_POLL_INTERVAL, GlobalCursorSample, cursor_sample_changed};

pub(crate) fn poll_cursor_sample() -> Option<GlobalCursorSample> {
    let mut pt = POINT { x: 0, y: 0 };
    // SAFETY: `pt` is a valid mutable stack-allocated `POINT`.
    let ok = unsafe { GetCursorPos(&mut pt) };
    if ok == 0 {
        return None;
    }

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

    Some(GlobalCursorSample {
        x: (pt.x - vx) as f32,
        y: (pt.y - vy) as f32,
        screen_width: vw as f32,
        screen_height: vh as f32,
    })
}

pub(crate) fn start_native_poller(
    tx: watch::Sender<Option<GlobalCursorSample>>,
    running: Arc<AtomicBool>,
) -> Option<JoinHandle<()>> {
    thread::Builder::new()
        .name("cursor-windows".to_string())
        .spawn(move || {
            let mut last_sample: Option<GlobalCursorSample> = None;
            while running.load(Ordering::Acquire) {
                if let Some(sample) = poll_cursor_sample()
                    && cursor_sample_changed(last_sample, sample)
                {
                    last_sample = Some(sample);
                    let _ = tx.send(Some(sample));
                }
                thread::sleep(CURSOR_POLL_INTERVAL);
            }
        })
        .ok()
}
