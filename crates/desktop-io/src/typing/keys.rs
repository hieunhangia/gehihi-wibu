//! OS-independent keyboard key codes, hotkey combinations, paste shortcuts,
//! and safe press/release key-chord injection.

use std::collections::HashSet;
use std::time::Duration;

use anyhow::{Context, Result, bail};

/// Supported paste shortcuts for clipboard-paste text typing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PasteShortcut {
    #[default]
    CtrlV,
    CtrlShiftV,
    ShiftInsert,
}

impl PasteShortcut {
    /// Parse a paste shortcut name (case-insensitive, trimmed).
    ///
    /// Accepted forms:
    /// - `"ctrl_v"` | `"ctrl+v"` -> [`PasteShortcut::CtrlV`]
    /// - `"ctrl_shift_v"` | `"ctrl+shift+v"` -> [`PasteShortcut::CtrlShiftV`]
    /// - `"shift_insert"` | `"shift+insert"` -> [`PasteShortcut::ShiftInsert`]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "ctrl_v" | "ctrl+v" => Some(Self::CtrlV),
            "ctrl_shift_v" | "ctrl+shift+v" => Some(Self::CtrlShiftV),
            "shift_insert" | "shift+insert" => Some(Self::ShiftInsert),
            _ => None,
        }
    }

    /// Convert this paste shortcut into its corresponding [`KeyCombo`].
    pub fn to_key_combo(self) -> KeyCombo {
        match self {
            Self::CtrlV => KeyCombo {
                modifiers: vec![KeyCode::Ctrl],
                key: KeyCode::V,
            },
            Self::CtrlShiftV => KeyCombo {
                modifiers: vec![KeyCode::Ctrl, KeyCode::Shift],
                key: KeyCode::V,
            },
            Self::ShiftInsert => KeyCombo {
                modifiers: vec![KeyCode::Shift],
                key: KeyCode::Insert,
            },
        }
    }
}

/// OS-independent keyboard key code covering modifiers, alphanumerics, function keys,
/// navigation/editing keys, and standard US punctuation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KeyCode {
    // Modifiers
    Ctrl,
    Shift,
    Alt,
    Super,

    // Letters
    A,
    B,
    C,
    D,
    E,
    F,
    G,
    H,
    I,
    J,
    K,
    L,
    M,
    N,
    O,
    P,
    Q,
    R,
    S,
    T,
    U,
    V,
    W,
    X,
    Y,
    Z,

    // Digits
    Digit0,
    Digit1,
    Digit2,
    Digit3,
    Digit4,
    Digit5,
    Digit6,
    Digit7,
    Digit8,
    Digit9,

    // Function
    F1,
    F2,
    F3,
    F4,
    F5,
    F6,
    F7,
    F8,
    F9,
    F10,
    F11,
    F12,

    // Navigation / Edit
    Enter,
    Tab,
    Escape,
    Backspace,
    Delete,
    Insert,
    Space,
    Home,
    End,
    PageUp,
    PageDown,
    Up,
    Down,
    Left,
    Right,

    // Punctuation
    Minus,
    Equal,
    LeftBracket,
    RightBracket,
    Backslash,
    Semicolon,
    Apostrophe,
    Grave,
    Comma,
    Period,
    Slash,

    // Hardware / Media
    VolumeMute,
    VolumeDown,
    VolumeUp,
    MediaNext,
    MediaPrev,
    MediaStop,
    MediaPlayPause,
    PrintScreen,
    BrightnessDown,
    BrightnessUp,
}

impl KeyCode {
    /// Returns `true` if this key is a modifier key (`Ctrl`, `Shift`, `Alt`, or `Super`).
    pub fn is_modifier(self) -> bool {
        matches!(self, Self::Ctrl | Self::Shift | Self::Alt | Self::Super)
    }

