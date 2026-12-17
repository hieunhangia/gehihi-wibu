use crate::session::state::{ServerActivity, ServerActivityState};
use crate::tools::DEFAULT_TOOL_BUSY_STATUS_TEXT;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ConnectionPhase {
    #[default]
    Idle,
    Connecting,
    Active,
    Stopping,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiStatusTone {
    Idle,
    Connecting,
    Stopping,
    Listening,
    Muted,
    Speaking,
    Busy,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiStatusView {
    pub kind: UiStatusKind,
    pub tone: UiStatusTone,
    pub status_text: String,
    pub primary_button_label: &'static str,
    pub show_input_level: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SubtitleState {
    pub assistant_turn_active: bool,
    pub uses_output_transcript: bool,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubtitleSource {
    OutputTranscript,
    TextDelta,
}

/// Concatenate a streaming transcript delta onto `existing` without introducing double spaces.
pub fn append_transcript_chunk(existing: &str, delta: &str) -> String {
    if delta.is_empty() {
        return existing.to_string();
    }
    if existing.is_empty() {
        return delta.trim_start().to_string();
    }
    let existing_ends_ws = existing.chars().last().is_some_and(char::is_whitespace);
    let delta_starts_ws = delta.chars().next().is_some_and(char::is_whitespace);
    if existing_ends_ws && delta_starts_ws {
        format!("{existing}{}", delta.trim_start())
    } else {
        format!("{existing}{delta}")
    }
}

impl SubtitleState {
    /// Apply an incoming assistant subtitle delta, deduplicating `TextDelta` once `OutputTranscript` is active.
    pub fn apply_delta(&mut self, delta: &str, source: SubtitleSource) {
        if delta.is_empty() {
            return;
        }
        if self.assistant_turn_active
            && source == SubtitleSource::TextDelta
            && self.uses_output_transcript
        {
            return;
        }
        if !self.assistant_turn_active {
            self.text.clear();
            self.uses_output_transcript = source == SubtitleSource::OutputTranscript;
            self.assistant_turn_active = true;
        } else if source == SubtitleSource::OutputTranscript {
            self.uses_output_transcript = true;
        }

        self.text = append_transcript_chunk(&self.text, delta);
    }

    /// Mark the assistant turn finished while keeping the last subtitle text visible.
    pub fn end_turn(&mut self) {
        self.assistant_turn_active = false;
        self.uses_output_transcript = false;
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopUiState {
    pub connection: ConnectionPhase,
    pub is_playing: bool,
    pub is_barge_in_active: bool,
    pub mic_muted: bool,
    pub screen_active: bool,
    pub server_activity: ServerActivity,
    pub subtitle: SubtitleState,
}

impl Default for DesktopUiState {
    fn default() -> Self {
        Self {
            connection: ConnectionPhase::Idle,
            is_playing: false,
            is_barge_in_active: false,
            mic_muted: false,
            screen_active: true,
            server_activity: ServerActivity::idle(),
            subtitle: SubtitleState::default(),
        }
    }
}

impl DesktopUiState {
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
        self.subtitle.end_turn();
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
        self.subtitle.end_turn();
    }

    pub fn on_turn_complete(&mut self) {
        if !self.is_playing {
            self.is_barge_in_active = false;
        }
        self.subtitle.end_turn();
    }

    /// Derive the deterministic UI status view according to the desktop priority hierarchy.
    pub fn derive_status(&self) -> UiStatusView {
        match self.connection {
            ConnectionPhase::Connecting => UiStatusView {
                kind: UiStatusKind::Connecting,
                tone: UiStatusTone::Connecting,
                status_text: "Đang kết nối...".to_string(),
                primary_button_label: "Hủy kết nối",
                show_input_level: false,
            },
            ConnectionPhase::Stopping => UiStatusView {
                kind: UiStatusKind::Stopping,
                tone: UiStatusTone::Stopping,
                status_text: "Đang dừng...".to_string(),
                primary_button_label: "Đang dừng...",
                show_input_level: false,
            },
            ConnectionPhase::Idle => UiStatusView {
                kind: UiStatusKind::Idle,
                tone: UiStatusTone::Idle,
                status_text: "Sẵn sàng nói chuyện".to_string(),
                primary_button_label: "Bắt đầu",
                show_input_level: false,
            },
            ConnectionPhase::Active => {
                if self.server_activity.state == ServerActivityState::Reconnecting {
                    return UiStatusView {
                        kind: UiStatusKind::Reconnecting,
                        tone: UiStatusTone::Connecting,
                        status_text: "Đang giữ kết nối...".to_string(),
                        primary_button_label: "Dừng lại",
                        show_input_level: false,
                    };
                }

                if self.is_barge_in_active && !self.mic_muted {
                    return UiStatusView {
                        kind: UiStatusKind::Listening,
                        tone: UiStatusTone::Listening,
                        status_text: listening_status_text(self.screen_active),
                        primary_button_label: "Dừng lại",
                        show_input_level: true,
                    };
                }

                if self.is_playing {
                    return UiStatusView {
                        kind: UiStatusKind::Speaking,
                        tone: UiStatusTone::Speaking,
                        status_text: "Trợ lý đang trả lời...".to_string(),
                        primary_button_label: "Dừng lại",
                        show_input_level: false,
                    };
                }

                if self.server_activity.state == ServerActivityState::ToolRunning {
                    let status_text = self
                        .server_activity
                        .label
                        .clone()
                        .unwrap_or_else(|| DEFAULT_TOOL_BUSY_STATUS_TEXT.to_string());
                    return UiStatusView {
                        kind: UiStatusKind::ToolRunning,
                        tone: UiStatusTone::Busy,
                        status_text,
                        primary_button_label: "Dừng lại",
                        show_input_level: false,
                    };
                }

                if self.server_activity.state == ServerActivityState::Thinking {
                    return UiStatusView {
                        kind: UiStatusKind::Thinking,
                        tone: UiStatusTone::Busy,
                        status_text: "Trợ lý đang suy nghĩ...".to_string(),
                        primary_button_label: "Dừng lại",
                        show_input_level: false,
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
                        status_text: status_text.to_string(),
                        primary_button_label: "Dừng lại",
                        show_input_level: false,
                    };
                }

                UiStatusView {
                    kind: UiStatusKind::Listening,
                    tone: UiStatusTone::Listening,
                    status_text: listening_status_text(self.screen_active),
                    primary_button_label: "Dừng lại",
                    show_input_level: true,
                }
            }
        }
    }
}

fn listening_status_text(screen_active: bool) -> String {
    if screen_active {
        "Đang nghe và xem màn hình...".to_string()
    } else {
        "Đang nghe bạn nói...".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derive_status_covers_all_10_priority_states() {
        let mut ui = DesktopUiState::default();

        // 3. Idle
        let v = ui.derive_status();
        assert_eq!(v.kind, UiStatusKind::Idle);
        assert_eq!(v.tone, UiStatusTone::Idle);
        assert_eq!(v.status_text, "Sẵn sàng nói chuyện");
        assert_eq!(v.primary_button_label, "Bắt đầu");
        assert!(!v.show_input_level);

        // 1. Connecting
        ui.on_connect_started();
        let v = ui.derive_status();
        assert_eq!(v.kind, UiStatusKind::Connecting);
        assert_eq!(v.tone, UiStatusTone::Connecting);
        assert_eq!(v.status_text, "Đang kết nối...");
        assert_eq!(v.primary_button_label, "Hủy kết nối");
        assert!(!v.show_input_level);

        // 2. Stopping
        ui.on_stopping();
        let v = ui.derive_status();
        assert_eq!(v.kind, UiStatusKind::Stopping);
        assert_eq!(v.tone, UiStatusTone::Stopping);
        assert_eq!(v.status_text, "Đang dừng...");
        assert_eq!(v.primary_button_label, "Đang dừng...");
        assert!(!v.show_input_level);

        // 10. Active default (Listening with screen_active = true / false)
        ui.on_ready();
        let v = ui.derive_status();
        assert_eq!(v.kind, UiStatusKind::Listening);
        assert_eq!(v.tone, UiStatusTone::Listening);
        assert_eq!(v.status_text, "Đang nghe và xem màn hình...");
        assert_eq!(v.primary_button_label, "Dừng lại");
        assert!(v.show_input_level);

        ui.on_screen_active_changed(false);
        let v = ui.derive_status();
        assert_eq!(v.kind, UiStatusKind::Listening);
        assert_eq!(v.status_text, "Đang nghe bạn nói...");
        assert!(v.show_input_level);

        // 9. Muted (screen_active false / true)
        ui.on_mic_muted_changed(true);
        let v = ui.derive_status();
        assert_eq!(v.kind, UiStatusKind::Muted);
        assert_eq!(v.tone, UiStatusTone::Muted);
        assert_eq!(v.status_text, "Micro đang tắt");
        assert_eq!(v.primary_button_label, "Dừng lại");
        assert!(!v.show_input_level);

        ui.on_screen_active_changed(true);
        let v = ui.derive_status();
        assert_eq!(v.kind, UiStatusKind::Muted);
        assert_eq!(v.status_text, "Micro đang tắt · Vẫn đang xem màn hình");
        assert!(!v.show_input_level);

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
        assert!(!v.show_input_level);

        // 7. ToolRunning (default fallback and custom label)
        ui.on_server_activity(ServerActivity::tool_running("web_search", ""));
        let v = ui.derive_status();
        assert_eq!(v.kind, UiStatusKind::ToolRunning);
        assert_eq!(v.tone, UiStatusTone::Busy);
        assert_eq!(v.status_text, DEFAULT_TOOL_BUSY_STATUS_TEXT);
        assert!(!v.show_input_level);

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
        assert!(!v.show_input_level);

        // 5. Barge-in overrides Speaking when not muted (both screen_active true & false)
        ui.on_barge_in_changed(true);
        let v = ui.derive_status();
        assert_eq!(v.kind, UiStatusKind::Listening);
        assert_eq!(v.tone, UiStatusTone::Listening);
        assert_eq!(v.status_text, "Đang nghe và xem màn hình...");
        assert!(v.show_input_level);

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
        assert_eq!(v.primary_button_label, "Dừng lại");
        assert!(!v.show_input_level);

        // Stopped resets transient flags
        ui.on_stopped();
        assert_eq!(ui.connection, ConnectionPhase::Idle);
        assert!(!ui.is_playing);
        assert!(!ui.is_barge_in_active);
        assert_eq!(ui.server_activity, ServerActivity::idle());
    }

    #[test]
    fn append_transcript_chunk_handles_whitespace_and_fragments() {
        assert_eq!(append_transcript_chunk("", ""), "");
        assert_eq!(append_transcript_chunk("Xin chào", ""), "Xin chào");
        assert_eq!(append_transcript_chunk("", "   Xin chào"), "Xin chào");
        assert_eq!(append_transcript_chunk("Xin ", "  chào"), "Xin chào");
        assert_eq!(append_transcript_chunk("Xin", " chào"), "Xin chào");
        assert_eq!(append_transcript_chunk("tuyệt ", "vời"), "tuyệt vời");
        assert_eq!(append_transcript_chunk("thành", " công"), "thành công");
        assert_eq!(append_transcript_chunk("trợ", " lý"), "trợ lý");
        assert_eq!(append_transcript_chunk("hel", "lo"), "hello");
    }

    #[test]
    fn subtitle_state_deduplicates_and_resets_across_turns() {
        let mut sub = SubtitleState::default();

        // Empty delta is ignored
        sub.apply_delta("", SubtitleSource::TextDelta);
        assert!(!sub.assistant_turn_active);
        assert_eq!(sub.text, "");

        // TextDelta works when no OutputTranscript has arrived yet
        sub.apply_delta("  Chào", SubtitleSource::TextDelta);
        assert!(sub.assistant_turn_active);
        assert!(!sub.uses_output_transcript);
        assert_eq!(sub.text, "Chào");

        // OutputTranscript switches mode and suppresses subsequent TextDelta in same turn
        sub.apply_delta(" bạn!", SubtitleSource::OutputTranscript);
        assert!(sub.uses_output_transcript);
        assert_eq!(sub.text, "Chào bạn!");

        sub.apply_delta(" (duplicate)", SubtitleSource::TextDelta);
        assert_eq!(sub.text, "Chào bạn!");

        // end_turn keeps text visible on screen until next assistant turn starts
        sub.end_turn();
        assert!(!sub.assistant_turn_active);
        assert!(!sub.uses_output_transcript);
        assert_eq!(sub.text, "Chào bạn!");

        // New turn clears old text and accepts TextDelta again
        sub.apply_delta("Lượt mới", SubtitleSource::TextDelta);
        assert!(sub.assistant_turn_active);
        assert_eq!(sub.text, "Lượt mới");
    }
}
