//! Native Windows typing backend using direct `SendInput` (`KEYEVENTF_UNICODE`)
//! and Win32 clipboard (`CF_UNICODETEXT`).

/// Encode UTF-8 text into UTF-16 code unit key-down / key-up events
/// suitable for Win32 `SendInput` with `KEYEVENTF_UNICODE`.
///
/// For BMP characters, emits `(unit, true), (unit, false)`.
/// For supplementary-plane characters encoded as a surrogate pair `[hi, lo]`,
/// emits `(hi, true), (lo, true), (hi, false), (lo, false)` so `WM_CHAR(hi)`
/// and `WM_CHAR(lo)` arrive back-to-back with no intervening key-up.
#[cfg(test)]
pub(crate) fn encode_unicode_key_events(text: &str) -> Vec<(u16, bool)> {
    let mut events = Vec::with_capacity(text.len() * 2);
    let mut buf = [0u16; 2];
    for ch in text.chars() {
        let units = ch.encode_utf16(&mut buf);
        if units.len() == 1 {
            events.push((units[0], true));
            events.push((units[0], false));
        } else {
            events.push((units[0], true));
            events.push((units[1], true));
            events.push((units[0], false));
            events.push((units[1], false));
        }
    }
    events
}

/// Split Unicode key events into chunks of at most `max_events_per_chunk` events
/// (clamped to a minimum of `4`), never splitting a surrogate pair across chunks.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) fn chunk_unicode_key_events(
    text: &str,
    max_events_per_chunk: usize,
) -> Vec<Vec<(u16, bool)>> {
    let limit = max_events_per_chunk.max(4);
    let mut chunks = Vec::new();
    let mut current = Vec::new();
    let mut buf = [0u16; 2];

    for ch in text.chars() {
        let units = ch.encode_utf16(&mut buf);
        let char_events: &[(u16, bool)] = if units.len() == 1 {
            &[(units[0], true), (units[0], false)]
        } else {
            &[
                (units[0], true),
                (units[1], true),
                (units[0], false),
                (units[1], false),
            ]
        };

        if !current.is_empty() && current.len() + char_events.len() > limit {
            chunks.push(current);
            current = Vec::with_capacity(limit.min(64));
        }
        current.extend_from_slice(char_events);
    }

    if !current.is_empty() {
        chunks.push(current);
    }

    chunks
}

#[cfg(target_os = "windows")]
mod imp {
    use std::mem::size_of;
    use std::ptr;
    use std::slice;
    use std::time::Duration;

