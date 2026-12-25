//! OS-specific keycode mappings and safe press/release key-chord injection.

use std::time::Duration;

use anyhow::Result;
use platform_ports::KeyCode;

/// Return the exact Linux evdev keycode from `<linux/input-event-codes.h>`.
pub fn key_code_to_evdev(code: KeyCode) -> i32 {
    match code {
        KeyCode::Escape => 1,
        KeyCode::Digit1 => 2,
        KeyCode::Digit2 => 3,
        KeyCode::Digit3 => 4,
        KeyCode::Digit4 => 5,
        KeyCode::Digit5 => 6,
        KeyCode::Digit6 => 7,
        KeyCode::Digit7 => 8,
        KeyCode::Digit8 => 9,
        KeyCode::Digit9 => 10,
        KeyCode::Digit0 => 11,
        KeyCode::Minus => 12,
        KeyCode::Equal => 13,
        KeyCode::Backspace => 14,
        KeyCode::Tab => 15,
        KeyCode::Q => 16,
        KeyCode::W => 17,
        KeyCode::E => 18,
        KeyCode::R => 19,
        KeyCode::T => 20,
        KeyCode::Y => 21,
        KeyCode::U => 22,
        KeyCode::I => 23,
        KeyCode::O => 24,
        KeyCode::P => 25,
        KeyCode::LeftBracket => 26,
        KeyCode::RightBracket => 27,
        KeyCode::Enter => 28,
        KeyCode::Ctrl => 29,
        KeyCode::A => 30,
        KeyCode::S => 31,
        KeyCode::D => 32,
        KeyCode::F => 33,
        KeyCode::G => 34,
        KeyCode::H => 35,
        KeyCode::J => 36,
        KeyCode::K => 37,
        KeyCode::L => 38,
        KeyCode::Semicolon => 39,
        KeyCode::Apostrophe => 40,
        KeyCode::Grave => 41,
        KeyCode::Shift => 42,
        KeyCode::Backslash => 43,
        KeyCode::Z => 44,
        KeyCode::X => 45,
        KeyCode::C => 46,
        KeyCode::V => 47,
        KeyCode::B => 48,
        KeyCode::N => 49,
        KeyCode::M => 50,
        KeyCode::Comma => 51,
        KeyCode::Period => 52,
        KeyCode::Slash => 53,
        KeyCode::Alt => 56,
        KeyCode::Space => 57,
        KeyCode::F1 => 59,
        KeyCode::F2 => 60,
        KeyCode::F3 => 61,
        KeyCode::F4 => 62,
        KeyCode::F5 => 63,
        KeyCode::F6 => 64,
        KeyCode::F7 => 65,
        KeyCode::F8 => 66,
        KeyCode::F9 => 67,
        KeyCode::F10 => 68,
        KeyCode::F11 => 87,
        KeyCode::F12 => 88,
        KeyCode::Home => 102,
        KeyCode::Up => 103,
        KeyCode::PageUp => 104,
        KeyCode::Left => 105,
        KeyCode::Right => 106,
        KeyCode::End => 107,
        KeyCode::Down => 108,
        KeyCode::PageDown => 109,
        KeyCode::Insert => 110,
        KeyCode::Delete => 111,
        KeyCode::PrintScreen => 99,
        KeyCode::VolumeMute => 113,
        KeyCode::VolumeDown => 114,
        KeyCode::VolumeUp => 115,
        KeyCode::Super => 125,
        KeyCode::MediaNext => 163,
        KeyCode::MediaPlayPause => 164,
        KeyCode::MediaPrev => 165,
        KeyCode::MediaStop => 166,
        KeyCode::BrightnessDown => 224,
        KeyCode::BrightnessUp => 225,
    }
}

