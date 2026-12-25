use std::sync::Arc;

use agent_tools::{CommonToolPorts, GroundingPoint, GroundingResult, ScreenGrounder};
use anyhow::{Context, Result, bail};
use bytes::Bytes;
use live_session::normalize_video_mime_type;
use live_session::tool::BoxFuture;
use platform_ports::{
    BrightnessInfo, ClickNodeResult, ClickNodeTarget, ClipboardPort, DeviceControlPort,
    DeviceNavAction, InstalledAppInfo, LaunchedAppInfo, MediaAction, MouseButton, NormalizedPoint,
    PasteShortcut, PointerPort, ScreenSnapshot, ScreenSnapshotPort, ScrollDirection,
    SettingsTarget, SystemControlPort, SystemStatus, TextTyper, TypeTextResult, UiTreeSnapshot,
    VolumeInfo, validate_printable_text, validate_scroll_ticks,
};

use crate::ffi::AndroidHostCallback;

pub struct AndroidPlatformAdapter {
    host: Arc<dyn AndroidHostCallback>,
}

impl AndroidPlatformAdapter {
    pub fn new(host: Arc<dyn AndroidHostCallback>) -> Self {
        Self { host }
    }
}

impl PointerPort for AndroidPlatformAdapter {
    fn click(&self, point: NormalizedPoint, button: MouseButton, double_click: bool) -> Result<()> {
        self.host
            .tap(
                point.x,
                point.y,
                button.canonical_name().to_string(),
                double_click,
            )
            .map_err(Into::into)
    }

    fn scroll(
        &self,
        point: Option<NormalizedPoint>,
        direction: ScrollDirection,
        ticks: u32,
    ) -> Result<()> {
        let ticks = validate_scroll_ticks(ticks)?;
        self.host
            .scroll(
                point.map(|p| p.x),
                point.map(|p| p.y),
                direction.canonical_name().to_string(),
                ticks,
            )
            .map_err(Into::into)
    }

    fn drag(&self, from: NormalizedPoint, to: NormalizedPoint, _button: MouseButton) -> Result<()> {
        self.host
            .drag(from.x, from.y, to.x, to.y)
            .map_err(Into::into)
    }
}

impl ScreenSnapshotPort for AndroidPlatformAdapter {
    fn capture_snapshot(&self, max_dimension: u32, jpeg_quality: u8) -> Result<ScreenSnapshot> {
        if max_dimension == 0 {
            bail!("max_dimension must be greater than zero");
        }
        let resp = self
            .host
            .capture_snapshot(max_dimension, jpeg_quality)?;
        let mime_type = normalize_video_mime_type(&resp.mime_type)
            .ok_or_else(|| anyhow::anyhow!("unsupported snapshot mime type: {}", resp.mime_type))?;
        if resp.jpeg_bytes.is_empty() {
            bail!("snapshot image data must not be empty");
        }
        if resp.width == 0 || resp.height == 0 {
            bail!(
                "snapshot dimensions must be non-zero (got {}x{})",
                resp.width,
                resp.height
            );
        }
        Ok(ScreenSnapshot {
            mime_type,
            data: Bytes::from(resp.jpeg_bytes),
            width: resp.width,
            height: resp.height,
            source_width: resp.source_width,
            source_height: resp.source_height,
        })
    }
}

impl TextTyper for AndroidPlatformAdapter {
    fn type_text(&self, text: &str, _paste_shortcut: PasteShortcut) -> Result<TypeTextResult> {
        let chars_typed = validate_printable_text(text)?;
        self.host.type_text(text.to_string())?;
        Ok(TypeTextResult { chars_typed })
    }
}

impl ClipboardPort for AndroidPlatformAdapter {
    fn get_text(&self) -> Result<Option<String>> {
        self.host.clipboard_get().map_err(Into::into)
    }

    fn set_text(&self, text: &str) -> Result<()> {
        self.host
            .clipboard_set(text.to_string())
            .map_err(Into::into)
    }

