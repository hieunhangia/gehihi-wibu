use windows_sys::Win32::Foundation::POINT;
use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;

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
