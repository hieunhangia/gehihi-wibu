//! OS-independent text validation, keyboard key codes, combos, paste shortcuts, and input ports.

use std::collections::HashSet;

use anyhow::{Context, Result, bail};

/// Maximum number of Unicode scalar values permitted in a single `type_text` call.
pub const MAX_TYPE_TEXT_CHARS: usize = 2_000;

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
                bail!(
                    "non-modifier key '{}' cannot appear in modifiers",
                    m.canonical_name()
                );
            }
            if !seen.insert(m) {
                bail!("duplicate modifier key '{}'", m.canonical_name());
            }
            if m == key {
                bail!(
                    "primary key '{}' must not also appear in modifiers",
                    key.canonical_name()
                );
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
        let mut parts: Vec<&'static str> =
            self.modifiers.iter().map(|k| k.canonical_name()).collect();
        parts.push(self.key.canonical_name());
        parts.join("+")
    }
}

/// OS-agnostic clipboard access port.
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
