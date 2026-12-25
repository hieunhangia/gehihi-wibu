use std::time::Duration;

use tokio::sync::mpsc;

use crate::ui::controller::{
    ControllerCommand, NoticeBanner, NoticeKind, RuntimeConfig, UiRuntimeEvent,
};
use crate::ui::hud::{HudAnchor, HudViewState};
use crate::ui::theme;
use live_session::ui_state::{ConnectionPhase, SessionUiState, UiStatusKind};

pub struct AppState {
    controller_tx: Option<mpsc::UnboundedSender<ControllerCommand>>,
    current_run_id: u64,
    ui_state: SessionUiState,
    notice: Option<NoticeBanner>,
    window_scale: theme::WindowScalePreset,
    text_input_open: bool,
    text_draft: String,
    focus_text_input_requested: bool,
}

impl AppState {
    pub fn new(runtime_cfg: RuntimeConfig) -> Self {
        let notice_kind = if runtime_cfg.app_config.is_none() {
            NoticeKind::Error
        } else {
            NoticeKind::Warning
        };
        let notice = runtime_cfg.startup_error.as_ref().map(|message| NoticeBanner {
            kind: notice_kind,
            message: message.clone(),
        });

        Self {
            controller_tx: None,
            current_run_id: 0,
            ui_state: SessionUiState::default(),
            notice,
            window_scale: theme::WindowScalePreset::Normal,
            text_input_open: false,
            text_draft: String::new(),
            focus_text_input_requested: false,
        }
    }

    pub fn set_controller_sender(&mut self, tx: mpsc::UnboundedSender<ControllerCommand>) {
        self.controller_tx = Some(tx);
    }

    pub fn window_scale(&self) -> theme::WindowScalePreset {
        self.window_scale
    }

    pub fn window_size_px(&self) -> (u32, u32) {
        self.window_scale
            .window_size_px(self.notice.is_some(), self.text_input_open)
    }

    pub fn window_size_logical(&self) -> (f32, f32) {
        let (w, h) = self.window_size_px();
        (w as f32, h as f32)
    }

    pub fn cycle_window_scale(&mut self) -> theme::WindowScalePreset {
        self.window_scale = self.window_scale.next();
        self.window_scale
    }

    pub fn hud_view_state_and_draft_mut(
        &mut self,
        anchor: HudAnchor,
        show_corner_button: bool,
        focus_text_input: bool,
        ime_preedit_active: bool,
    ) -> (HudViewState<'_>, &mut String) {
        let status = self.ui_state.derive_status();
        let hud_state = HudViewState {
            status_kind: status.kind,
            status_tone: status.tone,
            tool_status_label: (status.kind == UiStatusKind::ToolRunning)
                .then_some(status.status_text),
            connection: self.ui_state.connection,
            mic_muted: self.ui_state.mic_muted,
            notice: self.notice.as_ref(),
            window_scale: self.window_scale,
            anchor,
            show_corner_button,
            text_input_open: self.text_input_open,
            focus_text_input,
            ime_preedit_active,
        };
        (hud_state, &mut self.text_draft)
    }

    /// Adaptive frame interval: 30 FPS when active/open, 10 FPS when completely idle.
    pub fn target_frame_interval(&self) -> Duration {
        let active = self.ui_state.connection != ConnectionPhase::Idle || self.text_input_open;
        if active {
            Duration::from_millis(33)
        } else {
            Duration::from_millis(100)
        }
    }

    pub fn toggle_session(&mut self) {
        match self.ui_state.connection {
            ConnectionPhase::Idle => {
                let Some(tx) = self.controller_tx.as_ref() else {
                    self.notice = Some(NoticeBanner {
                        kind: NoticeKind::Info,
                        message: "Đang khởi động dịch vụ, vui lòng bấm lại sau giây lát."
                            .to_string(),
                    });
                    return;
                };

                self.current_run_id = self.current_run_id.wrapping_add(1);
                let run_id = self.current_run_id;
                self.notice = None;
                self.ui_state.on_connect_started();

                if tx
                    .send(ControllerCommand::Start {
                        run_id,
                        mic_muted: self.ui_state.mic_muted,
                    })
                    .is_err()
                {
                    self.ui_state.on_stopped();
                    self.notice = Some(NoticeBanner {
                        kind: NoticeKind::Error,
                        message: "Không thể kết nối tới bộ điều khiển nền. Vui lòng mở lại ứng dụng."
                            .to_string(),
                    });
                }
            }
            ConnectionPhase::Connecting | ConnectionPhase::Active => {
                self.ui_state.on_stopping();
                if let Some(tx) = self.controller_tx.as_ref() {
                    let _ = tx.send(ControllerCommand::Stop {
                        run_id: self.current_run_id,
                    });
                }
            }
            ConnectionPhase::Stopping => {}
        }
    }