    fn clear(&self) -> Result<()> {
        self.host.clipboard_clear().map_err(Into::into)
    }
}

impl SystemControlPort for AndroidPlatformAdapter {
    fn get_brightness(&self) -> Result<BrightnessInfo> {
        self.host.get_brightness().map(Into::into).map_err(Into::into)
    }

    fn set_brightness(&self, percent: u8) -> Result<BrightnessInfo> {
        self.host
            .set_brightness(percent.min(100))
            .map(Into::into)
            .map_err(Into::into)
    }

    fn get_volume(&self) -> Result<VolumeInfo> {
        self.host.get_volume().map(Into::into).map_err(Into::into)
    }

    fn set_volume(&self, percent: u8) -> Result<VolumeInfo> {
        self.host
            .set_volume(percent.min(100))
            .map(Into::into)
            .map_err(Into::into)
    }

    fn set_mute(&self, muted: Option<bool>) -> Result<VolumeInfo> {
        self.host
            .set_mute(muted)
            .map(Into::into)
            .map_err(Into::into)
    }

    fn media_action(&self, action: MediaAction) -> Result<()> {
        self.host
            .media_action(action.canonical_name().to_string())
            .map_err(Into::into)
    }

    fn get_system_status(&self) -> Result<SystemStatus> {
        self.host
            .get_system_status()
            .map(Into::into)
            .map_err(Into::into)
    }
}

impl DeviceControlPort for AndroidPlatformAdapter {
    fn navigate(&self, action: DeviceNavAction) -> Result<()> {
        self.host
            .device_navigate(action.canonical_name().to_string())
            .map_err(Into::into)
    }

    fn open_app(&self, query: &str) -> Result<LaunchedAppInfo> {
        self.host
            .device_open_app(query.to_string())
            .map(Into::into)
            .map_err(Into::into)
    }

    fn list_apps(&self, filter: Option<&str>, limit: usize) -> Result<Vec<InstalledAppInfo>> {
        let apps = self
            .host
            .device_list_apps(filter.map(str::to_string), limit as u32)?;
        Ok(apps.into_iter().map(Into::into).collect())
    }

    fn open_settings(&self, target: SettingsTarget) -> Result<()> {
        self.host
            .device_open_settings(target.canonical_name().to_string())
            .map_err(Into::into)
    }

    fn inspect_ui(&self, query: Option<&str>, max_nodes: usize) -> Result<UiTreeSnapshot> {
        self.host
            .device_inspect_ui(query.map(str::to_string), max_nodes as u32)
            .map(Into::into)
            .map_err(Into::into)
    }

    fn click_node(&self, target: &ClickNodeTarget) -> Result<ClickNodeResult> {
        self.host
            .device_click_node(
                target.snapshot_id,
                target.node_id,
                target.query.clone(),
                target.long_click,
            )
            .map(Into::into)
            .map_err(Into::into)
    }
}

impl ScreenGrounder for AndroidPlatformAdapter {
    fn locate<'a>(
        &'a self,
        target: &'a str,
        context: Option<&'a str>,
        snapshot: &'a ScreenSnapshot,
    ) -> BoxFuture<'a, Result<GroundingResult>> {
        Box::pin(async move {
            let trimmed_target = target.trim();
            if trimmed_target.is_empty() {
                bail!("grounding target must not be empty");
            }
            if snapshot.data.is_empty() {
                bail!("grounding snapshot image data must not be empty");
            }

            let target_owned = trimmed_target.to_string();
            let context_owned = context
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let mime = snapshot.mime_type.to_string();
            let image_bytes = snapshot.data.to_vec();
            let width = snapshot.width;
            let height = snapshot.height;
            let host = Arc::clone(&self.host);

            let resp = tokio::task::spawn_blocking(move || {
                host.ground_screen(target_owned, context_owned, mime, image_bytes, width, height)
            })
            .await
            .context("grounding task panicked or was cancelled")??;

            if !resp.found {
                return Ok(GroundingResult {
                    found: false,
                    point: None,
                    reason: resp.raw_response,
                });
            }

            let (Some(x), Some(y)) = (resp.x, resp.y) else {
                bail!("ground_screen returned found=true without coordinates");
            };
            let point = NormalizedPoint::new(x, y)?;
            Ok(GroundingResult {
                found: true,
                point: Some(GroundingPoint {
                    x: point.x,
                    y: point.y,
                }),
                reason: resp.raw_response,
            })
        })
    }
}

