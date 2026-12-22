//! OS-independent system controls (brightness, volume, mute, media, battery/status).

use std::sync::Arc;

use anyhow::Result;
use serde::{Deserialize, Serialize};

#[cfg(any(target_os = "linux", target_os = "windows"))]
const REDACTED_CHILD_ENV_VARS: &[&str] = &["GEMINI_API_KEY", "TAVILY_API_KEY", "VLM_API_KEY"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrightnessInfo {
    pub percent: u8,
    pub backend: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VolumeInfo {
    pub percent: u8,
    pub muted: bool,
    pub backend: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatteryInfo {
    pub percent: u8,
    pub status: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaAction {
    PlayPause,
    Next,
    Previous,
    Stop,
}

impl MediaAction {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "play_pause" | "playpause" | "toggle" => Some(Self::PlayPause),
            "next" => Some(Self::Next),
            "previous" | "prev" => Some(Self::Previous),
            "stop" => Some(Self::Stop),
            _ => None,
        }
    }

    pub fn canonical_name(self) -> &'static str {
        match self {
            Self::PlayPause => "play_pause",
            Self::Next => "next",
            Self::Previous => "previous",
            Self::Stop => "stop",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemStatus {
    pub os: String,
    pub desktop: Option<String>,
    pub brightness: Option<BrightnessInfo>,
    pub volume: Option<VolumeInfo>,
    pub battery: Option<BatteryInfo>,
}

/// Apply a signed delta to a `0..=100` percentage, clamping to `[0, 100]`.
pub fn clamp_delta_percent(current: u8, delta: i16) -> u8 {
    (i16::from(current) + delta).clamp(0, 100) as u8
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

/// Parse `ddcutil getvcp 10 --brief` output (`VCP 10 C <current> <max>`).
pub fn parse_ddcutil_brief(stdout: &str) -> Option<u8> {
    for line in stdout.lines() {
        let mut tokens = line.split_whitespace();
        if tokens.next() == Some("VCP") && tokens.next() == Some("10") && tokens.next() == Some("C")
        {
            let cur: u32 = tokens.next()?.parse().ok()?;
            let max: u32 = tokens.next()?.parse().ok()?;
            if max == 0 {
                return None;
            }
            let pct = ((cur as f64 / max as f64) * 100.0).round().clamp(0.0, 100.0) as u8;
            return Some(pct);
        }
    }
    None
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

pub trait SystemControlPort: Send + Sync {
    fn get_brightness(&self) -> Result<BrightnessInfo>;
    fn set_brightness(&self, percent: u8) -> Result<BrightnessInfo>;
    fn adjust_brightness(&self, delta: i16) -> Result<BrightnessInfo> {
        let current = self.get_brightness()?;
        self.set_brightness(clamp_delta_percent(current.percent, delta))
    }

    fn get_volume(&self) -> Result<VolumeInfo>;
    fn set_volume(&self, percent: u8) -> Result<VolumeInfo>;
    fn adjust_volume(&self, delta: i16) -> Result<VolumeInfo> {
        let current = self.get_volume()?;
        self.set_volume(clamp_delta_percent(current.percent, delta))
    }
    fn set_mute(&self, muted: Option<bool>) -> Result<VolumeInfo>;

    fn media_action(&self, action: MediaAction) -> Result<()>;
    fn get_system_status(&self) -> Result<SystemStatus>;
}

#[cfg(target_os = "linux")]
mod linux_impl {
    use std::fs;
    use std::path::Path;
    use std::process::Command;

    use anyhow::{Context, Result, bail};

    use super::{
        BatteryInfo, BrightnessInfo, MediaAction, REDACTED_CHILD_ENV_VARS, SystemControlPort,
        SystemStatus, VolumeInfo, parse_brightnessctl_machine, parse_ddcutil_brief,
        parse_pactl_mute, parse_pactl_volume, parse_wpctl_volume,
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
            let cur: u64 = fs::read_to_string(path.join("brightness"))
                .ok()?
                .trim()
                .parse()
                .ok()?;
            let max: u64 = fs::read_to_string(path.join("max_brightness"))
                .ok()?
                .trim()
                .parse()
                .ok()?;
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
            if !name.to_string_lossy().starts_with("BAT") {
                continue;
            }
            let path = entry.path();
            let percent: u8 = fs::read_to_string(path.join("capacity"))
                .ok()?
                .trim()
                .parse()
                .ok()?;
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

    pub struct LinuxSystemControl;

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
            let num_arg = pct.to_string();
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
            })
        }
    }
}

#[cfg(target_os = "windows")]
mod windows_impl {
    use std::io::Read;
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use anyhow::{Context, Result, bail};
    use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};

    use super::{
        BatteryInfo, BrightnessInfo, MediaAction, REDACTED_CHILD_ENV_VARS, SystemControlPort,
        SystemStatus, VolumeInfo,
    };
    use crate::typing::windows::WindowsKeyboard;
    use crate::typing::{KeyCode, KeyCombo, KeyboardPort};

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const PS_TIMEOUT: Duration = Duration::from_secs(5);

    fn run_hidden_powershell(script: &str) -> Result<String> {
        let mut cmd = Command::new("powershell");
        for key in REDACTED_CHILD_ENV_VARS {
            cmd.env_remove(key);
        }
        cmd.args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            script,
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

        let mut child = cmd.spawn().context("Failed to spawn PowerShell")?;
        let deadline = Instant::now() + PS_TIMEOUT;
        let status = loop {
            match child.try_wait().context("Failed to poll PowerShell")? {
                Some(status) => break status,
                None if Instant::now() >= deadline => {
                    let _ = child.kill();
                    let _ = child.wait();
                    bail!("PowerShell system control command timed out");
                }
                None => std::thread::sleep(Duration::from_millis(25)),
            }
        };

        let mut stdout = String::new();
        if let Some(mut out) = child.stdout.take() {
            let _ = out.read_to_string(&mut stdout);
        }
        let mut stderr = String::new();
        if let Some(mut err) = child.stderr.take() {
            let _ = err.read_to_string(&mut stderr);
        }
        if !status.success() {
            bail!(
                "PowerShell system control failed ({}): {}",
                status,
                stderr.trim()
            );
        }
        Ok(stdout)
    }

    const AUDIO_COM_PREAMBLE: &str = r#"
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
[Guid("5CDF2C82-841E-4546-9722-0CF74078229A"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface IAudioEndpointVolume {
    int RegisterControlChangeNotify(IntPtr pNotify);
    int UnregisterControlChangeNotify(IntPtr pNotify);
    int GetChannelCount(out uint pnChannelCount);
    int SetMasterVolumeLevel(float fLevelDB, Guid pguidEventContext);
    int SetMasterVolumeLevelScalar(float fLevel, Guid pguidEventContext);
    int GetMasterVolumeLevel(out float pfLevelDB);
    int GetMasterVolumeLevelScalar(out float pfLevel);
    int SetChannelVolumeLevel(uint nChannel, float fLevelDB, Guid pguidEventContext);
    int SetChannelVolumeLevelScalar(uint nChannel, float fLevel, Guid pguidEventContext);
    int GetChannelVolumeLevel(uint nChannel, out float pfLevelDB);
    int GetChannelVolumeLevelScalar(uint nChannel, out float pfLevel);
    int SetMute([MarshalAs(UnmanagedType.Bool)] bool bMute, Guid pguidEventContext);
    int GetMute(out bool pbMute);
}
[Guid("D666063F-1587-4E43-81F1-B948E807363F"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface IMMDevice {
    int Activate(ref Guid id, int clsCtx, int activationParams, out IAudioEndpointVolume aev);
}
[Guid("A95664D2-9614-4F35-A746-DE8DB63617E6"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface IMMDeviceEnumerator {
    int EnumAudioEndpoints(int dataFlow, int stateMask, out IntPtr devices);
    int GetDefaultAudioEndpoint(int dataFlow, int role, out IMMDevice endpoint);
}
[ComImport, Guid("BCDE0395-E52F-467C-8E3D-C4579291692E")]
public class MMDeviceEnumeratorComObject {}
public static class AudioHelper {
    static IAudioEndpointVolume GetVol() {
        var enumerator = (IMMDeviceEnumerator)(new MMDeviceEnumeratorComObject());
        IMMDevice dev;
        Marshal.ThrowExceptionForHR(enumerator.GetDefaultAudioEndpoint(0, 1, out dev));
        var iid = typeof(IAudioEndpointVolume).GUID;
        IAudioEndpointVolume vol;
        Marshal.ThrowExceptionForHR(dev.Activate(ref iid, 23, 0, out vol));
        return vol;
    }
    public static string Get() {
        var v = GetVol(); float lvl; bool m;
        Marshal.ThrowExceptionForHR(v.GetMasterVolumeLevelScalar(out lvl));
        Marshal.ThrowExceptionForHR(v.GetMute(out m));
        return ((int)Math.Round(lvl * 100.0)).ToString() + "," + (m ? "1" : "0");
    }
    public static void SetVol(int pct) {
        var v = GetVol();
        float f = Math.Max(0, Math.Min(100, pct)) / 100.0f;
        Marshal.ThrowExceptionForHR(v.SetMasterVolumeLevelScalar(f, Guid.Empty));
    }
    public static void SetMute(bool m) {
        var v = GetVol();
        Marshal.ThrowExceptionForHR(v.SetMute(m, Guid.Empty));
    }
}
'@
"#;

    fn read_battery() -> Option<BatteryInfo> {
        let mut status = SYSTEM_POWER_STATUS {
            ACLineStatus: 0,
            BatteryFlag: 0,
            BatteryLifePercent: 255,
            SystemStatusFlag: 0,
            BatteryLifeTime: u32::MAX,
            BatteryFullLifeTime: u32::MAX,
        };
        // SAFETY: `status` is a valid initialized `SYSTEM_POWER_STATUS` struct.
        if unsafe { GetSystemPowerStatus(&mut status) } == 0 {
            return None;
        }
        if status.BatteryLifePercent == 255 || (status.BatteryFlag & 128) != 0 {
            return None;
        }
        let state = match status.ACLineStatus {
            1 => "Charging/AC",
            0 => "Discharging",
            _ => "Unknown",
        };
        Some(BatteryInfo {
            percent: status.BatteryLifePercent.min(100),
            status: state.to_string(),
        })
    }

    pub struct WindowsSystemControl;

    impl SystemControlPort for WindowsSystemControl {
        fn get_brightness(&self) -> Result<BrightnessInfo> {
            let out = run_hidden_powershell(
                "(Get-CimInstance -Namespace root/WMI -ClassName WmiMonitorBrightness | Select-Object -First 1).CurrentBrightness",
            )?;
            let percent: u8 = out
                .trim()
                .parse()
                .context("Failed to parse Windows WMI brightness value")?;
            Ok(BrightnessInfo {
                percent: percent.min(100),
                backend: "wmi".to_string(),
            })
        }

        fn set_brightness(&self, percent: u8) -> Result<BrightnessInfo> {
            let pct = percent.min(100);
            let script = format!(
                "$m = Get-CimInstance -Namespace root/WMI -ClassName WmiMonitorBrightnessMethods | Select-Object -First 1; if (-not $m) {{ throw 'No WMI brightness device found' }}; Invoke-CimMethod -InputObject $m -MethodName WmiSetBrightness -Arguments @{{Timeout=1; Brightness={pct}}} | Out-Null"
            );
            run_hidden_powershell(&script)?;
            Ok(BrightnessInfo {
                percent: pct,
                backend: "wmi".to_string(),
            })
        }

        fn get_volume(&self) -> Result<VolumeInfo> {
            let script = format!("{AUDIO_COM_PREAMBLE}\n[AudioHelper]::Get()");
            let out = run_hidden_powershell(&script)?;
            let trimmed = out.trim();
            let mut parts = trimmed.split(',');
            let percent: u8 = parts
                .next()
                .context("Missing volume value")?
                .parse()
                .context("Invalid volume value")?;
            let muted = parts.next() == Some("1");
            Ok(VolumeInfo {
                percent: percent.min(100),
                muted,
                backend: "core_audio".to_string(),
            })
        }

        fn set_volume(&self, percent: u8) -> Result<VolumeInfo> {
            let pct = percent.min(100);
            let script = format!(
                "{AUDIO_COM_PREAMBLE}\n[AudioHelper]::SetVol({pct})\n[AudioHelper]::Get()"
            );
            let out = run_hidden_powershell(&script)?;
            let trimmed = out.trim();
            let mut parts = trimmed.split(',');
            let actual: u8 = parts
                .next()
                .and_then(|s| s.parse().ok())
                .unwrap_or(pct)
                .min(100);
            let muted = parts.next() == Some("1");
            Ok(VolumeInfo {
                percent: actual,
                muted,
                backend: "core_audio".to_string(),
            })
        }

        fn set_mute(&self, muted: Option<bool>) -> Result<VolumeInfo> {
            let target = match muted {
                Some(m) => m,
                None => !self.get_volume()?.muted,
            };
            let bool_lit = if target { "$true" } else { "$false" };
            let script = format!(
                "{AUDIO_COM_PREAMBLE}\n[AudioHelper]::SetMute({bool_lit})\n[AudioHelper]::Get()"
            );
            let out = run_hidden_powershell(&script)?;
            let trimmed = out.trim();
            let mut parts = trimmed.split(',');
            let percent: u8 = parts
                .next()
                .and_then(|s| s.parse().ok())
                .unwrap_or(0)
                .min(100);
            let is_muted = parts.next() == Some("1");
            Ok(VolumeInfo {
                percent,
                muted: is_muted,
                backend: "core_audio".to_string(),
            })
        }

        fn media_action(&self, action: MediaAction) -> Result<()> {
            let key = match action {
                MediaAction::PlayPause => KeyCode::MediaPlayPause,
                MediaAction::Next => KeyCode::MediaNext,
                MediaAction::Previous => KeyCode::MediaPrev,
                MediaAction::Stop => KeyCode::MediaStop,
            };
            let combo = KeyCombo::new(Vec::new(), key)?;
            WindowsKeyboard.press_combo(&combo)
        }

        fn get_system_status(&self) -> Result<SystemStatus> {
            Ok(SystemStatus {
                os: "windows".to_string(),
                desktop: None,
                brightness: self.get_brightness().ok(),
                volume: self.get_volume().ok(),
                battery: read_battery(),
            })
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
mod unsupported_impl {
    use anyhow::{Result, bail};

    use super::{BrightnessInfo, MediaAction, SystemControlPort, SystemStatus, VolumeInfo};

    pub struct UnsupportedSystemControl;

    impl SystemControlPort for UnsupportedSystemControl {
        fn get_brightness(&self) -> Result<BrightnessInfo> {
            bail!("System control is only supported on Linux and Windows")
        }

        fn set_brightness(&self, _percent: u8) -> Result<BrightnessInfo> {
            bail!("System control is only supported on Linux and Windows")
        }

        fn get_volume(&self) -> Result<VolumeInfo> {
            bail!("System control is only supported on Linux and Windows")
        }

        fn set_volume(&self, _percent: u8) -> Result<VolumeInfo> {
            bail!("System control is only supported on Linux and Windows")
        }

        fn set_mute(&self, _muted: Option<bool>) -> Result<VolumeInfo> {
            bail!("System control is only supported on Linux and Windows")
        }

        fn media_action(&self, _action: MediaAction) -> Result<()> {
            bail!("System control is only supported on Linux and Windows")
        }

        fn get_system_status(&self) -> Result<SystemStatus> {
            bail!("System control is only supported on Linux and Windows")
        }
    }
}

pub fn create_platform_system_control() -> Arc<dyn SystemControlPort> {
    #[cfg(target_os = "linux")]
    {
        Arc::new(linux_impl::LinuxSystemControl)
    }
    #[cfg(target_os = "windows")]
    {
        Arc::new(windows_impl::WindowsSystemControl)
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        Arc::new(unsupported_impl::UnsupportedSystemControl)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_action_parse_and_canonical() {
        assert_eq!(MediaAction::parse("play_pause"), Some(MediaAction::PlayPause));
        assert_eq!(MediaAction::parse("Toggle"), Some(MediaAction::PlayPause));
        assert_eq!(MediaAction::parse("next"), Some(MediaAction::Next));
        assert_eq!(MediaAction::parse("prev"), Some(MediaAction::Previous));
        assert_eq!(MediaAction::parse("stop"), Some(MediaAction::Stop));
        assert_eq!(MediaAction::parse("unknown"), None);
        assert_eq!(MediaAction::PlayPause.canonical_name(), "play_pause");
    }

    #[test]
    fn clamp_delta_percent_bounds() {
        assert_eq!(clamp_delta_percent(50, 20), 70);
        assert_eq!(clamp_delta_percent(90, 25), 100);
        assert_eq!(clamp_delta_percent(10, -25), 0);
        assert_eq!(clamp_delta_percent(0, -100), 0);
        assert_eq!(clamp_delta_percent(100, 100), 100);
    }

    #[test]
    fn parse_brightnessctl_and_ddcutil_outputs() {
        assert_eq!(
            parse_brightnessctl_machine("intel_backlight,backlight,48000,50%,96000\n"),
            Some(50)
        );
        assert_eq!(parse_brightnessctl_machine("bad"), None);

        assert_eq!(parse_ddcutil_brief("VCP 10 C 30 60\n"), Some(50));
        assert_eq!(parse_ddcutil_brief("VCP 10 C 100 100\n"), Some(100));
        assert_eq!(parse_ddcutil_brief("VCP 10 C 5 0\n"), None);
        assert_eq!(parse_ddcutil_brief("VCP 12 C 50 100\n"), None);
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
}
