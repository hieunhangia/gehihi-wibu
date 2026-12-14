use std::sync::Arc;
use std::time::{Duration, Instant};

use iced::font::Weight;
use iced::widget::{
    button, column, container, mouse_area, row, space, stack, svg, text,
};
use iced::{
    Alignment, Color, Element, Font, Length, Padding, Point, Size, Task, Theme, window,
};
use tokio::sync::mpsc;

use crate::avatar::{
    Avatar2DModel, AvatarAnimator, AvatarBackend, AvatarPose, GazeTarget, LipSyncSample, VrmModel,
    VrmRigState,
};
use crate::cursor::{AvatarAnchor, cursor_to_gaze};
use crate::session::ui_state::{ConnectionPhase, DesktopUiState, UiStatusKind};
use crate::ui::avatar_canvas::avatar_canvas_widget;
use crate::ui::avatar_vrm::avatar_vrm_widget;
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
    AnimationTick(Instant),
    LocalCursorMoved(Point),
    HoverChanged(bool),
    DragWindow,
    CloseWindow,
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
    avatar_animator: AvatarAnimator,
    avatar_pose: AvatarPose,
    avatar_anchor: AvatarAnchor,
    avatar_backend: AvatarBackend,
    last_tick: Option<Instant>,
    is_hovered: bool,
    has_global_cursor: bool,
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

        let avatar_animator = AvatarAnimator::new();
        let avatar_pose = avatar_animator.pose();

        Self {
            runtime_cfg,
            controller_tx: None,
            current_run_id: 0,
            ui_state: DesktopUiState::default(),
            input_level: 0.0,
            notice,
            web_search_enabled: false,
            avatar_animator,
            avatar_pose,
            avatar_anchor: AvatarAnchor::TopRight,
            avatar_backend: AvatarBackend::TwoD(Avatar2DModel::BuiltinAnime),
            last_tick: None,
            is_hovered: false,
            has_global_cursor: false,
        }
    }

    pub fn title(&self) -> String {
        "Trợ lý màn hình".to_string()
    }

    pub fn set_avatar_anchor(&mut self, anchor: AvatarAnchor) {
        self.avatar_anchor = anchor;
    }

    pub fn set_avatar_2d_model(&mut self, model: Avatar2DModel) {
        self.avatar_backend = AvatarBackend::TwoD(model);
    }

    pub fn set_avatar_vrm_model(&mut self, model: Arc<VrmModel>) {
        let rig = VrmRigState::new(&model);
        self.avatar_backend = AvatarBackend::ThreeDVrm {
            model,
            rig: Box::new(rig),
        };
    }

    pub fn avatar_pose(&self) -> AvatarPose {
        self.avatar_pose
    }

    fn sync_animator_activity(&mut self) {
        let status = self.ui_state.derive_status();
        self.avatar_animator
            .set_speaking(status.kind == UiStatusKind::Speaking);
        self.avatar_animator
            .set_listening(status.kind == UiStatusKind::Listening);
        self.avatar_animator.set_thinking(matches!(
            status.kind,
            UiStatusKind::Thinking | UiStatusKind::ToolRunning | UiStatusKind::Connecting
        ));
    }

    pub fn update(&mut self, message: AppMessage) -> Task<AppMessage> {
        match message {
            AppMessage::ToggleSession => {
                match self.ui_state.connection {
                    ConnectionPhase::Idle => {
                        let Some(tx) = self.controller_tx.as_ref() else {
                            self.notice = Some(NoticeBanner {
                                kind: NoticeKind::Info,
                                message:
                                    "Đang khởi động dịch vụ, bạn vui lòng bấm lại sau một giây."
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
                }
                self.sync_animator_activity();
            }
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
                self.sync_animator_activity();
            }
            AppMessage::DismissNotice => {
                self.notice = None;
            }
            AppMessage::AnimationTick(now) => {
                let dt = self.last_tick.map_or(1.0 / 60.0, |prev| {
                    now.saturating_duration_since(prev).as_secs_f32()
                });
                self.last_tick = Some(now);
                self.avatar_pose = self.avatar_animator.step(dt);
                if let AvatarBackend::ThreeDVrm { model, rig } = &mut self.avatar_backend {
                    let _ = rig.evaluate(
                        model,
                        &self.avatar_pose,
                        dt,
                        theme::WINDOW_WIDTH / theme::WINDOW_HEIGHT,
                    );
                }
            }
            AppMessage::LocalCursorMoved(pt) => {
                if !self.has_global_cursor {
                    let cx = theme::WINDOW_WIDTH * 0.5;
                    let cy = theme::WINDOW_HEIGHT * 0.42;
                    let x = ((pt.x - cx) / cx.max(1.0)).clamp(-1.0, 1.0);
                    let y = ((cy - pt.y) / cy.max(1.0)).clamp(-1.0, 1.0);
                    self.avatar_animator.set_gaze_target(GazeTarget {
                        x,
                        y,
                        active: true,
                    });
                }
            }
            AppMessage::HoverChanged(hovered) => {
                self.is_hovered = hovered;
            }
            AppMessage::DragWindow => {
                return window::latest().and_then(window::drag);
            }
            AppMessage::CloseWindow => {
                self.request_stop_if_active();
                return iced::exit();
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
                    self.sync_animator_activity();
                }
                UiRuntimeEvent::Activity { run_id, activity } => {
                    if run_id != self.current_run_id {
                        return Task::none();
                    }
                    self.ui_state.on_server_activity(activity);
                    self.sync_animator_activity();
                }
                UiRuntimeEvent::OutputTranscript { run_id, text } => {
                    if run_id != self.current_run_id {
                        return Task::none();
                    }
                    self.ui_state.subtitle.apply_delta(
                        &text,
                        crate::session::ui_state::SubtitleSource::OutputTranscript,
                    );
                }
                UiRuntimeEvent::TextDelta { run_id, text } => {
                    if run_id != self.current_run_id {
                        return Task::none();
                    }
                    self.ui_state.subtitle.apply_delta(
                        &text,
                        crate::session::ui_state::SubtitleSource::TextDelta,
                    );
                }
                UiRuntimeEvent::Interrupted { run_id } => {
                    if run_id != self.current_run_id {
                        return Task::none();
                    }
                    self.ui_state.on_interrupted();
                    self.avatar_animator.set_lip_sync(LipSyncSample::silent());
                    self.sync_animator_activity();
                }
                UiRuntimeEvent::TurnComplete { run_id } => {
                    if run_id != self.current_run_id {
                        return Task::none();
                    }
                    self.ui_state.on_turn_complete();
                    self.sync_animator_activity();
                }
                UiRuntimeEvent::PlaybackChanged { run_id, playing } => {
                    if run_id != self.current_run_id {
                        return Task::none();
                    }
                    self.ui_state.on_playback_changed(playing);
                    self.sync_animator_activity();
                }
                UiRuntimeEvent::BargeInChanged { run_id, active } => {
                    if run_id != self.current_run_id {
                        return Task::none();
                    }
                    self.ui_state.on_barge_in_changed(active);
                    self.sync_animator_activity();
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
                UiRuntimeEvent::OutputLipSync { run_id, sample } => {
                    if run_id != self.current_run_id {
                        return Task::none();
                    }
                    self.avatar_animator.set_lip_sync(sample);
                }
                UiRuntimeEvent::AvatarCommand { run_id, command } => {
                    if run_id != self.current_run_id {
                        return Task::none();
                    }
                    self.avatar_animator.apply_command(command);
                }
                UiRuntimeEvent::CursorSample(sample) => {
                    self.has_global_cursor = true;
                    let gaze = cursor_to_gaze(
                        sample,
                        self.avatar_anchor,
                        theme::WINDOW_WIDTH,
                        theme::WINDOW_HEIGHT,
                    );
                    self.avatar_animator.set_gaze_target(gaze);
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
                UiRuntimeEvent::Stopped { run_id } => {
                    if run_id != self.current_run_id {
                        return Task::none();
                    }
                    self.input_level = 0.0;
                    self.ui_state.on_stopped();
                    self.avatar_animator.set_lip_sync(LipSyncSample::silent());
                    self.sync_animator_activity();
                }
            },
        }
        Task::none()
    }

    pub fn subscription(&self) -> iced::Subscription<AppMessage> {
        iced::Subscription::batch([
            runtime_subscription(self.runtime_cfg.clone()).map(AppMessage::Runtime),
            iced::time::every(Duration::from_millis(16)).map(AppMessage::AnimationTick),
        ])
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

        let drag_opt = if overlay_controls.is_none() {
            Some(AppMessage::DragWindow)
        } else {
            None
        };
        let avatar_layer: Element<'a, AppMessage> = match &self.avatar_backend {
            AvatarBackend::TwoD(model_2d) => avatar_canvas_widget(
                self.avatar_pose,
                model_2d,
                status.tone,
                AppMessage::LocalCursorMoved,
                drag_opt,
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .into(),
            AvatarBackend::ThreeDVrm { model, rig } => avatar_vrm_widget(
                Arc::clone(model),
                rig.latest_snapshot(),
                AppMessage::LocalCursorMoved,
                drag_opt,
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .into(),
        };
        let mapped_avatar_layer: Element<'a, M> = avatar_layer.map(map_app);

        // Compact Top HUD
        let screen_dot_color = match self.ui_state.connection {
            ConnectionPhase::Active if self.ui_state.screen_active => theme::SCREEN_ON_DOT,
            ConnectionPhase::Active => theme::SCREEN_OFF_DOT,
            _ => theme::SCREEN_IDLE_DOT,
        };

        let mut top_row_content = row![
            container(space().width(7).height(7)).style(theme::dot_style(palette.dot)),
        ]
        .spacing(5)
        .align_y(Alignment::Center);

        if self.is_hovered {
            top_row_content = top_row_content
                .push(
                    text(status.status_text)
                        .size(11)
                        .font(semibold_font)
                        .color(Color::WHITE),
                )
                .push(
                    container(space().width(6).height(6)).style(theme::dot_style(screen_dot_color)),
                );
        }

        let top_pill = container(top_row_content)
            .padding(Padding::from([4, 8]))
            .style(theme::floating_pill_style);

        let mut top_bar = row![top_pill, space::horizontal()]
            .spacing(4)
            .align_y(Alignment::Center)
            .width(Length::Fill);

        if self.is_hovered || self.ui_state.connection != ConnectionPhase::Active {
            let mut action_pills = row![].spacing(3).align_y(Alignment::Center);
            if let Some((on_cycle_corner, on_close)) = overlay_controls {
                let corner_btn = button(
                    row![
                        svg(icons::move_corner_icon())
                            .width(12)
                            .height(12)
                            .style(|_t, _s| svg::Style {
                                color: Some(Color::WHITE),
                            }),
                        text("Đổi góc").size(10).color(Color::WHITE),
                    ]
                    .spacing(3)
                    .align_y(Alignment::Center),
                )
                .padding(Padding::from([3, 6]))
                .style(theme::floating_icon_button_style)
                .on_press(on_cycle_corner);

                let close_btn = button(
                    svg(icons::close_icon())
                        .width(12)
                        .height(12)
                        .style(|_t, _s| svg::Style {
                            color: Some(Color::WHITE),
                        }),
                )
                .padding(Padding::from([4, 6]))
                .style(theme::floating_icon_button_style)
                .on_press(on_close);

                action_pills = action_pills.push(corner_btn).push(close_btn);
            } else {
                let close_btn = button(
                    svg(icons::close_icon())
                        .width(12)
                        .height(12)
                        .style(|_t, _s| svg::Style {
                            color: Some(Color::WHITE),
                        }),
                )
                .padding(Padding::from([4, 6]))
                .style(theme::floating_icon_button_style)
                .on_press(map_app(AppMessage::CloseWindow));

                action_pills = action_pills.push(close_btn);
            }

            top_bar = top_bar.push(
                container(action_pills)
                    .padding(Padding::from([2, 4]))
                    .style(theme::floating_pill_style),
            );
        }

        let mut hud_col = column![top_bar].spacing(6).height(Length::Fill);

        // Optional compact dismissible notice toast ONLY when notice.is_some()
        if let Some(notice) = &self.notice {
            let notice_toast = container(
                row![
                    text(&notice.message).size(11).width(Length::Fill),
                    button(
                        svg(icons::close_icon())
                            .width(11)
                            .height(11)
                            .style(|_t, _s| svg::Style {
                                color: Some(theme::INK_SECONDARY),
                            }),
                    )
                    .padding(Padding::from([2, 4]))
                    .style(theme::dismiss_button_style)
                    .on_press(map_app(AppMessage::DismissNotice)),
                ]
                .spacing(4)
                .align_y(Alignment::Center),
            )
            .padding(Padding::from([5, 8]))
            .width(Length::Fill)
            .style(theme::notice_style(notice.kind));

            hud_col = hud_col.push(notice_toast);
        }

        hud_col = hud_col.push(space::vertical());

        // Bottom floating pill bar (Start/Stop + Mic)
        let show_bottom_bar = self.is_hovered
            || self.ui_state.connection != ConnectionPhase::Active
            || self.notice.is_some();

        if show_bottom_bar {
            let is_stopping = self.ui_state.connection == ConnectionPhase::Stopping;
            let primary_icon = if self.ui_state.connection == ConnectionPhase::Idle {
                icons::play_icon()
            } else {
                icons::stop_icon()
            };
            let primary_ink = if is_stopping {
                Color::from_rgba(1.0, 1.0, 1.0, 0.45)
            } else {
                Color::WHITE
            };

            let mut primary_btn = button(
                row![
                    svg(primary_icon)
                        .width(13)
                        .height(13)
                        .style(move |_t, _s| svg::Style {
                            color: Some(primary_ink),
                        }),
                    text(status.primary_button_label)
                        .size(12)
                        .font(bold_font)
                        .color(primary_ink),
                ]
                .spacing(5)
                .align_y(Alignment::Center),
            )
            .padding(Padding::from([6, 10]))
            .style(theme::floating_icon_button_style);

            if !is_stopping {
                primary_btn = primary_btn.on_press(map_app(AppMessage::ToggleSession));
            }

            let muted = self.ui_state.mic_muted;
            let mic_icon = if muted {
                icons::mic_off_icon()
            } else {
                icons::mic_on_icon()
            };
            let mic_ink = if is_stopping {
                Color::from_rgba(1.0, 1.0, 1.0, 0.45)
            } else if muted {
                Color::from_rgb8(0xFC, 0xA5, 0xA5)
            } else {
                Color::WHITE
            };
            let mic_label = if muted { "Tắt" } else { "Mic" };

            let mut mic_btn = button(
                row![
                    svg(mic_icon)
                        .width(13)
                        .height(13)
                        .style(move |_t, _s| svg::Style {
                            color: Some(mic_ink),
                        }),
                    text(mic_label)
                        .size(12)
                        .font(semibold_font)
                        .color(mic_ink),
                ]
                .spacing(4)
                .align_y(Alignment::Center),
            )
            .padding(Padding::from([6, 9]))
            .style(theme::floating_icon_button_style);

            if !is_stopping {
                mic_btn = mic_btn.on_press(map_app(AppMessage::ToggleMic));
            }

            let bottom_pill = container(
                row![primary_btn, mic_btn]
                    .spacing(4)
                    .align_y(Alignment::Center),
            )
            .padding(Padding::from([3, 6]))
            .style(theme::floating_pill_style);

            let bottom_row = row![space::horizontal(), bottom_pill, space::horizontal()]
                .width(Length::Fill);

            hud_col = hud_col.push(bottom_row);
        }

        let hud_overlay = container(hud_col)
            .padding(8)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(theme::transparent_container_style);

        let root_stack = stack![mapped_avatar_layer, hud_overlay]
            .width(Length::Fill)
            .height(Length::Fill);

        mouse_area(root_stack)
            .on_enter(map_app(AppMessage::HoverChanged(true)))
            .on_exit(map_app(AppMessage::HoverChanged(false)))
            .into()
    }
}

/// Launch the desktop application in a standard always-on-top transparent `iced` window.
pub fn run_standard_window(runtime_cfg: RuntimeConfig) -> iced::Result {
    iced::application(
        move || DesktopApp::new(runtime_cfg.clone()),
        DesktopApp::update,
        DesktopApp::view,
    )
    .title(DesktopApp::title)
    .subscription(DesktopApp::subscription)
    .theme(|_: &DesktopApp| Theme::Light)
    .style(|_state, _theme| iced::theme::Style {
        background_color: Color::TRANSPARENT,
        text_color: theme::INK_PRIMARY,
    })
    .window(window::Settings {
        size: Size::new(theme::WINDOW_WIDTH, theme::WINDOW_HEIGHT),
        min_size: Some(Size::new(theme::WINDOW_MIN_WIDTH, theme::WINDOW_MIN_HEIGHT)),
        transparent: true,
        decorations: false,
        level: window::Level::AlwaysOnTop,
        resizable: false,
        ..Default::default()
    })
    .run()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::avatar::{AvatarEmotion, AvatarGesture, AvatarStateCommand, VowelWeights};
    use crate::cursor::GlobalCursorSample;
    use crate::session::state::ServerActivity;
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

    #[test]
    fn avatar_events_tick_stale_run_id_and_anchor_update_pose() {
        let mut app = DesktopApp::new(test_runtime_cfg(None));
        let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel();
        let _ = app.update(AppMessage::Runtime(UiRuntimeEvent::ControllerReady(cmd_tx)));
        let _ = app.update(AppMessage::ToggleSession);
        let _ = app.update(AppMessage::Runtime(UiRuntimeEvent::SessionReady {
            run_id: 1,
            model: "m".to_string(),
            voice: "v".to_string(),
            web_search_enabled: false,
        }));

        // Stale run_id lip-sync and avatar command must be ignored
        let _ = app.update(AppMessage::Runtime(UiRuntimeEvent::OutputLipSync {
            run_id: 99,
            sample: LipSyncSample {
                openness: 0.9,
                vowels: VowelWeights {
                    aa: 0.9,
                    ..Default::default()
                },
            },
        }));
        let _ = app.update(AppMessage::Runtime(UiRuntimeEvent::AvatarCommand {
            run_id: 99,
            command: AvatarStateCommand {
                emotion: AvatarEmotion::Excited,
                intensity: 1.0,
                gesture: AvatarGesture::Wave,
                duration_sec: 5.0,
            },
        }));

        let mut now = Instant::now();
        for _ in 0..10 {
            now += Duration::from_millis(16);
            let _ = app.update(AppMessage::AnimationTick(now));
        }
        assert!(app.avatar_pose().mouth_open < 0.05);
        assert_eq!(app.avatar_pose().emotion, AvatarEmotion::Neutral);

        // Active run_id Speaking + LipSync + AvatarCommand
        let _ = app.update(AppMessage::Runtime(UiRuntimeEvent::PlaybackChanged {
            run_id: 1,
            playing: true,
        }));
        let _ = app.update(AppMessage::Runtime(UiRuntimeEvent::OutputLipSync {
            run_id: 1,
            sample: LipSyncSample {
                openness: 0.85,
                vowels: VowelWeights {
                    aa: 0.8,
                    ..Default::default()
                },
            },
        }));
        let _ = app.update(AppMessage::Runtime(UiRuntimeEvent::AvatarCommand {
            run_id: 1,
            command: AvatarStateCommand {
                emotion: AvatarEmotion::Happy,
                intensity: 0.9,
                gesture: AvatarGesture::Wave,
                duration_sec: 5.0,
            },
        }));

        for _ in 0..20 {
            now += Duration::from_millis(16);
            let _ = app.update(AppMessage::AnimationTick(now));
        }
        assert!(app.avatar_pose().is_speaking);
        assert!(app.avatar_pose().mouth_open > 0.4);
        assert_eq!(app.avatar_pose().emotion, AvatarEmotion::Happy);
        assert!(app.avatar_pose().gesture_wave > 0.05);

        // Interrupted resets speaking & closes mouth after stepping
        let _ = app.update(AppMessage::Runtime(UiRuntimeEvent::PlaybackChanged {
            run_id: 1,
            playing: false,
        }));
        let _ = app.update(AppMessage::Runtime(UiRuntimeEvent::Interrupted {
            run_id: 1,
        }));
        for _ in 0..40 {
            now += Duration::from_millis(16);
            let _ = app.update(AppMessage::AnimationTick(now));
        }
        assert!(!app.avatar_pose().is_speaking);
        assert!(app.avatar_pose().mouth_open < 0.05);

        // CursorSample + set_avatar_anchor updates gaze direction
        app.set_avatar_anchor(AvatarAnchor::TopLeft);
        let _ = app.update(AppMessage::Runtime(UiRuntimeEvent::CursorSample(
            GlobalCursorSample {
                x: 1700.0,
                y: 900.0,
                screen_width: 1920.0,
                screen_height: 1080.0,
            },
        )));
        for _ in 0..15 {
            now += Duration::from_millis(16);
            let _ = app.update(AppMessage::AnimationTick(now));
        }
        assert!(app.avatar_pose().eye_x > 0.2);
        assert!(app.avatar_pose().eye_y < -0.2);

        // Stopped resets speaking
        let _ = app.update(AppMessage::Runtime(UiRuntimeEvent::Stopped { run_id: 1 }));
        assert!(!app.avatar_animator.pose().is_speaking);
    }

    #[test]
    fn switching_to_vrm_model_and_stepping_animation_tick_updates_snapshot() {
        let mut json_bytes = serde_json::to_vec(&serde_json::json!({
            "asset": { "version": "2.0" },
            "extensionsUsed": ["VRMC_vrm"],
            "extensions": {
                "VRMC_vrm": {
                    "specVersion": "1.0",
                    "meta": { "name": "UiTestVrm" },
                    "humanoid": { "humanBones": { "head": { "node": 0 } } }
                }
            },
            "scenes": [{ "nodes": [0] }],
            "nodes": [{ "translation": [0.0, 1.5, 0.0], "mesh": 0 }],
            "buffers": [{ "byteLength": 36 }],
            "bufferViews": [{ "buffer": 0, "byteOffset": 0, "byteLength": 36 }],
            "accessors": [{ "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": [0.0, 0.0, 0.0], "max": [0.1, 0.1, 0.0] }],
            "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0 } }] }]
        }))
        .unwrap();
        while !json_bytes.len().is_multiple_of(4) {
            json_bytes.push(b' ');
        }
        let bin: Vec<u8> = [0.0f32, 0.0, 0.0, 0.1, 0.0, 0.0, 0.0, 0.1, 0.0]
            .into_iter()
            .flat_map(|f| f.to_le_bytes())
            .collect();
        let total = 12 + 8 + json_bytes.len() + 8 + bin.len();
        let mut glb = Vec::with_capacity(total);
        glb.extend_from_slice(b"glTF");
        glb.extend_from_slice(&2u32.to_le_bytes());
        glb.extend_from_slice(&(total as u32).to_le_bytes());
        glb.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
        glb.extend_from_slice(&0x4E4F534Au32.to_le_bytes());
        glb.extend_from_slice(&json_bytes);
        glb.extend_from_slice(&(bin.len() as u32).to_le_bytes());
        glb.extend_from_slice(&0x004E4942u32.to_le_bytes());
        glb.extend_from_slice(&bin);

        let vrm_model = Arc::new(VrmModel::load_from_bytes(&glb).expect("minimal VRM should load"));
        let model_id = vrm_model.id;

        let mut app = DesktopApp::new(test_runtime_cfg(None));
        app.set_avatar_vrm_model(vrm_model);

        let mut now = Instant::now();
        for _ in 0..3 {
            now += Duration::from_millis(16);
            let _ = app.update(AppMessage::AnimationTick(now));
        }

        match &app.avatar_backend {
            AvatarBackend::ThreeDVrm { rig, .. } => {
                let snap = rig.latest_snapshot();
                assert_eq!(snap.model_id, model_id);
                assert_eq!(snap.vertices.len(), 3);
                assert_eq!(snap.indices.len(), 3);
            }
            AvatarBackend::TwoD(_) => panic!("expected ThreeDVrm backend"),
        }
    }
}
