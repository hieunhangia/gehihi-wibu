//! OS-independent mobile/device control port (navigation, app launch/list, settings panels).

use std::sync::Arc;

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceNavAction {
    Back,
    Home,
    Recents,
    Notifications,
    QuickSettings,
    LockScreen,
}

impl DeviceNavAction {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "back" => Some(Self::Back),
            "home" => Some(Self::Home),
            "recents" => Some(Self::Recents),
            "notifications" => Some(Self::Notifications),
            "quick_settings" | "quicksettings" => Some(Self::QuickSettings),
            "lock_screen" | "lockscreen" => Some(Self::LockScreen),
            _ => None,
        }
    }

    pub fn canonical_name(self) -> &'static str {
        match self {
            Self::Back => "back",
            Self::Home => "home",
            Self::Recents => "recents",
            Self::Notifications => "notifications",
            Self::QuickSettings => "quick_settings",
            Self::LockScreen => "lock_screen",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsTarget {
    Wifi,
    Internet,
    Bluetooth,
    Volume,
    Display,
    Battery,
    Apps,
    Location,
    Notifications,
    Main,
}

impl SettingsTarget {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "wifi" | "wi-fi" => Some(Self::Wifi),
            "internet" => Some(Self::Internet),
            "bluetooth" => Some(Self::Bluetooth),
            "volume" => Some(Self::Volume),
            "display" => Some(Self::Display),
            "battery" => Some(Self::Battery),
            "apps" => Some(Self::Apps),
            "location" => Some(Self::Location),
            "notifications" => Some(Self::Notifications),
            "main" | "general" | "settings" => Some(Self::Main),
            _ => None,
        }
    }

    pub fn canonical_name(self) -> &'static str {
        match self {
            Self::Wifi => "wifi",
            Self::Internet => "internet",
            Self::Bluetooth => "bluetooth",
            Self::Volume => "volume",
            Self::Display => "display",
            Self::Battery => "battery",
            Self::Apps => "apps",
            Self::Location => "location",
            Self::Notifications => "notifications",
            Self::Main => "main",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledAppInfo {
    pub package_name: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchedAppInfo {
    pub package_name: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UiBounds {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UiNodeInfo {
    pub id: u32,
    pub role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desc: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_id: Option<String>,
    pub clickable: bool,
    pub long_clickable: bool,
    pub editable: bool,
    pub scrollable: bool,
    pub checkable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checked: Option<bool>,
    pub enabled: bool,
    pub bounds: UiBounds,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UiTreeSnapshot {
    pub snapshot_id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package_name: Option<String>,
    pub window_count: usize,
    pub total_nodes: usize,
    pub truncated: bool,
    pub nodes: Vec<UiNodeInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClickNodeTarget {
    pub snapshot_id: Option<u64>,
    pub node_id: Option<u32>,
    pub query: Option<String>,
    pub long_click: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClickNodeResult {
    pub method: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub center_x: f64,
    pub center_y: f64,
}

pub trait DeviceControlPort: Send + Sync {
    fn navigate(&self, action: DeviceNavAction) -> Result<()>;
    fn open_app(&self, query: &str) -> Result<LaunchedAppInfo>;
    fn list_apps(&self, filter: Option<&str>, limit: usize) -> Result<Vec<InstalledAppInfo>>;
    fn open_settings(&self, target: SettingsTarget) -> Result<()>;
    fn inspect_ui(&self, query: Option<&str>, max_nodes: usize) -> Result<UiTreeSnapshot>;
    fn click_node(&self, target: &ClickNodeTarget) -> Result<ClickNodeResult>;
}

pub struct UnsupportedDeviceControl;

impl DeviceControlPort for UnsupportedDeviceControl {
    fn navigate(&self, _action: DeviceNavAction) -> Result<()> {
        bail!("Device control is only supported when a mobile/Android backend is attached")
    }

    fn open_app(&self, _query: &str) -> Result<LaunchedAppInfo> {
        bail!("Device control is only supported when a mobile/Android backend is attached")
    }

    fn list_apps(&self, _filter: Option<&str>, _limit: usize) -> Result<Vec<InstalledAppInfo>> {
        bail!("Device control is only supported when a mobile/Android backend is attached")
    }

    fn open_settings(&self, _target: SettingsTarget) -> Result<()> {
        bail!("Device control is only supported when a mobile/Android backend is attached")
    }

    fn inspect_ui(&self, _query: Option<&str>, _max_nodes: usize) -> Result<UiTreeSnapshot> {
        bail!("Device control is only supported when a mobile/Android backend is attached")
    }

    fn click_node(&self, _target: &ClickNodeTarget) -> Result<ClickNodeResult> {
        bail!("Device control is only supported when a mobile/Android backend is attached")
    }
}

pub fn create_platform_device_control() -> Arc<dyn DeviceControlPort> {
    Arc::new(UnsupportedDeviceControl)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_nav_action_parse_and_canonical() {
        assert_eq!(DeviceNavAction::parse("back"), Some(DeviceNavAction::Back));
        assert_eq!(DeviceNavAction::parse(" HOME "), Some(DeviceNavAction::Home));
        assert_eq!(
            DeviceNavAction::parse("Recents"),
            Some(DeviceNavAction::Recents)
        );
        assert_eq!(
            DeviceNavAction::parse("notifications"),
            Some(DeviceNavAction::Notifications)
        );
        assert_eq!(
            DeviceNavAction::parse("quick_settings"),
            Some(DeviceNavAction::QuickSettings)
        );
        assert_eq!(
            DeviceNavAction::parse("QuickSettings"),
            Some(DeviceNavAction::QuickSettings)
        );
        assert_eq!(
            DeviceNavAction::parse("lock_screen"),
            Some(DeviceNavAction::LockScreen)
        );
        assert_eq!(
            DeviceNavAction::parse("lockscreen"),
            Some(DeviceNavAction::LockScreen)
        );
        assert_eq!(DeviceNavAction::parse("power_off"), None);
        assert_eq!(DeviceNavAction::parse(""), None);

        assert_eq!(DeviceNavAction::Back.canonical_name(), "back");
        assert_eq!(DeviceNavAction::Home.canonical_name(), "home");
        assert_eq!(DeviceNavAction::Recents.canonical_name(), "recents");
        assert_eq!(
            DeviceNavAction::Notifications.canonical_name(),
            "notifications"
        );
        assert_eq!(
            DeviceNavAction::QuickSettings.canonical_name(),
            "quick_settings"
        );
        assert_eq!(DeviceNavAction::LockScreen.canonical_name(), "lock_screen");
    }

    #[test]
    fn settings_target_parse_and_canonical() {
        assert_eq!(SettingsTarget::parse("wifi"), Some(SettingsTarget::Wifi));
        assert_eq!(
            SettingsTarget::parse(" Wi-Fi "),
            Some(SettingsTarget::Wifi)
        );
        assert_eq!(
            SettingsTarget::parse("internet"),
            Some(SettingsTarget::Internet)
        );
        assert_eq!(
            SettingsTarget::parse("BLUETOOTH"),
            Some(SettingsTarget::Bluetooth)
        );
        assert_eq!(
            SettingsTarget::parse("volume"),
            Some(SettingsTarget::Volume)
        );
        assert_eq!(
            SettingsTarget::parse("display"),
            Some(SettingsTarget::Display)
        );
        assert_eq!(
            SettingsTarget::parse("battery"),
            Some(SettingsTarget::Battery)
        );
        assert_eq!(SettingsTarget::parse("apps"), Some(SettingsTarget::Apps));
        assert_eq!(
            SettingsTarget::parse("location"),
            Some(SettingsTarget::Location)
        );
        assert_eq!(
            SettingsTarget::parse("notifications"),
            Some(SettingsTarget::Notifications)
        );
        assert_eq!(SettingsTarget::parse("main"), Some(SettingsTarget::Main));
        assert_eq!(SettingsTarget::parse("general"), Some(SettingsTarget::Main));
        assert_eq!(
            SettingsTarget::parse("settings"),
            Some(SettingsTarget::Main)
        );
        assert_eq!(SettingsTarget::parse("developer"), None);
        assert_eq!(SettingsTarget::parse(""), None);

        assert_eq!(SettingsTarget::Wifi.canonical_name(), "wifi");
        assert_eq!(SettingsTarget::Internet.canonical_name(), "internet");
        assert_eq!(SettingsTarget::Bluetooth.canonical_name(), "bluetooth");
        assert_eq!(SettingsTarget::Volume.canonical_name(), "volume");
        assert_eq!(SettingsTarget::Display.canonical_name(), "display");
        assert_eq!(SettingsTarget::Battery.canonical_name(), "battery");
        assert_eq!(SettingsTarget::Apps.canonical_name(), "apps");
        assert_eq!(SettingsTarget::Location.canonical_name(), "location");
        assert_eq!(
            SettingsTarget::Notifications.canonical_name(),
            "notifications"
        );
        assert_eq!(SettingsTarget::Main.canonical_name(), "main");
    }

    #[test]
    fn unsupported_device_control_returns_errors() {
        let port = create_platform_device_control();
        let expected = "Device control is only supported when a mobile/Android backend is attached";
        assert!(port.navigate(DeviceNavAction::Home).unwrap_err().to_string().contains(expected));
        assert!(port.open_app("Settings").unwrap_err().to_string().contains(expected));
        assert!(port.list_apps(None, 10).unwrap_err().to_string().contains(expected));
        assert!(port.open_settings(SettingsTarget::Wifi).unwrap_err().to_string().contains(expected));
        assert!(port.inspect_ui(None, 80).unwrap_err().to_string().contains(expected));
        assert!(
            port.click_node(&ClickNodeTarget {
                snapshot_id: Some(1),
                node_id: Some(2),
                query: None,
                long_click: false,
            })
            .unwrap_err()
            .to_string()
            .contains(expected)
        );
    }

    #[test]
    fn ui_tree_and_click_node_serde_roundtrip() {
        let snapshot = UiTreeSnapshot {
            snapshot_id: 7,
            package_name: Some("com.android.settings".to_string()),
            window_count: 1,
            total_nodes: 24,
            truncated: true,
            nodes: vec![UiNodeInfo {
                id: 3,
                role: "switch".to_string(),
                text: Some("Wi-Fi".to_string()),
                desc: None,
                resource_id: Some("android:id/switch_widget".to_string()),
                clickable: true,
                long_clickable: false,
                editable: false,
                scrollable: false,
                checkable: true,
                checked: Some(true),
                enabled: true,
                bounds: UiBounds {
                    x: 0.75,
                    y: 0.2,
                    width: 0.15,
                    height: 0.06,
                },
            }],
        };

        let encoded = serde_json::to_string(&snapshot).unwrap();
        assert!(!encoded.contains("\"desc\""));
        let decoded: UiTreeSnapshot = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, snapshot);

        let result = ClickNodeResult {
            method: "accessibility_action".to_string(),
            node_id: Some(3),
            label: Some("Wi-Fi".to_string()),
            center_x: 0.825,
            center_y: 0.23,
        };
        let encoded_res = serde_json::to_string(&result).unwrap();
        let decoded_res: ClickNodeResult = serde_json::from_str(&encoded_res).unwrap();
        assert_eq!(decoded_res, result);

        let result_sparse = ClickNodeResult {
            method: "gesture_tap".to_string(),
            node_id: None,
            label: None,
            center_x: 0.5,
            center_y: 0.5,
        };
        let encoded_sparse = serde_json::to_string(&result_sparse).unwrap();
        assert!(!encoded_sparse.contains("\"node_id\""));
        assert!(!encoded_sparse.contains("\"label\""));
        let decoded_sparse: ClickNodeResult = serde_json::from_str(&encoded_sparse).unwrap();
        assert_eq!(decoded_sparse, result_sparse);
    }
}
