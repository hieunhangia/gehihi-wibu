//! Pure parsing and scaling math shared by desktop system controls.

//! OS-independent system controls (brightness, volume, mute, media, battery/status).


/// Convert a normalized `0.0..=1.0` audio scalar to a rounded `0..=100` percentage.
pub fn scalar_to_percent(scalar: f32) -> Option<u8> {
    if !scalar.is_finite() || scalar < 0.0 {
        return None;
    }
    Some((scalar * 100.0).round().clamp(0.0, 100.0) as u8)
}

/// Convert a `0..=100` percentage to a normalized `0.0..=1.0` audio scalar.
pub fn percent_to_scalar(percent: u8) -> f32 {
    f32::from(percent.min(100)) / 100.0
}

/// Map a raw hardware brightness value in `[min, max]` to a rounded `0..=100` percentage.
pub fn raw_range_to_percent(current: u32, min: u32, max: u32) -> Option<u8> {
    if max <= min {
        return None;
    }
    let clamped = current.clamp(min, max);
    let ratio = f64::from(clamped - min) / f64::from(max - min);
    Some((ratio * 100.0).round().clamp(0.0, 100.0) as u8)
}

/// Map a `0..=100` percentage to a raw hardware brightness value in `[min, max]`.
pub fn percent_to_raw_range(percent: u8, min: u32, max: u32) -> Option<u32> {
    if max < min {
        return None;
    }
    let span = f64::from(max - min);
    let offset = (span * (f64::from(percent.min(100)) / 100.0)).round() as u32;
    Some(min.saturating_add(offset).clamp(min, max))
}

/// Parse `brightnessctl -m` CSV output (`device,class,value,percent%,max`).
pub fn parse_brightnessctl_machine(stdout: &str) -> Option<u8> {
    let line = stdout.lines().find(|l| !l.trim().is_empty())?;
    let mut parts = line.split(',');
    let _device = parts.next()?;
    let _class = parts.next()?;
    let _val = parts.next()?;
    let pct_str = parts.next()?.trim().trim_end_matches('%');
    let pct: u8 = pct_str.parse().ok()?;
    Some(pct.min(100))
}

/// Parse `ddcutil getvcp 10 --brief` output (`VCP 10 C <current> <max>`) into raw `(cur, max)`.
pub fn parse_ddcutil_brief_raw(stdout: &str) -> Option<(u32, u32)> {
    for line in stdout.lines() {
        let mut tokens = line.split_whitespace();
        if tokens.next() == Some("VCP") && tokens.next() == Some("10") && tokens.next() == Some("C")
        {
            let cur: u32 = tokens.next()?.parse().ok()?;
            let max: u32 = tokens.next()?.parse().ok()?;
            if max == 0 {
                return None;
            }
            return Some((cur, max));
        }
    }
    None
}

/// Parse `ddcutil getvcp 10 --brief` output (`VCP 10 C <current> <max>`).
pub fn parse_ddcutil_brief(stdout: &str) -> Option<u8> {
    let (cur, max) = parse_ddcutil_brief_raw(stdout)?;
    raw_range_to_percent(cur, 0, max)
}

pub fn is_system_battery_supply(name: &str, supply_type: Option<&str>, scope: Option<&str>) -> bool {
    if scope.is_some_and(|s| s.trim().eq_ignore_ascii_case("device")) {
        return false;
    }
    match supply_type {
        Some(t) => t.trim().eq_ignore_ascii_case("battery"),
        None => name.starts_with("BAT"),
    }
}

/// Parse `wpctl get-volume @DEFAULT_AUDIO_SINK@` output (`Volume: 0.45 [MUTED]`).
pub fn parse_wpctl_volume(stdout: &str) -> Option<(u8, bool)> {
    let line = stdout.lines().find(|l| l.contains("Volume:"))?;
    let muted = line.to_ascii_uppercase().contains("[MUTED]");
    let after = line.split("Volume:").nth(1)?;
    let num_tok = after.split_whitespace().next()?;
    let val: f64 = num_tok.parse().ok()?;
    if !val.is_finite() || val < 0.0 {
        return None;
    }
    let pct = (val * 100.0).round().clamp(0.0, 100.0) as u8;
    Some((pct, muted))
}

/// Parse `pactl get-sink-volume @DEFAULT_SINK@` percentage (first channel).
pub fn parse_pactl_volume(stdout: &str) -> Option<u8> {
    for tok in stdout.split_whitespace() {
        if let Some(num) = tok.strip_suffix('%')
            && let Ok(val) = num.parse::<u16>()
        {
            return Some(val.min(100) as u8);
        }
    }
    None
}

