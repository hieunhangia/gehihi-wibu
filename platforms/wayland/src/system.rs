//! Native Linux system controls (sysfs/brightnessctl/ddcutil, wpctl/pactl, playerctl, power_supply).

const REDACTED_CHILD_ENV_VARS: &[&str] = &["GEMINI_API_KEY", "TAVILY_API_KEY", "VLM_API_KEY"];

mod linux_impl {
    use std::fs;
    use std::path::Path;
    use std::process::Command;

    use anyhow::{Context, Result, bail};

    use super::REDACTED_CHILD_ENV_VARS;
    use platform_desktop_common::system_math::{
        is_system_battery_supply, parse_brightnessctl_machine, parse_ddcutil_brief,
        parse_ddcutil_brief_raw, parse_pactl_mute, parse_pactl_volume, parse_wpctl_volume,
        percent_to_raw_range,
    };
    use platform_ports::{
        BatteryInfo, BrightnessInfo, MediaAction, SystemControlPort, SystemStatus, VolumeInfo,
    };

    fn run_cmd(program: &str, args: &[&str]) -> Result<String> {
        let mut cmd = Command::new(program);
        for key in REDACTED_CHILD_ENV_VARS {
            cmd.env_remove(key);
        }
        let output = cmd
            .args(args)
            .output()
            .with_context(|| format!("Failed to run '{program}'"))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            bail!(
                "'{program}' exited with {}: {}",
                output.status,
                stderr.trim()
            );
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    fn read_sysfs_backlight() -> Option<BrightnessInfo> {
        let entries = fs::read_dir("/sys/class/backlight").ok()?;
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(cur_str) = fs::read_to_string(path.join("brightness")) else {
                continue;
            };
            let Ok(cur) = cur_str.trim().parse::<u64>() else {
                continue;
            };
            let Ok(max_str) = fs::read_to_string(path.join("max_brightness")) else {
                continue;
            };
            let Ok(max) = max_str.trim().parse::<u64>() else {
                continue;
            };
            if max == 0 {
                continue;
            }
            let pct = ((cur as f64 / max as f64) * 100.0).round().clamp(0.0, 100.0) as u8;
            return Some(BrightnessInfo {
                percent: pct,
                backend: "sysfs".to_string(),
            });
        }
        None
    }

    fn write_sysfs_backlight(percent: u8) -> Result<BrightnessInfo> {
        let entries =
            fs::read_dir("/sys/class/backlight").context("Failed to read /sys/class/backlight")?;
        let mut last_err = None;
        for entry in entries.flatten() {
            let path = entry.path();
            let max_str = match fs::read_to_string(path.join("max_brightness")) {
                Ok(s) => s,
                Err(_) => continue,
            };
            let max: u64 = match max_str.trim().parse() {
                Ok(v) if v > 0 => v,
                _ => continue,
            };
            let target = ((u64::from(percent) * max) as f64 / 100.0).round() as u64;
            match fs::write(path.join("brightness"), target.to_string()) {
                Ok(()) => {
                    return Ok(BrightnessInfo {
                        percent,
                        backend: "sysfs".to_string(),
                    });
                }
                Err(err) => last_err = Some(err),
            }
        }
        if let Some(err) = last_err {
            bail!("Failed to write sysfs backlight brightness: {err}");
        }
        bail!("No backlight device found under /sys/class/backlight")
    }

