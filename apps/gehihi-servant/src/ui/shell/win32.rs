//! Win32-specific window helpers (capture exclusion, WS_EX_NOACTIVATE, CF_UNICODETEXT clipboard).

use winit::window::Window;

pub fn apply_windows_capture_exclusion(window: &Window) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE,
    };

    let handle = match window.window_handle() {
        Ok(handle) => handle,
        Err(err) => {
            tracing::warn!(
                error = %err,
                "Failed to retrieve Win32 window handle for GEHIHI_HIDE_FROM_CAPTURE"
            );
            return;
        }
    };

    let RawWindowHandle::Win32(win32_handle) = handle.as_raw() else {
        tracing::warn!("Unexpected non-Win32 raw window handle; skipping GEHIHI_HIDE_FROM_CAPTURE");
        return;
    };

    let hwnd = win32_handle.hwnd.get() as HWND;
    // SAFETY: `hwnd` is a valid Win32 window handle owned by `window` on the creating UI thread.
    let ok = unsafe { SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) };
    if ok != 0 {
        tracing::info!("Enabled Windows screen-capture exclusion (WDA_EXCLUDEFROMCAPTURE)");
    } else {
        let os_err = std::io::Error::last_os_error();
        tracing::warn!(
            error = %os_err,
            "SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE) failed (requires Windows 10 2004+ / Windows 11); window will remain visible in captures"
        );
    }
}

pub fn set_windows_no_activate(window: &Window, no_activate: bool) -> bool {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GetWindowLongPtrW, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
        SWP_NOZORDER, SetWindowLongPtrW, SetWindowPos, WS_EX_NOACTIVATE,
    };

    let handle = match window.window_handle() {
        Ok(handle) => handle,
        Err(err) => {
            tracing::warn!(
                error = %err,
                "Failed to retrieve Win32 window handle for WS_EX_NOACTIVATE"
            );
            return false;
        }
    };

    let RawWindowHandle::Win32(win32_handle) = handle.as_raw() else {
        tracing::warn!("Unexpected non-Win32 raw window handle; skipping WS_EX_NOACTIVATE");
        return false;
    };

    let hwnd = win32_handle.hwnd.get() as HWND;
    // SAFETY: `hwnd` is a valid Win32 window handle owned by `window` on the creating UI thread.
    let current_style = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) };
    let no_activate_bit = WS_EX_NOACTIVATE as isize;
    let new_style = if no_activate {
        current_style | no_activate_bit
    } else {
        current_style & !no_activate_bit
    };

    // SAFETY: `hwnd` is valid on the UI thread; updating `GWL_EXSTYLE` with `new_style`.
    let prev = unsafe { SetWindowLongPtrW(hwnd, GWL_EXSTYLE, new_style) };
    if prev == 0 {
        let os_err = std::io::Error::last_os_error();
        if os_err.raw_os_error().unwrap_or(0) != 0 {
            tracing::warn!(
                error = %os_err,
                no_activate,
                "SetWindowLongPtrW(GWL_EXSTYLE) failed"
            );
            return false;
        }
    }

    // SAFETY: `hwnd` is valid on the UI thread; null `hWndInsertAfter` is ignored with `SWP_NOZORDER`.
    let ok = unsafe {
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        )
    };
    if ok == 0 {
        let os_err = std::io::Error::last_os_error();
        tracing::warn!(
            error = %os_err,
            no_activate,
            "SetWindowPos(SWP_FRAMECHANGED) failed after updating WS_EX_NOACTIVATE"
        );
        return false;
    }

    true
}

pub mod win_clipboard {
    use std::mem::size_of;
    use std::ptr;
    use std::slice;

