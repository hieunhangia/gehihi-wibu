//! Platform-independent text validation, keyboard hotkey injection, and safe clipboard-paste typing orchestration.

pub mod keys;
#[cfg(target_os = "linux")]
pub mod wayland;
#[cfg(target_os = "linux")]
mod wayland_eis;
#[cfg(target_os = "linux")]
mod wayland_wlr;
pub mod windows;

pub use keys::{KeyCode, KeyCombo, PasteShortcut, send_key_combo_with};

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};

/// Maximum number of Unicode scalar values permitted in a single `type_text` call.
pub const MAX_TYPE_TEXT_CHARS: usize = 2_000;

/// Default delay after triggering paste before restoring the previous clipboard contents.
pub const DEFAULT_PASTE_RESTORE_DELAY: Duration = Duration::from_millis(150);

/// Validate that `text` is non-empty, non-whitespace-only, within [`MAX_TYPE_TEXT_CHARS`],
/// and contains only printable characters without control or line/paragraph break characters.
///
/// Returns the exact number of Unicode scalar values (`chars().count()`) without trimming or mutating `text`.
pub fn validate_printable_text(text: &str) -> Result<usize> {
    if text.is_empty() {
        bail!("text must not be empty");
    }

    let mut char_count = 0usize;
    let mut has_non_whitespace = false;

    for ch in text.chars() {
        if ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}') {
            bail!(
                "text contains disallowed control or line-break character U+{:04X}",
                ch as u32
            );
        }
        if !ch.is_whitespace() {
            has_non_whitespace = true;
        }
        char_count += 1;
    }

    if !has_non_whitespace {
        bail!("text must not be whitespace-only");
    }

    if char_count > MAX_TYPE_TEXT_CHARS {
        bail!("text exceeds maximum length of {MAX_TYPE_TEXT_CHARS} characters (got {char_count})");
    }

    Ok(char_count)
}

/// Outcome returned by [`TextTyper::type_text`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeTextResult {
    pub chars_typed: usize,
}

/// OS-agnostic clipboard access port used by [`ClipboardPasteTyper`].
pub trait ClipboardPort: Send + Sync {
    /// Read the current plain-text clipboard contents, or `None` if empty/unavailable.
    fn get_text(&self) -> Result<Option<String>>;

    /// Write plain text to the clipboard.
    fn set_text(&self, text: &str) -> Result<()>;

    /// Clear the clipboard contents.
    fn clear(&self) -> Result<()>;
}

/// OS-agnostic keyboard shortcut injection port.
pub trait KeyboardPort: Send + Sync {
    /// Press and release the given key combination.
    fn press_combo(&self, combo: &KeyCombo) -> Result<()>;
}

/// High-level text typing abstraction.
pub trait TextTyper: Send + Sync {
    /// Validate and type `text` into the currently focused application using `paste_shortcut`.
    fn type_text(&self, text: &str, paste_shortcut: PasteShortcut) -> Result<TypeTextResult>;
}

/// Safe clipboard-paste orchestrator that backs up the clipboard, writes validated text,
/// triggers paste, waits briefly for the target app to read it, and restores the clipboard.
pub struct ClipboardPasteTyper {
    clipboard: Arc<dyn ClipboardPort>,
    keyboard: Arc<dyn KeyboardPort>,
    paste_restore_delay: Duration,
}

impl ClipboardPasteTyper {
    /// Create a [`ClipboardPasteTyper`] using [`DEFAULT_PASTE_RESTORE_DELAY`].
    pub fn new(clipboard: Arc<dyn ClipboardPort>, keyboard: Arc<dyn KeyboardPort>) -> Self {
        Self::with_delay(clipboard, keyboard, DEFAULT_PASTE_RESTORE_DELAY)
    }

    /// Create a [`ClipboardPasteTyper`] with a custom post-paste restore delay.
    pub fn with_delay(
        clipboard: Arc<dyn ClipboardPort>,
        keyboard: Arc<dyn KeyboardPort>,
        paste_restore_delay: Duration,
    ) -> Self {
        Self {
            clipboard,
            keyboard,
            paste_restore_delay,
        }
    }