    /// Parse a single key token (case-insensitive, trimmed), supporting common aliases.
    pub fn parse(raw: &str) -> Option<Self> {
        let key = match raw.trim().to_ascii_lowercase().as_str() {
            // Modifiers
            "ctrl" | "control" | "lctrl" => Self::Ctrl,
            "shift" | "lshift" => Self::Shift,
            "alt" | "option" | "lalt" => Self::Alt,
            "super" | "meta" | "win" | "cmd" | "command" | "gui" => Self::Super,

            // Letters
            "a" => Self::A,
            "b" => Self::B,
            "c" => Self::C,
            "d" => Self::D,
            "e" => Self::E,
            "f" => Self::F,
            "g" => Self::G,
            "h" => Self::H,
            "i" => Self::I,
            "j" => Self::J,
            "k" => Self::K,
            "l" => Self::L,
            "m" => Self::M,
            "n" => Self::N,
            "o" => Self::O,
            "p" => Self::P,
            "q" => Self::Q,
            "r" => Self::R,
            "s" => Self::S,
            "t" => Self::T,
            "u" => Self::U,
            "v" => Self::V,
            "w" => Self::W,
            "x" => Self::X,
            "y" => Self::Y,
            "z" => Self::Z,

            // Digits
            "0" | "digit0" => Self::Digit0,
            "1" | "digit1" => Self::Digit1,
            "2" | "digit2" => Self::Digit2,
            "3" | "digit3" => Self::Digit3,
            "4" | "digit4" => Self::Digit4,
            "5" | "digit5" => Self::Digit5,
            "6" | "digit6" => Self::Digit6,
            "7" | "digit7" => Self::Digit7,
            "8" | "digit8" => Self::Digit8,
            "9" | "digit9" => Self::Digit9,

            // Function
            "f1" => Self::F1,
            "f2" => Self::F2,
            "f3" => Self::F3,
            "f4" => Self::F4,
            "f5" => Self::F5,
            "f6" => Self::F6,
            "f7" => Self::F7,
            "f8" => Self::F8,
            "f9" => Self::F9,
            "f10" => Self::F10,
            "f11" => Self::F11,
            "f12" => Self::F12,

            // Navigation / Edit
            "enter" | "return" => Self::Enter,
            "tab" => Self::Tab,
            "escape" | "esc" => Self::Escape,
            "backspace" => Self::Backspace,
            "delete" | "del" => Self::Delete,
            "insert" | "ins" => Self::Insert,
            "space" => Self::Space,
            "home" => Self::Home,
            "end" => Self::End,
            "pageup" | "pgup" => Self::PageUp,
            "pagedown" | "pgdn" => Self::PageDown,
            "up" | "arrowup" => Self::Up,
            "down" | "arrowdown" => Self::Down,
            "left" | "arrowleft" => Self::Left,
            "right" | "arrowright" => Self::Right,

            // Punctuation
            "-" | "minus" => Self::Minus,
            "=" | "equal" => Self::Equal,
            "[" | "leftbracket" => Self::LeftBracket,
            "]" | "rightbracket" => Self::RightBracket,
            "\\" | "backslash" => Self::Backslash,
            ";" | "semicolon" => Self::Semicolon,
            "'" | "apostrophe" => Self::Apostrophe,
            "`" | "grave" => Self::Grave,
            "," | "comma" => Self::Comma,
            "." | "period" => Self::Period,
            "/" | "slash" => Self::Slash,

            // Hardware / Media
            "volumemute" | "mute" => Self::VolumeMute,
            "volumedown" | "voldown" => Self::VolumeDown,
            "volumeup" | "volup" => Self::VolumeUp,
            "medianext" | "nexttrack" => Self::MediaNext,
            "mediaprev" | "prevtrack" => Self::MediaPrev,
            "mediastop" => Self::MediaStop,
            "mediaplaypause" | "playpause" => Self::MediaPlayPause,
            "printscreen" | "prtsc" | "sysrq" => Self::PrintScreen,
            "brightnessdown" => Self::BrightnessDown,
            "brightnessup" => Self::BrightnessUp,

            _ => return None,
        };
        Some(key)
    }

