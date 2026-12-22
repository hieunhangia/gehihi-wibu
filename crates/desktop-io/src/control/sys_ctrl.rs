//! OS-independent system controls (brightness, volume, mute, media, battery/status).

use std::sync::Arc;

use anyhow::Result;
use serde::{Deserialize, Serialize};

#[cfg(target_os = "linux")]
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
    use std::ffi::c_void;
    use std::ptr::{NonNull, null, null_mut};

    use anyhow::{Context, Result, bail};
    use windows::Win32::Foundation::{
        RPC_E_CHANGED_MODE as WIN_RPC_E_CHANGED_MODE, RPC_E_TOO_LATE, S_FALSE as WIN_S_FALSE,
        S_OK as WIN_S_OK,
    };
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance as WinCoCreateInstance,
        CoInitializeEx as WinCoInitializeEx, CoInitializeSecurity, CoSetProxyBlanket,
        CoUninitialize as WinCoUninitialize, EOAC_NONE, RPC_C_AUTHN_LEVEL_CALL,
        RPC_C_AUTHN_LEVEL_DEFAULT, RPC_C_IMP_LEVEL_IMPERSONATE,
    };
    use windows::Win32::System::Wmi::{
        IWbemClassObject, IWbemLocator, IWbemServices, WBEM_FLAG_FORWARD_ONLY,
        WBEM_FLAG_RETURN_IMMEDIATELY, WBEM_FLAG_RETURN_WBEM_COMPLETE, WbemLocator,
    };
    use windows::core::{BSTR, VARIANT, w};
    use windows_sys::Win32::Devices::Display::{
        DestroyPhysicalMonitors, GetMonitorBrightness, GetNumberOfPhysicalMonitorsFromHMONITOR,
        GetPhysicalMonitorsFromHMONITOR, PHYSICAL_MONITOR, SetMonitorBrightness,
    };
    use windows_sys::Win32::Foundation::{
        BOOL, POINT, RPC_E_CHANGED_MODE, S_FALSE, S_OK,
    };
    use windows_sys::Win32::Graphics::Gdi::{MONITOR_DEFAULTTOPRIMARY, MonitorFromPoint};
    use windows_sys::Win32::System::Com::{
        CLSCTX_ALL, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance,
        CoInitializeEx, CoUninitialize,
    };
    use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    use windows_sys::core::{GUID, HRESULT};

    use super::{
        BatteryInfo, BrightnessInfo, MediaAction, SystemControlPort, SystemStatus, VolumeInfo,
        percent_to_raw_range, percent_to_scalar, raw_range_to_percent, scalar_to_percent,
    };
    use crate::typing::windows::WindowsKeyboard;
    use crate::typing::{KeyCode, KeyCombo, KeyboardPort};

    const WMI_NEXT_TIMEOUT_MS: i32 = 3_000;
    const RPC_C_AUTHN_WINNT: u32 = 10;
    const RPC_C_AUTHZ_NONE: u32 = 0;
    const E_RENDER: i32 = 0;
    const E_MULTIMEDIA: i32 = 1;

    const GUID_NULL: GUID = GUID {
        data1: 0,
        data2: 0,
        data3: 0,
        data4: [0; 8],
    };

    // BCDE0395-E52F-467C-8E3D-C4579291692E
    const CLSID_MM_DEVICE_ENUMERATOR: GUID = GUID {
        data1: 0xBCDE_0395,
        data2: 0xE52F,
        data3: 0x467C,
        data4: [0x8E, 0x3D, 0xC4, 0x57, 0x92, 0x91, 0x69, 0x2E],
    };

    // A95664D2-9614-4F35-A746-DE8DB63617E6
    const IID_IMM_DEVICE_ENUMERATOR: GUID = GUID {
        data1: 0xA956_64D2,
        data2: 0x9614,
        data3: 0x4F35,
        data4: [0xA7, 0x46, 0xDE, 0x8D, 0xB6, 0x36, 0x17, 0xE6],
    };

    // D666063F-1587-4E43-81F1-B948E807363F
    const IID_IMM_DEVICE: GUID = GUID {
        data1: 0xD666_063F,
        data2: 0x1587,
        data3: 0x4E43,
        data4: [0x81, 0xF1, 0xB9, 0x48, 0xE8, 0x07, 0x36, 0x3F],
    };

    // 5CDF2C82-841E-4546-9722-0CF74078229A
    const IID_IAUDIO_ENDPOINT_VOLUME: GUID = GUID {
        data1: 0x5CDF_2C82,
        data2: 0x841E,
        data3: 0x4546,
        data4: [0x97, 0x22, 0x0C, 0xF7, 0x40, 0x78, 0x22, 0x9A],
    };

    struct ComInitGuard {
        should_uninit: bool,
    }

    impl ComInitGuard {
        fn init_sta() -> Result<Self> {
            // SAFETY: `CoInitializeEx` with a NULL reserved pointer initializes COM on the
            // calling thread as single-threaded apartment (STA) with OLE1 DDE disabled.
            let hr = unsafe {
                CoInitializeEx(
                    null(),
                    (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
                )
            };
            if hr == S_OK || hr == S_FALSE {
                Ok(Self {
                    should_uninit: true,
                })
            } else if hr == RPC_E_CHANGED_MODE {
                Ok(Self {
                    should_uninit: false,
                })
            } else {
                bail!("CoInitializeEx failed with HRESULT {hr:#010X}");
            }
        }
    }

    impl Drop for ComInitGuard {
        fn drop(&mut self) {
            if self.should_uninit {
                // SAFETY: `should_uninit` is only true when `CoInitializeEx` returned
                // `S_OK` or `S_FALSE` on this thread, so it must be balanced once.
                unsafe {
                    CoUninitialize();
                }
            }
        }
    }

    #[repr(C)]
    struct IUnknownVtbl {
        _query_interface: *const c_void,
        _add_ref: *const c_void,
        release: unsafe extern "system" fn(this: *mut c_void) -> u32,
    }

    #[repr(C)]
    struct IMMDeviceEnumeratorVtbl {
        _query_interface: *const c_void,
        _add_ref: *const c_void,
        _release: *const c_void,
        _enum_audio_endpoints: *const c_void,
        get_default_audio_endpoint: unsafe extern "system" fn(
            this: *mut c_void,
            data_flow: i32,
            role: i32,
            pp_endpoint: *mut *mut c_void,
        ) -> HRESULT,
    }

    #[repr(C)]
    struct IMMDeviceVtbl {
        _query_interface: *const c_void,
        _add_ref: *const c_void,
        _release: *const c_void,
        activate: unsafe extern "system" fn(
            this: *mut c_void,
            iid: *const GUID,
            cls_ctx: u32,
            activation_params: *mut c_void,
            pp_interface: *mut *mut c_void,
        ) -> HRESULT,
    }

    #[repr(C)]
    struct IAudioEndpointVolumeVtbl {
        _query_interface: *const c_void,
        _add_ref: *const c_void,
        _release: *const c_void,
        _register_control_change_notify: *const c_void,
        _unregister_control_change_notify: *const c_void,
        _get_channel_count: *const c_void,
        _set_master_volume_level: *const c_void,
        set_master_volume_level_scalar: unsafe extern "system" fn(
            this: *mut c_void,
            level: f32,
            event_ctx: *const GUID,
        ) -> HRESULT,
        _get_master_volume_level: *const c_void,
        get_master_volume_level_scalar:
            unsafe extern "system" fn(this: *mut c_void, level: *mut f32) -> HRESULT,
        _set_channel_volume_level: *const c_void,
        _set_channel_volume_level_scalar: *const c_void,
        _get_channel_volume_level: *const c_void,
        _get_channel_volume_level_scalar: *const c_void,
        set_mute: unsafe extern "system" fn(
            this: *mut c_void,
            mute: BOOL,
            event_ctx: *const GUID,
        ) -> HRESULT,
        get_mute: unsafe extern "system" fn(this: *mut c_void, mute: *mut BOOL) -> HRESULT,
    }

    struct ComPtr<V> {
        ptr: NonNull<*const V>,
    }

    impl<V> ComPtr<V> {
        /// # Safety
        /// `raw` must be either null or a valid COM interface pointer whose vtable layout starts
        /// with `IUnknownVtbl` and matches `V`, with an owned reference count of at least 1.
        unsafe fn from_raw(raw: *mut c_void, label: &str) -> Result<Self> {
            let ptr = NonNull::new(raw.cast::<*const V>())
                .with_context(|| format!("{label} returned a null COM pointer"))?;
            Ok(Self { ptr })
        }

        fn as_raw(&self) -> *mut c_void {
            self.ptr.as_ptr().cast()
        }

        fn vtbl(&self) -> &V {
            // SAFETY: `self.ptr` is a live COM interface pointer whose first word points to a
            // valid static vtable of type `V`.
            unsafe { &**self.ptr.as_ptr() }
        }
    }

    impl<V> Drop for ComPtr<V> {
        fn drop(&mut self) {
            // SAFETY: Every COM interface pointer wrapped by `ComPtr` inherits `IUnknown` in
            // slots 0..2 and owns one reference that must be released on drop.
            unsafe {
                let vtbl_ptr = *self.ptr.as_ptr().cast::<*const IUnknownVtbl>();
                ((*vtbl_ptr).release)(self.ptr.as_ptr().cast());
            }
        }
    }

    fn check_hr(hr: HRESULT, context: &str) -> Result<()> {
        if hr < 0 {
            bail!("{context} failed with HRESULT {hr:#010X}");
        }
        Ok(())
    }

    fn with_default_audio_endpoint<T>(
        f: impl FnOnce(&ComPtr<IAudioEndpointVolumeVtbl>) -> Result<T>,
    ) -> Result<T> {
        let _com = ComInitGuard::init_sta()?;

        let mut enum_raw: *mut c_void = null_mut();
        // SAFETY: Output pointer `enum_raw` is valid and receives an owned `IMMDeviceEnumerator`
        // pointer on success.
        let hr = unsafe {
            CoCreateInstance(
                &CLSID_MM_DEVICE_ENUMERATOR,
                null_mut(),
                CLSCTX_ALL,
                &IID_IMM_DEVICE_ENUMERATOR,
                &mut enum_raw,
            )
        };
        check_hr(hr, "CoCreateInstance(MMDeviceEnumerator)")?;
        // SAFETY: `CoCreateInstance` succeeded with `IID_IMM_DEVICE_ENUMERATOR`.
        let enumerator: ComPtr<IMMDeviceEnumeratorVtbl> =
            unsafe { ComPtr::from_raw(enum_raw, "CoCreateInstance(MMDeviceEnumerator)")? };

        let mut dev_raw: *mut c_void = null_mut();
        // SAFETY: `enumerator` is a valid `IMMDeviceEnumerator` and `dev_raw` receives an owned
        // `IMMDevice` pointer on success.
        let hr = unsafe {
            (enumerator.vtbl().get_default_audio_endpoint)(
                enumerator.as_raw(),
                E_RENDER,
                E_MULTIMEDIA,
                &mut dev_raw,
            )
        };
        check_hr(hr, "IMMDeviceEnumerator::GetDefaultAudioEndpoint")?;
        // SAFETY: `GetDefaultAudioEndpoint` succeeded with `IMMDevice`.
        let device: ComPtr<IMMDeviceVtbl> = unsafe {
            ComPtr::from_raw(dev_raw, "IMMDeviceEnumerator::GetDefaultAudioEndpoint")?
        };
        let _ = IID_IMM_DEVICE;

        let mut vol_raw: *mut c_void = null_mut();
        // SAFETY: `device` is a valid `IMMDevice` and `vol_raw` receives an owned
        // `IAudioEndpointVolume` pointer on success.
        let hr = unsafe {
            (device.vtbl().activate)(
                device.as_raw(),
                &IID_IAUDIO_ENDPOINT_VOLUME,
                CLSCTX_ALL,
                null_mut(),
                &mut vol_raw,
            )
        };
        check_hr(hr, "IMMDevice::Activate(IAudioEndpointVolume)")?;
        // SAFETY: `Activate` succeeded with `IID_IAUDIO_ENDPOINT_VOLUME`.
        let volume: ComPtr<IAudioEndpointVolumeVtbl> = unsafe {
            ComPtr::from_raw(vol_raw, "IMMDevice::Activate(IAudioEndpointVolume)")?
        };

        f(&volume)
    }

    fn read_endpoint_mute(vol: &ComPtr<IAudioEndpointVolumeVtbl>) -> Result<bool> {
        let mut muted: BOOL = 0;
        // SAFETY: `vol` is a valid `IAudioEndpointVolume` and `muted` is a writable `BOOL`.
        let hr = unsafe { (vol.vtbl().get_mute)(vol.as_raw(), &mut muted) };
        check_hr(hr, "IAudioEndpointVolume::GetMute")?;
        Ok(muted != 0)
    }

    fn read_endpoint_volume_info(vol: &ComPtr<IAudioEndpointVolumeVtbl>) -> Result<VolumeInfo> {
        let mut scalar: f32 = 0.0;
        // SAFETY: `vol` is a valid `IAudioEndpointVolume` and `scalar` is a writable `f32`.
        let hr = unsafe { (vol.vtbl().get_master_volume_level_scalar)(vol.as_raw(), &mut scalar) };
        check_hr(hr, "IAudioEndpointVolume::GetMasterVolumeLevelScalar")?;
        let percent = scalar_to_percent(scalar)
            .with_context(|| format!("Invalid Core Audio scalar volume value: {scalar}"))?;
        let muted = read_endpoint_mute(vol)?;
        Ok(VolumeInfo {
            percent,
            muted,
            backend: "core_audio".to_string(),
        })
    }

    struct PhysicalMonitorsGuard {
        monitors: Vec<PHYSICAL_MONITOR>,
    }

    impl Drop for PhysicalMonitorsGuard {
        fn drop(&mut self) {
            if !self.monitors.is_empty() {
                // SAFETY: `self.monitors` was populated by a successful call to
                // `GetPhysicalMonitorsFromHMONITOR`, so it must be released exactly once.
                unsafe {
                    DestroyPhysicalMonitors(self.monitors.len() as u32, self.monitors.as_ptr());
                }
            }
        }
    }

    fn with_primary_physical_monitors<T>(
        f: impl FnOnce(&[PHYSICAL_MONITOR]) -> Result<T>,
    ) -> Result<T> {
        // SAFETY: Queries the primary monitor handle using origin point and fallback flag.
        let hmonitor = unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) };
        if hmonitor.is_null() {
            bail!("MonitorFromPoint returned null HMONITOR");
        }

        let mut count: u32 = 0;
        // SAFETY: `hmonitor` is non-null and `count` is a valid writable `u32`.
        if unsafe { GetNumberOfPhysicalMonitorsFromHMONITOR(hmonitor, &mut count) } == 0 {
            bail!("GetNumberOfPhysicalMonitorsFromHMONITOR failed");
        }
        if count == 0 {
            bail!("No physical monitors reported for primary HMONITOR");
        }

        let mut monitors: Vec<PHYSICAL_MONITOR> = vec![
            PHYSICAL_MONITOR {
                hPhysicalMonitor: null_mut(),
                szPhysicalMonitorDescription: [0; 128],
            };
            count as usize
        ];
        // SAFETY: `monitors` has room for `count` initialized `PHYSICAL_MONITOR` structs.
        if unsafe { GetPhysicalMonitorsFromHMONITOR(hmonitor, count, monitors.as_mut_ptr()) } == 0 {
            bail!("GetPhysicalMonitorsFromHMONITOR failed");
        }
        let guard = PhysicalMonitorsGuard { monitors };
        f(&guard.monitors)
    }

    fn get_brightness_dxva2() -> Result<BrightnessInfo> {
        with_primary_physical_monitors(|monitors| {
            for monitor in monitors {
                let mut min: u32 = 0;
                let mut cur: u32 = 0;
                let mut max: u32 = 0;
                // SAFETY: `monitor.hPhysicalMonitor` is owned by `PhysicalMonitorsGuard` for
                // the duration of this closure; output pointers are valid `u32` values.
                if unsafe {
                    GetMonitorBrightness(monitor.hPhysicalMonitor, &mut min, &mut cur, &mut max)
                } != 0
                    && let Some(percent) = raw_range_to_percent(cur, min, max)
                {
                    return Ok(BrightnessInfo {
                        percent,
                        backend: "dxva2".to_string(),
                    });
                }
            }
            bail!("DDC/CI GetMonitorBrightness failed on all physical monitors")
        })
    }

    fn set_brightness_dxva2(percent: u8) -> Result<BrightnessInfo> {
        let pct = percent.min(100);
        with_primary_physical_monitors(|monitors| {
            for monitor in monitors {
                let mut min: u32 = 0;
                let mut cur: u32 = 0;
                let mut max: u32 = 0;
                // SAFETY: `monitor.hPhysicalMonitor` is owned by `PhysicalMonitorsGuard` for
                // the duration of this closure; output pointers are valid `u32` values.
                if unsafe {
                    GetMonitorBrightness(monitor.hPhysicalMonitor, &mut min, &mut cur, &mut max)
                } != 0
                    && let Some(target) = percent_to_raw_range(pct, min, max)
                    // SAFETY: `monitor.hPhysicalMonitor` is valid and `target` is clamped to `min..=max`.
                    && unsafe { SetMonitorBrightness(monitor.hPhysicalMonitor, target) } != 0
                {
                    return Ok(BrightnessInfo {
                        percent: pct,
                        backend: "dxva2".to_string(),
                    });
                }
            }
            bail!("DDC/CI SetMonitorBrightness failed on all physical monitors")
        })
    }

    struct MtaComGuard {
        should_uninit: bool,
    }

    impl MtaComGuard {
        fn init_mta() -> Result<Self> {
            // SAFETY: `CoInitializeEx` with `None` reserved pointer initializes COM on the
            // calling worker thread as a multithreaded apartment (MTA) for WMI calls.
            let hr = unsafe { WinCoInitializeEx(None, COINIT_MULTITHREADED) };
            if hr == WIN_S_OK || hr == WIN_S_FALSE {
                Ok(Self {
                    should_uninit: true,
                })
            } else if hr == WIN_RPC_E_CHANGED_MODE {
                Ok(Self {
                    should_uninit: false,
                })
            } else {
                bail!("CoInitializeEx(MTA) failed with HRESULT {:#010X}", hr.0);
            }
        }
    }

    impl Drop for MtaComGuard {
        fn drop(&mut self) {
            if self.should_uninit {
                // SAFETY: `should_uninit` is only true when `CoInitializeEx` returned
                // `S_OK` or `S_FALSE` on this thread, so it must be balanced once.
                unsafe {
                    WinCoUninitialize();
                }
            }
        }
    }

    fn run_wmi_on_mta_thread<T: Send + 'static>(
        f: impl FnOnce(&IWbemServices) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let handle = std::thread::Builder::new()
            .name("win-wmi-brightness".to_string())
            .spawn(move || -> Result<T> {
                let _com = MtaComGuard::init_mta()?;

                // SAFETY: Standard process-wide COM security initialization for WMI; no raw
                // pointers or custom auth identities are passed.
                let sec_res = unsafe {
                    CoInitializeSecurity(
                        None,
                        -1,
                        None,
                        None,
                        RPC_C_AUTHN_LEVEL_DEFAULT,
                        RPC_C_IMP_LEVEL_IMPERSONATE,
                        None,
                        EOAC_NONE,
                        None,
                    )
                };
                if let Err(err) = sec_res
                    && err.code() != RPC_E_TOO_LATE
                {
                    return Err(err).context("CoInitializeSecurity failed");
                }

                // SAFETY: COM MTA is initialized on this thread; creates an in-proc WbemLocator.
                let locator: IWbemLocator = unsafe {
                    WinCoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)
                        .context("CoCreateInstance(WbemLocator) failed")?
                };

                // SAFETY: `locator` is a valid `IWbemLocator` and all BSTRs live for the call.
                let services: IWbemServices = unsafe {
                    locator
                        .ConnectServer(
                            &BSTR::from(r"ROOT\WMI"),
                            &BSTR::new(),
                            &BSTR::new(),
                            &BSTR::new(),
                            0,
                            &BSTR::new(),
                            None,
                        )
                        .context("IWbemLocator::ConnectServer(ROOT\\WMI) failed")?
                };

                // SAFETY: Configures impersonation on the valid `IWbemServices` proxy.
                unsafe {
                    CoSetProxyBlanket(
                        &services,
                        RPC_C_AUTHN_WINNT,
                        RPC_C_AUTHZ_NONE,
                        None,
                        RPC_C_AUTHN_LEVEL_CALL,
                        RPC_C_IMP_LEVEL_IMPERSONATE,
                        None,
                        EOAC_NONE,
                    )
                    .context("CoSetProxyBlanket failed")?;
                }

                f(&services)
            })
            .context("Failed to spawn WMI MTA thread")?;

        match handle.join() {
            Ok(res) => res,
            Err(_) => bail!("WMI MTA thread panicked"),
        }
    }

    fn get_brightness_wmi() -> Result<BrightnessInfo> {
        run_wmi_on_mta_thread(|services| {
            // SAFETY: `services` is a valid, secured `IWbemServices` connected to `ROOT\WMI`.
            let enumerator = unsafe {
                services
                    .ExecQuery(
                        &BSTR::from("WQL"),
                        &BSTR::from("SELECT CurrentBrightness FROM WmiMonitorBrightness"),
                        WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
                        None,
                    )
                    .context("WMI ExecQuery(WmiMonitorBrightness) failed")?
            };

            let mut objects: [Option<IWbemClassObject>; 1] = [None];
            let mut returned: u32 = 0;
            // SAFETY: `enumerator` is valid and `objects` has capacity 1.
            unsafe {
                enumerator
                    .Next(WMI_NEXT_TIMEOUT_MS, &mut objects, &mut returned)
                    .ok()
                    .context("WMI enumerator Next(WmiMonitorBrightness) failed")?;
            }
            if returned == 0 {
                bail!("No WMI brightness device found");
            }
            let obj = objects[0]
                .take()
                .context("WMI returned empty WmiMonitorBrightness object")?;

            let mut val = VARIANT::default();
            // SAFETY: `obj` is a valid `IWbemClassObject` and `val` is a writable `VARIANT`.
            unsafe {
                obj.Get(w!("CurrentBrightness"), 0, &mut val, None, None)
                    .context("WMI Get(CurrentBrightness) failed")?;
            }

            let percent = if let Ok(v) = u32::try_from(&val) {
                v.min(100) as u8
            } else if let Ok(v) = i32::try_from(&val) {
                v.clamp(0, 100) as u8
            } else {
                bail!("WMI CurrentBrightness variant could not be converted to a percentage");
            };

            Ok(BrightnessInfo {
                percent,
                backend: "wmi".to_string(),
            })
        })
    }

    fn set_brightness_wmi(percent: u8) -> Result<BrightnessInfo> {
        let pct = percent.min(100);
        run_wmi_on_mta_thread(move |services| {
            // SAFETY: `services` is a valid, secured `IWbemServices` connected to `ROOT\WMI`.
            let enumerator = unsafe {
                services
                    .CreateInstanceEnum(
                        &BSTR::from("WmiMonitorBrightnessMethods"),
                        WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
                        None,
                    )
                    .context("WMI CreateInstanceEnum(WmiMonitorBrightnessMethods) failed")?
            };

            let mut objects: [Option<IWbemClassObject>; 1] = [None];
            let mut returned: u32 = 0;
            // SAFETY: `enumerator` is valid and `objects` has capacity 1.
            unsafe {
                enumerator
                    .Next(WMI_NEXT_TIMEOUT_MS, &mut objects, &mut returned)
                    .ok()
                    .context("WMI enumerator Next(WmiMonitorBrightnessMethods) failed")?;
            }
            if returned == 0 {
                bail!("No WMI brightness device found");
            }
            let instance = objects[0]
                .take()
                .context("No WMI brightness device found")?;

            let mut path_val = VARIANT::default();
            // SAFETY: `instance` is a valid `IWbemClassObject` and `path_val` is writable.
            unsafe {
                instance
                    .Get(w!("__PATH"), 0, &mut path_val, None, None)
                    .context("WMI Get(__PATH) failed")?;
            }
            let instance_path = BSTR::try_from(&path_val)
                .context("WMI __PATH variant could not be converted to a BSTR")?;

            let mut class_obj: Option<IWbemClassObject> = None;
            // SAFETY: `services` is valid and `class_obj` receives an owned class object.
            unsafe {
                services
                    .GetObject(
                        &BSTR::from("WmiMonitorBrightnessMethods"),
                        WBEM_FLAG_RETURN_WBEM_COMPLETE,
                        None,
                        Some(&mut class_obj),
                        None,
                    )
                    .context("WMI GetObject(WmiMonitorBrightnessMethods) failed")?;
            }
            let class_obj = class_obj.context("WMI GetObject returned None")?;

            let mut in_params_def: Option<IWbemClassObject> = None;
            // SAFETY: `class_obj` is valid; output params signature is intentionally null.
            unsafe {
                class_obj
                    .GetMethod(w!("WmiSetBrightness"), 0, &mut in_params_def, null_mut())
                    .context("WMI GetMethod(WmiSetBrightness) failed")?;
            }
            let in_params_def = in_params_def.context("WMI GetMethod returned None")?;

            // SAFETY: `in_params_def` is a valid method input parameter class object.
            let in_params = unsafe {
                in_params_def
                    .SpawnInstance(0)
                    .context("WMI SpawnInstance for WmiSetBrightness failed")?
            };

            // SAFETY: `in_params` is a valid spawned instance with Timeout and Brightness fields.
            unsafe {
                in_params
                    .Put(w!("Timeout"), 0, &VARIANT::from(1i32), 0)
                    .context("WMI Put(Timeout) failed")?;
                in_params
                    .Put(w!("Brightness"), 0, &VARIANT::from(pct), 0)
                    .context("WMI Put(Brightness) failed")?;
                services
                    .ExecMethod(
                        &instance_path,
                        &BSTR::from("WmiSetBrightness"),
                        Default::default(),
                        None,
                        &in_params,
                        None,
                        None,
                    )
                    .context("WMI ExecMethod(WmiSetBrightness) failed")?;
            }

            Ok(BrightnessInfo {
                percent: pct,
                backend: "wmi".to_string(),
            })
        })
    }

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
            match get_brightness_dxva2() {
                Ok(info) => Ok(info),
                Err(dxva_err) => get_brightness_wmi()
                    .map_err(|wmi_err| anyhow::anyhow!("dxva2 failed: {dxva_err}; wmi failed: {wmi_err}")),
            }
        }

        fn set_brightness(&self, percent: u8) -> Result<BrightnessInfo> {
            let pct = percent.min(100);
            match set_brightness_dxva2(pct) {
                Ok(info) => Ok(info),
                Err(dxva_err) => set_brightness_wmi(pct)
                    .map_err(|wmi_err| anyhow::anyhow!("dxva2 failed: {dxva_err}; wmi failed: {wmi_err}")),
            }
        }

        fn get_volume(&self) -> Result<VolumeInfo> {
            with_default_audio_endpoint(read_endpoint_volume_info)
        }

        fn set_volume(&self, percent: u8) -> Result<VolumeInfo> {
            let scalar = percent_to_scalar(percent);
            with_default_audio_endpoint(|vol| {
                // SAFETY: `vol` is a valid `IAudioEndpointVolume` and `&GUID_NULL` lives for the call.
                let hr = unsafe {
                    (vol.vtbl().set_master_volume_level_scalar)(vol.as_raw(), scalar, &GUID_NULL)
                };
                check_hr(hr, "IAudioEndpointVolume::SetMasterVolumeLevelScalar")?;
                read_endpoint_volume_info(vol)
            })
        }

        fn set_mute(&self, muted: Option<bool>) -> Result<VolumeInfo> {
            with_default_audio_endpoint(|vol| {
                let target = match muted {
                    Some(m) => m,
                    None => !read_endpoint_mute(vol)?,
                };
                let mute_flag: BOOL = if target { 1 } else { 0 };
                // SAFETY: `vol` is a valid `IAudioEndpointVolume` and `&GUID_NULL` lives for the call.
                let hr = unsafe { (vol.vtbl().set_mute)(vol.as_raw(), mute_flag, &GUID_NULL) };
                check_hr(hr, "IAudioEndpointVolume::SetMute")?;
                read_endpoint_volume_info(vol)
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