    fn restore_clipboard(&self, backup: Option<&str>) {
        match backup {
            Some(prev) => {
                if let Err(err) = self.clipboard.set_text(prev) {
                    tracing::warn!(error = %err, "Failed to restore previous clipboard text");
                }
            }
            None => {
                if let Err(err) = self.clipboard.clear() {
                    tracing::warn!(error = %err, "Failed to clear clipboard after typing");
                }
            }
        }
    }
}

impl TextTyper for ClipboardPasteTyper {
    fn type_text(&self, text: &str, paste_shortcut: PasteShortcut) -> Result<TypeTextResult> {
        let chars_typed = validate_printable_text(text)?;

        let backup = match self.clipboard.get_text() {
            Ok(existing) => existing,
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    "Failed to back up clipboard before typing; will clear clipboard on restore"
                );
                None
            }
        };

        if let Err(err) = self.clipboard.set_text(text) {
            self.restore_clipboard(backup.as_deref());
            return Err(err.context("failed to write text to clipboard"));
        }

        let paste_res = self.keyboard.press_combo(&paste_shortcut.to_key_combo());

        if paste_res.is_ok() && !self.paste_restore_delay.is_zero() {
            std::thread::sleep(self.paste_restore_delay);
        }

        self.restore_clipboard(backup.as_deref());

        paste_res.context("failed to send paste shortcut")?;

        Ok(TypeTextResult { chars_typed })
    }
}