    pub fn toggle_mic(&mut self) {
        if self.ui_state.connection == ConnectionPhase::Stopping {
            return;
        }
        let next_muted = !self.ui_state.mic_muted;
        self.ui_state.on_mic_muted_changed(next_muted);
        if let Some(tx) = self.controller_tx.as_ref() {
            let _ = tx.send(ControllerCommand::SetMicMuted(next_muted));
        }
    }

    pub fn dismiss_notice(&mut self) {
        self.notice = None;
    }

    pub fn cancel_active_tools(&mut self) {
        if let Some(tx) = self.controller_tx.as_ref() {
            let _ = tx.send(ControllerCommand::CancelActiveTools {
                run_id: self.current_run_id,
            });
        }
    }

    pub fn is_text_input_open(&self) -> bool {
        self.text_input_open
    }

    pub fn toggle_text_input(&mut self) {
        self.text_input_open = !self.text_input_open;
        self.focus_text_input_requested = self.text_input_open;
    }

    pub fn close_text_input(&mut self) {
        self.text_input_open = false;
        self.focus_text_input_requested = false;
    }

    pub fn take_focus_text_input_request(&mut self) -> bool {
        std::mem::take(&mut self.focus_text_input_requested)
    }

    pub fn submit_text_draft(&mut self) {
        let trimmed = self.text_draft.trim().to_string();
        if trimmed.is_empty() {
            return;
        }
        match self.ui_state.connection {
            ConnectionPhase::Idle => {
                self.notice = Some(NoticeBanner {
                    kind: NoticeKind::Info,
                    message: "Hãy bấm Bắt đầu để kết nối trước khi gửi tin nhắn.".to_string(),
                });
            }
            ConnectionPhase::Connecting => {
                self.notice = Some(NoticeBanner {
                    kind: NoticeKind::Info,
                    message: "Đang kết nối tới trợ lý, vui lòng chờ giây lát...".to_string(),
                });
            }
            ConnectionPhase::Stopping => {}
            ConnectionPhase::Active => {
                let Some(tx) = self.controller_tx.as_ref() else {
                    self.notice = Some(NoticeBanner {
                        kind: NoticeKind::Error,
                        message: "Không thể gửi tin nhắn tới bộ điều khiển nền.".to_string(),
                    });
                    return;
                };
                if tx
                    .send(ControllerCommand::SendText {
                        run_id: self.current_run_id,
                        text: trimmed,
                    })
                    .is_ok()
                {
                    self.text_draft.clear();
                    if self
                        .notice
                        .as_ref()
                        .is_some_and(|n| n.kind == NoticeKind::Info)
                    {
                        self.notice = None;
                    }
                    self.focus_text_input_requested = true;
                } else {
                    self.notice = Some(NoticeBanner {
                        kind: NoticeKind::Error,
                        message: "Không thể gửi tin nhắn tới bộ điều khiển nền.".to_string(),
                    });
                }
            }
        }
    }

    pub fn request_stop_if_active(&mut self) {
        if matches!(
            self.ui_state.connection,
            ConnectionPhase::Connecting | ConnectionPhase::Active
        ) {
            self.toggle_session();
        }
    }

