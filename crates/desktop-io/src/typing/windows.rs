//! Native Windows typing backend using direct `SendInput` (`KEYEVENTF_UNICODE`)
//! and Win32 clipboard (`CF_UNICODETEXT`).

/// Encode UTF-8 text into alternating UTF-16 code unit key-down / key-up events
/// suitable for Win32 `SendInput` with `KEYEVENTF_UNICODE`.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) fn encode_unicode_key_events(text: &str) -> Vec<(u16, bool)> {
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut events = Vec::with_capacity(units.len() * 2);
    for unit in units {
        events.push((unit, true));
        events.push((unit, false));
    }
    events
}

#[cfg(target_os = "windows")]
mod imp {
    use std::mem::size_of;
    use std::ptr;
    use std::slice;
    use std::time::Duration;

    use anyhow::{Context, Result, bail};
    use windows_sys::Win32::Foundation::{GetLastError, GlobalFree, HANDLE, HGLOBAL};
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable,
        OpenClipboard, SetClipboardData,
    };
    use windows_sys::Win32::System::Memory::{
        GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
    };
    use windows_sys::Win32::System::Ole::CF_UNICODETEXT;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP,
        KEYEVENTF_UNICODE, MAPVK_VK_TO_VSC, MapVirtualKeyW, SendInput,
    };

    use super::encode_unicode_key_events;
    use crate::typing::{
        ClipboardPort, KeyCombo, KeyboardPort, PasteShortcut, TextTyper, TypeTextResult,
        send_key_combo_with, validate_printable_text,
    };

    const MAX_CLIPBOARD_BYTES: usize = 16 * 1024 * 1024;
    const CLIPBOARD_RETRY_ATTEMPTS: u32 = 10;
    const CLIPBOARD_RETRY_DELAY: Duration = Duration::from_millis(15);
    const KEY_HOLD_DELAY: Duration = Duration::from_millis(10);
    const UNICODE_INPUT_CHUNK_SIZE: usize = 64;

    pub(super) fn encode_utf16_nul(text: &str) -> Result<Vec<u16>> {
        if text.contains('\0') {
            bail!("clipboard text must not contain interior NUL characters");
        }
        let mut encoded: Vec<u16> = text.encode_utf16().collect();
        encoded.push(0);
        Ok(encoded)
    }

    pub(super) fn decode_utf16_nul_bounded(units: &[u16], max_utf8_bytes: usize) -> Result<String> {
        let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
        let decoded = String::from_utf16_lossy(&units[..end]);
        if decoded.len() > max_utf8_bytes {
            bail!(
                "clipboard text exceeds maximum size of {max_utf8_bytes} UTF-8 bytes (got {})",
                decoded.len()
            );
        }
        Ok(decoded)
    }

    struct ClipboardOpenGuard;

    impl Drop for ClipboardOpenGuard {
        fn drop(&mut self) {
            // SAFETY: `ClipboardOpenGuard` is only constructed after `OpenClipboard` succeeds,
            // so the current thread owns the open clipboard and must close it exactly once.
            unsafe {
                let _ = CloseClipboard();
            }
        }
    }

    struct GlobalAllocGuard {
        handle: HGLOBAL,
        armed: bool,
    }

    impl GlobalAllocGuard {
        fn new(handle: HGLOBAL) -> Self {
            Self {
                handle,
                armed: true,
            }
        }

        fn handle(&self) -> HGLOBAL {
            self.handle
        }

        fn disarm(&mut self) {
            self.armed = false;
        }
    }

    impl Drop for GlobalAllocGuard {
        fn drop(&mut self) {
            if self.armed && !self.handle.is_null() {
                // SAFETY: `self.handle` was allocated by `GlobalAlloc` and was never transferred
                // to the clipboard via `SetClipboardData` (or `disarm()` would have been called).
                unsafe {
                    let _ = GlobalFree(self.handle);
                }
            }
        }
    }

    struct GlobalLockGuard {
        handle: HGLOBAL,
        ptr: *mut u8,
    }

    impl GlobalLockGuard {
        fn lock(handle: HGLOBAL) -> Result<Self> {
            // SAFETY: `handle` is a valid non-null `HGLOBAL` from `GlobalAlloc` or `GetClipboardData`.
            let ptr = unsafe { GlobalLock(handle) } as *mut u8;
            if ptr.is_null() {
                // SAFETY: `GetLastError` reads the calling thread's last-error code.
                let err = unsafe { GetLastError() };
                bail!("GlobalLock failed with Win32 error {err}");
            }
            Ok(Self { handle, ptr })
        }

        fn as_ptr(&self) -> *const u8 {
            self.ptr
        }

        fn as_mut_ptr(&mut self) -> *mut u8 {
            self.ptr
        }
    }

    impl Drop for GlobalLockGuard {
        fn drop(&mut self) {
            // SAFETY: `self.handle` is currently locked by this guard and must be unlocked once.
            unsafe {
                let _ = GlobalUnlock(self.handle);
            }
        }
    }

    fn open_clipboard_with_retry(attempts: u32, delay: Duration) -> Result<ClipboardOpenGuard> {
        let mut last_err = 0u32;
        for attempt in 0..attempts {
            // SAFETY: Passing `NULL` associates the open clipboard with the current task.
            let ok = unsafe { OpenClipboard(ptr::null_mut()) };
            if ok != 0 {
                return Ok(ClipboardOpenGuard);
            }
            // SAFETY: `GetLastError` reads the calling thread's last-error code.
            last_err = unsafe { GetLastError() };
            if attempt + 1 < attempts {
                std::thread::sleep(delay);
            }
        }
        bail!("OpenClipboard failed after {attempts} attempts (last Win32 error {last_err})")
    }

    /// Win32 clipboard adapter using `CF_UNICODETEXT`.
    pub struct WindowsClipboard;

    impl ClipboardPort for WindowsClipboard {
        fn get_text(&self) -> Result<Option<String>> {
            let _clipboard_guard =
                open_clipboard_with_retry(CLIPBOARD_RETRY_ATTEMPTS, CLIPBOARD_RETRY_DELAY)?;

            // SAFETY: Clipboard is open by this thread; `IsClipboardFormatAvailable` queries
            // whether `CF_UNICODETEXT` is present atomically with `GetClipboardData`.
            if unsafe { IsClipboardFormatAvailable(u32::from(CF_UNICODETEXT)) } == 0 {
                return Ok(None);
            }

            // SAFETY: Clipboard is open and `CF_UNICODETEXT` was checked; `GetClipboardData` returns
            // a handle owned by the clipboard (must not be freed by us).
            let handle = unsafe { GetClipboardData(u32::from(CF_UNICODETEXT)) } as HGLOBAL;
            if handle.is_null() {
                return Ok(None);
            }

            // SAFETY: `handle` is a valid `HGLOBAL` returned by `GetClipboardData` while clipboard is open.
            let byte_size = unsafe { GlobalSize(handle) };
            if byte_size < 2 {
                return Ok(None);
            }

            let lock = GlobalLockGuard::lock(handle)?;
            let max_scan_bytes = MAX_CLIPBOARD_BYTES.saturating_mul(2).saturating_add(2);
            let read_bytes = byte_size.min(max_scan_bytes);

            // SAFETY: `lock.as_ptr()` is valid for `read_bytes` bytes while `lock` is alive and
            // `ClipboardOpenGuard` keeps the clipboard open.
            let raw_bytes = unsafe { slice::from_raw_parts(lock.as_ptr(), read_bytes) };

            let units: Vec<u16> = raw_bytes
                .chunks_exact(2)
                .map(|pair| u16::from_ne_bytes([pair[0], pair[1]]))
                .take_while(|&u| u != 0)
                .collect();

            let text = decode_utf16_nul_bounded(&units, MAX_CLIPBOARD_BYTES)?;
            Ok(Some(text))
        }

        fn set_text(&self, text: &str) -> Result<()> {
            let units = encode_utf16_nul(text)?;
            let byte_len = units
                .len()
                .checked_mul(2)
                .context("clipboard text byte length overflow")?;
            if byte_len > MAX_CLIPBOARD_BYTES.saturating_mul(2).saturating_add(2) {
                bail!("clipboard text exceeds maximum allowed size");
            }

            // SAFETY: `GlobalAlloc` with `GMEM_MOVEABLE` allocates `byte_len` bytes of movable memory.
            let raw_handle = unsafe { GlobalAlloc(GMEM_MOVEABLE, byte_len) };
            if raw_handle.is_null() {
                // SAFETY: `GetLastError` reads the calling thread's last-error code.
                let err = unsafe { GetLastError() };
                bail!("GlobalAlloc failed with Win32 error {err}");
            }
            let mut alloc = GlobalAllocGuard::new(raw_handle);

            {
                let mut lock = GlobalLockGuard::lock(alloc.handle())?;
                // SAFETY: `lock.as_mut_ptr()` points to `byte_len` writable bytes allocated above.
                let dst = unsafe { slice::from_raw_parts_mut(lock.as_mut_ptr(), byte_len) };
                for (chunk, &unit) in dst.chunks_exact_mut(2).zip(units.iter()) {
                    chunk.copy_from_slice(&unit.to_ne_bytes());
                }
                // `lock` drops here, calling `GlobalUnlock` BEFORE `SetClipboardData`.
            }

            let _clipboard_guard =
                open_clipboard_with_retry(CLIPBOARD_RETRY_ATTEMPTS, CLIPBOARD_RETRY_DELAY)?;

            // SAFETY: Clipboard is open by this thread.
            if unsafe { EmptyClipboard() } == 0 {
                // SAFETY: `GetLastError` reads the calling thread's last-error code.
                let err = unsafe { GetLastError() };
                bail!("EmptyClipboard failed with Win32 error {err}");
            }

            // SAFETY: Clipboard is open and emptied, `alloc.handle()` is unlocked `GMEM_MOVEABLE` memory.
            let set_res =
                unsafe { SetClipboardData(u32::from(CF_UNICODETEXT), alloc.handle() as HANDLE) };
            if set_res.is_null() {
                // SAFETY: `GetLastError` reads the calling thread's last-error code.
                let err = unsafe { GetLastError() };
                bail!("SetClipboardData failed with Win32 error {err}");
            }

            // Ownership of the global memory object now belongs to the OS clipboard.
            alloc.disarm();
            Ok(())
        }

        fn clear(&self) -> Result<()> {
            let _clipboard_guard =
                open_clipboard_with_retry(CLIPBOARD_RETRY_ATTEMPTS, CLIPBOARD_RETRY_DELAY)?;

            // SAFETY: Clipboard is open by this thread.
            if unsafe { EmptyClipboard() } == 0 {
                // SAFETY: `GetLastError` reads the calling thread's last-error code.
                let err = unsafe { GetLastError() };
                bail!("EmptyClipboard failed with Win32 error {err}");
            }
            Ok(())
        }
    }

    fn build_key_input(vk: u16, extended: bool, down: bool) -> INPUT {
        // SAFETY: `MapVirtualKeyW` translates a virtual-key code into a hardware scan code.
        let scan = unsafe { MapVirtualKeyW(u32::from(vk), MAPVK_VK_TO_VSC) } as u16;
        let mut flags = if down { 0 } else { KEYEVENTF_KEYUP };
        if extended {
            flags |= KEYEVENTF_EXTENDEDKEY;
        }

        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: scan,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        }
    }

    fn send_single_key(vk: u16, extended: bool, down: bool) -> Result<()> {
        let input = build_key_input(vk, extended, down);
        // SAFETY: `&input` points to a single initialized `INPUT` struct of size `size_of::<INPUT>()`.
        let sent = unsafe { SendInput(1, &input, size_of::<INPUT>() as i32) };
        if sent != 1 {
            // SAFETY: `GetLastError` reads the calling thread's last-error code.
            let err = unsafe { GetLastError() };
            if err == 0 || err == 5 {
                bail!(
                    "SendInput failed for vk={vk:#X} extended={extended} down={down} (Win32 error {err}; possible UIPI block: target window may be elevated/Administrator)"
                );
            }
            bail!(
                "SendInput failed for vk={vk:#X} extended={extended} down={down} (Win32 error {err})"
            );
        }
        Ok(())
    }

    /// Win32 `SendInput` keyboard adapter.
    pub struct WindowsKeyboard;

    impl KeyboardPort for WindowsKeyboard {
        fn press_combo(&self, combo: &KeyCombo) -> Result<()> {
            let mut modifiers = Vec::with_capacity(combo.modifiers.len());
            for &m in &combo.modifiers {
                let vk = m.to_win32_vk().ok_or_else(|| {
                    anyhow::anyhow!(
                        "Key '{}' is not supported via Windows keyboard injection; use system_control instead",
                        m.canonical_name()
                    )
                })?;
                modifiers.push(vk);
            }
            let key = combo.key.to_win32_vk().ok_or_else(|| {
                anyhow::anyhow!(
                    "Key '{}' is not supported via Windows keyboard injection; use system_control instead",
                    combo.key.canonical_name()
                )
            })?;
            send_key_combo_with(&modifiers, key, KEY_HOLD_DELAY, |(vk, extended), down| {
                send_single_key(vk, extended, down)
            })
        }
    }

    /// Native Windows [`TextTyper`] using direct `SendInput` with `KEYEVENTF_UNICODE`
    /// without touching the clipboard.
    pub struct WindowsTyper;

    impl WindowsTyper {
        /// Create a new [`WindowsTyper`].
        pub fn new() -> Self {
            Self
        }
    }

    impl Default for WindowsTyper {
        fn default() -> Self {
            Self::new()
        }
    }

    impl TextTyper for WindowsTyper {
        fn type_text(&self, text: &str, _paste_shortcut: PasteShortcut) -> Result<TypeTextResult> {
            let chars_typed = validate_printable_text(text)?;
            let events = encode_unicode_key_events(text);

            let inputs: Vec<INPUT> = events
                .into_iter()
                .map(|(unit, down)| {
                    let dw_flags = if down {
                        KEYEVENTF_UNICODE
                    } else {
                        KEYEVENTF_UNICODE | KEYEVENTF_KEYUP
                    };
                    INPUT {
                        r#type: INPUT_KEYBOARD,
                        Anonymous: INPUT_0 {
                            ki: KEYBDINPUT {
                                wVk: 0,
                                wScan: unit,
                                dwFlags: dw_flags,
                                time: 0,
                                dwExtraInfo: 0,
                            },
                        },
                    }
                })
                .collect();

            for chunk in inputs.chunks(UNICODE_INPUT_CHUNK_SIZE) {
                // SAFETY: `chunk` points to `chunk.len()` initialized `INPUT` structs of size `size_of::<INPUT>()`.
                let sent =
                    unsafe { SendInput(chunk.len() as u32, chunk.as_ptr(), size_of::<INPUT>() as i32) };
                if sent as usize != chunk.len() {
                    // SAFETY: `GetLastError` reads the calling thread's last-error code.
                    let err = unsafe { GetLastError() };
                    if err == 0 || err == 5 {
                        bail!(
                            "SendInput unicode typing failed (sent {sent}/{}, Win32 error {err}; possible UIPI block: target window may be elevated/Administrator)",
                            chunk.len()
                        );
                    }
                    bail!(
                        "SendInput unicode typing failed (sent {sent}/{}, Win32 error {err})",
                        chunk.len()
                    );
                }
            }

            Ok(TypeTextResult { chars_typed })
        }
    }
}