    /// Canonical display name for this key.
    pub fn canonical_name(self) -> &'static str {
        match self {
            Self::Ctrl => "Ctrl",
            Self::Shift => "Shift",
            Self::Alt => "Alt",
            Self::Super => "Super",
            Self::A => "A",
            Self::B => "B",
            Self::C => "C",
            Self::D => "D",
            Self::E => "E",
            Self::F => "F",
            Self::G => "G",
            Self::H => "H",
            Self::I => "I",
            Self::J => "J",
            Self::K => "K",
            Self::L => "L",
            Self::M => "M",
            Self::N => "N",
            Self::O => "O",
            Self::P => "P",
            Self::Q => "Q",
            Self::R => "R",
            Self::S => "S",
            Self::T => "T",
            Self::U => "U",
            Self::V => "V",
            Self::W => "W",
            Self::X => "X",
            Self::Y => "Y",
            Self::Z => "Z",
            Self::Digit0 => "0",
            Self::Digit1 => "1",
            Self::Digit2 => "2",
            Self::Digit3 => "3",
            Self::Digit4 => "4",
            Self::Digit5 => "5",
            Self::Digit6 => "6",
            Self::Digit7 => "7",
            Self::Digit8 => "8",
            Self::Digit9 => "9",
            Self::F1 => "F1",
            Self::F2 => "F2",
            Self::F3 => "F3",
            Self::F4 => "F4",
            Self::F5 => "F5",
            Self::F6 => "F6",
            Self::F7 => "F7",
            Self::F8 => "F8",
            Self::F9 => "F9",
            Self::F10 => "F10",
            Self::F11 => "F11",
            Self::F12 => "F12",
            Self::Enter => "Enter",
            Self::Tab => "Tab",
            Self::Escape => "Escape",
            Self::Backspace => "Backspace",
            Self::Delete => "Delete",
            Self::Insert => "Insert",
            Self::Space => "Space",
            Self::Home => "Home",
            Self::End => "End",
            Self::PageUp => "PageUp",
            Self::PageDown => "PageDown",
            Self::Up => "Up",
            Self::Down => "Down",
            Self::Left => "Left",
            Self::Right => "Right",
            Self::Minus => "-",
            Self::Equal => "=",
            Self::LeftBracket => "[",
            Self::RightBracket => "]",
            Self::Backslash => "\\",
            Self::Semicolon => ";",
            Self::Apostrophe => "'",
            Self::Grave => "`",
            Self::Comma => ",",
            Self::Period => ".",
            Self::Slash => "/",
            Self::VolumeMute => "VolumeMute",
            Self::VolumeDown => "VolumeDown",
            Self::VolumeUp => "VolumeUp",
            Self::MediaNext => "MediaNext",
            Self::MediaPrev => "MediaPrev",
            Self::MediaStop => "MediaStop",
            Self::MediaPlayPause => "MediaPlayPause",
            Self::PrintScreen => "PrintScreen",
            Self::BrightnessDown => "BrightnessDown",
            Self::BrightnessUp => "BrightnessUp",
        }
    }

    /// Return the exact Linux evdev keycode from `<linux/input-event-codes.h>`.
    pub fn to_evdev_keycode(self) -> i32 {
        match self {
            Self::Escape => 1,
            Self::Digit1 => 2,
            Self::Digit2 => 3,
            Self::Digit3 => 4,
            Self::Digit4 => 5,
            Self::Digit5 => 6,
            Self::Digit6 => 7,
            Self::Digit7 => 8,
            Self::Digit8 => 9,
            Self::Digit9 => 10,
            Self::Digit0 => 11,
            Self::Minus => 12,
            Self::Equal => 13,
            Self::Backspace => 14,
            Self::Tab => 15,
            Self::Q => 16,
            Self::W => 17,
            Self::E => 18,
            Self::R => 19,
            Self::T => 20,
            Self::Y => 21,
            Self::U => 22,
            Self::I => 23,
            Self::O => 24,
            Self::P => 25,
            Self::LeftBracket => 26,
            Self::RightBracket => 27,
            Self::Enter => 28,
            Self::Ctrl => 29,
            Self::A => 30,
            Self::S => 31,
            Self::D => 32,
            Self::F => 33,
            Self::G => 34,
            Self::H => 35,
            Self::J => 36,
            Self::K => 37,
            Self::L => 38,
            Self::Semicolon => 39,
            Self::Apostrophe => 40,
            Self::Grave => 41,
            Self::Shift => 42,
            Self::Backslash => 43,
            Self::Z => 44,
            Self::X => 45,
            Self::C => 46,
            Self::V => 47,
            Self::B => 48,
            Self::N => 49,
            Self::M => 50,
            Self::Comma => 51,
            Self::Period => 52,
            Self::Slash => 53,
            Self::Alt => 56,
            Self::Space => 57,
            Self::F1 => 59,
            Self::F2 => 60,
            Self::F3 => 61,
            Self::F4 => 62,
            Self::F5 => 63,
            Self::F6 => 64,
            Self::F7 => 65,
            Self::F8 => 66,
            Self::F9 => 67,
            Self::F10 => 68,
            Self::F11 => 87,
            Self::F12 => 88,
            Self::Home => 102,
            Self::Up => 103,
            Self::PageUp => 104,
            Self::Left => 105,
            Self::Right => 106,
            Self::End => 107,
            Self::Down => 108,
            Self::PageDown => 109,
            Self::Insert => 110,
            Self::Delete => 111,
            Self::PrintScreen => 99,
            Self::VolumeMute => 113,
            Self::VolumeDown => 114,
            Self::VolumeUp => 115,
            Self::Super => 125,
            Self::MediaNext => 163,
            Self::MediaPlayPause => 164,
            Self::MediaPrev => 165,
            Self::MediaStop => 166,
            Self::BrightnessDown => 224,
            Self::BrightnessUp => 225,
        }
    }

    /// Return the OS-independent Win32 virtual-key code and `is_extended` flag, or `None` if
    /// the key has no standard Win32 `SendInput` virtual-key mapping.
    pub fn to_win32_vk(self) -> Option<(u16, bool)> {
        let vk = match self {
            Self::Backspace => (0x08, false),
            Self::Tab => (0x09, false),
            Self::Enter => (0x0D, false),
            Self::Shift => (0x10, false),
            Self::Ctrl => (0x11, false),
            Self::Alt => (0x12, false),
            Self::Escape => (0x1B, false),
            Self::Space => (0x20, false),
            Self::PageUp => (0x21, true),
            Self::PageDown => (0x22, true),
            Self::End => (0x23, true),
            Self::Home => (0x24, true),
            Self::Left => (0x25, true),
            Self::Up => (0x26, true),
            Self::Right => (0x27, true),
            Self::Down => (0x28, true),
            Self::PrintScreen => (0x2C, true),
            Self::Insert => (0x2D, true),
            Self::Delete => (0x2E, true),
            Self::Digit0 => (0x30, false),
            Self::Digit1 => (0x31, false),
            Self::Digit2 => (0x32, false),
            Self::Digit3 => (0x33, false),
            Self::Digit4 => (0x34, false),
            Self::Digit5 => (0x35, false),
            Self::Digit6 => (0x36, false),
            Self::Digit7 => (0x37, false),
            Self::Digit8 => (0x38, false),
            Self::Digit9 => (0x39, false),
            Self::A => (0x41, false),
            Self::B => (0x42, false),
            Self::C => (0x43, false),
            Self::D => (0x44, false),
            Self::E => (0x45, false),
            Self::F => (0x46, false),
            Self::G => (0x47, false),
            Self::H => (0x48, false),
            Self::I => (0x49, false),
            Self::J => (0x4A, false),
            Self::K => (0x4B, false),
            Self::L => (0x4C, false),
            Self::M => (0x4D, false),
            Self::N => (0x4E, false),
            Self::O => (0x4F, false),
            Self::P => (0x50, false),
            Self::Q => (0x51, false),
            Self::R => (0x52, false),
            Self::S => (0x53, false),
            Self::T => (0x54, false),
            Self::U => (0x55, false),
            Self::V => (0x56, false),
            Self::W => (0x57, false),
            Self::X => (0x58, false),
            Self::Y => (0x59, false),
            Self::Z => (0x5A, false),
            Self::Super => (0x5B, true),
            Self::F1 => (0x70, false),
            Self::F2 => (0x71, false),
            Self::F3 => (0x72, false),
            Self::F4 => (0x73, false),
            Self::F5 => (0x74, false),
            Self::F6 => (0x75, false),
            Self::F7 => (0x76, false),
            Self::F8 => (0x77, false),
            Self::F9 => (0x78, false),
            Self::F10 => (0x79, false),
            Self::F11 => (0x7A, false),
            Self::F12 => (0x7B, false),
            Self::VolumeMute => (0xAD, false),
            Self::VolumeDown => (0xAE, false),
            Self::VolumeUp => (0xAF, false),
            Self::MediaNext => (0xB0, false),
            Self::MediaPrev => (0xB1, false),
            Self::MediaStop => (0xB2, false),
            Self::MediaPlayPause => (0xB3, false),
            Self::Semicolon => (0xBA, false),
            Self::Equal => (0xBB, false),
            Self::Comma => (0xBC, false),
            Self::Minus => (0xBD, false),
            Self::Period => (0xBE, false),
            Self::Slash => (0xBF, false),
            Self::Grave => (0xC0, false),
            Self::LeftBracket => (0xDB, false),
            Self::Backslash => (0xDC, false),
            Self::RightBracket => (0xDD, false),
            Self::Apostrophe => (0xDE, false),
            Self::BrightnessDown | Self::BrightnessUp => return None,
        };
        Some(vk)
    }
}

