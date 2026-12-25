use std::sync::{Arc, Mutex};

use agent_tools::{CommonToolPorts, GroundingPoint, GroundingResult, ScreenGrounder};
use anyhow::{Context, Result, bail};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use bytes::Bytes;
use platform_ports::{
    BrightnessInfo, ClickNodeResult, ClickNodeTarget, ClipboardPort, DeviceControlPort,
    DeviceNavAction, InstalledAppInfo, LaunchedAppInfo, MediaAction,
    MouseButton, NormalizedPoint, PasteShortcut, PointerPort, ScreenSnapshot, ScreenSnapshotPort,
    ScrollDirection, SettingsTarget, SystemControlPort, SystemStatus, TextTyper, TypeTextResult,
    UiTreeSnapshot, VolumeInfo, validate_printable_text, validate_scroll_ticks,
};
use live_session::normalize_video_mime_type;
use live_session::tool::BoxFuture;
use serde::de::DeserializeOwned;

use crate::protocol::{
    ClipboardGetData, GroundScreenResponseData, HostRequest, HostResponse, ListAppsData,
    SnapshotResponseData,
};

pub trait HostBridge: Send + Sync {
    fn invoke(&self, request_json: &str) -> Result<String>;
    fn emit_event(&self, event_json: &str);
}

fn invoke_host_raw(host: &dyn HostBridge, req: &HostRequest) -> Result<serde_json::Value> {
    let req_json =
        serde_json::to_string(req).context("failed to serialize Android HostRequest")?;
    let resp_json = host.invoke(&req_json)?;
    let resp: HostResponse =
        serde_json::from_str(&resp_json).context("malformed JSON from Android HostBridge")?;
    resp.into_result()
}

fn invoke_host<T: DeserializeOwned>(host: &dyn HostBridge, req: &HostRequest) -> Result<T> {
    let data = invoke_host_raw(host, req)?;
    serde_json::from_value(data).context("failed to deserialize Android HostResponse data")
}

pub struct AndroidPlatformAdapter {
    host: Arc<dyn HostBridge>,
    last_snapshot: Mutex<Option<(u64, Bytes)>>,
}

impl AndroidPlatformAdapter {
    pub fn new(host: Arc<dyn HostBridge>) -> Self {
        Self {
            host,
            last_snapshot: Mutex::new(None),
        }
    }

    fn call_raw(&self, req: &HostRequest) -> Result<serde_json::Value> {
        invoke_host_raw(self.host.as_ref(), req)
    }

    fn call<T: DeserializeOwned>(&self, req: &HostRequest) -> Result<T> {
        invoke_host(self.host.as_ref(), req)
    }

    fn call_unit(&self, req: &HostRequest) -> Result<()> {
        let _ = self.call_raw(req)?;
        Ok(())
    }
}

impl PointerPort for AndroidPlatformAdapter {
    fn click(&self, point: NormalizedPoint, button: MouseButton, double_click: bool) -> Result<()> {
        self.call_unit(&HostRequest::Tap {
            x: point.x,
            y: point.y,
            button: button.canonical_name().to_string(),
            double_click,
        })
    }

    fn scroll(
        &self,
        point: Option<NormalizedPoint>,
        direction: ScrollDirection,
        ticks: u32,
    ) -> Result<()> {
        let ticks = validate_scroll_ticks(ticks)?;
        self.call_unit(&HostRequest::Scroll {
            x: point.map(|p| p.x),
            y: point.map(|p| p.y),
            direction: direction.canonical_name().to_string(),
            ticks,
        })
    }

    fn drag(&self, from: NormalizedPoint, to: NormalizedPoint, _button: MouseButton) -> Result<()> {
        self.call_unit(&HostRequest::Drag {
            from_x: from.x,
            from_y: from.y,
            to_x: to.x,
            to_y: to.y,
        })
    }
}

