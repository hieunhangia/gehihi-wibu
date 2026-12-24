use std::sync::Arc;

use serde_json::{Value, json};

use desktop_io::control::create_platform_system_control;
use platform_ports::{MediaAction, SystemControlPort};
use gemini_live::protocol::FunctionDeclaration;
use live_session::tool::{BoxFuture, Tool, ToolOutcome};

pub const SYSTEM_CONTROL_TOOL_NAME: &str = "system_control";
pub const SYSTEM_CONTROL_BUSY_STATUS_TEXT: &str = "Đang điều chỉnh hệ thống...";
pub const SYSTEM_CONTROL_ERROR_NOTICE_TEXT: &str =
    "Không thể điều chỉnh cài đặt hệ thống lúc này, trợ lý vẫn sẽ trả lời bạn.";

const SYSTEM_CONTROL_SYSTEM_INSTRUCTION: &str = "\
Prefer system_control for screen brightness, speaker volume, mute state, media playback controls, and quick system status/battery queries (get_status also reports connectivity state such as Wi-Fi/Bluetooth when available on the platform). \
Use set_brightness / set_volume with integer value 0..=100 for exact targets (e.g. 50%), or adjust_brightness / adjust_volume with signed delta -100..=100. \
If the platform backend reports no supported hardware control, briefly explain and fall back to opening settings or UI controls.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SystemAction {
    GetStatus,
    GetBrightness,
    SetBrightness,
    AdjustBrightness,
    GetVolume,
    SetVolume,
    AdjustVolume,
    SetMute,
    Media,
}

impl SystemAction {
    fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "get_status" => Some(Self::GetStatus),
            "get_brightness" => Some(Self::GetBrightness),
            "set_brightness" => Some(Self::SetBrightness),
            "adjust_brightness" => Some(Self::AdjustBrightness),
            "get_volume" => Some(Self::GetVolume),
            "set_volume" => Some(Self::SetVolume),
            "adjust_volume" => Some(Self::AdjustVolume),
            "set_mute" => Some(Self::SetMute),
            "media" => Some(Self::Media),
            _ => None,
        }
    }
}

pub struct SystemControlTool {
    port: Arc<dyn SystemControlPort>,
}

impl SystemControlTool {
    pub fn new(port: Arc<dyn SystemControlPort>) -> Self {
        Self { port }
    }

    pub fn platform_default() -> Self {
        Self::new(create_platform_system_control())
    }
}

fn parse_percent_value(args: &Value) -> Result<u8, String> {
    let Some(v) = args.get("value").and_then(Value::as_u64) else {
        return Err("Missing or invalid 'value' argument: expected integer 0..=100.".to_string());
    };
    if v > 100 {
        return Err(format!("Invalid 'value' argument {v}: must be between 0 and 100."));
    }
    Ok(v as u8)
}

fn parse_delta_value(args: &Value) -> Result<i16, String> {
    let Some(v) = args.get("delta").and_then(Value::as_i64) else {
        return Err("Missing or invalid 'delta' argument: expected integer -100..=100.".to_string());
    };
    if !(-100..=100).contains(&v) {
        return Err(format!("Invalid 'delta' argument {v}: must be between -100 and 100."));
    }
    Ok(v as i16)
}