    use anyhow::{Context, Result, bail};
    use windows_sys::Win32::Foundation::{
        GetLastError, GlobalFree, HANDLE, HGLOBAL, HWND, SetLastError,
    };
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
        KEYEVENTF_UNICODE, MAPVK_VK_TO_VSC_EX, MapVirtualKeyW, SendInput,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, HWND_MESSAGE,
    };

    use super::chunk_unicode_key_events;
    use platform_desktop_common::keys::{key_code_to_win32_vk, send_key_combo_with};
    use platform_ports::{
        ClipboardPort, KeyCombo, KeyboardPort, PasteShortcut, TextTyper, TypeTextResult,
        validate_printable_text,
    };

    const STATIC_CLASS_UTF16: [u16; 7] = [
        b'S' as u16,
        b'T' as u16,
        b'A' as u16,
        b'T' as u16,
        b'I' as u16,
        b'C' as u16,
        0,
    ];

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

    struct ClipboardOwnerWindow {
        hwnd: HWND,
    }

    impl ClipboardOwnerWindow {
        fn new() -> Result<Self> {
            // SAFETY: `STATIC_CLASS_UTF16` is a NUL-terminated built-in Win32 class name;
            // `HWND_MESSAGE` creates a message-only window owned by the calling thread.
            let hwnd = unsafe {
                CreateWindowExW(
                    0,
                    STATIC_CLASS_UTF16.as_ptr(),
                    ptr::null(),
                    0,
                    0,
                    0,
                    0,
                    0,
                    HWND_MESSAGE,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null(),
                )
            };
            if hwnd.is_null() {
                // SAFETY: `GetLastError` reads the calling thread's last-error code.
                let err = unsafe { GetLastError() };
                bail!("CreateWindowExW(HWND_MESSAGE) failed with Win32 error {err}");
            }
            Ok(Self { hwnd })
        }

        fn hwnd(&self) -> HWND {
            self.hwnd
        }
    }

    impl Drop for ClipboardOwnerWindow {
        fn drop(&mut self) {
            // SAFETY: `self.hwnd` was created by `CreateWindowExW` on this thread and is
            // destroyed exactly once after any `CloseClipboard` call has completed.
            unsafe {
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }

    struct ClipboardOpenGuard {
        _owner: ClipboardOwnerWindow,
    }

    impl Drop for ClipboardOpenGuard {
        fn drop(&mut self) {
            // SAFETY: `ClipboardOpenGuard` is only constructed after `OpenClipboard` succeeds,
            // so the current thread owns the open clipboard and must close it BEFORE `_owner`
            // is dropped and destroys the owning window.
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
        let owner = ClipboardOwnerWindow::new()?;
        let mut last_err = 0u32;
        for attempt in 0..attempts {
            // SAFETY: `owner.hwnd()` is a valid message-only window owned by this thread.
            let ok = unsafe { OpenClipboard(owner.hwnd()) };
            if ok != 0 {
                return Ok(ClipboardOpenGuard { _owner: owner });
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

            // SAFETY: Clears any stale thread-local error (e.g. from `OpenClipboard` retries)
            // so a NULL return from `GetClipboardData` is accurately classified.
            unsafe {
                SetLastError(0);
            }
            // SAFETY: Clipboard is open and `CF_UNICODETEXT` was checked; `GetClipboardData` returns
            // a handle owned by the clipboard (must not be freed by us).
            let handle = unsafe { GetClipboardData(u32::from(CF_UNICODETEXT)) } as HGLOBAL;
            if handle.is_null() {
                // SAFETY: `GetLastError` reads the calling thread's last-error code.
                let err = unsafe { GetLastError() };
                if err != 0 {
                    bail!("GetClipboardData failed with Win32 error {err}");
                }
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
        // SAFETY: `MapVirtualKeyW` with `MAPVK_VK_TO_VSC_EX` translates a virtual-key code
        // into a scan code whose high byte encodes the `0xE0`/`0xE1` extended-key prefix.
        let raw = unsafe { MapVirtualKeyW(u32::from(vk), MAPVK_VK_TO_VSC_EX) };
        let scan = (raw & 0xFF) as u16;
        let is_extended = extended || matches!(raw >> 8, 0xE0 | 0xE1);
        let mut flags = if down { 0 } else { KEYEVENTF_KEYUP };
        if is_extended {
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
                let vk = key_code_to_win32_vk(m).ok_or_else(|| {
                    anyhow::anyhow!(
                        "Key '{}' is not supported via Windows keyboard injection; use system_control instead",
                        m.canonical_name()
                    )
                })?;
                modifiers.push(vk);
            }
            let key = key_code_to_win32_vk(combo.key).ok_or_else(|| {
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

            for chunk_events in chunk_unicode_key_events(text, UNICODE_INPUT_CHUNK_SIZE) {
                let inputs: Vec<INPUT> = chunk_events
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

                // SAFETY: `inputs` points to `inputs.len()` initialized `INPUT` structs of size `size_of::<INPUT>()`.
                let sent = unsafe {
                    SendInput(inputs.len() as u32, inputs.as_ptr(), size_of::<INPUT>() as i32)
                };
                if sent as usize != inputs.len() {
                    // SAFETY: `GetLastError` reads the calling thread's last-error code.
                    let err = unsafe { GetLastError() };
                    if err == 0 || err == 5 {
                        bail!(
                            "SendInput unicode typing failed (sent {sent}/{}, Win32 error {err}; possible UIPI block: target window may be elevated/Administrator)",
                            inputs.len()
                        );
                    }
                    bail!(
                        "SendInput unicode typing failed (sent {sent}/{}, Win32 error {err})",
                        inputs.len()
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
            vec![
                (b'A' as u16, true),
                (b'A' as u16, false),
                (b'b' as u16, true),
                (b'b' as u16, false)
            ]
        );

        let vn = "Xin chào 😊";
        let units: Vec<u16> = vn.encode_utf16().collect();
        let events = encode_unicode_key_events(vn);
        assert_eq!(events.len(), 2 * units.len());
        // Emoji 😊 is a surrogate pair (2 UTF-16 code units).
        assert_eq!(units.len(), vn.chars().count() + 1);
        let bmp_units = units.len() - 2;
        for (idx, unit) in units[..bmp_units].iter().enumerate() {
            assert_eq!(events[idx * 2], (*unit, true));
            assert_eq!(events[idx * 2 + 1], (*unit, false));
        }
        let hi = units[bmp_units];
        let lo = units[bmp_units + 1];
        assert_eq!(
            &events[bmp_units * 2..],
            &[(hi, true), (lo, true), (hi, false), (lo, false)]
        );
    }

    #[test]
    fn chunk_unicode_key_events_never_splits_surrogate_pairs() {
        assert!(chunk_unicode_key_events("", 64).is_empty());

        // 31 BMP chars (62 events) + 1 surrogate-pair emoji (4 events) = 66 events.
        // At chunk size 64, the emoji must be flushed intact into the second chunk.
        let mut text = "a".repeat(31);
        text.push('😊');
        let emoji_units: Vec<u16> = "😊".encode_utf16().collect();
        let chunks = chunk_unicode_key_events(&text, 64);
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].len(), 62);
        assert_eq!(
            chunks[1],
            vec![
                (emoji_units[0], true),
                (emoji_units[1], true),
                (emoji_units[0], false),
                (emoji_units[1], false),
            ]
        );

        // Chunk sizes smaller than 4 are clamped to 4 so a surrogate pair always fits.
        let tiny_chunks = chunk_unicode_key_events("a😊b", 1);
        assert_eq!(tiny_chunks.len(), 3);
        assert_eq!(tiny_chunks[0], vec![(b'a' as u16, true), (b'a' as u16, false)]);
        assert_eq!(
            tiny_chunks[1],
            vec![
                (emoji_units[0], true),
                (emoji_units[1], true),
                (emoji_units[0], false),
                (emoji_units[1], false),
            ]
        );
        assert_eq!(tiny_chunks[2], vec![(b'b' as u16, true), (b'b' as u16, false)]);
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