#[cfg(target_os = "windows")]
pub use imp::{WindowsClipboard, WindowsKeyboard, WindowsTyper};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_unicode_key_events_emits_paired_utf16_down_up() {
        assert!(encode_unicode_key_events("").is_empty());

        let ascii = "Ab";
        assert_eq!(
            encode_unicode_key_events(ascii),
            vec![(b'A' as u16, true), (b'A' as u16, false), (b'b' as u16, true), (b'b' as u16, false)]
        );

        let vn = "Xin chào 😊";
        let units: Vec<u16> = vn.encode_utf16().collect();
        let events = encode_unicode_key_events(vn);
        assert_eq!(events.len(), 2 * units.len());
        // Emoji 😊 is a surrogate pair (2 UTF-16 code units).
        assert_eq!(units.len(), vn.chars().count() + 1);
        for (idx, unit) in units.iter().enumerate() {
            assert_eq!(events[idx * 2], (*unit, true));
            assert_eq!(events[idx * 2 + 1], (*unit, false));
        }
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn encode_utf16_nul_handles_unicode_and_rejects_interior_nul() {
        assert_eq!(imp::encode_utf16_nul("abc").unwrap(), vec![97, 98, 99, 0]);

        let vn = "Xin chào 😊";
        let encoded = imp::encode_utf16_nul(vn).unwrap();
        assert_eq!(encoded.last().copied(), Some(0));
        assert_eq!(
            String::from_utf16(&encoded[..encoded.len() - 1]).unwrap(),
            vn
        );

        assert!(imp::encode_utf16_nul("a\0b").is_err());
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn decode_utf16_nul_bounded_stops_at_nul_and_enforces_limit() {
        let vn = "Chào 😊";
        let mut units: Vec<u16> = vn.encode_utf16().collect();
        units.push(0);
        units.extend("ignored".encode_utf16());

        let decoded = imp::decode_utf16_nul_bounded(&units, 128).unwrap();
        assert_eq!(decoded, vn);

        assert!(imp::decode_utf16_nul_bounded(&units, vn.len() - 1).is_err());
    }
}
