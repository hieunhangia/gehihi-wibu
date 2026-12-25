use live_session::{ConnectionPhase, SessionUiSnapshot};
use platform_ports::{
    BatteryInfo, BrightnessInfo, ClickNodeResult, ConnectivityInfo, InstalledAppInfo,
    LaunchedAppInfo, SystemStatus, UiBounds, UiNodeInfo, UiTreeSnapshot, VolumeInfo,
};
use session_runtime::{CoreSessionConfig, DEFAULT_VOICE, DEFAULT_VOICE_FX_PRESET, VoiceFxSettings};

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum BridgeError {
    #[error("{detail}")]
    Message { detail: String },
}

impl BridgeError {
    pub fn new(message: impl Into<String>) -> Self {
        Self::Message {
            detail: message.into(),
        }
    }
}

impl From<anyhow::Error> for BridgeError {
    fn from(err: anyhow::Error) -> Self {
        Self::new(format!("{err:#}"))
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct AndroidVoiceFxConfig {
    pub preset: String,
    pub pitch_semitones: Option<f32>,
    pub formant_brightness: Option<f32>,
    pub chest_cut_db: Option<f32>,
}

impl Default for AndroidVoiceFxConfig {
    fn default() -> Self {
        Self {
            preset: DEFAULT_VOICE_FX_PRESET.to_string(),
            pitch_semitones: None,
            formant_brightness: None,
            chest_cut_db: None,
        }
    }
}

impl From<&AndroidVoiceFxConfig> for VoiceFxSettings {
    fn from(cfg: &AndroidVoiceFxConfig) -> Self {
        Self {
            preset: cfg.preset.clone(),
            pitch_semitones: cfg.pitch_semitones,
            formant_brightness: cfg.formant_brightness,
            chest_cut_db: cfg.chest_cut_db,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct AndroidToolsEnableConfig {
    pub web_search: bool,
    pub type_text: bool,
    pub clipboard: bool,
    pub wait: bool,
    pub click_screen: bool,
    pub scroll_screen: bool,
    pub drag_screen: bool,
    pub system_control: bool,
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

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct AndroidSessionConfig {
    pub gemini_api_key: String,
    pub gemini_ws_url: Option<String>,
    pub voice: Option<String>,
    pub thinking_level: Option<String>,
    pub media_resolution: Option<String>,
    pub voice_fx: AndroidVoiceFxConfig,
    pub max_tool_calls_per_turn: Option<u32>,
    pub enabled_tools: AndroidToolsEnableConfig,
    pub proactive_video: bool,
    pub enable_session_resumption: bool,
    pub initial_screen_active: bool,
    pub greet_on_connect: bool,
    pub enable_audio: bool,
    pub tavily_api_key: Option<String>,
    pub tavily_api_url: Option<String>,
    pub enable_local_vlm: bool,
}

impl Default for AndroidSessionConfig {
    fn default() -> Self {
        Self {
            gemini_api_key: String::new(),
            gemini_ws_url: None,
            voice: Some(DEFAULT_VOICE.to_string()),
            thinking_level: Some("minimal".to_string()),
            media_resolution: Some("medium".to_string()),
            voice_fx: AndroidVoiceFxConfig::default(),
            max_tool_calls_per_turn: Some(live_session::DEFAULT_MAX_TOOL_CALLS_PER_TURN as u32),
            enabled_tools: AndroidToolsEnableConfig::default(),
            proactive_video: true,
            enable_session_resumption: true,
            initial_screen_active: true,
            greet_on_connect: true,
            enable_audio: true,
            tavily_api_key: None,
            tavily_api_url: Some(session_runtime::DEFAULT_TAVILY_API_URL.to_string()),
            enable_local_vlm: false,
        }
    }
}

impl AndroidSessionConfig {
    /// Convert this typed UniFFI config into the canonical [`CoreSessionConfig`].
    pub fn to_core_config(&self) -> CoreSessionConfig {
        CoreSessionConfig {
            gemini_api_key: self.gemini_api_key.clone(),
            gemini_ws_url: self.gemini_ws_url.clone(),
            voice: self.voice.clone(),
            thinking_level: self.thinking_level.clone(),
            media_resolution: self.media_resolution.clone(),
            voice_fx: VoiceFxSettings::from(&self.voice_fx),
            max_tool_calls_per_turn: self.max_tool_calls_per_turn.map(|v| v as usize),
            enabled_tools: agent_tools::CommonToolEnableConfig {
                web_search: self.enabled_tools.web_search,
                type_text: self.enabled_tools.type_text,
                clipboard: self.enabled_tools.clipboard,
                wait: self.enabled_tools.wait,
                click_screen: self.enabled_tools.click_screen,
                scroll_screen: self.enabled_tools.scroll_screen,
                drag_screen: self.enabled_tools.drag_screen,
                system_control: self.enabled_tools.system_control,
            },
            proactive_video: self.proactive_video,
            enable_session_resumption: self.enable_session_resumption,
            initial_screen_active: self.initial_screen_active,
            greet_on_connect: self.greet_on_connect,
            enable_audio: self.enable_audio,
            tavily_api_key: self.tavily_api_key.clone(),
            tavily_api_url: self.tavily_api_url.clone(),
            vlm: None,
            include_desktop_paste_hints: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct AndroidSnapshotData {
    pub mime_type: String,
    pub jpeg_bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub source_width: u32,
    pub source_height: u32,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct AndroidGroundingResult {
    pub found: bool,
    pub x: Option<f64>,
    pub y: Option<f64>,
    pub raw_response: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct AndroidBrightnessInfo {
    pub percent: u8,
    pub backend: String,
}

impl From<AndroidBrightnessInfo> for BrightnessInfo {
    fn from(v: AndroidBrightnessInfo) -> Self {
        Self {
            percent: v.percent,
            backend: v.backend,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct AndroidVolumeInfo {
    pub percent: u8,
    pub muted: bool,
    pub backend: String,
}

impl From<AndroidVolumeInfo> for VolumeInfo {
    fn from(v: AndroidVolumeInfo) -> Self {
        Self {
            percent: v.percent,
            muted: v.muted,
            backend: v.backend,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct AndroidBatteryInfo {
    pub percent: u8,
    pub status: String,
}

impl From<AndroidBatteryInfo> for BatteryInfo {
    fn from(v: AndroidBatteryInfo) -> Self {
        Self {
            percent: v.percent,
            status: v.status,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct AndroidConnectivityInfo {
    pub wifi_enabled: Option<bool>,
    pub wifi_ssid: Option<String>,
    pub bluetooth_enabled: Option<bool>,
    pub mobile_data_enabled: Option<bool>,
    pub airplane_mode: Option<bool>,
}

impl From<AndroidConnectivityInfo> for ConnectivityInfo {
    fn from(v: AndroidConnectivityInfo) -> Self {
        Self {
            wifi_enabled: v.wifi_enabled,
            wifi_ssid: v.wifi_ssid,
            bluetooth_enabled: v.bluetooth_enabled,
            mobile_data_enabled: v.mobile_data_enabled,
            airplane_mode: v.airplane_mode,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct AndroidSystemStatus {
    pub os: String,
    pub desktop: Option<String>,
    pub brightness: Option<AndroidBrightnessInfo>,
    pub volume: Option<AndroidVolumeInfo>,
    pub battery: Option<AndroidBatteryInfo>,
    pub connectivity: Option<AndroidConnectivityInfo>,
}

impl From<AndroidSystemStatus> for SystemStatus {
    fn from(v: AndroidSystemStatus) -> Self {
        Self {
            os: v.os,
            desktop: v.desktop,
            brightness: v.brightness.map(Into::into),
            volume: v.volume.map(Into::into),
            battery: v.battery.map(Into::into),
            connectivity: v.connectivity.map(Into::into),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct AndroidInstalledAppInfo {
    pub package_name: String,
    pub label: String,
}

impl From<AndroidInstalledAppInfo> for InstalledAppInfo {
    fn from(v: AndroidInstalledAppInfo) -> Self {
        Self {
            package_name: v.package_name,
            label: v.label,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct AndroidLaunchedAppInfo {
    pub package_name: String,
    pub label: String,
}

impl From<AndroidLaunchedAppInfo> for LaunchedAppInfo {
    fn from(v: AndroidLaunchedAppInfo) -> Self {
        Self {
            package_name: v.package_name,
            label: v.label,
        }
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct AndroidUiBounds {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl From<AndroidUiBounds> for UiBounds {
    fn from(v: AndroidUiBounds) -> Self {
        Self {
            x: v.x,
            y: v.y,
            width: v.width,
            height: v.height,
        }
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct AndroidUiNodeInfo {
    pub id: u32,
    pub role: String,
    pub text: Option<String>,
    pub desc: Option<String>,
    pub resource_id: Option<String>,
    pub clickable: bool,
    pub long_clickable: bool,
    pub editable: bool,
    pub scrollable: bool,
    pub checkable: bool,
    pub checked: Option<bool>,
    pub enabled: bool,
    pub bounds: AndroidUiBounds,
}

impl From<AndroidUiNodeInfo> for UiNodeInfo {
    fn from(v: AndroidUiNodeInfo) -> Self {
        Self {
            id: v.id,
            role: v.role,
            text: v.text,
            desc: v.desc,
            resource_id: v.resource_id,
            clickable: v.clickable,
            long_clickable: v.long_clickable,
            editable: v.editable,
            scrollable: v.scrollable,
            checkable: v.checkable,
            checked: v.checked,
            enabled: v.enabled,
            bounds: v.bounds.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct AndroidUiTreeSnapshot {
    pub snapshot_id: u64,
    pub package_name: Option<String>,
    pub window_count: u32,
    pub total_nodes: u32,
    pub truncated: bool,
    pub nodes: Vec<AndroidUiNodeInfo>,
}

impl From<AndroidUiTreeSnapshot> for UiTreeSnapshot {
    fn from(v: AndroidUiTreeSnapshot) -> Self {
        Self {
            snapshot_id: v.snapshot_id,
            package_name: v.package_name,
            window_count: v.window_count as usize,
            total_nodes: v.total_nodes as usize,
            truncated: v.truncated,
            nodes: v.nodes.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct AndroidClickNodeResult {
    pub method: String,
    pub node_id: Option<u32>,
    pub label: Option<String>,
    pub center_x: f64,
    pub center_y: f64,
}

impl From<AndroidClickNodeResult> for ClickNodeResult {
    fn from(v: AndroidClickNodeResult) -> Self {
        Self {
            method: v.method,
            node_id: v.node_id,
            label: v.label,
            center_x: v.center_x,
            center_y: v.center_y,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct AndroidUiStatus {
    pub phase: String,
    pub kind: String,
    pub tone: String,
    pub status_text: String,
    pub activity_state: String,
    pub active_tool: Option<String>,
    pub playing: bool,
    pub mic_muted: bool,
    pub screen_active: bool,
}

impl From<SessionUiSnapshot> for AndroidUiStatus {
    fn from(snap: SessionUiSnapshot) -> Self {
        let phase = match snap.connection {
            ConnectionPhase::Idle => "idle",
            ConnectionPhase::Connecting => "starting",
            ConnectionPhase::Active => "running",
            ConnectionPhase::Stopping => "stopping",
        }
        .to_string();

        let activity_state = match snap.activity_state {
            live_session::ServerActivityState::Idle => "idle",
            live_session::ServerActivityState::Reconnecting => "reconnecting",
            live_session::ServerActivityState::ToolRunning => "tool_running",
            live_session::ServerActivityState::Thinking => "thinking",
        }
        .to_string();

        Self {
            phase,
            kind: snap.kind.canonical_name().to_string(),
            tone: snap.tone.canonical_name().to_string(),
            status_text: snap.status_text,
            activity_state,
            active_tool: snap.active_tool,
            playing: snap.is_playing,
            mic_muted: snap.mic_muted,
            screen_active: snap.screen_active,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum AndroidBridgeEvent {
    Ready {
        model: String,
        voice: String,
        web_search_enabled: bool,
    },
    UiStateChanged {
        ui: AndroidUiStatus,
    },
    ToolError {
        tool: String,
        message: String,
    },
    GoAway {
        time_left: Option<String>,
    },
    Error {
        message: String,
    },
    Stopped,
}

#[uniffi::export(callback_interface)]
pub trait AndroidHostCallback: Send + Sync {
    fn tap(&self, x: f64, y: f64, button: String, double_click: bool) -> Result<(), BridgeError>;
    fn scroll(
        &self,
        x: Option<f64>,
        y: Option<f64>,
        direction: String,
        ticks: u32,
    ) -> Result<(), BridgeError>;
    fn drag(&self, from_x: f64, from_y: f64, to_x: f64, to_y: f64) -> Result<(), BridgeError>;
    fn capture_snapshot(
        &self,
        max_dimension: u32,
        jpeg_quality: u8,
    ) -> Result<AndroidSnapshotData, BridgeError>;
    fn ground_screen(
        &self,
        target: String,
        context: Option<String>,
        mime_type: String,
        image_bytes: Vec<u8>,
        width: u32,
        height: u32,
    ) -> Result<AndroidGroundingResult, BridgeError>;
    fn type_text(&self, text: String) -> Result<(), BridgeError>;
    fn clipboard_get(&self) -> Result<Option<String>, BridgeError>;
    fn clipboard_set(&self, text: String) -> Result<(), BridgeError>;
    fn clipboard_clear(&self) -> Result<(), BridgeError>;
    fn get_brightness(&self) -> Result<AndroidBrightnessInfo, BridgeError>;
    fn set_brightness(&self, percent: u8) -> Result<AndroidBrightnessInfo, BridgeError>;
    fn get_volume(&self) -> Result<AndroidVolumeInfo, BridgeError>;
    fn set_volume(&self, percent: u8) -> Result<AndroidVolumeInfo, BridgeError>;
    fn set_mute(&self, muted: Option<bool>) -> Result<AndroidVolumeInfo, BridgeError>;
    fn media_action(&self, action: String) -> Result<(), BridgeError>;
    fn get_system_status(&self) -> Result<AndroidSystemStatus, BridgeError>;
    fn device_navigate(&self, action: String) -> Result<(), BridgeError>;
    fn device_open_app(&self, query: String) -> Result<AndroidLaunchedAppInfo, BridgeError>;
    fn device_list_apps(
        &self,
        filter: Option<String>,
        limit: u32,
    ) -> Result<Vec<AndroidInstalledAppInfo>, BridgeError>;
    fn device_open_settings(&self, target: String) -> Result<(), BridgeError>;
    fn device_inspect_ui(
        &self,
        query: Option<String>,
        max_nodes: u32,
    ) -> Result<AndroidUiTreeSnapshot, BridgeError>;
    fn device_click_node(
        &self,
        snapshot_id: Option<u64>,
        node_id: Option<u32>,
        query: Option<String>,
        long_click: bool,
    ) -> Result<AndroidClickNodeResult, BridgeError>;
    fn on_event(&self, event: AndroidBridgeEvent);
}
