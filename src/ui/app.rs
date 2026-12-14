use iced::alignment::{Horizontal, Vertical};
use iced::font::Weight;
use iced::widget::{button, column, container, row, scrollable, space, svg, text};
use iced::{Alignment, Color, Element, Font, Length, Padding, Size, Task, Theme, window};
use tokio::sync::mpsc;

use crate::session::ui_state::{ConnectionPhase, DesktopUiState, SubtitleSource};
use crate::ui::controller::{
    ControllerCommand, NoticeBanner, NoticeKind, RuntimeConfig, UiRuntimeEvent,
    runtime_subscription,
};
use crate::ui::icons;
use crate::ui::theme;

#[derive(Debug, Clone)]
pub enum AppMessage {
    ToggleSession,
    ToggleMic,
    DismissNotice,
    Runtime(UiRuntimeEvent),
}

pub struct DesktopApp {
    runtime_cfg: RuntimeConfig,
    controller_tx: Option<mpsc::UnboundedSender<ControllerCommand>>,
    current_run_id: u64,
    ui_state: DesktopUiState,
    input_level: f32,
    notice: Option<NoticeBanner>,
    web_search_enabled: bool,
}

impl DesktopApp {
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
            runtime_cfg,
            controller_tx: None,
            current_run_id: 0,
            ui_state: DesktopUiState::default(),
            input_level: 0.0,
            notice,
            web_search_enabled: false,
        }
    }

    pub fn title(&self) -> String {
        "Trợ lý màn hình".to_string()
    }

    pub fn update(&mut self, message: AppMessage) -> Task<AppMessage> {
        match message {
            AppMessage::ToggleSession => match self.ui_state.connection {
                ConnectionPhase::Idle => {
                    let Some(tx) = self.controller_tx.as_ref() else {
                        self.notice = Some(NoticeBanner {
                            kind: NoticeKind::Info,
                            message: "Đang khởi động dịch vụ, bạn vui lòng bấm lại sau một giây."
                                .to_string(),
                        });
                        return Task::none();
                    };

                    self.current_run_id = self.current_run_id.wrapping_add(1);
                    let run_id = self.current_run_id;
                    self.notice = None;
                    self.input_level = 0.0;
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
                            message: "Không thể kết nối tới bộ điều khiển nền. Bạn vui lòng mở lại ứng dụng.".to_string(),
                        });
                    }
                }
                ConnectionPhase::Connecting | ConnectionPhase::Active => {
                    self.ui_state.on_stopping();
                    self.input_level = 0.0;
                    if let Some(tx) = self.controller_tx.as_ref() {
                        let _ = tx.send(ControllerCommand::Stop {
                            run_id: self.current_run_id,
                        });
                    }
                }
                ConnectionPhase::Stopping => {}
            },
            AppMessage::ToggleMic => {
                if self.ui_state.connection == ConnectionPhase::Stopping {
                    return Task::none();
                }
                let next_muted = !self.ui_state.mic_muted;
                self.ui_state.on_mic_muted_changed(next_muted);
                if next_muted {
                    self.input_level = 0.0;
                }
                if let Some(tx) = self.controller_tx.as_ref() {
                    let _ = tx.send(ControllerCommand::SetMicMuted(next_muted));
                }
            }
            AppMessage::DismissNotice => {
                self.notice = None;
            }
            AppMessage::Runtime(event) => match event {
                UiRuntimeEvent::ControllerReady(tx) => {
                    self.controller_tx = Some(tx);
                }
                UiRuntimeEvent::SessionReady {
                    run_id,
                    web_search_enabled,
                    ..
                } => {
                    if run_id != self.current_run_id {
                        return Task::none();
                    }
                    self.web_search_enabled = web_search_enabled;
                    self.ui_state.on_ready();
                }
                UiRuntimeEvent::Activity { run_id, activity } => {
                    if run_id != self.current_run_id {
                        return Task::none();
                    }
                    self.ui_state.on_server_activity(activity);
                }
                UiRuntimeEvent::OutputTranscript { run_id, text } => {
                    if run_id != self.current_run_id {
                        return Task::none();
                    }
                    self.ui_state
                        .subtitle
                        .apply_delta(&text, SubtitleSource::OutputTranscript);
                }
                UiRuntimeEvent::TextDelta { run_id, text } => {
                    if run_id != self.current_run_id {
                        return Task::none();
                    }
                    self.ui_state
                        .subtitle
                        .apply_delta(&text, SubtitleSource::TextDelta);
                }
                UiRuntimeEvent::Interrupted { run_id } => {
                    if run_id != self.current_run_id {
                        return Task::none();
                    }
                    self.ui_state.on_interrupted();
                }
                UiRuntimeEvent::TurnComplete { run_id } => {
                    if run_id != self.current_run_id {
                        return Task::none();
                    }
                    self.ui_state.on_turn_complete();
                }
                UiRuntimeEvent::PlaybackChanged { run_id, playing } => {
                    if run_id != self.current_run_id {
                        return Task::none();
                    }
                    self.ui_state.on_playback_changed(playing);
                }
                UiRuntimeEvent::BargeInChanged { run_id, active } => {
                    if run_id != self.current_run_id {
                        return Task::none();
                    }
                    self.ui_state.on_barge_in_changed(active);
                }
                UiRuntimeEvent::InputLevel { run_id, level } => {
                    if run_id != self.current_run_id {
                        return Task::none();
                    }
                    self.input_level = if self.ui_state.mic_muted {
                        0.0
                    } else {
                        level.clamp(0.0, 1.0)
                    };
                }
                UiRuntimeEvent::ScreenStateChanged { run_id, active } => {
                    if run_id != self.current_run_id {
                        return Task::none();
                    }
                    self.ui_state.on_screen_active_changed(active);
                }
                UiRuntimeEvent::Notice { run_id, notice } => {
                    if let Some(id) = run_id
                        && id != self.current_run_id
                    {
                        return Task::none();
                    }
                    self.notice = Some(notice);
                }
                UiRuntimeEvent::OutputLipSync { .. }
                | UiRuntimeEvent::AvatarCommand { .. }
                | UiRuntimeEvent::CursorSample(_) => {}
                UiRuntimeEvent::Stopped { run_id } => {
                    if run_id != self.current_run_id {
                        return Task::none();
                    }
                    self.input_level = 0.0;
                    self.ui_state.on_stopped();
                }
            },
        }
        Task::none()
    }

    pub fn subscription(&self) -> iced::Subscription<AppMessage> {
        runtime_subscription(self.runtime_cfg.clone()).map(AppMessage::Runtime)
    }

    pub fn request_stop_if_active(&mut self) {
        if matches!(
            self.ui_state.connection,
            ConnectionPhase::Connecting | ConnectionPhase::Active
        ) {
            let _ = self.update(AppMessage::ToggleSession);
        }
    }

    pub fn view(&self) -> Element<'_, AppMessage> {
        self.render_view(|msg| msg, None)
    }

    pub fn view_with_overlay_controls<'a, M: Clone + 'a>(
        &'a self,
        map_app: impl Fn(AppMessage) -> M + Copy + 'a,
        on_cycle_corner: M,
        on_close: M,
    ) -> Element<'a, M> {
        self.render_view(map_app, Some((on_cycle_corner, on_close)))
    }

    fn render_view<'a, M: Clone + 'a>(
        &'a self,
        map_app: impl Fn(AppMessage) -> M + Copy + 'a,
        overlay_controls: Option<(M, M)>,
    ) -> Element<'a, M> {
        let status = self.ui_state.derive_status();
        let palette = theme::status_palette(status.tone);
        let bold_font = Font {
            weight: Weight::Bold,
            ..Font::DEFAULT
        };
        let semibold_font = Font {
            weight: Weight::Semibold,
            ..Font::DEFAULT
        };

        let mut main_col = column![].spacing(6);

        // 1. Top Header Row
        let (screen_dot_color, screen_label) = if overlay_controls.is_some() {
            match self.ui_state.connection {
                ConnectionPhase::Active if self.ui_state.screen_active => {
                    (theme::SCREEN_ON_DOT, "Đang xem")
                }
                ConnectionPhase::Active => (theme::SCREEN_OFF_DOT, "Tạm tắt"),
                _ => (theme::SCREEN_IDLE_DOT, "Màn hình"),
            }
        } else {
            match self.ui_state.connection {
                ConnectionPhase::Active if self.ui_state.screen_active => {
                    (theme::SCREEN_ON_DOT, "Đang xem màn hình")
                }
                ConnectionPhase::Active => (theme::SCREEN_OFF_DOT, "Tạm tắt màn hình"),
                _ => (theme::SCREEN_IDLE_DOT, "Chia sẻ màn hình"),
            }
        };

        let screen_badge = container(
            row![
                container(space().width(6).height(6)).style(theme::dot_style(screen_dot_color)),
                svg(icons::screen_icon())
                    .width(12)
                    .height(12)
                    .style(|_t, _s| svg::Style {
                        color: Some(theme::INK_SECONDARY),
                    }),
                text(screen_label).size(11).color(theme::INK_SECONDARY),
            ]
            .spacing(4)
            .align_y(Alignment::Center),
        )
        .padding(Padding::from([2, 6]))
        .style(theme::screen_badge_style);

        let mut header = row![
            text("Trợ lý màn hình")
                .size(13)
                .font(bold_font)
                .color(theme::INK_PRIMARY),
            space::horizontal(),
            screen_badge,
        ]
        .spacing(4)
        .align_y(Alignment::Center)
        .width(Length::Fill);

        if let Some((on_cycle_corner, on_close)) = overlay_controls {
            let corner_btn = button(
                row![
                    svg(icons::move_corner_icon())
                        .width(12)
                        .height(12)
                        .style(|_t, _s| svg::Style {
                            color: Some(theme::INK_SECONDARY),
                        }),
                    text("Đổi góc").size(11).color(theme::INK_SECONDARY),
                ]
                .spacing(3)
                .align_y(Alignment::Center),
            )
            .padding(Padding::from([2, 6]))
            .style(theme::dismiss_button_style)
            .on_press(on_cycle_corner);

            let close_btn = button(
                svg(icons::close_icon())
                    .width(12)
                    .height(12)
                    .style(|_t, _s| svg::Style {
                        color: Some(theme::INK_SECONDARY),
                    }),
            )
            .padding(Padding::from([3, 5]))
            .style(theme::dismiss_button_style)
            .on_press(on_close);

            header = header.push(corner_btn).push(close_btn);
        }

        // 2. Hero AI Status Card
        let mut status_col = column![
            row![
                container(space().width(9).height(9)).style(theme::dot_style(palette.dot)),
                text(status.status_text)
                    .size(14)
                    .line_height(1.2)
                    .width(Length::Fill)
                    .font(bold_font)
                    .color(palette.text),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        ]
        .spacing(5);

        if status.show_input_level {
            status_col = status_col.push(build_level_bar(self.input_level));
        }

        let status_card = container(status_col)
            .padding(Padding::from([7, 10]))
            .width(Length::Fill)
            .style(theme::status_card_style(status.tone));

        // 3. Optional Calm Notice Banner
        main_col = main_col.push(header).push(status_card);

        if let Some(notice) = &self.notice {
            let notice_card = container(
                row![
                    text(&notice.message)
                        .size(13)
                        .width(Length::Fill),
                    button(
                        row![
                            svg(icons::close_icon())
                                .width(12)
                                .height(12)
                                .style(|_t, _s| svg::Style {
                                    color: Some(theme::INK_SECONDARY),
                                }),
                            text("Đóng").size(12).color(theme::INK_SECONDARY),
                        ]
                        .spacing(4)
                        .align_y(Alignment::Center),
                    )
                    .padding(Padding::from([2, 6]))
                    .style(theme::dismiss_button_style)
                    .on_press(map_app(AppMessage::DismissNotice)),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .padding(Padding::from([6, 10]))
            .width(Length::Fill)
            .style(theme::notice_style(notice.kind));

            main_col = main_col.push(notice_card);
        }

        // 4. Assistant Subtitle Well
        let subtitle_content = if !self.ui_state.subtitle.text.trim().is_empty() {
            text(&self.ui_state.subtitle.text)
                .size(14)
                .line_height(1.35)
                .color(theme::INK_PRIMARY)
        } else {
            text("Bấm \"Bắt đầu\" để trò chuyện. Trợ lý sẽ xem màn hình và hỗ trợ bạn từng bước.")
                .size(14)
                .line_height(1.35)
                .color(theme::INK_SECONDARY)
        };

        let subtitle_well = container(
            scrollable(subtitle_content.width(Length::Fill))
                .anchor_bottom()
                .height(Length::Fill)
                .width(Length::Fill),
        )
        .padding(Padding::from([8, 10]))
        .width(Length::Fill)
        .height(Length::Fill)
        .style(theme::subtitle_box_style);

        main_col = main_col.push(subtitle_well);

        // 5. Action Controls Row
        let is_stopping = self.ui_state.connection == ConnectionPhase::Stopping;
        let is_stop_action = self.ui_state.connection != ConnectionPhase::Idle;
        let primary_icon = if self.ui_state.connection == ConnectionPhase::Idle {
            icons::play_icon()
        } else {
            icons::stop_icon()
        };
        let primary_ink = if is_stopping {
            theme::BUTTON_DISABLED_INK
        } else {
            Color::WHITE
        };

        let primary_content = container(
            row![
                svg(primary_icon)
                    .width(16)
                    .height(16)
                    .style(move |_t, _s| svg::Style {
                        color: Some(primary_ink),
                    }),
                text(status.primary_button_label)
                    .size(15)
                    .font(bold_font)
                    .color(primary_ink),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Horizontal::Center)
        .align_y(Vertical::Center);

        let mut primary_btn = button(primary_content)
            .width(Length::FillPortion(3))
            .height(42)
            .style(theme::primary_button_style(is_stop_action));

        if !is_stopping {
            primary_btn = primary_btn.on_press(map_app(AppMessage::ToggleSession));
        }

        let muted = self.ui_state.mic_muted;
        let mic_icon = if muted {
            icons::mic_off_icon()
        } else {
            icons::mic_on_icon()
        };
        let mic_label = if muted { "Bật mic" } else { "Tắt mic" };
        let mic_ink = if is_stopping {
            theme::BUTTON_DISABLED_INK
        } else if muted {
            theme::MIC_MUTED_INK
        } else {
            theme::MIC_ACTIVE_INK
        };

        let mic_content = container(
            row![
                svg(mic_icon)
                    .width(16)
                    .height(16)
                    .style(move |_t, _s| svg::Style {
                        color: Some(mic_ink),
                    }),
                text(mic_label)
                    .size(14)
                    .font(semibold_font)
                    .color(mic_ink),
            ]
            .spacing(5)
            .align_y(Alignment::Center),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Horizontal::Center)
        .align_y(Vertical::Center);

        let mut mic_btn = button(mic_content)
            .width(Length::FillPortion(2))
            .height(42)
            .style(theme::mic_button_style(muted));

        if !is_stopping {
            mic_btn = mic_btn.on_press(map_app(AppMessage::ToggleMic));
        }

        let controls_row = row![primary_btn, mic_btn]
            .spacing(8)
            .width(Length::Fill);

        main_col = main_col.push(controls_row);

        let card = container(main_col.height(Length::Fill))
            .padding(10)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(theme::card_style);

        container(card)
            .padding(4)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(theme::canvas_style)
            .into()
    }
}

fn build_level_bar<'a, M: 'a>(level: f32) -> Element<'a, M> {
    let clamped = level.clamp(0.0, 1.0);
    let fill_portion = (clamped * 100.0).round() as u16;
    let rest_portion = 100u16.saturating_sub(fill_portion);

    if fill_portion == 0 {
        container(space().width(Length::Fill).height(3))
            .width(Length::Fill)
            .height(3)
            .style(theme::level_track_style)
            .into()
    } else if rest_portion == 0 {
        container(space().width(Length::Fill).height(3))
            .width(Length::Fill)
            .height(3)
            .style(theme::level_fill_style)
            .into()
    } else {
        container(
            row![
                container(space().width(Length::Fill).height(3))
                    .width(Length::FillPortion(fill_portion))
                    .height(3)
                    .style(theme::level_fill_style),
                space().width(Length::FillPortion(rest_portion)).height(3),
            ]
            .width(Length::Fill)
            .height(3),
        )
        .width(Length::Fill)
        .height(3)
        .style(theme::level_track_style)
        .into()
    }
}

/// Launch the desktop application in a standard always-on-top `iced` window.
pub fn run_standard_window(runtime_cfg: RuntimeConfig) -> iced::Result {
    iced::application(
        move || DesktopApp::new(runtime_cfg.clone()),
        DesktopApp::update,
        DesktopApp::view,
    )
    .title(DesktopApp::title)
    .subscription(DesktopApp::subscription)
    .theme(|_: &DesktopApp| Theme::Light)
    .window(window::Settings {
        size: Size::new(theme::WINDOW_WIDTH, theme::WINDOW_HEIGHT),
        min_size: Some(Size::new(theme::WINDOW_MIN_WIDTH, theme::WINDOW_MIN_HEIGHT)),
        level: window::Level::AlwaysOnTop,
        resizable: true,
        ..Default::default()
    })
    .run()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::session::state::ServerActivity;
    use crate::session::ui_state::UiStatusKind;
    use crate::tools::ToolRegistry;

    fn test_runtime_cfg(startup_error: Option<&str>) -> RuntimeConfig {
        RuntimeConfig {
            app_config: None,
            startup_error: startup_error.map(ToString::to_string),
            tools: Arc::new(ToolRegistry::new()),
        }
    }

    #[test]
    fn missing_config_shows_startup_notice_without_panicking() {
        let app = DesktopApp::new(test_runtime_cfg(Some("Thiếu cấu hình GEMINI_API_KEY")));
        assert_eq!(app.ui_state.connection, ConnectionPhase::Idle);
        let notice = app.notice.expect("startup notice should be present");
        assert_eq!(notice.kind, NoticeKind::Error);
        assert!(notice.message.contains("GEMINI_API_KEY"));
    }

    #[test]
    fn partial_startup_warning_with_valid_app_config_uses_warning_severity() {
        let cfg = crate::config::AppConfig {
            gemini_api_key: "key".to_string(),
            gemini_model: "gemini-4-live".to_string(),
            gemini_voice: "Aoede".to_string(),
            gemini_ws_url: crate::config::DEFAULT_GEMINI_WS_URL.to_string(),
            tavily_api_key: None,
            tavily_api_url: crate::config::DEFAULT_TAVILY_API_URL.to_string(),
            gemini_language_code: None,
            gemini_thinking_level: None,
            gemini_proactive_video: true,
            gemini_session_resumption: true,
            gemini_greet_on_connect: true,
        };
        let app = DesktopApp::new(RuntimeConfig {
            app_config: Some(cfg),
            startup_error: Some("Không thể khởi tạo công cụ tra cứu web.".to_string()),
            tools: Arc::new(ToolRegistry::new()),
        });
        let notice = app.notice.expect("startup warning should be present");
        assert_eq!(notice.kind, NoticeKind::Warning);
    }

    #[test]
    fn session_lifecycle_stale_run_id_and_dismiss_notice() {
        let mut app = DesktopApp::new(test_runtime_cfg(None));
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();

        let _ = app.update(AppMessage::Runtime(UiRuntimeEvent::ControllerReady(cmd_tx)));

        // Start session -> Connecting, bumps run_id = 1, sends Start command
        let _ = app.update(AppMessage::ToggleSession);
        assert_eq!(app.current_run_id, 1);
        assert_eq!(app.ui_state.connection, ConnectionPhase::Connecting);
        match cmd_rx.try_recv().expect("Start command expected") {
            ControllerCommand::Start { run_id, mic_muted } => {
                assert_eq!(run_id, 1);
                assert!(!mic_muted);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        // Stale event from run_id = 99 must be ignored
        let _ = app.update(AppMessage::Runtime(UiRuntimeEvent::SessionReady {
            run_id: 99,
            model: "m".to_string(),
            voice: "v".to_string(),
            web_search_enabled: true,
        }));
        assert_eq!(app.ui_state.connection, ConnectionPhase::Connecting);
        assert!(!app.web_search_enabled);

        // Matching SessionReady -> Active
        let _ = app.update(AppMessage::Runtime(UiRuntimeEvent::SessionReady {
            run_id: 1,
            model: "m".to_string(),
            voice: "v".to_string(),
            web_search_enabled: true,
        }));
        assert_eq!(app.ui_state.connection, ConnectionPhase::Active);
        assert!(app.web_search_enabled);
        assert_eq!(app.ui_state.derive_status().kind, UiStatusKind::Listening);

        // ToolRunning activity displays tool label
        let _ = app.update(AppMessage::Runtime(UiRuntimeEvent::Activity {
            run_id: 1,
            activity: ServerActivity::tool_running("web_search", "Đang tra cứu thông tin..."),
        }));
        let status = app.ui_state.derive_status();
        assert_eq!(status.kind, UiStatusKind::ToolRunning);
        assert_eq!(status.status_text, "Đang tra cứu thông tin...");

        // PlaybackChanged(true) -> Speaking
        let _ = app.update(AppMessage::Runtime(UiRuntimeEvent::PlaybackChanged {
            run_id: 1,
            playing: true,
        }));
        assert_eq!(app.ui_state.derive_status().kind, UiStatusKind::Speaking);

        // Clear playback & activity, then ToggleMic -> Muted and sends SetMicMuted(true)
        let _ = app.update(AppMessage::Runtime(UiRuntimeEvent::PlaybackChanged {
            run_id: 1,
            playing: false,
        }));
        let _ = app.update(AppMessage::Runtime(UiRuntimeEvent::Activity {
            run_id: 1,
            activity: ServerActivity::idle(),
        }));
        let _ = app.update(AppMessage::ToggleMic);
        assert_eq!(app.ui_state.derive_status().kind, UiStatusKind::Muted);
        match cmd_rx.try_recv().expect("SetMicMuted command expected") {
            ControllerCommand::SetMicMuted(muted) => assert!(muted),
            other => panic!("unexpected command: {other:?}"),
        }

        // Notice + DismissNotice
        let _ = app.update(AppMessage::Runtime(UiRuntimeEvent::Notice {
            run_id: Some(1),
            notice: NoticeBanner {
                kind: NoticeKind::Warning,
                message: "Thông báo thử".to_string(),
            },
        }));
        assert!(app.notice.is_some());
        let _ = app.update(AppMessage::DismissNotice);
        assert!(app.notice.is_none());

        // ToggleSession -> Stopping and sends Stop
        let _ = app.update(AppMessage::ToggleSession);
        assert_eq!(app.ui_state.connection, ConnectionPhase::Stopping);
        match cmd_rx.try_recv().expect("Stop command expected") {
            ControllerCommand::Stop { run_id } => assert_eq!(run_id, 1),
            other => panic!("unexpected command: {other:?}"),
        }

        // Stopped -> Idle
        let _ = app.update(AppMessage::Runtime(UiRuntimeEvent::Stopped { run_id: 1 }));
        assert_eq!(app.ui_state.connection, ConnectionPhase::Idle);
    }
}
