use serde::{Deserialize, Serialize};

use crate::state::{ServerActivity, ServerActivityState};
use crate::tool::DEFAULT_TOOL_BUSY_STATUS_TEXT;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ConnectionPhase {
    #[default]
    Idle,
    Connecting,
    Active,
    Stopping,
}

impl ConnectionPhase {
    pub fn canonical_name(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Connecting => "connecting",
            Self::Active => "active",
            Self::Stopping => "stopping",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UiStatusKind {
    Idle,
    Connecting,
    Stopping,
    Reconnecting,
    Listening,
    Muted,
    Speaking,
    ToolRunning,
    Thinking,
}

impl UiStatusKind {
    pub fn canonical_name(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Connecting => "connecting",
            Self::Stopping => "stopping",
            Self::Reconnecting => "reconnecting",
            Self::Listening => "listening",
            Self::Muted => "muted",
            Self::Speaking => "speaking",
            Self::ToolRunning => "tool_running",
            Self::Thinking => "thinking",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UiStatusTone {
    Idle,
    Connecting,
    Stopping,
    Listening,
    Muted,
    Speaking,
    Busy,
}

impl UiStatusTone {
    pub fn canonical_name(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Connecting => "connecting",
            Self::Stopping => "stopping",
            Self::Listening => "listening",
            Self::Muted => "muted",
            Self::Speaking => "speaking",
            Self::Busy => "busy",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UiStatusView<'a> {
    pub kind: UiStatusKind,
    pub tone: UiStatusTone,
    pub status_text: &'a str,
}

/// Serializable owned snapshot of [`SessionUiState`] suitable for cross-FFI UI rendering (e.g., Android).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionUiSnapshot {
    pub connection: ConnectionPhase,
    pub kind: UiStatusKind,
    pub tone: UiStatusTone,
    pub status_text: String,
    pub is_playing: bool,
    pub is_barge_in_active: bool,
    pub mic_muted: bool,
    pub screen_active: bool,
    pub activity_state: ServerActivityState,
    pub active_tool: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionUiState {
    pub connection: ConnectionPhase,
    pub is_playing: bool,
    pub is_barge_in_active: bool,
    pub mic_muted: bool,
    pub screen_active: bool,
    pub server_activity: ServerActivity,
}

impl Default for SessionUiState {
    fn default() -> Self {
        Self {
            connection: ConnectionPhase::Idle,
            is_playing: false,
            is_barge_in_active: false,
            mic_muted: false,
            screen_active: true,
            server_activity: ServerActivity::idle(),
        }
    }
}

impl SessionUiState {
    pub fn on_connect_started(&mut self) {
        self.connection = ConnectionPhase::Connecting;
        self.is_playing = false;
        self.is_barge_in_active = false;
        self.server_activity = ServerActivity::idle();
    }

    pub fn on_ready(&mut self) {
        self.connection = ConnectionPhase::Active;
        self.server_activity = ServerActivity::idle();
    }

    pub fn on_stopping(&mut self) {
        self.connection = ConnectionPhase::Stopping;
    }

    pub fn on_stopped(&mut self) {
        self.connection = ConnectionPhase::Idle;
        self.is_playing = false;
        self.is_barge_in_active = false;
        self.server_activity = ServerActivity::idle();
    }

    pub fn on_server_activity(&mut self, activity: ServerActivity) {
        if activity.state == ServerActivityState::Reconnecting {
            self.is_barge_in_active = false;
        }
        self.server_activity = activity;
    }

    pub fn on_playback_changed(&mut self, playing: bool) {
        self.is_playing = playing;
        if !playing {
            self.is_barge_in_active = false;
        }
    }

    pub fn on_barge_in_changed(&mut self, active: bool) {
        self.is_barge_in_active = active && !self.mic_muted;
    }

    pub fn on_mic_muted_changed(&mut self, muted: bool) {
        self.mic_muted = muted;
        if muted {
            self.is_barge_in_active = false;
        }
    }

    pub fn on_screen_active_changed(&mut self, active: bool) {
        self.screen_active = active;
    }

    pub fn on_interrupted(&mut self) {
        self.is_barge_in_active = false;
    }

    pub fn on_turn_complete(&mut self) {
        if !self.is_playing {
            self.is_barge_in_active = false;
        }
    }

    /// Build an owned serializable snapshot of the current UI state and derived status view.
    pub fn snapshot(&self) -> SessionUiSnapshot {
        let view = self.derive_status();
        SessionUiSnapshot {
            connection: self.connection,
            kind: view.kind,
            tone: view.tone,
            status_text: view.status_text.to_string(),
            is_playing: self.is_playing,
            is_barge_in_active: self.is_barge_in_active,
            mic_muted: self.mic_muted,
            screen_active: self.screen_active,
            activity_state: self.server_activity.state,
            active_tool: self.server_activity.tool.clone(),
        }
    }

    /// Derive the deterministic UI status view according to the shared priority hierarchy.
    pub fn derive_status(&self) -> UiStatusView<'_> {
        match self.connection {
            ConnectionPhase::Connecting => UiStatusView {
                kind: UiStatusKind::Connecting,
                tone: UiStatusTone::Connecting,
                status_text: "Đang kết nối...",
            },
            ConnectionPhase::Stopping => UiStatusView {
                kind: UiStatusKind::Stopping,
                tone: UiStatusTone::Stopping,
                status_text: "Đang dừng...",
            },
            ConnectionPhase::Idle => UiStatusView {
                kind: UiStatusKind::Idle,
                tone: UiStatusTone::Idle,
                status_text: "Sẵn sàng nói chuyện",
            },
            ConnectionPhase::Active => {
                if self.server_activity.state == ServerActivityState::Reconnecting {
                    return UiStatusView {
                        kind: UiStatusKind::Reconnecting,
                        tone: UiStatusTone::Connecting,
                        status_text: "Đang giữ kết nối...",
                    };
                }

                if self.is_barge_in_active && !self.mic_muted {
                    return UiStatusView {
                        kind: UiStatusKind::Listening,
                        tone: UiStatusTone::Listening,
                        status_text: listening_status_text(self.screen_active),
                    };
                }

                if self.is_playing {
                    return UiStatusView {
                        kind: UiStatusKind::Speaking,
                        tone: UiStatusTone::Speaking,
                        status_text: "Trợ lý đang trả lời...",
                    };
                }

                if self.server_activity.state == ServerActivityState::ToolRunning {
                    let status_text = self
                        .server_activity
                        .label
                        .as_deref()
                        .unwrap_or(DEFAULT_TOOL_BUSY_STATUS_TEXT);
                    return UiStatusView {
                        kind: UiStatusKind::ToolRunning,
                        tone: UiStatusTone::Busy,
                        status_text,
                    };
                }

                if self.server_activity.state == ServerActivityState::Thinking {
                    return UiStatusView {
                        kind: UiStatusKind::Thinking,
                        tone: UiStatusTone::Busy,
                        status_text: "Trợ lý đang suy nghĩ...",
                    };
                }

                if self.mic_muted {
                    let status_text = if self.screen_active {
                        "Micro đang tắt · Vẫn đang xem màn hình"
                    } else {
                        "Micro đang tắt"
                    };
                    return UiStatusView {
                        kind: UiStatusKind::Muted,
                        tone: UiStatusTone::Muted,
                        status_text,
                    };
                }

                UiStatusView {
                    kind: UiStatusKind::Listening,
                    tone: UiStatusTone::Listening,
                    status_text: listening_status_text(self.screen_active),
                }
            }
        }
    }
}

fn listening_status_text(screen_active: bool) -> &'static str {
    if screen_active {
        "Đang nghe và xem màn hình..."
    } else {
        "Đang nghe bạn nói..."
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derive_status_covers_all_9_priority_states() {
        let mut ui = SessionUiState::default();

        // 3. Idle
        let v = ui.derive_status();
        assert_eq!(v.kind, UiStatusKind::Idle);
        assert_eq!(v.tone, UiStatusTone::Idle);
        assert_eq!(v.status_text, "Sẵn sàng nói chuyện");

        // 1. Connecting
        ui.on_connect_started();
        let v = ui.derive_status();
        assert_eq!(v.kind, UiStatusKind::Connecting);
        assert_eq!(v.tone, UiStatusTone::Connecting);
        assert_eq!(v.status_text, "Đang kết nối...");

        // 2. Stopping
        ui.on_stopping();
        let v = ui.derive_status();
        assert_eq!(v.kind, UiStatusKind::Stopping);
        assert_eq!(v.tone, UiStatusTone::Stopping);
        assert_eq!(v.status_text, "Đang dừng...");

        // 10. Active default (Listening with screen_active = true / false)
        ui.on_ready();
        let v = ui.derive_status();
        assert_eq!(v.kind, UiStatusKind::Listening);
        assert_eq!(v.tone, UiStatusTone::Listening);
        assert_eq!(v.status_text, "Đang nghe và xem màn hình...");

        ui.on_screen_active_changed(false);
        let v = ui.derive_status();
        assert_eq!(v.kind, UiStatusKind::Listening);
        assert_eq!(v.status_text, "Đang nghe bạn nói...");

        // 9. Muted (screen_active false / true)
        ui.on_mic_muted_changed(true);
        let v = ui.derive_status();
        assert_eq!(v.kind, UiStatusKind::Muted);
        assert_eq!(v.tone, UiStatusTone::Muted);
        assert_eq!(v.status_text, "Micro đang tắt");

        ui.on_screen_active_changed(true);
        let v = ui.derive_status();
        assert_eq!(v.kind, UiStatusKind::Muted);
        assert_eq!(v.status_text, "Micro đang tắt · Vẫn đang xem màn hình");

        // mic_muted suppresses barge_in
        ui.on_barge_in_changed(true);
        assert!(!ui.is_barge_in_active);
        assert_eq!(ui.derive_status().kind, UiStatusKind::Muted);
        ui.on_mic_muted_changed(false);

        // 8. Thinking
        ui.on_server_activity(ServerActivity::thinking());
        let v = ui.derive_status();
        assert_eq!(v.kind, UiStatusKind::Thinking);
        assert_eq!(v.tone, UiStatusTone::Busy);
        assert_eq!(v.status_text, "Trợ lý đang suy nghĩ...");

        // 7. ToolRunning (default fallback and custom label)
        ui.on_server_activity(ServerActivity::tool_running("web_search", ""));
        let v = ui.derive_status();
        assert_eq!(v.kind, UiStatusKind::ToolRunning);
        assert_eq!(v.tone, UiStatusTone::Busy);
        assert_eq!(v.status_text, DEFAULT_TOOL_BUSY_STATUS_TEXT);

        ui.on_server_activity(ServerActivity::tool_running(
            "web_search",
            "Đang tra cứu thông tin...",
        ));
        let v = ui.derive_status();
        assert_eq!(v.kind, UiStatusKind::ToolRunning);
        assert_eq!(v.status_text, "Đang tra cứu thông tin...");

        // 6. Speaking overrides ToolRunning and Thinking
        ui.on_playback_changed(true);
        let v = ui.derive_status();
        assert_eq!(v.kind, UiStatusKind::Speaking);
        assert_eq!(v.tone, UiStatusTone::Speaking);
        assert_eq!(v.status_text, "Trợ lý đang trả lời...");

        // 5. Barge-in overrides Speaking when not muted (both screen_active true & false)
        ui.on_barge_in_changed(true);
        let v = ui.derive_status();
        assert_eq!(v.kind, UiStatusKind::Listening);
        assert_eq!(v.tone, UiStatusTone::Listening);
        assert_eq!(v.status_text, "Đang nghe và xem màn hình...");

        ui.on_screen_active_changed(false);
        assert_eq!(ui.derive_status().status_text, "Đang nghe bạn nói...");

        // Muting during barge-in clears barge-in and falls back to Speaking if still playing
        ui.on_mic_muted_changed(true);
        assert!(!ui.is_barge_in_active);
        assert_eq!(ui.derive_status().kind, UiStatusKind::Speaking);
        ui.on_mic_muted_changed(false);

        // 4. Reconnecting overrides Speaking, ToolRunning, Thinking, and clears barge-in
        ui.on_barge_in_changed(true);
        ui.on_server_activity(ServerActivity::reconnecting());
        assert!(!ui.is_barge_in_active);
        let v = ui.derive_status();
        assert_eq!(v.kind, UiStatusKind::Reconnecting);
        assert_eq!(v.tone, UiStatusTone::Connecting);
        assert_eq!(v.status_text, "Đang giữ kết nối...");

        // Stopped resets transient flags
        ui.on_stopped();
        assert_eq!(ui.connection, ConnectionPhase::Idle);
        assert!(!ui.is_playing);
        assert!(!ui.is_barge_in_active);
        assert_eq!(ui.server_activity, ServerActivity::idle());
    }
}
