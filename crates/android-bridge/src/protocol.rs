use agent_tools::{CommonToolEnableConfig, CommonToolsConfig};
use anyhow::{Result, bail};
use platform_ports::InstalledAppInfo;
use gemini_live::client::{DEFAULT_GEMINI_MODEL, DEFAULT_GEMINI_WS_URL, GeminiSessionConfig};
use gemini_live::protocol::{MediaResolution, ThinkingLevel};
use live_session::{
    DEFAULT_MAX_TOOL_CALLS_PER_TURN, MAX_MAX_TOOL_CALLS_PER_TURN, MIN_MAX_TOOL_CALLS_PER_TURN,
    ServerActivity, ServerActivityState, SessionEvent, SessionGuardConfig,
};
use serde::{Deserialize, Serialize};
use voice_audio::AudioEngineConfig;
use voice_audio::voice_fx::{
    MAX_CHEST_CUT_DB, MAX_FORMANT_BRIGHTNESS, MAX_PITCH_SEMITONES, MIN_CHEST_CUT_DB,
    MIN_FORMANT_BRIGHTNESS, MIN_PITCH_SEMITONES, VoiceFxConfig, VoiceFxPreset, parse_preset,
};

pub const DEFAULT_ANDROID_VOICE: &str = "ja-jp-assistant-7";

fn default_true() -> bool {
    true
}

fn default_voice_fx_preset() -> String {
    "anime_cute".to_string()
}

