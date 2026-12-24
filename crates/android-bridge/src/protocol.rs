use std::time::Duration;

use agent_tools::{BuiltinToolsConfig, ToolEnableConfig};
use anyhow::{Result, bail};
use desktop_io::control::InstalledAppInfo;
use gemini_live::client::{DEFAULT_GEMINI_WS_URL, GeminiSessionConfig};
use gemini_live::protocol::{MediaResolution, ThinkingLevel};
use live_session::{ServerActivity, ServerActivityState, SessionEvent};
use serde::{Deserialize, Serialize};
use vlm_client::{DEFAULT_VLM_TIMEOUT, GroundingProfile, VlmClientConfig};

pub const DEFAULT_ANDROID_GEMINI_MODEL: &str = "gemini-4-live";
pub const DEFAULT_ANDROID_VOICE: &str = "Aoede";

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AndroidVlmConfig {
    pub profile: String,
    pub base_url: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub timeout_secs: Option<u64>,
}

impl AndroidVlmConfig {
    pub fn to_vlm_client_config(&self) -> Result<VlmClientConfig> {
        let profile = GroundingProfile::parse(&self.profile).ok_or_else(|| {
            anyhow::anyhow!(
                "invalid VLM profile '{}': expected 'lfm3-vl' or 'holo3.1'",
                self.profile
            )
        })?;

        let base_url = self.base_url.trim();
        if base_url.is_empty() {
            bail!("VLM base_url must not be empty");
        }

        let model = self
            .model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        let api_key = self
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        let timeout = match self.timeout_secs {
            Some(0) => bail!("VLM timeout_secs must be greater than zero"),
            Some(secs) => Duration::from_secs(secs),
            None => DEFAULT_VLM_TIMEOUT,
        };

        Ok(VlmClientConfig {
            profile,
            base_url: base_url.to_string(),
            model,
            api_key,
            timeout,
        })
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct AndroidSessionConfig {
    pub gemini_api_key: String,
    #[serde(default)]
    pub gemini_ws_url: Option<String>,
    #[serde(default)]
    pub gemini_model: Option<String>,
    #[serde(default)]
    pub voice: Option<String>,
    #[serde(default)]
    pub language_code: Option<String>,
    #[serde(default)]
    pub thinking_level: Option<String>,
    #[serde(default)]
    pub media_resolution: Option<String>,
    #[serde(default = "default_true")]
    pub proactive_video: bool,
    #[serde(default = "default_true")]
    pub enable_session_resumption: bool,
    #[serde(default = "default_true")]
    pub initial_screen_active: bool,
    #[serde(default = "default_true")]
    pub greet_on_connect: bool,
    #[serde(default = "default_true")]
    pub enable_audio: bool,
    #[serde(default)]
    pub tavily_api_key: Option<String>,
    #[serde(default)]
    pub tavily_api_url: Option<String>,
    #[serde(default)]
    pub vlm: Option<AndroidVlmConfig>,
}

impl AndroidSessionConfig {
    pub fn to_gemini_config(&self) -> Result<GeminiSessionConfig> {
        let api_key = self.gemini_api_key.trim();
        if api_key.is_empty() {
            bail!("gemini_api_key must not be empty");
        }

        let ws_url = self
            .gemini_ws_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_GEMINI_WS_URL)
            .to_string();

        let model = self
            .gemini_model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_ANDROID_GEMINI_MODEL)
            .to_string();

        let voice = self
            .voice
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_ANDROID_VOICE)
            .to_string();