impl Tool for SystemControlTool {
    fn name(&self) -> &'static str {
        SYSTEM_CONTROL_TOOL_NAME
    }

    fn declaration(&self) -> FunctionDeclaration {
        FunctionDeclaration {
            name: SYSTEM_CONTROL_TOOL_NAME.to_string(),
            description: "Control screen brightness, audio volume/mute, media playback, and query system/battery/connectivity status (Wi-Fi/Bluetooth when available on the platform).".to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": [
                            "get_status",
                            "get_brightness",
                            "set_brightness",
                            "adjust_brightness",
                            "get_volume",
                            "set_volume",
                            "adjust_volume",
                            "set_mute",
                            "media"
                        ]
                    },
                    "value": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": 100,
                        "description": "Target percentage for set_brightness or set_volume (0..=100)."
                    },
                    "delta": {
                        "type": "integer",
                        "minimum": -100,
                        "maximum": 100,
                        "description": "Relative percentage delta for adjust_brightness or adjust_volume (-100..=100)."
                    },
                    "muted": {
                        "type": "boolean",
                        "description": "Optional explicit mute state for set_mute (omit to toggle)."
                    },
                    "media_action": {
                        "type": "string",
                        "enum": ["play_pause", "next", "previous", "stop"],
                        "description": "Media playback command when action='media'."
                    }
                },
                "required": ["action"]
            }),
        }
    }

    fn system_instruction(&self) -> Option<&str> {
        Some(SYSTEM_CONTROL_SYSTEM_INSTRUCTION)
    }

    fn busy_status_text(&self) -> &str {
        SYSTEM_CONTROL_BUSY_STATUS_TEXT
    }

    fn error_notice_text(&self) -> &str {
        SYSTEM_CONTROL_ERROR_NOTICE_TEXT
    }

    fn execute<'a>(&'a self, args: &'a Value) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move {
            let Some(action_raw) = args.get("action").and_then(Value::as_str) else {
                return ToolOutcome::err("Missing or invalid 'action' argument.");
            };
            let Some(action) = SystemAction::parse(action_raw) else {
                return ToolOutcome::err(format!("Invalid 'action' argument '{action_raw}'."));
            };

            let value_arg = match action {
                SystemAction::SetBrightness | SystemAction::SetVolume => {
                    match parse_percent_value(args) {
                        Ok(v) => Some(v),
                        Err(e) => return ToolOutcome::err(e),
                    }
                }
                _ => None,
            };

            let delta_arg = match action {
                SystemAction::AdjustBrightness | SystemAction::AdjustVolume => {
                    match parse_delta_value(args) {
                        Ok(d) => Some(d),
                        Err(e) => return ToolOutcome::err(e),
                    }
                }
                _ => None,
            };

            let muted_arg = match (action, args.get("muted")) {
                (SystemAction::SetMute, None | Some(Value::Null)) => None,
                (SystemAction::SetMute, Some(Value::Bool(b))) => Some(*b),
                (SystemAction::SetMute, Some(_)) => {
                    return ToolOutcome::err("Invalid 'muted' argument: expected boolean.");
                }
                _ => None,
            };

            let media_arg = match action {
                SystemAction::Media => {
                    let Some(raw) = args.get("media_action").and_then(Value::as_str) else {
                        return ToolOutcome::err(
                            "Missing or invalid 'media_action' argument: expected play_pause, next, previous, or stop.",
                        );
                    };
                    let Some(parsed) = MediaAction::parse(raw) else {
                        return ToolOutcome::err(format!(
                            "Invalid 'media_action' argument '{raw}': expected play_pause, next, previous, or stop."
                        ));
                    };
                    Some(parsed)
                }
                _ => None,
            };

            let port = Arc::clone(&self.port);
            let res = tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
                match action {
                    SystemAction::GetStatus => {
                        let status = port.get_system_status()?;
                        Ok(json!({ "ok": true, "action": "get_status", "status": status }))
                    }
                    SystemAction::GetBrightness => {
                        let info = port.get_brightness()?;
                        Ok(json!({ "ok": true, "action": "get_brightness", "brightness": info }))
                    }
                    SystemAction::SetBrightness => {
                        let info = port.set_brightness(value_arg.unwrap_or(0))?;
                        Ok(json!({ "ok": true, "action": "set_brightness", "brightness": info }))
                    }
                    SystemAction::AdjustBrightness => {
                        let info = port.adjust_brightness(delta_arg.unwrap_or(0))?;
                        Ok(json!({ "ok": true, "action": "adjust_brightness", "brightness": info }))
                    }
                    SystemAction::GetVolume => {
                        let info = port.get_volume()?;
                        Ok(json!({ "ok": true, "action": "get_volume", "volume": info }))
                    }
                    SystemAction::SetVolume => {
                        let info = port.set_volume(value_arg.unwrap_or(0))?;
                        Ok(json!({ "ok": true, "action": "set_volume", "volume": info }))
                    }
                    SystemAction::AdjustVolume => {
                        let info = port.adjust_volume(delta_arg.unwrap_or(0))?;
                        Ok(json!({ "ok": true, "action": "adjust_volume", "volume": info }))
                    }
                    SystemAction::SetMute => {
                        let info = port.set_mute(muted_arg)?;
                        Ok(json!({ "ok": true, "action": "set_mute", "volume": info }))
                    }
                    SystemAction::Media => {
                        let ma = media_arg.unwrap_or(MediaAction::PlayPause);
                        port.media_action(ma)?;
                        Ok(json!({
                            "ok": true,
                            "action": "media",
                            "media_action": ma.canonical_name()
                        }))
                    }
                }
            })
            .await;

            match res {
                Ok(Ok(payload)) => ToolOutcome::ok(payload),
                Ok(Err(err)) => {
                    tracing::warn!(error = %err, "system_control tool failed");
                    ToolOutcome::err(format!("System control failed: {err:#}"))
                }
                Err(join_err) => {
                    tracing::error!(error = %join_err, "system_control blocking task failed");
                    ToolOutcome::err("Internal error while executing system_control.")
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use anyhow::bail;
    use platform_ports::{
        BatteryInfo, BrightnessInfo, ConnectivityInfo, SystemStatus, VolumeInfo,
    };

    use super::*;

    struct MockSystemControl {
        brightness: Mutex<u8>,
        volume: Mutex<u8>,
        muted: Mutex<bool>,
        last_media: Mutex<Option<MediaAction>>,
        connectivity: Option<ConnectivityInfo>,
        fail: bool,
    }

    impl MockSystemControl {
        fn new() -> Self {
            Self {
                brightness: Mutex::new(60),
                volume: Mutex::new(40),
                muted: Mutex::new(false),
                last_media: Mutex::new(None),
                connectivity: None,
                fail: false,
            }
        }
    }

    impl SystemControlPort for MockSystemControl {
        fn get_brightness(&self) -> anyhow::Result<BrightnessInfo> {
            if self.fail {
                bail!("mock brightness error");
            }
            Ok(BrightnessInfo {
                percent: *self.brightness.lock().unwrap(),
                backend: "mock".to_string(),
            })
        }

        fn set_brightness(&self, percent: u8) -> anyhow::Result<BrightnessInfo> {
            if self.fail {
                bail!("mock brightness error");
            }
            *self.brightness.lock().unwrap() = percent;
            Ok(BrightnessInfo {
                percent,
                backend: "mock".to_string(),
            })
        }

        fn get_volume(&self) -> anyhow::Result<VolumeInfo> {
            if self.fail {
                bail!("mock volume error");
            }
            Ok(VolumeInfo {
                percent: *self.volume.lock().unwrap(),
                muted: *self.muted.lock().unwrap(),
                backend: "mock".to_string(),
            })
        }

        fn set_volume(&self, percent: u8) -> anyhow::Result<VolumeInfo> {
            if self.fail {
                bail!("mock volume error");
            }
            *self.volume.lock().unwrap() = percent;
            Ok(VolumeInfo {
                percent,
                muted: *self.muted.lock().unwrap(),
                backend: "mock".to_string(),
            })
        }

        fn set_mute(&self, muted: Option<bool>) -> anyhow::Result<VolumeInfo> {
            if self.fail {
                bail!("mock mute error");
            }
            let mut m = self.muted.lock().unwrap();
            *m = muted.unwrap_or(!*m);
            Ok(VolumeInfo {
                percent: *self.volume.lock().unwrap(),
                muted: *m,
                backend: "mock".to_string(),
            })
        }

        fn media_action(&self, action: MediaAction) -> anyhow::Result<()> {
            if self.fail {
                bail!("mock media error");
            }
            *self.last_media.lock().unwrap() = Some(action);
            Ok(())
        }

        fn get_system_status(&self) -> anyhow::Result<SystemStatus> {
            if self.fail {
                bail!("mock status error");
            }
            Ok(SystemStatus {
                os: "linux".to_string(),
                desktop: Some("Hyprland".to_string()),
                brightness: Some(self.get_brightness()?),
                volume: Some(self.get_volume()?),
                battery: Some(BatteryInfo {
                    percent: 82,
                    status: "Discharging".to_string(),
                }),
                connectivity: self.connectivity.clone(),
            })
        }
    }

    #[test]
    fn declaration_behavior_matches_thinking_level() {
        use gemini_live::protocol::{FunctionBehavior, ThinkingLevel};
        use live_session::ToolRegistry;

        let tool = SystemControlTool::new(Arc::new(MockSystemControl::new()));
        let decl = tool.declaration();
        assert_eq!(decl.name, SYSTEM_CONTROL_TOOL_NAME);
        let pure_wire = serde_json::to_value(&decl).unwrap();
        assert!(pure_wire.get("behavior").is_none());

        let mut reg = ToolRegistry::new();
        reg.register(tool).unwrap();
        assert_eq!(
            reg.resolve_behavior(SYSTEM_CONTROL_TOOL_NAME, None),
            FunctionBehavior::Blocking
        );
        assert_eq!(reg.resolve_scheduling(SYSTEM_CONTROL_TOOL_NAME, None), None);
        let fast_decls = reg.declarations_for(None);
        assert_eq!(
            serde_json::to_value(&fast_decls[0]).unwrap()["behavior"],
            "BLOCKING"
        );
        let low_decls = reg.declarations_for(Some(ThinkingLevel::Low));
        assert_eq!(
            serde_json::to_value(&low_decls[0]).unwrap()["behavior"],
            "NON_BLOCKING"
        );
    }

    #[tokio::test]
    async fn executes_all_actions_and_validates_bounds() {
        let mock = Arc::new(MockSystemControl::new());
        let tool = SystemControlTool::new(Arc::clone(&mock) as Arc<dyn SystemControlPort>);

        let b = tool
            .execute(&json!({ "action": "set_brightness", "value": 50 }))
            .await;
        assert!(!b.failed);
        assert_eq!(b.response["brightness"]["percent"], 50);

        let ba = tool
            .execute(&json!({ "action": "adjust_brightness", "delta": -15 }))
            .await;
        assert!(!ba.failed);
        assert_eq!(ba.response["brightness"]["percent"], 35);

        let v = tool
            .execute(&json!({ "action": "set_volume", "value": 70 }))
            .await;
        assert!(!v.failed);
        assert_eq!(v.response["volume"]["percent"], 70);

        let m = tool.execute(&json!({ "action": "set_mute" })).await;
        assert!(!m.failed);
        assert_eq!(m.response["volume"]["muted"], true);

        let media = tool
            .execute(&json!({ "action": "media", "media_action": "play_pause" }))
            .await;
        assert!(!media.failed);
        assert_eq!(media.response["media_action"], "play_pause");
        assert_eq!(*mock.last_media.lock().unwrap(), Some(MediaAction::PlayPause));

        let status = tool.execute(&json!({ "action": "get_status" })).await;
        assert!(!status.failed);
        assert_eq!(status.response["status"]["battery"]["percent"], 82);

        // Validation failures
        for bad in [
            json!({}),
            json!({ "action": "unknown" }),
            json!({ "action": "set_brightness" }),
            json!({ "action": "set_brightness", "value": 101 }),
            json!({ "action": "set_brightness", "value": -5 }),
            json!({ "action": "adjust_volume", "delta": 150 }),
            json!({ "action": "adjust_volume", "delta": -150 }),
            json!({ "action": "set_mute", "muted": "yes" }),
            json!({ "action": "media" }),
            json!({ "action": "media", "media_action": "explode" }),
        ] {
            assert!(tool.execute(&bad).await.failed, "expected error for {bad}");
        }

        // Backend error path
        let failing = SystemControlTool::new(Arc::new(MockSystemControl {
            fail: true,
            ..MockSystemControl::new()
        }));
        assert!(
            failing
                .execute(&json!({ "action": "get_brightness" }))
                .await
                .failed
        );
    }

    #[tokio::test]
    async fn get_status_includes_connectivity_when_present() {
        let mock = Arc::new(MockSystemControl {
            connectivity: Some(ConnectivityInfo {
                wifi_enabled: Some(true),
                wifi_ssid: Some("OtakuNet".to_string()),
                bluetooth_enabled: Some(false),
                mobile_data_enabled: Some(true),
                airplane_mode: Some(false),
            }),
            ..MockSystemControl::new()
        });
        let tool = SystemControlTool::new(mock);
        let status = tool.execute(&json!({ "action": "get_status" })).await;
        assert!(!status.failed);
        assert_eq!(status.response["status"]["connectivity"]["wifi_enabled"], true);
        assert_eq!(
            status.response["status"]["connectivity"]["wifi_ssid"],
            "OtakuNet"
        );
        assert_eq!(
            status.response["status"]["connectivity"]["bluetooth_enabled"],
            false
        );
        assert_eq!(
            status.response["status"]["connectivity"]["mobile_data_enabled"],
            true
        );
        assert_eq!(
            status.response["status"]["connectivity"]["airplane_mode"],
            false
        );
    }
}