    pub fn handle_runtime_event(&mut self, event: UiRuntimeEvent) {
        match event {
            UiRuntimeEvent::SessionReady { run_id } => {
                if run_id != self.current_run_id {
                    return;
                }
                self.ui_state.on_ready();
            }
            UiRuntimeEvent::Activity { run_id, activity } => {
                if run_id != self.current_run_id {
                    return;
                }
                self.ui_state.on_server_activity(activity);
            }
            UiRuntimeEvent::Interrupted { run_id } => {
                if run_id != self.current_run_id {
                    return;
                }
                self.ui_state.on_interrupted();
            }
            UiRuntimeEvent::TurnComplete { run_id } => {
                if run_id != self.current_run_id {
                    return;
                }
                self.ui_state.on_turn_complete();
            }
            UiRuntimeEvent::PlaybackChanged { run_id, playing } => {
                if run_id != self.current_run_id {
                    return;
                }
                self.ui_state.on_playback_changed(playing);
            }
            UiRuntimeEvent::BargeInChanged { run_id, active } => {
                if run_id != self.current_run_id {
                    return;
                }
                self.ui_state.on_barge_in_changed(active);
            }
            UiRuntimeEvent::ScreenStateChanged { run_id, active } => {
                if run_id != self.current_run_id {
                    return;
                }
                self.ui_state.on_screen_active_changed(active);
            }
            UiRuntimeEvent::Notice { run_id, notice } => {
                if let Some(id) = run_id
                    && id != self.current_run_id
                {
                    return;
                }
                self.notice = Some(notice);
            }
            UiRuntimeEvent::Stopped { run_id } => {
                if run_id != self.current_run_id {
                    return;
                }
                self.ui_state.on_stopped();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use live_session::ToolRegistry;
    use live_session::state::ServerActivity;
    use voice_audio::voice_fx::VoiceFxConfig;

    fn test_runtime_cfg(startup_error: Option<&str>) -> RuntimeConfig {
        RuntimeConfig {
            app_config: None,
            voice_fx_config: VoiceFxConfig::default(),
            startup_error: startup_error.map(ToString::to_string),
            tools: Arc::new(ToolRegistry::new()),
        }
    }

    #[test]
    fn startup_error_sets_error_notice_and_dismiss_clears_it() {
        let mut app = AppState::new(test_runtime_cfg(Some("missing config")));
        assert_eq!(app.notice.as_ref().unwrap().kind, NoticeKind::Error);
        assert_eq!(app.window_size_px(), (510, 50 + 78));

        app.dismiss_notice();
        assert!(app.notice.is_none());
        assert_eq!(app.window_size_px(), (510, 50));
    }

    #[test]
    fn session_lifecycle_and_mic_and_cancel_send_expected_commands() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut app = AppState::new(test_runtime_cfg(None));
        app.set_controller_sender(tx);

        assert_eq!(app.ui_state.connection, ConnectionPhase::Idle);
        app.toggle_session();
        assert_eq!(app.ui_state.connection, ConnectionPhase::Connecting);
        match rx.try_recv().unwrap() {
            ControllerCommand::Start { run_id: 1, mic_muted: false } => {}
            other => panic!("unexpected command: {other:?}"),
        }

        app.handle_runtime_event(UiRuntimeEvent::SessionReady { run_id: 1 });
        assert_eq!(app.ui_state.connection, ConnectionPhase::Active);

        // Stale run_id events are ignored.
        app.handle_runtime_event(UiRuntimeEvent::Stopped { run_id: 99 });
        assert_eq!(app.ui_state.connection, ConnectionPhase::Active);

        app.toggle_mic();
        assert!(app.ui_state.mic_muted);
        assert!(matches!(rx.try_recv().unwrap(), ControllerCommand::SetMicMuted(true)));

        app.cancel_active_tools();
        assert!(matches!(
            rx.try_recv().unwrap(),
            ControllerCommand::CancelActiveTools { run_id: 1 }
        ));

        app.handle_runtime_event(UiRuntimeEvent::Activity {
            run_id: 1,
            activity: ServerActivity::tool_running("web_search", "Đang tra cứu..."),
        });
        assert_eq!(app.ui_state.derive_status().kind, UiStatusKind::ToolRunning);

        app.request_stop_if_active();
        assert_eq!(app.ui_state.connection, ConnectionPhase::Stopping);
        assert!(matches!(
            rx.try_recv().unwrap(),
            ControllerCommand::Stop { run_id: 1 }
        ));

        app.handle_runtime_event(UiRuntimeEvent::Stopped { run_id: 1 });
        assert_eq!(app.ui_state.connection, ConnectionPhase::Idle);
    }

    #[test]
    fn text_input_toggle_submit_and_dynamic_window_sizing() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut app = AppState::new(test_runtime_cfg(None));
        app.set_controller_sender(tx);

        assert!(!app.is_text_input_open());
        assert_eq!(app.window_size_px(), (510, 50));

        app.toggle_text_input();
        assert!(app.is_text_input_open());
        assert!(app.take_focus_text_input_request());
        assert!(!app.take_focus_text_input_request());
        assert_eq!(app.window_size_px(), (510, 50 + 130));

        // Blank draft is ignored.
        app.text_draft = "   ".to_string();
        app.submit_text_draft();
        assert!(app.notice.is_none());

        // Sending while idle sets an Info notice and expands height.
        app.text_draft = "Mở cài đặt".to_string();
        app.submit_text_draft();
        assert_eq!(app.notice.as_ref().unwrap().kind, NoticeKind::Info);
        assert_eq!(app.window_size_px(), (510, 50 + 78 + 130));

        // Sending while active forwards command, clears draft, and clears Info notice.
        app.toggle_session();
        let _ = rx.try_recv().unwrap();
        app.handle_runtime_event(UiRuntimeEvent::SessionReady { run_id: 1 });
        app.text_draft = "Kiểm tra pin".to_string();
        app.submit_text_draft();
        assert!(app.text_draft.is_empty());
        assert!(app.notice.is_none());
        assert!(app.take_focus_text_input_request());
        match rx.try_recv().unwrap() {
            ControllerCommand::SendText { run_id: 1, text } => {
                assert_eq!(text, "Kiểm tra pin");
            }
            other => panic!("unexpected command: {other:?}"),
        }

        // Switching to Compact updates width and height cleanly.
        assert_eq!(app.cycle_window_scale(), theme::WindowScalePreset::Compact);
        assert_eq!(app.window_size_px(), (280, 40 + 96));

        app.close_text_input();
        assert!(!app.is_text_input_open());
        assert_eq!(app.window_size_px(), (220, 40));
    }
}