/// Validated keyboard shortcut combination consisting of zero or more unique modifiers
/// and a single primary key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyCombo {
    pub modifiers: Vec<KeyCode>,
    pub key: KeyCode,
}

impl KeyCombo {
    /// Construct a validated [`KeyCombo`].
    ///
    /// Rejects non-modifier keys in `modifiers`, duplicate modifiers, and `key` appearing in `modifiers`.
    pub fn new(modifiers: Vec<KeyCode>, key: KeyCode) -> Result<Self> {
        let mut seen = HashSet::with_capacity(modifiers.len());
        for &m in &modifiers {
            if !m.is_modifier() {
                bail!("non-modifier key '{}' cannot appear in modifiers", m.canonical_name());
            }
            if !seen.insert(m) {
                bail!("duplicate modifier key '{}'", m.canonical_name());
            }
            if m == key {
                bail!("primary key '{}' must not also appear in modifiers", key.canonical_name());
            }
        }
        Ok(Self { modifiers, key })
    }

    /// Parse a key combo string such as `"Ctrl+Shift+V"`, `"shift+insert"`, `"  alt + tab "`, or `"Enter"`.
    pub fn parse(raw: &str) -> Result<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            bail!("key combo must not be empty");
        }

        let mut tokens = Vec::new();
        for segment in trimmed.split('+') {
            let tok_raw = segment.trim();
            if tok_raw.is_empty() {
                bail!("key combo '{trimmed}' contains an empty key segment");
            }
            let code = KeyCode::parse(tok_raw)
                .with_context(|| format!("unknown key '{tok_raw}' in key combo '{trimmed}'"))?;
            tokens.push(code);
        }

        if tokens.len() == 1 {
            return Ok(Self {
                modifiers: Vec::new(),
                key: tokens[0],
            });
        }

        let mut modifiers = Vec::new();
        let mut non_modifiers = Vec::new();
        let mut seen_mods = HashSet::new();

        for tok in tokens {
            if tok.is_modifier() {
                if !seen_mods.insert(tok) {
                    bail!(
                        "duplicate modifier key '{}' in key combo '{trimmed}'",
                        tok.canonical_name()
                    );
                }
                modifiers.push(tok);
            } else {
                non_modifiers.push(tok);
            }
        }

        match non_modifiers.len() {
            1 => Self::new(modifiers, non_modifiers[0]),
            0 => bail!("key combo '{trimmed}' must contain a primary non-modifier key"),
            _ => bail!("key combo '{trimmed}' must contain at most one non-modifier key"),
        }
    }

    /// Format this combo using canonical key names joined by `"+"`.
    pub fn canonical_string(&self) -> String {
        let mut parts: Vec<&'static str> = self
            .modifiers
            .iter()
            .map(|k| k.canonical_name())
            .collect();
        parts.push(self.key.canonical_name());
        parts.join("+")
    }
}

