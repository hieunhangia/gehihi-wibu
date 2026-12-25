//! Platform-independent safe clipboard-paste typing orchestration and input port bundle.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use platform_ports::{
    ClipboardPort, KeyboardPort, PasteShortcut, TextTyper, TypeTextResult, validate_printable_text,
};

/// Default delay after triggering paste before restoring the previous clipboard contents.
pub const DEFAULT_PASTE_RESTORE_DELAY: Duration = Duration::from_millis(150);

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

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::bail;
    use platform_ports::KeyCombo;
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