fn validate_voice_fx_override(name: &str, value: f32, min: f32, max: f32) -> Result<f32> {
    if !value.is_finite() || !(min..=max).contains(&value) {
        bail!("invalid voice_fx.{name} '{value}': expected finite number in {min}..={max}");
    }
    Ok(value)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AndroidVoiceFxConfig {
    #[serde(default = "default_voice_fx_preset")]
    pub preset: String,
    #[serde(default)]
    pub pitch_semitones: Option<f32>,
    #[serde(default)]
    pub formant_brightness: Option<f32>,
    #[serde(default)]
    pub chest_cut_db: Option<f32>,
}

impl Default for AndroidVoiceFxConfig {
    fn default() -> Self {
        Self {
            preset: default_voice_fx_preset(),
            pitch_semitones: None,
            formant_brightness: None,
            chest_cut_db: None,
        }
    }
}

impl AndroidVoiceFxConfig {
    pub fn to_voice_fx_config(&self) -> Result<VoiceFxConfig> {
        let raw_preset = self.preset.trim();
        let preset = parse_preset(raw_preset).ok_or_else(|| {
            anyhow::anyhow!(
                "invalid voice_fx.preset '{raw_preset}': expected off, anime_soft, anime_cute, anime_bright, or custom"
            )
        })?;

        let mut cfg = VoiceFxConfig::from_preset(preset);
        if preset == VoiceFxPreset::Off {
            cfg.enabled = false;
            return Ok(cfg);
        }

        if let Some(pitch) = self.pitch_semitones {
            cfg.pitch_semitones = validate_voice_fx_override(
                "pitch_semitones",
                pitch,
                MIN_PITCH_SEMITONES,
                MAX_PITCH_SEMITONES,
            )?;
        }
        if let Some(brightness) = self.formant_brightness {
            cfg.formant_brightness = validate_voice_fx_override(
                "formant_brightness",
                brightness,
                MIN_FORMANT_BRIGHTNESS,
                MAX_FORMANT_BRIGHTNESS,
            )?;
        }
        if let Some(chest_cut) = self.chest_cut_db {
            cfg.chest_cut_db = validate_voice_fx_override(
                "chest_cut_db",
                chest_cut,
                MIN_CHEST_CUT_DB,
                MAX_CHEST_CUT_DB,
            )?;
        }

        cfg.enabled = true;
        Ok(cfg)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AndroidToolsEnableConfig {
    #[serde(default = "default_true")]
    pub web_search: bool,
    #[serde(default = "default_true")]
    pub type_text: bool,
    #[serde(default = "default_true")]
    pub clipboard: bool,
    #[serde(default = "default_true")]
    pub wait: bool,
    #[serde(default = "default_true")]
    pub click_screen: bool,
    #[serde(default = "default_true")]
    pub scroll_screen: bool,
    #[serde(default = "default_true")]
    pub drag_screen: bool,
    #[serde(default = "default_true")]
    pub system_control: bool,
    #[serde(default = "default_true")]
    pub device_control: bool,
}

impl Default for AndroidToolsEnableConfig {
    fn default() -> Self {
        Self {
            web_search: true,
            type_text: true,
            clipboard: true,
            wait: true,
            click_screen: true,
            scroll_screen: true,
            drag_screen: true,
            system_control: true,
            device_control: true,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct AndroidSessionConfig {
    pub gemini_api_key: String,
    #[serde(default)]
    pub gemini_ws_url: Option<String>,
    #[serde(default)]
    pub voice: Option<String>,
    #[serde(default)]
    pub thinking_level: Option<String>,
    #[serde(default)]
    pub media_resolution: Option<String>,
    #[serde(default)]
    pub voice_fx: AndroidVoiceFxConfig,
    #[serde(default)]
    pub max_tool_calls_per_turn: Option<usize>,
    #[serde(default)]
    pub enabled_tools: AndroidToolsEnableConfig,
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
    pub enable_local_vlm: bool,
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

        let voice = self
            .voice
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_ANDROID_VOICE)
            .to_string();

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
            None => Some(ThinkingLevel::Minimal),
        };

        let media_resolution = match self
            .media_resolution
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(raw) => MediaResolution::parse_setting(raw).ok_or_else(|| {
                anyhow::anyhow!(
                    "invalid media_resolution '{raw}': expected low, medium, high, or auto"
                )
            })?,
            None => Some(MediaResolution::Medium),
        };

        Ok(GeminiSessionConfig {
            ws_url,
            api_key: api_key.to_string(),
            model: DEFAULT_GEMINI_MODEL.to_string(),
            voice,
            language_code: None,
            system_instruction: String::new(),
            tool_declarations: Vec::new(),
            thinking_level,
            media_resolution,
            proactive_video: self.proactive_video,
            enable_session_resumption: self.enable_session_resumption,
            session_resumption_handle: None,
        })
    }

    pub fn to_session_guard_config(&self) -> Result<SessionGuardConfig> {
        let max_tool_calls_per_turn = match self.max_tool_calls_per_turn {
            Some(value) => {
                if !(MIN_MAX_TOOL_CALLS_PER_TURN..=MAX_MAX_TOOL_CALLS_PER_TURN).contains(&value) {
                    bail!(
                        "invalid max_tool_calls_per_turn '{value}': expected integer in {MIN_MAX_TOOL_CALLS_PER_TURN}..={MAX_MAX_TOOL_CALLS_PER_TURN}"
                    );
                }
                value
            }
            None => DEFAULT_MAX_TOOL_CALLS_PER_TURN,
        };
        Ok(SessionGuardConfig {
            max_tool_calls_per_turn,
            ..SessionGuardConfig::default()
        })
    }

    pub fn to_audio_engine_config(&self) -> Result<AudioEngineConfig> {
        Ok(AudioEngineConfig {
            voice_fx: self.voice_fx.to_voice_fx_config()?,
            ..AudioEngineConfig::default()
        })
    }

    pub fn to_common_tools_config(&self) -> Result<CommonToolsConfig> {
        let defaults = CommonToolsConfig::default();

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

        Ok(CommonToolsConfig {
            tavily_api_key,
            tavily_api_url,
            vlm: None,
            enabled_tools: CommonToolEnableConfig {
                web_search: self.enabled_tools.web_search,
                type_text: self.enabled_tools.type_text,
                clipboard: self.enabled_tools.clipboard,
                wait: self.enabled_tools.wait,
                click_screen: self.enabled_tools.click_screen,
                scroll_screen: self.enabled_tools.scroll_screen,
                drag_screen: self.enabled_tools.drag_screen,
                system_control: self.enabled_tools.system_control,
            },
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
    },
    CaptureSnapshot {
        max_dimension: u32,
        jpeg_quality: u8,
    },
    GroundScreen {
        target: String,
        context: Option<String>,
        mime_type: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        snapshot_id: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        image_base64: Option<String>,
        width: u32,
        height: u32,
    },
    TypeText {
        text: String,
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
    #[serde(default)]
    pub snapshot_id: Option<u64>,
    pub mime_type: String,
    pub data_base64: String,
    pub width: u32,
    pub height: u32,
    pub source_width: u32,
    pub source_height: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GroundScreenResponseData {
    pub found: bool,
    #[serde(default)]
    pub x: Option<f64>,
    #[serde(default)]
    pub y: Option<f64>,
    #[serde(default)]
    pub raw_response: Option<String>,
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
        assert!(!minimal.enable_local_vlm);
        assert_eq!(minimal.voice_fx.preset, "anime_cute");
        assert_eq!(minimal.max_tool_calls_per_turn, None);

        let gemini = minimal.to_gemini_config().unwrap();
        assert_eq!(gemini.api_key, "secret-key");
        assert_eq!(gemini.ws_url, DEFAULT_GEMINI_WS_URL);
        assert_eq!(gemini.model, DEFAULT_GEMINI_MODEL);
        assert_eq!(gemini.voice, "ja-jp-assistant-7");
        assert_eq!(gemini.language_code, None);
        assert_eq!(gemini.thinking_level, Some(ThinkingLevel::Minimal));
        assert_eq!(gemini.media_resolution, Some(MediaResolution::Medium));
        assert!(gemini.proactive_video);
        assert!(gemini.enable_session_resumption);

        let audio = minimal.to_audio_engine_config().unwrap();
        assert_eq!(audio.voice_fx.preset, VoiceFxPreset::AnimeCute);
        assert!(audio.voice_fx.enabled);
        assert!(audio.voice_fx.is_active());

        let guard = minimal.to_session_guard_config().unwrap();
        assert_eq!(guard.max_tool_calls_per_turn, DEFAULT_MAX_TOOL_CALLS_PER_TURN);

        let tools = minimal.to_common_tools_config().unwrap();
        assert!(minimal.enabled_tools.device_control);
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
            "voice": "Puck",
            "thinking_level": "HIGH",
            "media_resolution": "auto",
            "voice_fx": {
                "preset": "anime_soft",
                "pitch_semitones": 2.2,
                "formant_brightness": 0.3,
                "chest_cut_db": -4.0
            },
            "max_tool_calls_per_turn": 120,
            "enabled_tools": {
                "web_search": false,
                "device_control": false
            },
            "proactive_video": false,
            "enable_session_resumption": false,
            "initial_screen_active": false,
            "greet_on_connect": false,
            "enable_audio": false,
            "tavily_api_key": "tvly-123",
            "tavily_api_url": "https://tavily.example/search",
            "enable_local_vlm": true
        }))
        .unwrap();

        let gemini_full = full.to_gemini_config().unwrap();
        assert_eq!(gemini_full.ws_url, "ws://127.0.0.1:9999");
        assert_eq!(gemini_full.model, DEFAULT_GEMINI_MODEL);
        assert_eq!(gemini_full.voice, "Puck");
        assert_eq!(gemini_full.language_code, None);
        assert_eq!(gemini_full.thinking_level, Some(ThinkingLevel::High));
        assert_eq!(gemini_full.media_resolution, None);
        assert!(!gemini_full.proactive_video);
        assert!(!gemini_full.enable_session_resumption);

        let audio_full = full.to_audio_engine_config().unwrap();
        assert_eq!(audio_full.voice_fx.preset, VoiceFxPreset::AnimeSoft);
        assert!(audio_full.voice_fx.enabled);
        assert!((audio_full.voice_fx.pitch_semitones - 2.2).abs() < 1e-5);
        assert!((audio_full.voice_fx.formant_brightness - 0.3).abs() < 1e-5);
        assert!((audio_full.voice_fx.chest_cut_db - (-4.0)).abs() < 1e-5);

        let guard_full = full.to_session_guard_config().unwrap();
        assert_eq!(guard_full.max_tool_calls_per_turn, 120);

        let tools_full = full.to_common_tools_config().unwrap();
        assert_eq!(tools_full.tavily_api_key.as_deref(), Some("tvly-123"));
        assert_eq!(tools_full.tavily_api_url, "https://tavily.example/search");
        assert!(!tools_full.enabled_tools.web_search);
        assert!(!full.enabled_tools.device_control);
        assert!(tools_full.enabled_tools.type_text);
        assert!(full.enable_local_vlm);
        assert!(tools_full.vlm.is_none());
    }

    #[test]
    fn voice_fx_off_ignores_stale_overrides_and_disables_processing() {
        let cfg: AndroidSessionConfig = serde_json::from_value(json!({
            "gemini_api_key": "k",
            "voice_fx": {
                "preset": "off",
                "pitch_semitones": 99.0,
                "formant_brightness": 5.0,
                "chest_cut_db": -50.0
            }
        }))
        .unwrap();

        let fx = cfg.voice_fx.to_voice_fx_config().unwrap();
        assert_eq!(fx.preset, VoiceFxPreset::Off);
        assert!(!fx.enabled);
        assert!(!fx.is_active());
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

        let bad_fx_preset: AndroidSessionConfig = serde_json::from_value(json!({
            "gemini_api_key": "k",
            "voice_fx": { "preset": "chipmunk" }
        }))
        .unwrap();
        assert!(bad_fx_preset.to_audio_engine_config().is_err());

        let bad_pitch = AndroidVoiceFxConfig {
            preset: "custom".to_string(),
            pitch_semitones: Some(20.0),
            ..Default::default()
        };
        assert!(bad_pitch.to_voice_fx_config().is_err());

        let nan_pitch = AndroidVoiceFxConfig {
            preset: "custom".to_string(),
            pitch_semitones: Some(f32::NAN),
            ..Default::default()
        };
        assert!(nan_pitch.to_voice_fx_config().is_err());

        let inf_brightness = AndroidVoiceFxConfig {
            preset: "anime_cute".to_string(),
            formant_brightness: Some(f32::INFINITY),
            ..Default::default()
        };
        assert!(inf_brightness.to_voice_fx_config().is_err());

        let bad_chest_cut = AndroidVoiceFxConfig {
            preset: "anime_cute".to_string(),
            chest_cut_db: Some(-20.0),
            ..Default::default()
        };
        assert!(bad_chest_cut.to_voice_fx_config().is_err());

        for bad_budget in [0, 501] {
            let cfg: AndroidSessionConfig = serde_json::from_value(json!({
                "gemini_api_key": "k",
                "max_tool_calls_per_turn": bad_budget
            }))
            .unwrap();
            assert!(cfg.to_session_guard_config().is_err());
        }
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
            },
            HostRequest::CaptureSnapshot {
                max_dimension: 1280,
                jpeg_quality: 85,
            },
            HostRequest::GroundScreen {
                target: "Save".to_string(),
                context: Some("toolbar".to_string()),
                mime_type: "image/jpeg".to_string(),
                snapshot_id: None,
                image_base64: Some("AQID".to_string()),
                width: 1080,
                height: 2400,
            },
            HostRequest::GroundScreen {
                target: "Save".to_string(),
                context: None,
                mime_type: "image/jpeg".to_string(),
                snapshot_id: Some(42),
                image_base64: None,
                width: 1080,
                height: 2400,
            },
            HostRequest::TypeText {
                text: "hello".to_string(),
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