/// Parse `pactl get-sink-mute @DEFAULT_SINK@` (`Mute: yes|no`).
pub fn parse_pactl_mute(stdout: &str) -> Option<bool> {
    let lower = stdout.to_ascii_lowercase();
    if lower.contains("yes") {
        Some(true)
    } else if lower.contains("no") {
        Some(false)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_brightnessctl_and_ddcutil_outputs() {
        assert_eq!(
            parse_brightnessctl_machine("intel_backlight,backlight,48000,50%,96000\n"),
            Some(50)
        );
        assert_eq!(parse_brightnessctl_machine("bad"), None);

        assert_eq!(parse_ddcutil_brief_raw("VCP 10 C 30 60\n"), Some((30, 60)));
        assert_eq!(parse_ddcutil_brief_raw("VCP 10 C 5 0\n"), None);
        assert_eq!(parse_ddcutil_brief_raw("VCP 12 C 50 100\n"), None);

        assert_eq!(parse_ddcutil_brief("VCP 10 C 30 60\n"), Some(50));
        assert_eq!(parse_ddcutil_brief("VCP 10 C 100 100\n"), Some(100));
        assert_eq!(parse_ddcutil_brief("VCP 10 C 5 0\n"), None);
        assert_eq!(parse_ddcutil_brief("VCP 12 C 50 100\n"), None);
    }

    #[test]
    fn battery_supply_filtering() {
        assert!(is_system_battery_supply("BAT0", None, None));
        assert!(is_system_battery_supply(
            "macsmc-battery",
            Some("Battery"),
            None
        ));
        assert!(!is_system_battery_supply(
            "hidpp_battery_0",
            Some("Battery"),
            Some("Device\n")
        ));
        assert!(!is_system_battery_supply("AC0", Some("Mains"), None));
        assert!(is_system_battery_supply(
            "BAT1",
            Some("Battery\n"),
            Some("System\n")
        ));
    }

    #[test]
    fn parse_wpctl_and_pactl_outputs() {
        assert_eq!(parse_wpctl_volume("Volume: 0.45\n"), Some((45, false)));
        assert_eq!(
            parse_wpctl_volume("Volume: 0.80 [MUTED]\n"),
            Some((80, true))
        );
        assert_eq!(parse_wpctl_volume("Volume: 1.50\n"), Some((100, false)));
        assert_eq!(parse_wpctl_volume("No sink\n"), None);

        assert_eq!(
            parse_pactl_volume("Volume: front-left: 32768 /  50% / -18.06 dB,   front-right: 32768 /  50% / -18.06 dB\n"),
            Some(50)
        );
        assert_eq!(parse_pactl_volume("invalid"), None);
        assert_eq!(parse_pactl_mute("Mute: yes\n"), Some(true));
        assert_eq!(parse_pactl_mute("Mute: no\n"), Some(false));
        assert_eq!(parse_pactl_mute("Mute: ?"), None);
    }

    #[test]
    fn scalar_and_raw_range_conversions() {
        assert_eq!(scalar_to_percent(f32::NAN), None);
        assert_eq!(scalar_to_percent(-0.1), None);
        assert_eq!(scalar_to_percent(f32::INFINITY), None);
        assert_eq!(scalar_to_percent(0.0), Some(0));
        assert_eq!(scalar_to_percent(0.456), Some(46));
        assert_eq!(scalar_to_percent(1.2), Some(100));

        assert_eq!(percent_to_scalar(0), 0.0);
        assert_eq!(percent_to_scalar(100), 1.0);
        assert_eq!(percent_to_scalar(250), 1.0);

        assert_eq!(raw_range_to_percent(50, 100, 100), None);
        assert_eq!(raw_range_to_percent(50, 100, 50), None);
        assert_eq!(raw_range_to_percent(10, 20, 80), Some(0));
        assert_eq!(raw_range_to_percent(120, 20, 80), Some(100));
        assert_eq!(raw_range_to_percent(50, 0, 100), Some(50));
        assert_eq!(raw_range_to_percent(75, 50, 100), Some(50));

        assert_eq!(percent_to_raw_range(50, 100, 50), None);
        assert_eq!(percent_to_raw_range(50, 42, 42), Some(42));
        assert_eq!(percent_to_raw_range(50, 20, 80), Some(50));
        assert_eq!(percent_to_raw_range(150, 0, 100), Some(100));
    }
}
