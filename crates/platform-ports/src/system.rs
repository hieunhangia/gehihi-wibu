//! OS-independent system control port traits and DTOs (brightness, volume, mute, media, status).

use anyhow::Result;
use serde::{Deserialize, Serialize};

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

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectivityInfo {
    pub wifi_enabled: Option<bool>,
    pub wifi_ssid: Option<String>,
    pub bluetooth_enabled: Option<bool>,
    pub mobile_data_enabled: Option<bool>,
    pub airplane_mode: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemStatus {
    pub os: String,
    pub desktop: Option<String>,
    pub brightness: Option<BrightnessInfo>,
    pub volume: Option<VolumeInfo>,
    pub battery: Option<BatteryInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connectivity: Option<ConnectivityInfo>,
}

/// Apply a signed delta to a `0..=100` percentage, clamping to `[0, 100]`.
pub fn clamp_delta_percent(current: u8, delta: i16) -> u8 {
    (i16::from(current) + delta).clamp(0, 100) as u8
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_action_parse_and_canonical() {
        assert_eq!(
            MediaAction::parse("play_pause"),
            Some(MediaAction::PlayPause)
        );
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
    fn connectivity_info_serde_skips_when_none() {
        let without = SystemStatus {
            os: "linux".to_string(),
            desktop: Some("Hyprland".to_string()),
            brightness: None,
            volume: None,
            battery: None,
            connectivity: None,
        };
        let json_without = serde_json::to_value(&without).unwrap();
        assert!(json_without.get("connectivity").is_none());
        let decoded_without: SystemStatus = serde_json::from_value(json_without).unwrap();
        assert_eq!(decoded_without.connectivity, None);

        let with = SystemStatus {
            connectivity: Some(ConnectivityInfo {
                wifi_enabled: Some(true),
                wifi_ssid: Some("HomeWifi".to_string()),
                bluetooth_enabled: Some(false),
                mobile_data_enabled: Some(true),
                airplane_mode: Some(false),
            }),
            ..without
        };
        let json_with = serde_json::to_value(&with).unwrap();
        assert_eq!(json_with["connectivity"]["wifi_enabled"], true);
        assert_eq!(json_with["connectivity"]["wifi_ssid"], "HomeWifi");
        assert_eq!(json_with["connectivity"]["bluetooth_enabled"], false);
        assert_eq!(json_with["connectivity"]["mobile_data_enabled"], true);
        assert_eq!(json_with["connectivity"]["airplane_mode"], false);
        let decoded_with: SystemStatus = serde_json::from_value(json_with).unwrap();
        assert_eq!(decoded_with.connectivity, with.connectivity);
    }
}