/// Shared platform input ports backed by a single underlying session where applicable.
#[derive(Clone)]
pub struct DesktopInputPorts {
    pub typer: Arc<dyn TextTyper>,
    pub keyboard: Arc<dyn KeyboardPort>,
    pub clipboard: Arc<dyn ClipboardPort>,
}

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
struct UnsupportedPlatformInput;

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
impl TextTyper for UnsupportedPlatformInput {
    fn type_text(&self, text: &str, _paste_shortcut: PasteShortcut) -> Result<TypeTextResult> {
        validate_printable_text(text)?;
        bail!("Text typing is only supported on native Linux Wayland and Windows");
    }
}

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
impl KeyboardPort for UnsupportedPlatformInput {
    fn press_combo(&self, _combo: &KeyCombo) -> Result<()> {
        bail!("Keyboard hotkey injection is only supported on native Linux Wayland and Windows");
    }
}

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
impl ClipboardPort for UnsupportedPlatformInput {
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

/// Create shared platform input ports ([`TextTyper`], [`KeyboardPort`], [`ClipboardPort`]).
pub fn create_platform_input_ports() -> DesktopInputPorts {
    #[cfg(target_os = "linux")]
    {
        let input = Arc::new(wayland::LazyWaylandInput::new());
        DesktopInputPorts {
            typer: Arc::clone(&input) as Arc<dyn TextTyper>,
            keyboard: Arc::clone(&input) as Arc<dyn KeyboardPort>,
            clipboard: input as Arc<dyn ClipboardPort>,
        }
    }
    #[cfg(target_os = "windows")]
    {
        let clipboard = Arc::new(windows::WindowsClipboard);
        let keyboard = Arc::new(windows::WindowsKeyboard);
        let typer = Arc::new(windows::WindowsTyper::new());
        DesktopInputPorts {
            typer: typer as Arc<dyn TextTyper>,
            keyboard: keyboard as Arc<dyn KeyboardPort>,
            clipboard: clipboard as Arc<dyn ClipboardPort>,
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        let input = Arc::new(UnsupportedPlatformInput);
        DesktopInputPorts {
            typer: Arc::clone(&input) as Arc<dyn TextTyper>,
            keyboard: Arc::clone(&input) as Arc<dyn KeyboardPort>,
            clipboard: input as Arc<dyn ClipboardPort>,
        }
    }
}

/// Create the platform-appropriate [`TextTyper`] implementation.
pub fn create_platform_typer() -> Arc<dyn TextTyper> {
    create_platform_input_ports().typer
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::Mutex;

    #[derive(Debug, Clone, PartialEq, Eq)]
    enum Op {
        GetText,
        SetText(String),
        Clear,
        PressCombo(KeyCombo),
    }

    #[derive(Default)]
    struct MockState {
        clipboard: Option<String>,
        ops: Vec<Op>,
        get_error: Option<String>,
        set_results: VecDeque<std::result::Result<(), String>>,
        clear_error: Option<String>,
        paste_error: Option<String>,
    }

    #[derive(Clone)]
    struct MockPorts {
        state: Arc<Mutex<MockState>>,
    }

    impl MockPorts {
        fn with_clipboard(initial: Option<&str>) -> Self {
            Self {
                state: Arc::new(Mutex::new(MockState {
                    clipboard: initial.map(ToString::to_string),
                    ..MockState::default()
                })),
            }
        }

        fn ops(&self) -> Vec<Op> {
            self.state.lock().unwrap().ops.clone()
        }

        fn clipboard(&self) -> Option<String> {
            self.state.lock().unwrap().clipboard.clone()
        }
    }

    impl ClipboardPort for MockPorts {
        fn get_text(&self) -> Result<Option<String>> {
            let mut st = self.state.lock().unwrap();
            st.ops.push(Op::GetText);
            if let Some(msg) = st.get_error.as_ref() {
                bail!("{msg}");
            }
            Ok(st.clipboard.clone())
        }

        fn set_text(&self, text: &str) -> Result<()> {
            let mut st = self.state.lock().unwrap();
            st.ops.push(Op::SetText(text.to_string()));
            if let Some(res) = st.set_results.pop_front()
                && let Err(msg) = res
            {
                bail!("{msg}");
            }
            st.clipboard = Some(text.to_string());
            Ok(())
        }

        fn clear(&self) -> Result<()> {
            let mut st = self.state.lock().unwrap();
            st.ops.push(Op::Clear);
            if let Some(msg) = st.clear_error.as_ref() {
                bail!("{msg}");
            }
            st.clipboard = None;
            Ok(())
        }
    }

    impl KeyboardPort for MockPorts {
        fn press_combo(&self, combo: &KeyCombo) -> Result<()> {
            let mut st = self.state.lock().unwrap();
            st.ops.push(Op::PressCombo(combo.clone()));
            if let Some(msg) = st.paste_error.as_ref() {
                bail!("{msg}");
            }
            Ok(())
        }
    }

    #[test]
    fn validate_printable_text_accepts_valid_inputs() {
        let nfc = "Xin chào, tôi là trợ lý tiếng Việt!";
        assert_eq!(validate_printable_text(nfc).unwrap(), nfc.chars().count());

        let nfd = "e\u{0301}";
        assert_eq!(validate_printable_text(nfd).unwrap(), 2);

        let emoji = "Chào bạn 😊";
        assert_eq!(
            validate_printable_text(emoji).unwrap(),
            emoji.chars().count()
        );

        let symbols = "123-456 @ # $ % & * () [] {} / \\ ? !";
        assert_eq!(
            validate_printable_text(symbols).unwrap(),
            symbols.chars().count()
        );

        let padded = " xin chào ";
        assert_eq!(
            validate_printable_text(padded).unwrap(),
            padded.chars().count()
        );

        let exact_max = "á".repeat(MAX_TYPE_TEXT_CHARS);
        assert_eq!(
            validate_printable_text(&exact_max).unwrap(),
            MAX_TYPE_TEXT_CHARS
        );
    }

    #[test]
    fn validate_printable_text_rejects_invalid_inputs() {
        let too_long = "á".repeat(MAX_TYPE_TEXT_CHARS + 1);
        let invalid_cases = [
            "",
            "   ",
            "\n",
            "\r",
            "\t",
            "hello\nworld",
            "hello\rworld",
            "a\tb",
            "abc\0def",
            "esc\u{001B}x",
            "del\u{007F}",
            "\u{0085}",
            "line\u{2028}sep",
            "para\u{2029}sep",
            too_long.as_str(),
        ];

        for case in invalid_cases {
            assert!(
                validate_printable_text(case).is_err(),
                "expected rejection for {case:?}"
            );
        }
    }

    #[test]
    fn typer_validation_failure_does_not_touch_ports() {
        let ports = MockPorts::with_clipboard(Some("keep me"));
        let typer = ClipboardPasteTyper::with_delay(
            Arc::new(ports.clone()),
            Arc::new(ports.clone()),
            Duration::ZERO,
        );

        assert!(typer.type_text("bad\ninput", PasteShortcut::CtrlV).is_err());
        assert!(ports.ops().is_empty());
        assert_eq!(ports.clipboard().as_deref(), Some("keep me"));
    }

    #[test]
    fn typer_happy_path_restores_prior_clipboard_text() {
        let ports = MockPorts::with_clipboard(Some("old clipboard"));
        let typer = ClipboardPasteTyper::with_delay(
            Arc::new(ports.clone()),
            Arc::new(ports.clone()),
            Duration::ZERO,
        );

        let res = typer.type_text("Xin chào!", PasteShortcut::CtrlV).unwrap();
        assert_eq!(res, TypeTextResult { chars_typed: 9 });
        assert_eq!(
            ports.ops(),
            vec![
                Op::GetText,
                Op::SetText("Xin chào!".to_string()),
                Op::PressCombo(PasteShortcut::CtrlV.to_key_combo()),
                Op::SetText("old clipboard".to_string()),
            ]
        );
        assert_eq!(ports.clipboard().as_deref(), Some("old clipboard"));
    }

    #[test]
    fn typer_sends_exact_combo_for_each_paste_shortcut() {
        for shortcut in [
            PasteShortcut::CtrlV,
            PasteShortcut::CtrlShiftV,
            PasteShortcut::ShiftInsert,
        ] {
            let ports = MockPorts::with_clipboard(Some("prev"));
            let typer = ClipboardPasteTyper::with_delay(
                Arc::new(ports.clone()),
                Arc::new(ports.clone()),
                Duration::ZERO,
            );

            let res = typer.type_text("echo hi", shortcut).unwrap();
            assert_eq!(res, TypeTextResult { chars_typed: 7 });
            assert_eq!(
                ports.ops(),
                vec![
                    Op::GetText,
                    Op::SetText("echo hi".to_string()),
                    Op::PressCombo(shortcut.to_key_combo()),
                    Op::SetText("prev".to_string()),
                ]
            );
            assert_eq!(ports.clipboard().as_deref(), Some("prev"));
        }
    }

    #[test]
    fn typer_happy_path_clears_when_prior_clipboard_empty() {
        let ports = MockPorts::with_clipboard(None);
        let typer = ClipboardPasteTyper::with_delay(
            Arc::new(ports.clone()),
            Arc::new(ports.clone()),
            Duration::ZERO,
        );

        let res = typer.type_text("hello", PasteShortcut::CtrlV).unwrap();
        assert_eq!(res, TypeTextResult { chars_typed: 5 });
        assert_eq!(
            ports.ops(),
            vec![
                Op::GetText,
                Op::SetText("hello".to_string()),
                Op::PressCombo(PasteShortcut::CtrlV.to_key_combo()),
                Op::Clear,
            ]
        );
        assert_eq!(ports.clipboard(), None);
    }

    #[test]
    fn typer_continues_and_clears_when_backup_fails() {
        let ports = MockPorts::with_clipboard(Some("unreadable"));
        ports.state.lock().unwrap().get_error = Some("clipboard read failed".to_string());
        let typer = ClipboardPasteTyper::with_delay(
            Arc::new(ports.clone()),
            Arc::new(ports.clone()),
            Duration::ZERO,
        );

        let res = typer.type_text("hello", PasteShortcut::CtrlV).unwrap();
        assert_eq!(res, TypeTextResult { chars_typed: 5 });
        assert_eq!(
            ports.ops(),
            vec![
                Op::GetText,
                Op::SetText("hello".to_string()),
                Op::PressCombo(PasteShortcut::CtrlV.to_key_combo()),
                Op::Clear,
            ]
        );
        assert_eq!(ports.clipboard(), None);
    }

    #[test]
    fn typer_restores_and_skips_paste_when_set_text_fails() {
        let ports = MockPorts::with_clipboard(Some("prior"));
        ports
            .state
            .lock()
            .unwrap()
            .set_results
            .push_back(Err("write failed".to_string()));
        let typer = ClipboardPasteTyper::with_delay(
            Arc::new(ports.clone()),
            Arc::new(ports.clone()),
            Duration::ZERO,
        );

        let err = typer.type_text("hello", PasteShortcut::CtrlV).unwrap_err();
        assert!(format!("{err:#}").contains("write failed"));
        assert_eq!(
            ports.ops(),
            vec![
                Op::GetText,
                Op::SetText("hello".to_string()),
                Op::SetText("prior".to_string()),
            ]
        );
        assert_eq!(ports.clipboard().as_deref(), Some("prior"));
    }

    #[test]
    fn typer_restores_and_preserves_paste_error_when_send_paste_fails() {
        // Case 1: prior clipboard exists and restore succeeds.
        let ports = MockPorts::with_clipboard(Some("prior"));
        ports.state.lock().unwrap().paste_error = Some("paste failed".to_string());
        let typer = ClipboardPasteTyper::with_delay(
            Arc::new(ports.clone()),
            Arc::new(ports.clone()),
            Duration::ZERO,
        );

        let err = typer.type_text("hello", PasteShortcut::CtrlV).unwrap_err();
        assert!(format!("{err:#}").contains("paste failed"));
        assert_eq!(
            ports.ops(),
            vec![
                Op::GetText,
                Op::SetText("hello".to_string()),
                Op::PressCombo(PasteShortcut::CtrlV.to_key_combo()),
                Op::SetText("prior".to_string()),
            ]
        );
        assert_eq!(ports.clipboard().as_deref(), Some("prior"));

        // Case 2: backup failed (so restore calls clear) AND clear also fails -> paste error is preserved.
        let ports_both_fail = MockPorts::with_clipboard(None);
        {
            let mut st = ports_both_fail.state.lock().unwrap();
            st.get_error = Some("backup failed".to_string());
            st.paste_error = Some("paste failed".to_string());
            st.clear_error = Some("clear failed".to_string());
        }
        let typer_both_fail = ClipboardPasteTyper::with_delay(
            Arc::new(ports_both_fail.clone()),
            Arc::new(ports_both_fail.clone()),
            Duration::ZERO,
        );

        let err = typer_both_fail
            .type_text("hello", PasteShortcut::CtrlV)
            .unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("paste failed"));
        assert!(!msg.contains("clear failed"));
        assert_eq!(
            ports_both_fail.ops(),
            vec![
                Op::GetText,
                Op::SetText("hello".to_string()),
                Op::PressCombo(PasteShortcut::CtrlV.to_key_combo()),
                Op::Clear,
            ]
        );
    }

    #[test]
    fn typer_succeeds_even_if_restore_fails_after_paste() {
        let ports = MockPorts::with_clipboard(Some("prior"));
        {
            let mut st = ports.state.lock().unwrap();
            st.set_results.push_back(Ok(()));
            st.set_results.push_back(Err("restore failed".to_string()));
        }
        let typer = ClipboardPasteTyper::with_delay(
            Arc::new(ports.clone()),
            Arc::new(ports.clone()),
            Duration::ZERO,
        );

        let res = typer.type_text("hello", PasteShortcut::CtrlV).unwrap();
        assert_eq!(res, TypeTextResult { chars_typed: 5 });
        assert_eq!(
            ports.ops(),
            vec![
                Op::GetText,
                Op::SetText("hello".to_string()),
                Op::PressCombo(PasteShortcut::CtrlV.to_key_combo()),
                Op::SetText("prior".to_string()),
            ]
        );
    }
}