        let language_code = self
            .language_code
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        let thinking_level = match self
            .thinking_level
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(raw) => Some(ThinkingLevel::parse_level(raw).ok_or_else(|| {
                anyhow::anyhow!(
                    "invalid thinking_level '{raw}': expected minimal, low, medium, or high"
                )
            })?),
            None => None,
        };

        let media_resolution = match self
            .media_resolution
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(raw) if raw.eq_ignore_ascii_case("auto") => None,
            Some(raw) => Some(MediaResolution::parse_resolution(raw).ok_or_else(|| {
                anyhow::anyhow!(
                    "invalid media_resolution '{raw}': expected low, medium, high, or auto"
                )
            })?),
            None => Some(MediaResolution::Medium),
        };

        Ok(GeminiSessionConfig {
            ws_url,
            api_key: api_key.to_string(),
            model,
            voice,
            language_code,
            system_instruction: String::new(),
            tool_declarations: Vec::new(),
            thinking_level,
            media_resolution,
            proactive_video: self.proactive_video,
            enable_session_resumption: self.enable_session_resumption,
            session_resumption_handle: None,
        })
    }

    pub fn to_builtin_tools_config(&self) -> Result<BuiltinToolsConfig> {
        let defaults = BuiltinToolsConfig::default();

        let tavily_api_key = self
            .tavily_api_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        let tavily_api_url = self
            .tavily_api_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or(defaults.tavily_api_url);

        let vlm = match &self.vlm {
            Some(vlm) => Some(vlm.to_vlm_client_config()?),
            None => None,
        };

        Ok(BuiltinToolsConfig {
            tavily_api_key,
            tavily_api_url,
            vlm,
            enabled_tools: ToolEnableConfig {
                web_search: true,
                type_text: true,
                set_avatar_state: false,
                press_hotkey: false,
                clipboard: true,
                wait: true,
                click_screen: true,
                scroll_screen: true,
                drag_screen: true,
                system_control: true,
                device_control: true,
            },
            ..defaults
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum HostRequest {
    Tap {
        x: f64,
        y: f64,
        button: String,
        double_click: bool,
    },
    Scroll {
        x: Option<f64>,
        y: Option<f64>,
        direction: String,
        ticks: u32,
    },
    Drag {
        from_x: f64,
        from_y: f64,
        to_x: f64,
        to_y: f64,
        button: String,
    },
    CaptureSnapshot {
        max_dimension: u32,
        jpeg_quality: u8,
    },
    TypeText {
        text: String,
    },
    PressCombo {
        keys: String,
    },
    ClipboardGet,
    ClipboardSet {
        text: String,
    },
    ClipboardClear,
    GetBrightness,
    SetBrightness {
        percent: u8,
    },
    GetVolume,
    SetVolume {
        percent: u8,
    },
    SetMute {
        muted: Option<bool>,
    },
    MediaAction {
        action: String,
    },
    GetSystemStatus,
    DeviceNavigate {
        action: String,
    },
    DeviceOpenApp {
        query: String,
    },
    DeviceListApps {
        filter: Option<String>,
        limit: usize,
    },
    DeviceOpenSettings {
        target: String,
    },
    DeviceInspectUi {
        query: Option<String>,
        max_nodes: usize,
    },
    DeviceClickNode {
        snapshot_id: Option<u64>,
        node_id: Option<u32>,
        query: Option<String>,
        long_click: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HostResponse {
    pub ok: bool,
    #[serde(default)]
    pub data: serde_json::Value,
    #[serde(default)]
    pub error: Option<String>,
}

impl HostResponse {
    pub fn into_result(self) -> Result<serde_json::Value> {
        if self.ok {
            Ok(self.data)
        } else {
            let msg = self
                .error
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "host request failed".to_string());
            bail!("{msg}")
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotResponseData {
    pub mime_type: String,
    pub data_base64: String,
    pub width: u32,
    pub height: u32,
    pub source_width: u32,
    pub source_height: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipboardGetData {
    pub text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListAppsData {
    pub apps: Vec<InstalledAppInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BridgeEvent {
    Ready {
        model: String,
        voice: String,
        web_search_enabled: bool,
    },
    Activity {
        state: String,
        label: String,
        tool: Option<String>,
    },
    ToolError {
        tool: String,
        message: String,
    },
    PlaybackState {
        playing: bool,
    },
    BargeIn {
        active: bool,
    },
    Interrupted,
    TurnComplete,
    GoAway {
        time_left: Option<String>,
    },
    Error {
        message: String,
    },
    Stopped,
}

impl BridgeEvent {
    pub fn from_activity(activity: ServerActivity) -> Self {
        let state = match activity.state {
            ServerActivityState::Idle => "idle",
            ServerActivityState::Reconnecting => "reconnecting",
            ServerActivityState::ToolRunning => "tool_running",
            ServerActivityState::Thinking => "thinking",
        }
        .to_string();

        Self::Activity {
            state,
            label: activity.label.unwrap_or_default(),
            tool: activity.tool,
        }
    }

    pub fn from_session_event(event: SessionEvent) -> Option<Self> {
        match event {
            SessionEvent::Ready {
                model,
                voice,
                web_search_enabled,
            } => Some(Self::Ready {
                model,
                voice,
                web_search_enabled,
            }),
            SessionEvent::AudioOutput { .. } => None,
            SessionEvent::Activity(activity) => Some(Self::from_activity(activity)),
            SessionEvent::ToolError { tool, message } => Some(Self::ToolError { tool, message }),
            SessionEvent::Interrupted => Some(Self::Interrupted),
            SessionEvent::TurnComplete => Some(Self::TurnComplete),
            SessionEvent::GoAway { time_left } => Some(Self::GoAway { time_left }),
            SessionEvent::Error { message } => Some(Self::Error { message }),
            SessionEvent::Stopped => Some(Self::Stopped),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn session_config_defaults_and_overrides() {
        let minimal: AndroidSessionConfig =
            serde_json::from_value(json!({ "gemini_api_key": "  secret-key  " })).unwrap();
        assert!(minimal.proactive_video);
        assert!(minimal.enable_session_resumption);
        assert!(minimal.initial_screen_active);
        assert!(minimal.greet_on_connect);
        assert!(minimal.enable_audio);

        let gemini = minimal.to_gemini_config().unwrap();
        assert_eq!(gemini.api_key, "secret-key");
        assert_eq!(gemini.ws_url, DEFAULT_GEMINI_WS_URL);
        assert_eq!(gemini.model, DEFAULT_ANDROID_GEMINI_MODEL);
        assert_eq!(gemini.voice, DEFAULT_ANDROID_VOICE);
        assert_eq!(gemini.language_code, None);
        assert_eq!(gemini.thinking_level, None);
        assert_eq!(gemini.media_resolution, Some(MediaResolution::Medium));
        assert!(gemini.proactive_video);
        assert!(gemini.enable_session_resumption);

        let tools = minimal.to_builtin_tools_config().unwrap();
        assert!(tools.enabled_tools.device_control);
        assert!(!tools.enabled_tools.press_hotkey);
        assert!(!tools.enabled_tools.set_avatar_state);
        assert!(tools.enabled_tools.web_search);
        assert!(tools.enabled_tools.type_text);
        assert!(tools.enabled_tools.clipboard);
        assert!(tools.enabled_tools.wait);
        assert!(tools.enabled_tools.click_screen);
        assert!(tools.enabled_tools.scroll_screen);
        assert!(tools.enabled_tools.drag_screen);
        assert!(tools.enabled_tools.system_control);
        assert!(tools.vlm.is_none());

        let full: AndroidSessionConfig = serde_json::from_value(json!({
            "gemini_api_key": "k",
            "gemini_ws_url": "ws://127.0.0.1:9999",
            "gemini_model": "custom-model",
            "voice": "Puck",
            "language_code": "vi-VN",
            "thinking_level": "HIGH",
            "media_resolution": "auto",
            "proactive_video": false,
            "enable_session_resumption": false,
            "initial_screen_active": false,
            "greet_on_connect": false,
            "enable_audio": false,
            "tavily_api_key": "tvly-123",
            "tavily_api_url": "https://tavily.example/search",
            "vlm": {
                "profile": "holo3.1",
                "base_url": "http://127.0.0.1:8000/v1",
                "model": "custom-vlm",
                "api_key": "vlm-key",
                "timeout_secs": 20
            }
        }))
        .unwrap();

        let gemini_full = full.to_gemini_config().unwrap();
        assert_eq!(gemini_full.ws_url, "ws://127.0.0.1:9999");
        assert_eq!(gemini_full.model, "custom-model");
        assert_eq!(gemini_full.voice, "Puck");
        assert_eq!(gemini_full.language_code.as_deref(), Some("vi-VN"));
        assert_eq!(gemini_full.thinking_level, Some(ThinkingLevel::High));
        assert_eq!(gemini_full.media_resolution, None);
        assert!(!gemini_full.proactive_video);
        assert!(!gemini_full.enable_session_resumption);

        let tools_full = full.to_builtin_tools_config().unwrap();
        assert_eq!(tools_full.tavily_api_key.as_deref(), Some("tvly-123"));
        assert_eq!(tools_full.tavily_api_url, "https://tavily.example/search");
        let vlm = tools_full.vlm.unwrap();
        assert_eq!(vlm.profile, GroundingProfile::Holo3_1);
        assert_eq!(vlm.base_url, "http://127.0.0.1:8000/v1");
        assert_eq!(vlm.model.as_deref(), Some("custom-vlm"));
        assert_eq!(vlm.api_key.as_deref(), Some("vlm-key"));
        assert_eq!(vlm.timeout, Duration::from_secs(20));
    }

    #[test]
    fn session_config_rejects_invalid_values() {
        let blank_key: AndroidSessionConfig =
            serde_json::from_value(json!({ "gemini_api_key": "   " })).unwrap();
        assert!(blank_key.to_gemini_config().is_err());

        let bad_thinking: AndroidSessionConfig = serde_json::from_value(json!({
            "gemini_api_key": "k",
            "thinking_level": "extreme"
        }))
        .unwrap();
        assert!(bad_thinking.to_gemini_config().is_err());

        let bad_res: AndroidSessionConfig = serde_json::from_value(json!({
            "gemini_api_key": "k",
            "media_resolution": "4k"
        }))
        .unwrap();
        assert!(bad_res.to_gemini_config().is_err());

        let bad_profile = AndroidVlmConfig {
            profile: "unknown".to_string(),
            base_url: "http://127.0.0.1:8000/v1".to_string(),
            model: None,
            api_key: None,
            timeout_secs: None,
        };
        assert!(bad_profile.to_vlm_client_config().is_err());

        let empty_url = AndroidVlmConfig {
            profile: "lfm3-vl".to_string(),
            base_url: "   ".to_string(),
            model: None,
            api_key: None,
            timeout_secs: None,
        };
        assert!(empty_url.to_vlm_client_config().is_err());

        let zero_timeout = AndroidVlmConfig {
            profile: "lfm3-vl".to_string(),
            base_url: "http://127.0.0.1:8000/v1".to_string(),
            model: None,
            api_key: None,
            timeout_secs: Some(0),
        };
        assert!(zero_timeout.to_vlm_client_config().is_err());
    }

    #[test]
    fn host_request_response_and_bridge_event_roundtrips() {
        let requests = vec![
            HostRequest::Tap {
                x: 0.25,
                y: 0.75,
                button: "left".to_string(),
                double_click: true,
            },
            HostRequest::Scroll {
                x: Some(0.5),
                y: None,
                direction: "down".to_string(),
                ticks: 3,
            },
            HostRequest::Drag {
                from_x: 0.1,
                from_y: 0.2,
                to_x: 0.8,
                to_y: 0.9,
                button: "left".to_string(),
            },
            HostRequest::CaptureSnapshot {
                max_dimension: 1280,
                jpeg_quality: 85,
            },
            HostRequest::TypeText {
                text: "hello".to_string(),
            },
            HostRequest::PressCombo {
                keys: "Ctrl+V".to_string(),
            },
            HostRequest::ClipboardGet,
            HostRequest::ClipboardSet {
                text: "copied".to_string(),
            },
            HostRequest::ClipboardClear,
            HostRequest::GetBrightness,
            HostRequest::SetBrightness { percent: 50 },
            HostRequest::GetVolume,
            HostRequest::SetVolume { percent: 70 },
            HostRequest::SetMute { muted: Some(true) },
            HostRequest::MediaAction {
                action: "play_pause".to_string(),
            },
            HostRequest::GetSystemStatus,
            HostRequest::DeviceNavigate {
                action: "home".to_string(),
            },
            HostRequest::DeviceOpenApp {
                query: "Settings".to_string(),
            },
            HostRequest::DeviceListApps {
                filter: Some("set".to_string()),
                limit: 10,
            },
            HostRequest::DeviceOpenSettings {
                target: "wifi".to_string(),
            },
            HostRequest::DeviceInspectUi {
                query: Some("Wi-Fi".to_string()),
                max_nodes: 80,
            },
            HostRequest::DeviceClickNode {
                snapshot_id: Some(7),
                node_id: Some(3),
                query: None,
                long_click: true,
            },
        ];

        for req in requests {
            let encoded = serde_json::to_string(&req).unwrap();
            let decoded: HostRequest = serde_json::from_str(&encoded).unwrap();
            assert_eq!(decoded, req);
        }

        let ok_resp: HostResponse =
            serde_json::from_str(r#"{"ok":true,"data":{"percent":42}}"#).unwrap();
        assert_eq!(ok_resp.into_result().unwrap(), json!({"percent": 42}));

        let err_resp: HostResponse =
            serde_json::from_str(r#"{"ok":false,"error":"permission denied"}"#).unwrap();
        assert_eq!(
            err_resp.into_result().unwrap_err().to_string(),
            "permission denied"
        );

        let events = vec![
            BridgeEvent::Ready {
                model: "m".to_string(),
                voice: "v".to_string(),
                web_search_enabled: true,
            },
            BridgeEvent::Activity {
                state: "tool_running".to_string(),
                label: "Running".to_string(),
                tool: Some("device_control".to_string()),
            },
            BridgeEvent::ToolError {
                tool: "t".to_string(),
                message: "boom".to_string(),
            },
            BridgeEvent::PlaybackState { playing: true },
            BridgeEvent::BargeIn { active: false },
            BridgeEvent::Interrupted,
            BridgeEvent::TurnComplete,
            BridgeEvent::GoAway {
                time_left: Some("10s".to_string()),
            },
            BridgeEvent::Error {
                message: "err".to_string(),
            },
            BridgeEvent::Stopped,
        ];

        for ev in events {
            let encoded = serde_json::to_string(&ev).unwrap();
            let decoded: BridgeEvent = serde_json::from_str(&encoded).unwrap();
            assert_eq!(decoded, ev);
        }
    }
}