pub struct AndroidPorts {
    pub common: CommonToolPorts,
    pub device_control: Arc<dyn DeviceControlPort>,
}

pub fn build_platform_ports(host: Arc<dyn AndroidHostCallback>, enable_local_vlm: bool) -> AndroidPorts {
    let adapter = Arc::new(AndroidPlatformAdapter::new(host));
    AndroidPorts {
        common: CommonToolPorts {
            typer: Some(Arc::clone(&adapter) as Arc<dyn TextTyper>),
            clipboard: Some(Arc::clone(&adapter) as Arc<dyn ClipboardPort>),
            pointer: Some(Arc::clone(&adapter) as Arc<dyn PointerPort>),
            snapshot: Some(Arc::clone(&adapter) as Arc<dyn ScreenSnapshotPort>),
            system_control: Some(Arc::clone(&adapter) as Arc<dyn SystemControlPort>),
            grounder: if enable_local_vlm {
                Some(Arc::clone(&adapter) as Arc<dyn ScreenGrounder>)
            } else {
                None
            },
        },
        device_control: adapter as Arc<dyn DeviceControlPort>,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use crate::ffi::*;

    use super::*;

    struct MockHost {
        calls: Mutex<Vec<String>>,
    }

    impl MockHost {
        fn new() -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
            }
        }
        fn calls(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl AndroidHostCallback for MockHost {
        fn tap(&self, _x: f64, _y: f64, _button: String, _double_click: bool) -> Result<(), BridgeError> {
            self.calls.lock().unwrap().push("tap".to_string());
            Ok(())
        }
        fn scroll(&self, _x: Option<f64>, _y: Option<f64>, _direction: String, _ticks: u32) -> Result<(), BridgeError> {
            self.calls.lock().unwrap().push("scroll".to_string());
            Ok(())
        }
        fn drag(&self, _fx: f64, _fy: f64, _tx: f64, _ty: f64) -> Result<(), BridgeError> {
            self.calls.lock().unwrap().push("drag".to_string());
            Ok(())
        }
        fn capture_snapshot(&self, _max_dim: u32, _q: u8) -> Result<AndroidSnapshotData, BridgeError> {
            self.calls.lock().unwrap().push("capture_snapshot".to_string());
            Ok(AndroidSnapshotData {
                mime_type: " IMAGE/JPEG ".to_string(),
                jpeg_bytes: b"raw-jpeg".to_vec(),
                width: 640,
                height: 1280,
                source_width: 1080,
                source_height: 2160,
            })
        }
        fn ground_screen(
            &self,
            target: String,
            _context: Option<String>,
            _mime_type: String,
            image_bytes: Vec<u8>,
            _width: u32,
            _height: u32,
        ) -> Result<AndroidGroundingResult, BridgeError> {
            assert_eq!(image_bytes, b"raw-jpeg");
            self.calls.lock().unwrap().push(format!("ground:{target}"));
            Ok(AndroidGroundingResult {
                found: true,
                x: Some(0.25),
                y: Some(0.75),
                raw_response: Some("ok".to_string()),
            })
        }
        fn type_text(&self, _text: String) -> Result<(), BridgeError> {
            self.calls.lock().unwrap().push("type_text".to_string());
            Ok(())
        }
        fn clipboard_get(&self) -> Result<Option<String>, BridgeError> {
            Ok(Some("hello".to_string()))
        }
        fn clipboard_set(&self, _text: String) -> Result<(), BridgeError> {
            Ok(())
        }
        fn clipboard_clear(&self) -> Result<(), BridgeError> {
            Ok(())
        }
        fn get_brightness(&self) -> Result<AndroidBrightnessInfo, BridgeError> {
            Ok(AndroidBrightnessInfo { percent: 50, backend: "android".to_string() })
        }
        fn set_brightness(&self, percent: u8) -> Result<AndroidBrightnessInfo, BridgeError> {
            Ok(AndroidBrightnessInfo { percent, backend: "android".to_string() })
        }
        fn get_volume(&self) -> Result<AndroidVolumeInfo, BridgeError> {
            Ok(AndroidVolumeInfo { percent: 40, muted: false, backend: "android".to_string() })
        }
        fn set_volume(&self, percent: u8) -> Result<AndroidVolumeInfo, BridgeError> {
            Ok(AndroidVolumeInfo { percent, muted: false, backend: "android".to_string() })
        }
        fn set_mute(&self, muted: Option<bool>) -> Result<AndroidVolumeInfo, BridgeError> {
            Ok(AndroidVolumeInfo { percent: 40, muted: muted.unwrap_or(true), backend: "android".to_string() })
        }
        fn media_action(&self, _action: String) -> Result<(), BridgeError> {
            Ok(())
        }
        fn get_system_status(&self) -> Result<AndroidSystemStatus, BridgeError> {
            Ok(AndroidSystemStatus {
                os: "android".to_string(),
                desktop: None,
                brightness: None,
                volume: None,
                battery: Some(AndroidBatteryInfo { percent: 88, status: "Discharging".to_string() }),
                connectivity: None,
            })
        }
        fn device_navigate(&self, _action: String) -> Result<(), BridgeError> {
            Ok(())
        }
        fn device_open_app(&self, query: String) -> Result<AndroidLaunchedAppInfo, BridgeError> {
            Ok(AndroidLaunchedAppInfo { package_name: "com.example".to_string(), label: query })
        }
        fn device_list_apps(&self, _filter: Option<String>, _limit: u32) -> Result<Vec<AndroidInstalledAppInfo>, BridgeError> {
            Ok(vec![])
        }
        fn device_open_settings(&self, _target: String) -> Result<(), BridgeError> {
            Ok(())
        }
        fn device_inspect_ui(&self, _query: Option<String>, _max_nodes: u32) -> Result<AndroidUiTreeSnapshot, BridgeError> {
            Ok(AndroidUiTreeSnapshot {
                snapshot_id: 1,
                package_name: None,
                window_count: 1,
                total_nodes: 0,
                truncated: false,
                nodes: vec![],
            })
        }
        fn device_click_node(&self, _sid: Option<u64>, node_id: Option<u32>, _q: Option<String>, _lc: bool) -> Result<AndroidClickNodeResult, BridgeError> {
            Ok(AndroidClickNodeResult {
                method: "accessibility".to_string(),
                node_id,
                label: None,
                center_x: 0.5,
                center_y: 0.5,
            })
        }
        fn on_event(&self, _event: AndroidBridgeEvent) {}
    }

    #[tokio::test]
    async fn snapshot_and_grounding_pass_raw_bytes_without_base64() {
        let host = Arc::new(MockHost::new());
        let adapter = AndroidPlatformAdapter::new(Arc::clone(&host) as Arc<dyn AndroidHostCallback>);

        let p = NormalizedPoint::new(0.2, 0.4).unwrap();
        adapter.click(p, MouseButton::Left, false).unwrap();
        let snap = adapter.capture_snapshot(768, 70).unwrap();
        assert_eq!(snap.mime_type, "image/jpeg");
        assert_eq!(snap.data.as_ref(), b"raw-jpeg");

        let grounded = adapter.locate("OK", None, &snap).await.unwrap();
        assert!(grounded.found);
        assert_eq!(grounded.point, Some(GroundingPoint { x: 0.25, y: 0.75 }));
        assert_eq!(host.calls(), vec!["tap", "capture_snapshot", "ground:OK"]);
    }
}