    use windows_sys::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable,
        OpenClipboard, SetClipboardData,
    };
    use windows_sys::Win32::System::Memory::{
        GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
    };
    use windows_sys::Win32::System::Ole::CF_UNICODETEXT;

    const MAX_CLIPBOARD_UTF8_BYTES: usize = 1024 * 1024;

    struct OpenGuard;
    impl Drop for OpenGuard {
        fn drop(&mut self) {
            // SAFETY: Constructed only after OpenClipboard succeeds.
            unsafe {
                let _ = CloseClipboard();
            }
        }
    }

    struct AllocGuard {
        handle: HGLOBAL,
        armed: bool,
    }
    impl Drop for AllocGuard {
        fn drop(&mut self) {
            if self.armed && !self.handle.is_null() {
                // SAFETY: Handle was not transferred to the clipboard.
                unsafe {
                    let _ = GlobalFree(self.handle);
                }
            }
        }
    }

    struct LockGuard {
        handle: HGLOBAL,
        ptr: *mut u8,
    }
    impl LockGuard {
        fn lock(handle: HGLOBAL) -> Option<Self> {
            // SAFETY: Caller supplies a valid HGLOBAL.
            let ptr = unsafe { GlobalLock(handle) } as *mut u8;
            if ptr.is_null() {
                None
            } else {
                Some(Self { handle, ptr })
            }
        }
    }
    impl Drop for LockGuard {
        fn drop(&mut self) {
            // SAFETY: Paired with successful GlobalLock.
            unsafe {
                let _ = GlobalUnlock(self.handle);
            }
        }
    }

    fn open_clipboard() -> Option<OpenGuard> {
        for _ in 0..5 {
            // SAFETY: Null hwnd associates the open clipboard with the current task.
            if unsafe { OpenClipboard(ptr::null_mut()) } != 0 {
                return Some(OpenGuard);
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        None
    }

    pub fn read_text() -> Option<String> {
        let _open = open_clipboard()?;
        // SAFETY: Clipboard is open on the current thread.
        if unsafe { IsClipboardFormatAvailable(CF_UNICODETEXT as u32) } == 0 {
            return None;
        }
        // SAFETY: Format verified above.
        let handle = unsafe { GetClipboardData(CF_UNICODETEXT as u32) } as HGLOBAL;
        if handle.is_null() {
            return None;
        }
        // SAFETY: Handle returned by GetClipboardData while clipboard is open.
        let size_bytes = unsafe { GlobalSize(handle) };
        if size_bytes < size_of::<u16>() {
            return None;
        }
        let max_bytes = (MAX_CLIPBOARD_UTF8_BYTES + 1).saturating_mul(4);
        let bounded_bytes = size_bytes.min(max_bytes);
        let unit_count = bounded_bytes / size_of::<u16>();
        let lock = LockGuard::lock(handle)?;
        // SAFETY: Locked memory region is valid for at least `unit_count * 2` bytes.
        let units = unsafe { slice::from_raw_parts(lock.ptr as *const u16, unit_count) };
        let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
        let text = String::from_utf16_lossy(&units[..end]);
        (text.len() <= MAX_CLIPBOARD_UTF8_BYTES).then_some(text)
    }

    pub fn write_text(text: &str) {
        if text.contains('\0') {
            return;
        }
        let mut encoded: Vec<u16> = text.encode_utf16().collect();
        encoded.push(0);
        let byte_len = encoded.len().saturating_mul(size_of::<u16>());

        // SAFETY: Allocating movable memory for SetClipboardData.
        let handle = unsafe { GlobalAlloc(GMEM_MOVEABLE, byte_len) };
        if handle.is_null() {
            return;
        }
        let mut alloc_guard = AllocGuard {
            handle,
            armed: true,
        };
        {
            let Some(lock) = LockGuard::lock(handle) else {
                return;
            };
            // SAFETY: Allocated `byte_len` bytes, copying `byte_len` bytes.
            unsafe {
                ptr::copy_nonoverlapping(encoded.as_ptr() as *const u8, lock.ptr, byte_len);
            }
        }
        let Some(_open) = open_clipboard() else {
            return;
        };
        // SAFETY: Clipboard is open on the current thread.
        if unsafe { EmptyClipboard() } == 0 {
            return;
        }
        // SAFETY: Ownership of `handle` transfers to OS on non-null return.
        if !unsafe { SetClipboardData(CF_UNICODETEXT as u32, handle as HANDLE) }.is_null() {
            alloc_guard.armed = false;
        }
    }
}