    fn read_battery() -> Option<BatteryInfo> {
        let ps = Path::new("/sys/class/power_supply");
        let entries = fs::read_dir(ps).ok()?;
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            let path = entry.path();
            let supply_type = fs::read_to_string(path.join("type")).ok();
            let scope = fs::read_to_string(path.join("scope")).ok();
            if !is_system_battery_supply(&name_str, supply_type.as_deref(), scope.as_deref()) {
                continue;
            }
            let Ok(cap_str) = fs::read_to_string(path.join("capacity")) else {
                continue;
            };
            let Ok(percent) = cap_str.trim().parse::<u8>() else {
                continue;
            };
            let status = fs::read_to_string(path.join("status"))
                .map(|s| s.trim().to_string())
                .unwrap_or_else(|_| "Unknown".to_string());
            return Some(BatteryInfo {
                percent: percent.min(100),
                status,
            });
        }
        None
    }

    pub(crate) struct LinuxSystemControl;

    impl SystemControlPort for LinuxSystemControl {
        fn get_brightness(&self) -> Result<BrightnessInfo> {
            if let Ok(out) = run_cmd("brightnessctl", &["-m"])
                && let Some(percent) = parse_brightnessctl_machine(&out)
            {
                return Ok(BrightnessInfo {
                    percent,
                    backend: "brightnessctl".to_string(),
                });
            }
            if let Some(info) = read_sysfs_backlight() {
                return Ok(info);
            }
            if let Ok(out) = run_cmd("ddcutil", &["getvcp", "10", "--brief"])
                && let Some(percent) = parse_ddcutil_brief(&out)
            {
                return Ok(BrightnessInfo {
                    percent,
                    backend: "ddcutil".to_string(),
                });
            }
            bail!(
                "No supported brightness backend available (tried brightnessctl, /sys/class/backlight, ddcutil)"
            )
        }

        fn set_brightness(&self, percent: u8) -> Result<BrightnessInfo> {
            let pct = percent.min(100);
            let pct_arg = format!("{pct}%");
            if run_cmd("brightnessctl", &["set", &pct_arg]).is_ok() {
                return Ok(BrightnessInfo {
                    percent: pct,
                    backend: "brightnessctl".to_string(),
                });
            }
            if let Ok(info) = write_sysfs_backlight(pct) {
                return Ok(info);
            }
            let max = run_cmd("ddcutil", &["getvcp", "10", "--brief"])
                .ok()
                .and_then(|out| parse_ddcutil_brief_raw(&out))
                .map(|(_cur, max)| max)
                .unwrap_or(100);
            let raw_val = percent_to_raw_range(pct, 0, max).unwrap_or(u32::from(pct));
            let num_arg = raw_val.to_string();
            if run_cmd("ddcutil", &["setvcp", "10", &num_arg]).is_ok() {
                return Ok(BrightnessInfo {
                    percent: pct,
                    backend: "ddcutil".to_string(),
                });
            }
            bail!(
                "Failed to set brightness (install brightnessctl/ddcutil or grant backlight permission)"
            )
        }

        fn get_volume(&self) -> Result<VolumeInfo> {
            if let Ok(out) = run_cmd("wpctl", &["get-volume", "@DEFAULT_AUDIO_SINK@"])
                && let Some((percent, muted)) = parse_wpctl_volume(&out)
            {
                return Ok(VolumeInfo {
                    percent,
                    muted,
                    backend: "wpctl".to_string(),
                });
            }
            let vol_out = run_cmd("pactl", &["get-sink-volume", "@DEFAULT_SINK@"])
                .context("No supported audio backend available (tried wpctl, pactl)")?;
            let percent =
                parse_pactl_volume(&vol_out).context("Failed to parse pactl sink volume")?;
            let mute_out = run_cmd("pactl", &["get-sink-mute", "@DEFAULT_SINK@"]).unwrap_or_default();
            let muted = parse_pactl_mute(&mute_out).unwrap_or(false);
            Ok(VolumeInfo {
                percent,
                muted,
                backend: "pactl".to_string(),
            })
        }

        fn set_volume(&self, percent: u8) -> Result<VolumeInfo> {
            let pct = percent.min(100);
            let wp_arg = format!("{pct}%");
            if run_cmd(
                "wpctl",
                &["set-volume", "-l", "1.0", "@DEFAULT_AUDIO_SINK@", &wp_arg],
            )
            .is_ok()
            {
                return self.get_volume().or(Ok(VolumeInfo {
                    percent: pct,
                    muted: false,
                    backend: "wpctl".to_string(),
                }));
            }
            run_cmd("pactl", &["set-sink-volume", "@DEFAULT_SINK@", &wp_arg])
                .context("Failed to set volume (tried wpctl, pactl)")?;
            self.get_volume().or(Ok(VolumeInfo {
                percent: pct,
                muted: false,
                backend: "pactl".to_string(),
            }))
        }

        fn set_mute(&self, muted: Option<bool>) -> Result<VolumeInfo> {
            let wp_val = match muted {
                Some(true) => "1",
                Some(false) => "0",
                None => "toggle",
            };
            if run_cmd("wpctl", &["set-mute", "@DEFAULT_AUDIO_SINK@", wp_val]).is_ok() {
                return self.get_volume();
            }
            let pa_val = match muted {
                Some(true) => "1",
                Some(false) => "0",
                None => "toggle",
            };
            run_cmd("pactl", &["set-sink-mute", "@DEFAULT_SINK@", pa_val])
                .context("Failed to set mute state (tried wpctl, pactl)")?;
            self.get_volume()
        }

        fn media_action(&self, action: MediaAction) -> Result<()> {
            let arg = match action {
                MediaAction::PlayPause => "play-pause",
                MediaAction::Next => "next",
                MediaAction::Previous => "previous",
                MediaAction::Stop => "stop",
            };
            run_cmd("playerctl", &[arg])
                .context("Failed to send media action (is playerctl installed?)")?;
            Ok(())
        }

        fn get_system_status(&self) -> Result<SystemStatus> {
            Ok(SystemStatus {
                os: "linux".to_string(),
                desktop: std::env::var("XDG_CURRENT_DESKTOP")
                    .ok()
                    .filter(|s| !s.trim().is_empty()),
                brightness: self.get_brightness().ok(),
                volume: self.get_volume().ok(),
                battery: read_battery(),
                connectivity: None,
            })
        }
    }
}

pub fn create_system_control() -> std::sync::Arc<dyn platform_ports::SystemControlPort> {
    std::sync::Arc::new(linux_impl::LinuxSystemControl)
}