/// Safely inject a key chord using the supplied `send_key(key, pressed)` callback.
///
/// Guarantees:
/// - Presses each modifier in order; if a modifier press fails, releases already-pressed
///   modifiers in reverse order and returns the original error.
/// - Presses `key`; if that fails, releases all pressed modifiers in reverse order and
///   returns the original error.
/// - Sleeps `hold_delay` if non-zero.
/// - Always attempts to release `key` and every modifier in reverse order even if an
///   earlier release fails, preserving the first release error.
pub fn send_key_combo_with<K: Copy, F>(
    modifiers: &[K],
    key: K,
    hold_delay: Duration,
    mut send_key: F,
) -> Result<()>
where
    F: FnMut(K, bool) -> Result<()>,
{
    let mut pressed_mods: Vec<K> = Vec::with_capacity(modifiers.len());

    for &m in modifiers {
        if let Err(err) = send_key(m, true) {
            for &pm in pressed_mods.iter().rev() {
                let _ = send_key(pm, false);
            }
            return Err(err.context("failed to press modifier key"));
        }
        pressed_mods.push(m);
    }

    if let Err(err) = send_key(key, true) {
        for &pm in pressed_mods.iter().rev() {
            let _ = send_key(pm, false);
        }
        return Err(err.context("failed to press primary key"));
    }

    if !hold_delay.is_zero() {
        std::thread::sleep(hold_delay);
    }

    let mut first_release_err: Option<anyhow::Error> = None;

    if let Err(err) = send_key(key, false) {
        first_release_err = Some(err.context("failed to release primary key"));
    }

    for &pm in pressed_mods.iter().rev() {
        if let Err(err) = send_key(pm, false)
            && first_release_err.is_none()
        {
            first_release_err = Some(err.context("failed to release modifier key"));
        }
    }

    if let Some(err) = first_release_err {
        return Err(err);
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paste_shortcut_parse_and_to_key_combo() {
        assert_eq!(PasteShortcut::default(), PasteShortcut::CtrlV);
        assert_eq!(PasteShortcut::parse("ctrl_v"), Some(PasteShortcut::CtrlV));
        assert_eq!(PasteShortcut::parse(" CTRL+V "), Some(PasteShortcut::CtrlV));
        assert_eq!(
            PasteShortcut::parse("ctrl_shift_v"),
            Some(PasteShortcut::CtrlShiftV)
        );
        assert_eq!(
            PasteShortcut::parse("Ctrl+Shift+V"),
            Some(PasteShortcut::CtrlShiftV)
        );
        assert_eq!(
            PasteShortcut::parse("shift_insert"),
            Some(PasteShortcut::ShiftInsert)
        );
        assert_eq!(
            PasteShortcut::parse(" Shift+Insert "),
            Some(PasteShortcut::ShiftInsert)
        );
        assert_eq!(PasteShortcut::parse("alt+v"), None);
        assert_eq!(PasteShortcut::parse(""), None);

        assert_eq!(
            PasteShortcut::CtrlV.to_key_combo().canonical_string(),
            "Ctrl+V"
        );
        assert_eq!(
            PasteShortcut::CtrlShiftV.to_key_combo().canonical_string(),
            "Ctrl+Shift+V"
        );
        assert_eq!(
            PasteShortcut::ShiftInsert.to_key_combo().canonical_string(),
            "Shift+Insert"
        );
    }

    #[test]
    fn keycode_parse_aliases_and_invalid() {
        assert_eq!(KeyCode::parse(" control "), Some(KeyCode::Ctrl));
        assert_eq!(KeyCode::parse("LCTRL"), Some(KeyCode::Ctrl));
        assert_eq!(KeyCode::parse("lshift"), Some(KeyCode::Shift));
        assert_eq!(KeyCode::parse("Option"), Some(KeyCode::Alt));
        assert_eq!(KeyCode::parse("lalt"), Some(KeyCode::Alt));
        for alias in ["meta", "win", "super", "cmd", "command", "gui"] {
            assert_eq!(KeyCode::parse(alias), Some(KeyCode::Super));
        }
        assert_eq!(KeyCode::parse("return"), Some(KeyCode::Enter));
        assert_eq!(KeyCode::parse("esc"), Some(KeyCode::Escape));
        assert_eq!(KeyCode::parse("del"), Some(KeyCode::Delete));
        assert_eq!(KeyCode::parse("ins"), Some(KeyCode::Insert));
        assert_eq!(KeyCode::parse("pgup"), Some(KeyCode::PageUp));
        assert_eq!(KeyCode::parse("pgdn"), Some(KeyCode::PageDown));
        assert_eq!(KeyCode::parse("arrowup"), Some(KeyCode::Up));
        assert_eq!(KeyCode::parse("arrowdown"), Some(KeyCode::Down));
        assert_eq!(KeyCode::parse("arrowleft"), Some(KeyCode::Left));
        assert_eq!(KeyCode::parse("arrowright"), Some(KeyCode::Right));
        assert_eq!(KeyCode::parse("0"), Some(KeyCode::Digit0));
        assert_eq!(KeyCode::parse("9"), Some(KeyCode::Digit9));
        assert_eq!(KeyCode::parse("f12"), Some(KeyCode::F12));
        assert_eq!(KeyCode::parse("-"), Some(KeyCode::Minus));
        assert_eq!(KeyCode::parse("="), Some(KeyCode::Equal));
        assert_eq!(KeyCode::parse("["), Some(KeyCode::LeftBracket));
        assert_eq!(KeyCode::parse("]"), Some(KeyCode::RightBracket));
        assert_eq!(KeyCode::parse("\\"), Some(KeyCode::Backslash));
        assert_eq!(KeyCode::parse(";"), Some(KeyCode::Semicolon));
        assert_eq!(KeyCode::parse("'"), Some(KeyCode::Apostrophe));
        assert_eq!(KeyCode::parse("`"), Some(KeyCode::Grave));
        assert_eq!(KeyCode::parse(","), Some(KeyCode::Comma));
        assert_eq!(KeyCode::parse("."), Some(KeyCode::Period));
        assert_eq!(KeyCode::parse("/"), Some(KeyCode::Slash));
        assert_eq!(KeyCode::parse("UnknownKey"), None);
        assert_eq!(KeyCode::parse(""), None);
    }

    #[test]
    fn keycode_evdev_and_win32_mappings() {
        assert_eq!(KeyCode::Ctrl.to_evdev_keycode(), 29);
        assert_eq!(KeyCode::Shift.to_evdev_keycode(), 42);
        assert_eq!(KeyCode::V.to_evdev_keycode(), 47);
        assert_eq!(KeyCode::Insert.to_evdev_keycode(), 110);
        assert_eq!(KeyCode::Enter.to_evdev_keycode(), 28);
        assert_eq!(KeyCode::Super.to_evdev_keycode(), 125);
        assert_eq!(KeyCode::Escape.to_evdev_keycode(), 1);
        assert_eq!(KeyCode::F12.to_evdev_keycode(), 88);
        assert_eq!(KeyCode::Delete.to_evdev_keycode(), 111);

        assert_eq!(KeyCode::Insert.to_win32_vk(), Some((0x2D, true)));
        assert_eq!(KeyCode::Up.to_win32_vk(), Some((0x26, true)));
        assert_eq!(KeyCode::Super.to_win32_vk(), Some((0x5B, true)));
        assert_eq!(KeyCode::A.to_win32_vk(), Some((0x41, false)));
        assert_eq!(KeyCode::Ctrl.to_win32_vk(), Some((0x11, false)));
        assert_eq!(KeyCode::Enter.to_win32_vk(), Some((0x0D, false)));
        assert_eq!(KeyCode::Slash.to_win32_vk(), Some((0xBF, false)));
    }

    #[test]
    fn hardware_and_media_keys_parse_and_map() {
        let cases = [
            ("mute", KeyCode::VolumeMute, "VolumeMute", 113, Some((0xAD, false))),
            ("VolumeMute", KeyCode::VolumeMute, "VolumeMute", 113, Some((0xAD, false))),
            ("voldown", KeyCode::VolumeDown, "VolumeDown", 114, Some((0xAE, false))),
            ("volup", KeyCode::VolumeUp, "VolumeUp", 115, Some((0xAF, false))),
            ("nexttrack", KeyCode::MediaNext, "MediaNext", 163, Some((0xB0, false))),
            ("prevtrack", KeyCode::MediaPrev, "MediaPrev", 165, Some((0xB1, false))),
            ("mediastop", KeyCode::MediaStop, "MediaStop", 166, Some((0xB2, false))),
            ("playpause", KeyCode::MediaPlayPause, "MediaPlayPause", 164, Some((0xB3, false))),
            ("prtsc", KeyCode::PrintScreen, "PrintScreen", 99, Some((0x2C, true))),
            ("brightnessdown", KeyCode::BrightnessDown, "BrightnessDown", 224, None),
            ("brightnessup", KeyCode::BrightnessUp, "BrightnessUp", 225, None),
        ];
        for (alias, expected_code, canonical, evdev, win32) in cases {
            let parsed = KeyCode::parse(alias).unwrap();
            assert_eq!(parsed, expected_code, "alias={alias}");
            assert_eq!(parsed.canonical_name(), canonical);
            assert_eq!(parsed.to_evdev_keycode(), evdev);
            assert_eq!(parsed.to_win32_vk(), win32);
        }
    }

    #[test]
    fn key_combo_parse_valid_and_invalid() {
        let valid_cases = [
            ("Ctrl+Shift+V", "Ctrl+Shift+V"),
            ("shift+insert", "Shift+Insert"),
            ("  alt + tab ", "Alt+Tab"),
            ("Enter", "Enter"),
            ("Super", "Super"),
            ("F12", "F12"),
            ("Ctrl+/", "Ctrl+/"),
        ];
        for (input, expected) in valid_cases {
            let parsed = KeyCombo::parse(input).unwrap();
            assert_eq!(parsed.canonical_string(), expected);
        }

        let invalid_cases = [
            "",
            "   ",
            "+C",
            "Ctrl+",
            "Ctrl++C",
            "Ctrl+Alt",
            "Ctrl+A+B",
            "Ctrl+Ctrl+C",
            "UnknownKey",
        ];
        for input in invalid_cases {
            assert!(
                KeyCombo::parse(input).is_err(),
                "expected error for {input:?}"
            );
        }

        assert!(KeyCombo::new(vec![KeyCode::A], KeyCode::B).is_err());
        assert!(KeyCombo::new(vec![KeyCode::Ctrl, KeyCode::Ctrl], KeyCode::C).is_err());
        assert!(KeyCombo::new(vec![KeyCode::Ctrl], KeyCode::Ctrl).is_err());
    }

    #[test]
    fn send_key_combo_with_normal_order_and_rollbacks() {
        // Normal order: press mods -> press key -> release key -> release mods in reverse
        let mut events = Vec::new();
        send_key_combo_with(&["Ctrl", "Shift"], "V", Duration::ZERO, |key, down| {
            events.push((key, down));
            Ok(())
        })
        .unwrap();
        assert_eq!(
            events,
            vec![
                ("Ctrl", true),
                ("Shift", true),
                ("V", true),
                ("V", false),
                ("Shift", false),
                ("Ctrl", false),
            ]
        );

        // Failure on 2nd modifier press -> releases 1st modifier
        let mut mod2_events = Vec::new();
        let err = send_key_combo_with(&["Ctrl", "Shift"], "V", Duration::ZERO, |key, down| {
            mod2_events.push((key, down));
            if key == "Shift" && down {
                bail!("shift press failed");
            }
            Ok(())
        })
        .unwrap_err();
        assert!(format!("{err:#}").contains("shift press failed"));
        assert_eq!(
            mod2_events,
            vec![("Ctrl", true), ("Shift", true), ("Ctrl", false)]
        );

        // Failure on main key press -> releases all modifiers in reverse order
        let mut key_events = Vec::new();
        let err = send_key_combo_with(&["Ctrl", "Shift"], "V", Duration::ZERO, |key, down| {
            key_events.push((key, down));
            if key == "V" && down {
                bail!("v press failed");
            }
            Ok(())
        })
        .unwrap_err();
        assert!(format!("{err:#}").contains("v press failed"));
        assert_eq!(
            key_events,
            vec![
                ("Ctrl", true),
                ("Shift", true),
                ("V", true),
                ("Shift", false),
                ("Ctrl", false),
            ]
        );

        // Failure on key release -> still releases all modifiers in reverse order and preserves first error
        let mut rel_events = Vec::new();
        let err = send_key_combo_with(&["Ctrl", "Shift"], "V", Duration::ZERO, |key, down| {
            rel_events.push((key, down));
            if key == "V" && !down {
                bail!("v release failed");
            }
            if key == "Ctrl" && !down {
                bail!("ctrl release failed");
            }
            Ok(())
        })
        .unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("v release failed"));
        assert!(!msg.contains("ctrl release failed"));
        assert_eq!(
            rel_events,
            vec![
                ("Ctrl", true),
                ("Shift", true),
                ("V", true),
                ("V", false),
                ("Shift", false),
                ("Ctrl", false),
            ]
        );
    }
}