/// Return the OS-independent Win32 virtual-key code and `is_extended` flag, or `None` if
/// the key has no standard Win32 `SendInput` virtual-key mapping.
pub fn key_code_to_win32_vk(code: KeyCode) -> Option<(u16, bool)> {
    let vk = match code {
        KeyCode::Backspace => (0x08, false),
        KeyCode::Tab => (0x09, false),
        KeyCode::Enter => (0x0D, false),
        KeyCode::Shift => (0x10, false),
        KeyCode::Ctrl => (0x11, false),
        KeyCode::Alt => (0x12, false),
        KeyCode::Escape => (0x1B, false),
        KeyCode::Space => (0x20, false),
        KeyCode::PageUp => (0x21, true),
        KeyCode::PageDown => (0x22, true),
        KeyCode::End => (0x23, true),
        KeyCode::Home => (0x24, true),
        KeyCode::Left => (0x25, true),
        KeyCode::Up => (0x26, true),
        KeyCode::Right => (0x27, true),
        KeyCode::Down => (0x28, true),
        KeyCode::PrintScreen => (0x2C, true),
        KeyCode::Insert => (0x2D, true),
        KeyCode::Delete => (0x2E, true),
        KeyCode::Digit0 => (0x30, false),
        KeyCode::Digit1 => (0x31, false),
        KeyCode::Digit2 => (0x32, false),
        KeyCode::Digit3 => (0x33, false),
        KeyCode::Digit4 => (0x34, false),
        KeyCode::Digit5 => (0x35, false),
        KeyCode::Digit6 => (0x36, false),
        KeyCode::Digit7 => (0x37, false),
        KeyCode::Digit8 => (0x38, false),
        KeyCode::Digit9 => (0x39, false),
        KeyCode::A => (0x41, false),
        KeyCode::B => (0x42, false),
        KeyCode::C => (0x43, false),
        KeyCode::D => (0x44, false),
        KeyCode::E => (0x45, false),
        KeyCode::F => (0x46, false),
        KeyCode::G => (0x47, false),
        KeyCode::H => (0x48, false),
        KeyCode::I => (0x49, false),
        KeyCode::J => (0x4A, false),
        KeyCode::K => (0x4B, false),
        KeyCode::L => (0x4C, false),
        KeyCode::M => (0x4D, false),
        KeyCode::N => (0x4E, false),
        KeyCode::O => (0x4F, false),
        KeyCode::P => (0x50, false),
        KeyCode::Q => (0x51, false),
        KeyCode::R => (0x52, false),
        KeyCode::S => (0x53, false),
        KeyCode::T => (0x54, false),
        KeyCode::U => (0x55, false),
        KeyCode::V => (0x56, false),
        KeyCode::W => (0x57, false),
        KeyCode::X => (0x58, false),
        KeyCode::Y => (0x59, false),
        KeyCode::Z => (0x5A, false),
        KeyCode::Super => (0x5B, true),
        KeyCode::F1 => (0x70, false),
        KeyCode::F2 => (0x71, false),
        KeyCode::F3 => (0x72, false),
        KeyCode::F4 => (0x73, false),
        KeyCode::F5 => (0x74, false),
        KeyCode::F6 => (0x75, false),
        KeyCode::F7 => (0x76, false),
        KeyCode::F8 => (0x77, false),
        KeyCode::F9 => (0x78, false),
        KeyCode::F10 => (0x79, false),
        KeyCode::F11 => (0x7A, false),
        KeyCode::F12 => (0x7B, false),
        KeyCode::VolumeMute => (0xAD, true),
        KeyCode::VolumeDown => (0xAE, true),
        KeyCode::VolumeUp => (0xAF, true),
        KeyCode::MediaNext => (0xB0, true),
        KeyCode::MediaPrev => (0xB1, true),
        KeyCode::MediaStop => (0xB2, true),
        KeyCode::MediaPlayPause => (0xB3, true),
        KeyCode::Semicolon => (0xBA, false),
        KeyCode::Equal => (0xBB, false),
        KeyCode::Comma => (0xBC, false),
        KeyCode::Minus => (0xBD, false),
        KeyCode::Period => (0xBE, false),
        KeyCode::Slash => (0xBF, false),
        KeyCode::Grave => (0xC0, false),
        KeyCode::LeftBracket => (0xDB, false),
        KeyCode::Backslash => (0xDC, false),
        KeyCode::RightBracket => (0xDD, false),
        KeyCode::Apostrophe => (0xDE, false),
        KeyCode::BrightnessDown | KeyCode::BrightnessUp => return None,
    };
    Some(vk)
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
    use anyhow::bail;

    use super::*;

    #[test]
    fn keycode_evdev_and_win32_mappings() {
        assert_eq!(key_code_to_evdev(KeyCode::Ctrl), 29);
        assert_eq!(key_code_to_evdev(KeyCode::Shift), 42);
        assert_eq!(key_code_to_evdev(KeyCode::V), 47);
        assert_eq!(key_code_to_evdev(KeyCode::Insert), 110);
        assert_eq!(key_code_to_evdev(KeyCode::Enter), 28);
        assert_eq!(key_code_to_evdev(KeyCode::Super), 125);
        assert_eq!(key_code_to_evdev(KeyCode::Escape), 1);
        assert_eq!(key_code_to_evdev(KeyCode::F12), 88);
        assert_eq!(key_code_to_evdev(KeyCode::Delete), 111);

        assert_eq!(key_code_to_win32_vk(KeyCode::Insert), Some((0x2D, true)));
        assert_eq!(key_code_to_win32_vk(KeyCode::Up), Some((0x26, true)));
        assert_eq!(key_code_to_win32_vk(KeyCode::Super), Some((0x5B, true)));
        assert_eq!(key_code_to_win32_vk(KeyCode::A), Some((0x41, false)));
        assert_eq!(key_code_to_win32_vk(KeyCode::Ctrl), Some((0x11, false)));
        assert_eq!(key_code_to_win32_vk(KeyCode::Enter), Some((0x0D, false)));
        assert_eq!(key_code_to_win32_vk(KeyCode::Slash), Some((0xBF, false)));
    }

    #[test]
    fn hardware_and_media_keys_map() {
        let cases = [
            ("mute", KeyCode::VolumeMute, "VolumeMute", 113, Some((0xAD, true))),
            ("VolumeMute", KeyCode::VolumeMute, "VolumeMute", 113, Some((0xAD, true))),
            ("voldown", KeyCode::VolumeDown, "VolumeDown", 114, Some((0xAE, true))),
            ("volup", KeyCode::VolumeUp, "VolumeUp", 115, Some((0xAF, true))),
            ("nexttrack", KeyCode::MediaNext, "MediaNext", 163, Some((0xB0, true))),
            ("prevtrack", KeyCode::MediaPrev, "MediaPrev", 165, Some((0xB1, true))),
            ("mediastop", KeyCode::MediaStop, "MediaStop", 166, Some((0xB2, true))),
            ("playpause", KeyCode::MediaPlayPause, "MediaPlayPause", 164, Some((0xB3, true))),
            ("prtsc", KeyCode::PrintScreen, "PrintScreen", 99, Some((0x2C, true))),
            ("brightnessdown", KeyCode::BrightnessDown, "BrightnessDown", 224, None),
            ("brightnessup", KeyCode::BrightnessUp, "BrightnessUp", 225, None),
        ];
        for (alias, expected_code, canonical, evdev, win32) in cases {
            let parsed = KeyCode::parse(alias).unwrap();
            assert_eq!(parsed, expected_code, "alias={alias}");
            assert_eq!(parsed.canonical_name(), canonical);
            assert_eq!(key_code_to_evdev(parsed), evdev);
            assert_eq!(key_code_to_win32_vk(parsed), win32);
        }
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
