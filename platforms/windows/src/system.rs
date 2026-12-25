//! Native Windows system controls (Core Audio volume/mute, WMI/DDC brightness, media keys, battery).

mod windows_impl {
    use std::ptr::{null, null_mut};

    use anyhow::{Context, Result, bail};
    use windows::Win32::Foundation::{
        RPC_E_CHANGED_MODE as WIN_RPC_E_CHANGED_MODE, RPC_E_TOO_LATE, S_FALSE as WIN_S_FALSE,
        S_OK as WIN_S_OK,
    };
    use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
    use windows::Win32::Media::Audio::{
        IMMDeviceEnumerator, MMDeviceEnumerator, eMultimedia, eRender,
    };
    use windows::Win32::System::Com::{
        CLSCTX_ALL, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
        CoCreateInstance as WinCoCreateInstance, CoInitializeEx as WinCoInitializeEx,
        CoInitializeSecurity, CoSetProxyBlanket, CoUninitialize as WinCoUninitialize, EOAC_NONE,
        RPC_C_AUTHN_LEVEL_CALL, RPC_C_AUTHN_LEVEL_DEFAULT, RPC_C_IMP_LEVEL_IMPERSONATE,
    };
    use windows::Win32::System::Variant::{VARIANT, VT_UI1};
    use windows::Win32::System::Wmi::{
        IWbemClassObject, IWbemLocator, IWbemServices, WBEM_FLAG_FORWARD_ONLY,
        WBEM_FLAG_RETURN_IMMEDIATELY, WBEM_FLAG_RETURN_WBEM_COMPLETE, WbemLocator,
    };
    use windows::core::{BSTR, w};
    use windows_sys::Win32::Devices::Display::{
        DestroyPhysicalMonitors, GetMonitorBrightness, GetNumberOfPhysicalMonitorsFromHMONITOR,
        GetPhysicalMonitorsFromHMONITOR, PHYSICAL_MONITOR, SetMonitorBrightness,
    };
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::Graphics::Gdi::{MONITOR_DEFAULTTOPRIMARY, MonitorFromPoint};
    use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};

    use platform_desktop_common::system_math::{
        percent_to_raw_range, percent_to_scalar, raw_range_to_percent, scalar_to_percent,
    };
    use platform_ports::{
        BatteryInfo, BrightnessInfo, MediaAction, SystemControlPort, SystemStatus, VolumeInfo,
    };
    use crate::input::WindowsKeyboard;
    use platform_ports::{KeyCode, KeyCombo, KeyboardPort};

    const WMI_NEXT_TIMEOUT_MS: i32 = 3_000;
    const RPC_C_AUTHN_WINNT: u32 = 10;
    const RPC_C_AUTHZ_NONE: u32 = 0;

    fn with_default_audio_endpoint<T>(
        f: impl FnOnce(&IAudioEndpointVolume) -> Result<T>,
    ) -> Result<T> {
        let _com = MtaComGuard::init_mta()?;

        // SAFETY: COM MTA is initialized on this thread; creates the system MMDeviceEnumerator.
        let enumerator: IMMDeviceEnumerator = unsafe {
            WinCoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                .context("CoCreateInstance(MMDeviceEnumerator) failed")?
        };
        // SAFETY: `enumerator` is a valid `IMMDeviceEnumerator`.
        let device = unsafe {
            enumerator
                .GetDefaultAudioEndpoint(eRender, eMultimedia)
                .context("IMMDeviceEnumerator::GetDefaultAudioEndpoint failed")?
        };
        // SAFETY: `device` is a valid `IMMDevice` and `IAudioEndpointVolume` matches its IID.
        let volume = unsafe {
            device
                .Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None)
                .context("IMMDevice::Activate(IAudioEndpointVolume) failed")?
        };

        f(&volume)
    }

    fn read_endpoint_mute(vol: &IAudioEndpointVolume) -> Result<bool> {
        // SAFETY: `vol` is a valid `IAudioEndpointVolume`.
        let muted = unsafe { vol.GetMute().context("IAudioEndpointVolume::GetMute failed")? };
        Ok(muted.as_bool())
    }

    fn read_endpoint_volume_info(vol: &IAudioEndpointVolume) -> Result<VolumeInfo> {
        // SAFETY: `vol` is a valid `IAudioEndpointVolume`.
        let scalar = unsafe {
            vol.GetMasterVolumeLevelScalar()
                .context("IAudioEndpointVolume::GetMasterVolumeLevelScalar failed")?
        };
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

    fn query_wmi_brightness(services: &IWbemServices, wql: &str) -> Result<Option<u8>> {
        // SAFETY: `services` is a valid, secured `IWbemServices` connected to `ROOT\WMI`.
        let enumerator = unsafe {
            services
                .ExecQuery(
                    &BSTR::from("WQL"),
                    &BSTR::from(wql),
                    WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
                    None,
                )
                .with_context(|| format!("WMI ExecQuery({wql}) failed"))?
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
            return Ok(None);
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

        // SAFETY: Reading the `vt` discriminant and `bVal` only when `vt == VT_UI1`.
        let percent = if unsafe { val.Anonymous.Anonymous.vt == VT_UI1 } {
            unsafe { val.Anonymous.Anonymous.Anonymous.bVal }.min(100)
        } else if let Ok(v) = u16::try_from(&val) {
            v.min(100) as u8
        } else if let Ok(v) = u32::try_from(&val) {
            v.min(100) as u8
        } else if let Ok(v) = i32::try_from(&val) {
            v.clamp(0, 100) as u8
        } else {
            bail!("WMI CurrentBrightness variant could not be converted to a percentage");
        };

        Ok(Some(percent))
    }

    fn get_brightness_wmi() -> Result<BrightnessInfo> {
        run_wmi_on_mta_thread(|services| {
            let percent = match query_wmi_brightness(
                services,
                "SELECT CurrentBrightness FROM WmiMonitorBrightness WHERE Active = true",
            )? {
                Some(p) => p,
                None => query_wmi_brightness(
                    services,
                    "SELECT CurrentBrightness FROM WmiMonitorBrightness",
                )?
                .context("No WMI brightness device found")?,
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
                    .Put(w!("Timeout"), 0, &VARIANT::from(0i32), 0)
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
            match get_brightness_wmi() {
                Ok(info) => Ok(info),
                Err(wmi_err) => get_brightness_dxva2().map_err(|dxva_err| {
                    anyhow::anyhow!("wmi failed: {wmi_err}; dxva2 failed: {dxva_err}")
                }),
            }
        }

        fn set_brightness(&self, percent: u8) -> Result<BrightnessInfo> {
            let pct = percent.min(100);
            match set_brightness_wmi(pct) {
                Ok(info) => Ok(info),
                Err(wmi_err) => set_brightness_dxva2(pct).map_err(|dxva_err| {
                    anyhow::anyhow!("wmi failed: {wmi_err}; dxva2 failed: {dxva_err}")
                }),
            }
        }

        fn get_volume(&self) -> Result<VolumeInfo> {
            with_default_audio_endpoint(read_endpoint_volume_info)
        }

        fn set_volume(&self, percent: u8) -> Result<VolumeInfo> {
            let scalar = percent_to_scalar(percent);
            with_default_audio_endpoint(|vol| {
                // SAFETY: `vol` is a valid `IAudioEndpointVolume`; null event context is allowed.
                unsafe {
                    vol.SetMasterVolumeLevelScalar(scalar, null())
                        .context("IAudioEndpointVolume::SetMasterVolumeLevelScalar failed")?;
                }
                read_endpoint_volume_info(vol)
            })
        }

        fn set_mute(&self, muted: Option<bool>) -> Result<VolumeInfo> {
            with_default_audio_endpoint(|vol| {
                let target = match muted {
                    Some(m) => m,
                    None => !read_endpoint_mute(vol)?,
                };
                // SAFETY: `vol` is a valid `IAudioEndpointVolume`; null event context is allowed.
                unsafe {
                    vol.SetMute(target, null())
                        .context("IAudioEndpointVolume::SetMute failed")?;
                }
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
                connectivity: None,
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


pub use windows_impl::WindowsSystemControl;