impl ScreenSnapshotPort for AndroidPlatformAdapter {
    fn capture_snapshot(&self, max_dimension: u32, jpeg_quality: u8) -> Result<ScreenSnapshot> {
        if max_dimension == 0 {
            bail!("max_dimension must be greater than zero");
        }
        let resp: SnapshotResponseData = self.call(&HostRequest::CaptureSnapshot {
            max_dimension,
            jpeg_quality,
        })?;
        let mime_type = normalize_video_mime_type(&resp.mime_type)
            .ok_or_else(|| anyhow::anyhow!("unsupported snapshot mime type: {}", resp.mime_type))?;
        let data = BASE64_STANDARD
            .decode(resp.data_base64.as_bytes())
            .context("invalid base64 in snapshot response")?;
        if data.is_empty() {
            bail!("snapshot image data must not be empty");
        }
        if resp.width == 0 || resp.height == 0 {
            bail!(
                "snapshot dimensions must be non-zero (got {}x{})",
                resp.width,
                resp.height
            );
        }
        let bytes = Bytes::from(data);
        {
            let mut guard = self
                .last_snapshot
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(id) = resp.snapshot_id {
                *guard = Some((id, bytes.clone()));
            } else {
                *guard = None;
            }
        }
        Ok(ScreenSnapshot {
            mime_type,
            data: bytes,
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
        self.call_unit(&HostRequest::TypeText {
            text: text.to_string(),
        })?;
        Ok(TypeTextResult { chars_typed })
    }
}

impl ClipboardPort for AndroidPlatformAdapter {
    fn get_text(&self) -> Result<Option<String>> {
        let data: ClipboardGetData = self.call(&HostRequest::ClipboardGet)?;
        Ok(data.text)
    }

    fn set_text(&self, text: &str) -> Result<()> {
        self.call_unit(&HostRequest::ClipboardSet {
            text: text.to_string(),
        })
    }

    fn clear(&self) -> Result<()> {
        self.call_unit(&HostRequest::ClipboardClear)
    }
}

impl SystemControlPort for AndroidPlatformAdapter {
    fn get_brightness(&self) -> Result<BrightnessInfo> {
        self.call(&HostRequest::GetBrightness)
    }

    fn set_brightness(&self, percent: u8) -> Result<BrightnessInfo> {
        self.call(&HostRequest::SetBrightness {
            percent: percent.min(100),
        })
    }

    fn get_volume(&self) -> Result<VolumeInfo> {
        self.call(&HostRequest::GetVolume)
    }

    fn set_volume(&self, percent: u8) -> Result<VolumeInfo> {
        self.call(&HostRequest::SetVolume {
            percent: percent.min(100),
        })
    }

    fn set_mute(&self, muted: Option<bool>) -> Result<VolumeInfo> {
        self.call(&HostRequest::SetMute { muted })
    }

    fn media_action(&self, action: MediaAction) -> Result<()> {
        self.call_unit(&HostRequest::MediaAction {
            action: action.canonical_name().to_string(),
        })
    }

    fn get_system_status(&self) -> Result<SystemStatus> {
        self.call(&HostRequest::GetSystemStatus)
    }
}

impl DeviceControlPort for AndroidPlatformAdapter {
    fn navigate(&self, action: DeviceNavAction) -> Result<()> {
        self.call_unit(&HostRequest::DeviceNavigate {
            action: action.canonical_name().to_string(),
        })
    }

    fn open_app(&self, query: &str) -> Result<LaunchedAppInfo> {
        self.call(&HostRequest::DeviceOpenApp {
            query: query.to_string(),
        })
    }

    fn list_apps(&self, filter: Option<&str>, limit: usize) -> Result<Vec<InstalledAppInfo>> {
        let data: ListAppsData = self.call(&HostRequest::DeviceListApps {
            filter: filter.map(str::to_string),
            limit,
        })?;
        Ok(data.apps)
    }

    fn open_settings(&self, target: SettingsTarget) -> Result<()> {
        self.call_unit(&HostRequest::DeviceOpenSettings {
            target: target.canonical_name().to_string(),
        })
    }

    fn inspect_ui(&self, query: Option<&str>, max_nodes: usize) -> Result<UiTreeSnapshot> {
        self.call(&HostRequest::DeviceInspectUi {
            query: query.map(str::to_string),
            max_nodes,
        })
    }

    fn click_node(&self, target: &ClickNodeTarget) -> Result<ClickNodeResult> {
        self.call(&HostRequest::DeviceClickNode {
            snapshot_id: target.snapshot_id,
            node_id: target.node_id,
            query: target.query.clone(),
            long_click: target.long_click,
        })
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

            let cached_id = {
                let guard = self
                    .last_snapshot
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                guard.as_ref().and_then(|(id, cached)| {
                    if cached.as_ptr() == snapshot.data.as_ptr()
                        && cached.len() == snapshot.data.len()
                    {
                        Some(*id)
                    } else {
                        None
                    }
                })
            };
            let (snapshot_id, image_base64) = match cached_id {
                Some(id) => (Some(id), None),
                None => (None, Some(BASE64_STANDARD.encode(snapshot.data.as_ref()))),
            };
            let req = HostRequest::GroundScreen {
                target: trimmed_target.to_string(),
                context: context
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string),
                mime_type: snapshot.mime_type.to_string(),
                snapshot_id,
                image_base64,
                width: snapshot.width,
                height: snapshot.height,
            };

            let host = Arc::clone(&self.host);
            let resp: GroundScreenResponseData =
                tokio::task::spawn_blocking(move || invoke_host(host.as_ref(), &req))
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

pub fn build_platform_ports(host: Arc<dyn HostBridge>, enable_local_vlm: bool) -> AndroidPorts {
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
    use std::collections::VecDeque;
    use std::sync::Mutex;

    use serde_json::json;

    use super::*;

    struct MockHost {
        requests: Mutex<Vec<HostRequest>>,
        responses: Mutex<VecDeque<Result<String>>>,
    }

    impl MockHost {
        fn new(responses: Vec<Result<String>>) -> Self {
            Self {
                requests: Mutex::new(Vec::new()),
                responses: Mutex::new(VecDeque::from(responses)),
            }
        }

        fn take_requests(&self) -> Vec<HostRequest> {
            std::mem::take(&mut *self.requests.lock().unwrap())
        }
    }

    impl HostBridge for MockHost {
        fn invoke(&self, request_json: &str) -> Result<String> {
            let req: HostRequest = serde_json::from_str(request_json)?;
            self.requests.lock().unwrap().push(req);
            self.responses
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| Ok(r#"{"ok":true,"data":{}}"#.to_string()))
        }

        fn emit_event(&self, _event_json: &str) {}
    }

    #[test]
    fn pointer_snapshot_typing_keyboard_and_clipboard_ports() {
        let img_b64 = BASE64_STANDARD.encode(b"jpeg-bytes");
        let host = Arc::new(MockHost::new(vec![
            Ok(r#"{"ok":true}"#.to_string()),
            Ok(r#"{"ok":true}"#.to_string()),
            Ok(r#"{"ok":true}"#.to_string()),
            Ok(json!({
                "ok": true,
                "data": {
                    "mime_type": " IMAGE/JPEG ",
                    "data_base64": img_b64,
                    "width": 640,
                    "height": 1280,
                    "source_width": 1080,
                    "source_height": 2160
                }
            })
            .to_string()),
            Ok(r#"{"ok":true}"#.to_string()),
            Ok(json!({ "ok": true, "data": { "text": "hello" } }).to_string()),
            Ok(r#"{"ok":true}"#.to_string()),
            Ok(r#"{"ok":true}"#.to_string()),
        ]));

        let adapter = AndroidPlatformAdapter::new(Arc::clone(&host) as Arc<dyn HostBridge>);

        let p1 = NormalizedPoint::new(0.2, 0.4).unwrap();
        let p2 = NormalizedPoint::new(0.8, 0.6).unwrap();
        adapter.click(p1, MouseButton::Left, true).unwrap();
        adapter
            .scroll(Some(p1), ScrollDirection::Down, 3)
            .unwrap();
        adapter.drag(p1, p2, MouseButton::Right).unwrap();

        let snap = adapter.capture_snapshot(1280, 85).unwrap();
        assert_eq!(snap.mime_type, "image/jpeg");
        assert_eq!(snap.data.as_ref(), b"jpeg-bytes");
        assert_eq!(snap.width, 640);
        assert_eq!(snap.height, 1280);
        assert_eq!(snap.source_width, 1080);
        assert_eq!(snap.source_height, 2160);

        let typed = adapter
            .type_text("Xin chào", PasteShortcut::CtrlV)
            .unwrap();
        assert_eq!(typed, TypeTextResult { chars_typed: 8 });

        assert_eq!(adapter.get_text().unwrap(), Some("hello".to_string()));
        adapter.set_text("world").unwrap();
        adapter.clear().unwrap();

        let reqs = host.take_requests();
        assert_eq!(reqs.len(), 8);
        assert_eq!(
            reqs[0],
            HostRequest::Tap {
                x: 0.2,
                y: 0.4,
                button: "left".to_string(),
                double_click: true,
            }
        );
        assert_eq!(
            reqs[1],
            HostRequest::Scroll {
                x: Some(0.2),
                y: Some(0.4),
                direction: "down".to_string(),
                ticks: 3,
            }
        );
        assert_eq!(
            reqs[2],
            HostRequest::Drag {
                from_x: 0.2,
                from_y: 0.4,
                to_x: 0.8,
                to_y: 0.6,
            }
        );
        assert_eq!(
            reqs[3],
            HostRequest::CaptureSnapshot {
                max_dimension: 1280,
                jpeg_quality: 85,
            }
        );
        assert_eq!(
            reqs[4],
            HostRequest::TypeText {
                text: "Xin chào".to_string(),
            }
        );
        assert_eq!(reqs[5], HostRequest::ClipboardGet);
        assert_eq!(
            reqs[6],
            HostRequest::ClipboardSet {
                text: "world".to_string(),
            }
        );
        assert_eq!(reqs[7], HostRequest::ClipboardClear);
    }

    #[test]
    fn system_and_device_control_ports() {
        let host = Arc::new(MockHost::new(vec![
            Ok(json!({ "ok": true, "data": { "percent": 50, "backend": "android" } }).to_string()),
            Ok(json!({ "ok": true, "data": { "percent": 100, "backend": "android" } }).to_string()),
            Ok(json!({ "ok": true, "data": { "percent": 30, "muted": false, "backend": "android" } }).to_string()),
            Ok(json!({ "ok": true, "data": { "percent": 100, "muted": false, "backend": "android" } }).to_string()),
            Ok(json!({ "ok": true, "data": { "percent": 30, "muted": true, "backend": "android" } }).to_string()),
            Ok(r#"{"ok":true}"#.to_string()),
            Ok(json!({
                "ok": true,
                "data": {
                    "os": "android",
                    "desktop": null,
                    "brightness": { "percent": 50, "backend": "android" },
                    "volume": { "percent": 30, "muted": false, "backend": "android" },
                    "battery": { "percent": 80, "status": "Charging" },
                    "connectivity": null
                }
            })
            .to_string()),
            Ok(r#"{"ok":true}"#.to_string()),
            Ok(json!({ "ok": true, "data": { "package_name": "com.android.settings", "label": "Settings" } }).to_string()),
            Ok(json!({ "ok": true, "data": { "apps": [{ "package_name": "com.android.settings", "label": "Settings" }] } }).to_string()),
            Ok(r#"{"ok":true}"#.to_string()),
            Ok(json!({
                "ok": true,
                "data": {
                    "snapshot_id": 12,
                    "package_name": "com.android.settings",
                    "window_count": 1,
                    "total_nodes": 5,
                    "truncated": false,
                    "nodes": [{
                        "id": 2,
                        "role": "switch",
                        "text": "Wi-Fi",
                        "clickable": true,
                        "long_clickable": false,
                        "editable": false,
                        "scrollable": false,
                        "checkable": true,
                        "checked": true,
                        "enabled": true,
                        "bounds": { "x": 0.7, "y": 0.2, "width": 0.2, "height": 0.05 }
                    }]
                }
            })
            .to_string()),
            Ok(json!({
                "ok": true,
                "data": {
                    "method": "accessibility_action",
                    "node_id": 2,
                    "label": "Wi-Fi",
                    "center_x": 0.8,
                    "center_y": 0.225
                }
            })
            .to_string()),
        ]));

        let adapter = AndroidPlatformAdapter::new(Arc::clone(&host) as Arc<dyn HostBridge>);

        assert_eq!(adapter.get_brightness().unwrap().percent, 50);
        assert_eq!(adapter.set_brightness(150).unwrap().percent, 100);
        assert_eq!(adapter.get_volume().unwrap().percent, 30);
        assert_eq!(adapter.set_volume(200).unwrap().percent, 100);
        assert!(adapter.set_mute(Some(true)).unwrap().muted);
        adapter.media_action(MediaAction::Next).unwrap();
        assert_eq!(adapter.get_system_status().unwrap().os, "android");

        adapter.navigate(DeviceNavAction::Home).unwrap();
        assert_eq!(
            adapter.open_app("Settings").unwrap().package_name,
            "com.android.settings"
        );
        assert_eq!(adapter.list_apps(Some("set"), 5).unwrap().len(), 1);
        adapter.open_settings(SettingsTarget::Wifi).unwrap();

        let tree = adapter.inspect_ui(Some("Wi-Fi"), 40).unwrap();
        assert_eq!(tree.snapshot_id, 12);
        assert_eq!(tree.nodes.len(), 1);
        assert_eq!(tree.nodes[0].id, 2);

        let clicked = adapter
            .click_node(&ClickNodeTarget {
                snapshot_id: Some(12),
                node_id: Some(2),
                query: None,
                long_click: false,
            })
            .unwrap();
        assert_eq!(clicked.method, "accessibility_action");
        assert_eq!(clicked.node_id, Some(2));

        let reqs = host.take_requests();
        assert_eq!(reqs[1], HostRequest::SetBrightness { percent: 100 });
        assert_eq!(reqs[3], HostRequest::SetVolume { percent: 100 });
        assert_eq!(
            reqs[10],
            HostRequest::DeviceOpenSettings {
                target: "wifi".to_string(),
            }
        );
        assert_eq!(
            reqs[11],
            HostRequest::DeviceInspectUi {
                query: Some("Wi-Fi".to_string()),
                max_nodes: 40,
            }
        );
        assert_eq!(
            reqs[12],
            HostRequest::DeviceClickNode {
                snapshot_id: Some(12),
                node_id: Some(2),
                query: None,
                long_click: false,
            }
        );
    }

    #[test]
    fn validation_skips_invoke_and_bad_responses_error() {
        let host = Arc::new(MockHost::new(vec![
            Ok("not json".to_string()),
            Ok(r#"{"ok":false,"error":"denied"}"#.to_string()),
            Ok(json!({
                "ok": true,
                "data": {
                    "mime_type": "image/gif",
                    "data_base64": BASE64_STANDARD.encode(b"x"),
                    "width": 10,
                    "height": 10,
                    "source_width": 10,
                    "source_height": 10
                }
            })
            .to_string()),
            Ok(json!({
                "ok": true,
                "data": {
                    "mime_type": "image/png",
                    "data_base64": "!!!not-base64!!!",
                    "width": 10,
                    "height": 10,
                    "source_width": 10,
                    "source_height": 10
                }
            })
            .to_string()),
            Ok(json!({
                "ok": true,
                "data": {
                    "mime_type": "image/png",
                    "data_base64": "",
                    "width": 10,
                    "height": 10,
                    "source_width": 10,
                    "source_height": 10
                }
            })
            .to_string()),
            Ok(json!({
                "ok": true,
                "data": {
                    "mime_type": "image/png",
                    "data_base64": BASE64_STANDARD.encode(b"x"),
                    "width": 0,
                    "height": 10,
                    "source_width": 10,
                    "source_height": 10
                }
            })
            .to_string()),
        ]));

        let adapter = AndroidPlatformAdapter::new(Arc::clone(&host) as Arc<dyn HostBridge>);

        // Local validation errors must NOT call host.invoke
        assert!(adapter.scroll(None, ScrollDirection::Up, 0).is_err());
        assert!(adapter.type_text("", PasteShortcut::CtrlV).is_err());
        assert!(adapter.type_text("a\nb", PasteShortcut::CtrlV).is_err());
        assert!(adapter.capture_snapshot(0, 80).is_err());
        assert!(host.take_requests().is_empty());

        // Malformed JSON and ok:false
        assert!(adapter.get_brightness().is_err());
        assert!(
            adapter
                .get_brightness()
                .unwrap_err()
                .to_string()
                .contains("denied")
        );

        // Snapshot rejections: unsupported MIME, bad base64, empty bytes, zero dimension
        assert!(adapter.capture_snapshot(1280, 80).is_err());
        assert!(adapter.capture_snapshot(1280, 80).is_err());
        assert!(adapter.capture_snapshot(1280, 80).is_err());
        assert!(adapter.capture_snapshot(1280, 80).is_err());
    }

    #[tokio::test]
    async fn screen_grounder_validates_coords_inputs_and_propagates_host_error() {
        let valid_snap = ScreenSnapshot {
            mime_type: "image/jpeg",
            data: Bytes::from_static(b"jpg-data"),
            width: 1080,
            height: 2400,
            source_width: 1080,
            source_height: 2400,
        };
        let empty_snap = ScreenSnapshot {
            mime_type: "image/jpeg",
            data: Bytes::new(),
            width: 1080,
            height: 2400,
            source_width: 1080,
            source_height: 2400,
        };

        let host = Arc::new(MockHost::new(vec![
            Ok(json!({
                "ok": true,
                "data": { "found": true, "x": 0.25, "y": 0.75, "raw_response": "<point>250 750</point>" }
            })
            .to_string()),
            Ok(json!({
                "ok": true,
                "data": { "found": false, "raw_response": "[]" }
            })
            .to_string()),
            Ok(json!({ "ok": true, "data": { "found": true } }).to_string()),
            Ok(json!({ "ok": true, "data": { "found": true, "x": 1.2, "y": 0.5 } }).to_string()),
            Ok(json!({ "ok": true, "data": { "found": true, "x": 0.5, "y": -0.1 } }).to_string()),
            Ok(json!({ "ok": false, "error": "model not downloaded" }).to_string()),
        ]));
        let adapter = AndroidPlatformAdapter::new(Arc::clone(&host) as Arc<dyn HostBridge>);

        // Local validation errors must NOT invoke host
        assert!(adapter.locate("   ", None, &valid_snap).await.is_err());
        assert!(adapter.locate("Submit", None, &empty_snap).await.is_err());
        assert!(host.take_requests().is_empty());

        // Valid grounding response
        let ok_res = adapter
            .locate("Submit", Some("footer"), &valid_snap)
            .await
            .unwrap();
        assert_eq!(
            ok_res,
            GroundingResult {
                found: true,
                point: Some(GroundingPoint { x: 0.25, y: 0.75 }),
                reason: Some("<point>250 750</point>".to_string()),
            }
        );

        let sent = host.take_requests();
        assert_eq!(
            sent,
            vec![HostRequest::GroundScreen {
                target: "Submit".to_string(),
                context: Some("footer".to_string()),
                mime_type: "image/jpeg".to_string(),
                snapshot_id: None,
                image_base64: Some(BASE64_STANDARD.encode(b"jpg-data")),
                width: 1080,
                height: 2400,
            }]
        );

        // Valid not-found grounding response
        let not_found_res = adapter.locate("Missing", None, &valid_snap).await.unwrap();
        assert_eq!(
            not_found_res,
            GroundingResult {
                found: false,
                point: None,
                reason: Some("[]".to_string()),
            }
        );

        // found=true without coordinates rejected
        assert!(adapter.locate("btn", None, &valid_snap).await.is_err());

        // Out-of-range coordinates rejected
        assert!(adapter.locate("btn", None, &valid_snap).await.is_err());
        assert!(adapter.locate("btn", None, &valid_snap).await.is_err());

        // Host error propagated cleanly
        let err = adapter
            .locate("btn", None, &valid_snap)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("model not downloaded"));
    }

    #[tokio::test]
    async fn screen_grounder_uses_snapshot_id_cache_and_falls_back_to_base64() {
        let img_b64 = BASE64_STANDARD.encode(b"cached-jpeg");
        let host = Arc::new(MockHost::new(vec![
            Ok(json!({
                "ok": true,
                "data": {
                    "snapshot_id": 77,
                    "mime_type": "image/jpeg",
                    "data_base64": img_b64,
                    "width": 540,
                    "height": 1200,
                    "source_width": 1080,
                    "source_height": 2400
                }
            })
            .to_string()),
            Ok(json!({
                "ok": true,
                "data": { "found": true, "x": 0.5, "y": 0.5, "raw_response": "[]" }
            })
            .to_string()),
            Ok(json!({
                "ok": true,
                "data": { "found": true, "x": 0.3, "y": 0.4, "raw_response": "[]" }
            })
            .to_string()),
            Ok(json!({
                "ok": true,
                "data": {
                    "mime_type": "image/jpeg",
                    "data_base64": img_b64,
                    "width": 540,
                    "height": 1200,
                    "source_width": 1080,
                    "source_height": 2400
                }
            })
            .to_string()),
            Ok(json!({
                "ok": true,
                "data": { "found": true, "x": 0.2, "y": 0.8, "raw_response": "[]" }
            })
            .to_string()),
        ]));

        let adapter = AndroidPlatformAdapter::new(Arc::clone(&host) as Arc<dyn HostBridge>);

        // Cache hit: snapshot_id returned by capture_snapshot, locate sends snapshot_id only
        let snap = adapter.capture_snapshot(1280, 80).unwrap();
        let _ = adapter.locate("OK", None, &snap).await.unwrap();

        // Uncached snapshot: falls back to image_base64
        let other = ScreenSnapshot {
            mime_type: "image/jpeg",
            data: Bytes::from_static(b"other-jpeg"),
            width: 540,
            height: 1200,
            source_width: 1080,
            source_height: 2400,
        };
        let _ = adapter.locate("Cancel", None, &other).await.unwrap();

        // Snapshot without snapshot_id clears cache
        let snap_no_id = adapter.capture_snapshot(1280, 80).unwrap();
        let _ = adapter.locate("Retry", None, &snap_no_id).await.unwrap();

        let reqs = host.take_requests();
        assert_eq!(
            reqs[1],
            HostRequest::GroundScreen {
                target: "OK".to_string(),
                context: None,
                mime_type: "image/jpeg".to_string(),
                snapshot_id: Some(77),
                image_base64: None,
                width: 540,
                height: 1200,
            }
        );
        assert_eq!(
            reqs[2],
            HostRequest::GroundScreen {
                target: "Cancel".to_string(),
                context: None,
                mime_type: "image/jpeg".to_string(),
                snapshot_id: None,
                image_base64: Some(BASE64_STANDARD.encode(b"other-jpeg")),
                width: 540,
                height: 1200,
            }
        );
        assert_eq!(
            reqs[4],
            HostRequest::GroundScreen {
                target: "Retry".to_string(),
                context: None,
                mime_type: "image/jpeg".to_string(),
                snapshot_id: None,
                image_base64: Some(img_b64),
                width: 540,
                height: 1200,
            }
        );
    }

    #[test]
    fn build_platform_ports_toggles_grounder_presence() {
        let host = Arc::new(MockHost::new(vec![])) as Arc<dyn HostBridge>;
        let without_vlm = build_platform_ports(Arc::clone(&host), false);
        assert!(without_vlm.common.grounder.is_none());

        let with_vlm = build_platform_ports(host, true);
        assert!(with_vlm.common.grounder.is_some());
    }
}
