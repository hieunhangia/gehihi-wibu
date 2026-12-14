use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use iced::font::Weight;
use iced::widget::{button, column, container, row, space, stack, svg, text};
use iced::{
    Alignment, Color, Element, Font, Length, Padding, Point, Size, Task, Theme, window,
};
use tokio::sync::mpsc;

use crate::avatar::{
    AvatarAnimator, AvatarBackend, AvatarCatalog, AvatarEntry, AvatarPose, GazeTarget,
    LipSyncSample, LoadedAvatarAsset, LoadedAvatarPack2D, VrmModel, VrmRigState,
    classify_avatar_path, format_avatar_load_error_vietnamese, load_avatar_entry,
};
use crate::cursor::{AvatarAnchor, DEFAULT_EYE_VIEWPORT_UV, cursor_to_gaze_with_eye_uv};
use crate::session::ui_state::{ConnectionPhase, DesktopUiState, UiStatusKind};
use crate::ui::avatar_canvas::avatar_canvas_widget;
use crate::ui::avatar_vrm::{DisplayScaleCell, avatar_vrm_widget};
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
    FileDropped(PathBuf),
    AvatarLoaded {
        load_seq: u64,
        entry: AvatarEntry,
        result: Result<LoadedAvatarAsset, String>,
    },
    AnimationTick(Instant),
    LocalCursorMoved(Point),
    CycleWindowScale,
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
    avatar_backend: Option<AvatarBackend>,
    avatar_load_seq: u64,
    avatar_loading: bool,
    window_scale: theme::WindowScalePreset,
    display_scale: DisplayScaleCell,
    last_tick: Option<Instant>,
    last_global_cursor_at: Option<Instant>,
    last_global_cursor_sample: Option<crate::cursor::GlobalCursorSample>,
}

impl DesktopApp {
    pub fn new(runtime_cfg: RuntimeConfig) -> Self {
        let notice_kind = if runtime_cfg.app_config.is_none() {
            NoticeKind::Error
        } else {
            NoticeKind::Warning
        };
        let mut notice = runtime_cfg.startup_error.as_ref().map(|message| NoticeBanner {
            kind: notice_kind,
            message: message.clone(),
        });

        let mut avatar_animator = AvatarAnimator::new();
        avatar_animator.set_gaze_target(GazeTarget {
            x: 0.0,
            y: 0.0,
            active: true,
        });
        let avatar_pose = avatar_animator.pose();
        let mut avatar_backend = None;

        match AvatarCatalog::ensure_and_discover(&runtime_cfg.avatar_config.avatar_dir) {
            Ok(catalog) => {
                match catalog.resolve_selected_entry(
                    runtime_cfg.avatar_config.avatar_model.as_deref(),
                    &runtime_cfg.avatar_config.avatar_dir,
                ) {
                    Ok(entry) => match load_avatar_entry(entry) {
                        Ok(asset) => {
                            avatar_backend =
                                Some(build_avatar_backend_from_asset(asset, &avatar_pose));
                        }
                        Err(err) => {
                            tracing::warn!(
                                error = %err,
                                label = %entry.label,
                                "Failed to load selected avatar at startup"
                            );
                            if notice.is_none() {
                                notice = Some(NoticeBanner {
                                    kind: NoticeKind::Error,
                                    message: format_avatar_load_error_vietnamese(
                                        &entry.label,
                                        &err,
                                    ),
                                });
                            }
                        }
                    },
                    Err(msg) => {
                        tracing::warn!(message = %msg, "No valid startup avatar selected");
                        if notice.is_none() {
                            notice = Some(NoticeBanner {
                                kind: NoticeKind::Error,
                                message: msg,
                            });
                        }
                    }
                }
            }
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    dir = %runtime_cfg.avatar_config.avatar_dir.display(),
                    "Failed to create or read avatar directory"
                );
                if notice.is_none() {
                    notice = Some(NoticeBanner {
                        kind: NoticeKind::Error,
                        message: format!(
                            "Không thể tạo hoặc đọc thư mục model \"{}\": {err}",
                            runtime_cfg.avatar_config.avatar_dir.display()
                        ),
                    });
                }
            }
        }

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
            avatar_backend,
            avatar_load_seq: 0,
            avatar_loading: false,
            window_scale: theme::WindowScalePreset::OneX,
            display_scale: DisplayScaleCell::default(),
            last_tick: None,
            last_global_cursor_at: None,
            last_global_cursor_sample: None,
        }
    }

    pub fn title(&self) -> String {
        "Trợ lý màn hình".to_string()
    }

    pub fn set_avatar_anchor(&mut self, anchor: AvatarAnchor) {
        self.avatar_anchor = anchor;
        if self.ui_state.connection == ConnectionPhase::Active
            && let Some(sample) = self.last_global_cursor_sample
            && sample.window_rect.is_none()
        {
            self.apply_global_cursor_sample(sample);
        }
    }

    pub fn set_display_scale(&self, scale: f32) {
        self.display_scale.store(scale);
    }

    fn avatar_eye_viewport_uv(&self) -> (f32, f32) {
        if let Some(AvatarBackend::ThreeDVrm { model, .. }) = &self.avatar_backend {
            let sz = self.window_scale.window_size();
            let aspect = if sz.height > 0.0 {
                sz.width / sz.height
            } else {
                theme::WINDOW_WIDTH / theme::WINDOW_HEIGHT
            };
            model.framing.eye_viewport_uv(aspect)
        } else {
            DEFAULT_EYE_VIEWPORT_UV
        }
    }

    fn apply_global_cursor_sample(&mut self, sample: crate::cursor::GlobalCursorSample) {
        let sz = self.window_scale.window_size();
        let eye_uv = self.avatar_eye_viewport_uv();
        let display_scale = self.display_scale.load();
        let gaze = cursor_to_gaze_with_eye_uv(
            sample,
            self.avatar_anchor,
            sz.width,
            sz.height,
            display_scale,
            eye_uv,
        );
        self.avatar_animator.set_gaze_target(gaze);
    }

    pub fn set_avatar_2d_model(&mut self, pack: Arc<LoadedAvatarPack2D>) {
        self.avatar_backend = Some(AvatarBackend::TwoD(pack));
    }

    pub fn set_avatar_vrm_model(&mut self, model: Arc<VrmModel>) {
        let rig = VrmRigState::new(&model);
        self.avatar_backend = Some(AvatarBackend::ThreeDVrm {
            model,
            rig: Box::new(rig),
        });
    }

    pub fn avatar_pose(&self) -> AvatarPose {
        self.avatar_pose
    }

    pub fn window_scale(&self) -> theme::WindowScalePreset {
        self.window_scale
    }

    pub fn cycle_window_scale(&mut self) -> theme::WindowScalePreset {
        self.window_scale = self.window_scale.next();
        if self.ui_state.connection == ConnectionPhase::Active
            && let Some(sample) = self.last_global_cursor_sample
            && sample.window_rect.is_none()
        {
            self.apply_global_cursor_sample(sample);
        }
        self.window_scale
    }

    fn apply_loaded_avatar_asset(&mut self, asset: LoadedAvatarAsset) {
        self.avatar_backend = Some(build_avatar_backend_from_asset(asset, &self.avatar_pose));
        if self.ui_state.connection == ConnectionPhase::Active
            && let Some(sample) = self.last_global_cursor_sample
        {
            self.apply_global_cursor_sample(sample);
        }
    }

    fn begin_async_avatar_load(&mut self, entry: AvatarEntry) -> Task<AppMessage> {
        self.avatar_load_seq = self.avatar_load_seq.wrapping_add(1);
        let load_seq = self.avatar_load_seq;

        self.avatar_loading = true;
        let entry_for_task = entry.clone();
        Task::perform(
            async move {
                let label = entry_for_task.label.clone();
                match tokio::task::spawn_blocking(move || load_avatar_entry(&entry_for_task)).await {
                    Ok(Ok(asset)) => Ok(asset),
                    Ok(Err(err)) => Err(format_avatar_load_error_vietnamese(&label, &err)),
                    Err(join_err) => Err(format_avatar_load_error_vietnamese(
                        &label,
                        &anyhow::anyhow!("Avatar loader task failed: {join_err}"),
                    )),
                }
            },
            move |result| AppMessage::AvatarLoaded {
                load_seq,
                entry,
                result,
            },
        )
    }

    fn sync_animator_activity(&mut self) {
        if self.ui_state.connection != ConnectionPhase::Active {
            self.last_global_cursor_at = None;
            self.last_global_cursor_sample = None;
            self.avatar_animator.set_gaze_target(GazeTarget {
                x: 0.0,
                y: 0.0,
                active: true,
            });
        }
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
            AppMessage::FileDropped(path) => match classify_avatar_path(&path) {
                Ok(entry) => return self.begin_async_avatar_load(entry),
                Err(err) => {
                    self.notice = Some(NoticeBanner {
                        kind: NoticeKind::Warning,
                        message: format_avatar_load_error_vietnamese(
                            &path.display().to_string(),
                            &err,
                        ),
                    });
                    return Task::none();
                }
            },
            AppMessage::AvatarLoaded {
                load_seq,
                entry: _,
                result,
            } => {
                if load_seq != self.avatar_load_seq {
                    return Task::none();
                }
                self.avatar_loading = false;
                match result {
                    Ok(asset) => {
                        self.apply_loaded_avatar_asset(asset);
                        if self.runtime_cfg.startup_error.is_none()
                            || self.notice.as_ref().is_some_and(|n| n.kind != NoticeKind::Error)
                        {
                            self.notice = None;
                        }
                    }
                    Err(message) => {
                        self.notice = Some(NoticeBanner {
                            kind: NoticeKind::Warning,
                            message,
                        });
                    }
                }
            }
            AppMessage::AnimationTick(now) => {
                let dt = self.last_tick.map_or(1.0 / 60.0, |prev| {
                    now.saturating_duration_since(prev).as_secs_f32()
                });
                self.last_tick = Some(now);
                self.avatar_pose = self.avatar_animator.step(dt);
                if let Some(AvatarBackend::ThreeDVrm { model, rig }) = &mut self.avatar_backend {
                    let sz = self.window_scale.window_size();
                    let _ = rig.evaluate(model, &self.avatar_pose, dt, sz.width / sz.height);
                }
            }
            AppMessage::LocalCursorMoved(pt) => {
                if self.ui_state.connection == ConnectionPhase::Active
                    && self
                        .last_global_cursor_at
                        .is_none_or(|t| t.elapsed() >= Duration::from_millis(1500))
                {
                    let sz = self.window_scale.window_size();
                    let (eye_u, eye_v) = self.avatar_eye_viewport_uv();
                    let cx = sz.width * eye_u;
                    let cy = sz.height * eye_v;
                    let denom_x = (sz.width * 0.5).max(1.0);
                    let denom_y = (sz.height * 0.5).max(1.0);
                    let x = ((pt.x - cx) / denom_x).clamp(-1.0, 1.0);
                    let y = ((cy - pt.y) / denom_y).clamp(-1.0, 1.0);
                    self.avatar_animator.set_gaze_target(GazeTarget {
                        x,
                        y,
                        active: true,
                    });
                }
            }
            AppMessage::CycleWindowScale => {
                let next_scale = self.cycle_window_scale();
                let new_size = next_scale.window_size();
                return window::latest().and_then(move |id| window::resize(id, new_size));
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
                    if self.ui_state.connection != ConnectionPhase::Active {
                        return Task::none();
                    }
                    self.last_global_cursor_at = Some(Instant::now());
                    self.last_global_cursor_sample = Some(sample);
                    self.apply_global_cursor_sample(sample);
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
                    self.last_global_cursor_at = None;
                    self.last_global_cursor_sample = None;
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
            iced::event::listen_with(|event, _status, _id| match event {
                iced::Event::Window(window::Event::FileDropped(path)) => {
                    Some(AppMessage::FileDropped(path))
                }
                _ => None,
            }),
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
        on_cycle_scale: M,
        on_close: M,
    ) -> Element<'a, M> {
        self.render_view(map_app, Some((on_cycle_corner, on_cycle_scale, on_close)))
    }

    fn render_view<'a, M: Clone + 'a>(
        &'a self,
        map_app: impl Fn(AppMessage) -> M + Copy + 'a,
        overlay_controls: Option<(M, M, M)>,
    ) -> Element<'a, M> {
        let status = self.ui_state.derive_status();
        let palette = theme::status_palette(status.tone);
        let compact = self.window_scale.is_compact();
        let bold_font = Font {
            weight: Weight::Bold,
            ..Font::DEFAULT
        };

        let drag_opt = if overlay_controls.is_none() {
            Some(AppMessage::DragWindow)
        } else {
            None
        };
        let avatar_layer: Element<'a, AppMessage> = match &self.avatar_backend {
            Some(AvatarBackend::TwoD(pack)) => avatar_canvas_widget(
                self.avatar_pose,
                pack,
                AppMessage::LocalCursorMoved,
                drag_opt,
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .into(),
            Some(AvatarBackend::ThreeDVrm { model, rig }) => avatar_vrm_widget(
                Arc::clone(model),
                rig.latest_snapshot(),
                self.display_scale.clone(),
                AppMessage::LocalCursorMoved,
                drag_opt,
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .into(),
            None => container(space())
                .width(Length::Fill)
                .height(Length::Fill)
                .style(theme::transparent_container_style)
                .into(),
        };
        let mapped_avatar_layer: Element<'a, M> = avatar_layer.map(map_app);

        // Compact Top HUD
        let top_pill = if compact {
            container(container(space().width(7).height(7)).style(theme::dot_style(palette.dot)))
                .padding(Padding::from([5, 6]))
                .style(theme::floating_pill_style)
        } else {
            let top_row_content = row![
                container(space().width(7).height(7)).style(theme::dot_style(palette.dot)),
                text(compact_status_label(status.kind))
                    .size(11)
                    .wrapping(text::Wrapping::None)
                    .color(Color::WHITE),
            ]
            .spacing(5)
            .align_y(Alignment::Center);

            container(top_row_content)
                .padding(Padding::from([4, 7]))
                .style(theme::floating_pill_style)
        };

        let mut action_pills = row![]
            .spacing(if compact { 2 } else { 3 })
            .align_y(Alignment::Center);

        let (corner_msg, scale_msg, close_msg) = match overlay_controls {
            Some((on_cycle_corner, on_cycle_scale, on_close)) => {
                (Some(on_cycle_corner), on_cycle_scale, on_close)
            }
            None => (
                None,
                map_app(AppMessage::CycleWindowScale),
                map_app(AppMessage::CloseWindow),
            ),
        };

        if let Some(on_cycle_corner) = corner_msg {
            let corner_icon = svg(icons::move_corner_icon())
                .width(11)
                .height(11)
                .style(|_t, _s| svg::Style {
                    color: Some(Color::WHITE),
                });
            let corner_btn = if compact {
                button(corner_icon)
                    .padding(Padding::from([3, 5]))
                    .style(theme::floating_icon_button_style)
                    .on_press(on_cycle_corner)
            } else {
                button(
                    row![
                        corner_icon,
                        text("Đổi góc")
                            .size(11)
                            .wrapping(text::Wrapping::None)
                            .color(Color::WHITE),
                    ]
                    .spacing(3)
                    .align_y(Alignment::Center),
                )
                .padding(Padding::from([4, 6]))
                .style(theme::floating_icon_button_style)
                .on_press(on_cycle_corner)
            };

            action_pills = action_pills.push(corner_btn);
        }

        let scale_btn = button(
            text(self.window_scale.label())
                .size(if compact { 10 } else { 11 })
                .font(bold_font)
                .wrapping(text::Wrapping::None)
                .color(Color::WHITE),
        )
        .padding(Padding::from(if compact { [2, 5] } else { [4, 6] }))
        .style(theme::floating_icon_button_style)
        .on_press(scale_msg);

        let close_icon_size = if compact { 11 } else { 12 };
        let close_btn = button(
            svg(icons::close_icon())
                .width(close_icon_size)
                .height(close_icon_size)
                .style(|_t, _s| svg::Style {
                    color: Some(Color::WHITE),
                }),
        )
        .padding(Padding::from(if compact { [3, 5] } else { [4, 6] }))
        .style(theme::floating_icon_button_style)
        .on_press(close_msg);

        action_pills = action_pills.push(scale_btn).push(close_btn);

        let top_bar = row![
            top_pill,
            space::horizontal(),
            container(action_pills)
                .padding(Padding::from(if compact { [2, 3] } else { [2, 4] }))
                .style(theme::floating_pill_style),
        ]
        .spacing(4)
        .align_y(Alignment::Center)
        .width(Length::Fill);

        let mut hud_col = column![top_bar].spacing(6).height(Length::Fill);

        // Optional compact dismissible notice toast ONLY when notice.is_some()
        if let Some(notice) = &self.notice {
            let notice_toast = container(
                row![
                    text(&notice.message)
                        .size(if compact { 9 } else { 11 })
                        .width(Length::Fill),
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
            .padding(Padding::from(if compact { [3, 5] } else { [5, 8] }))
            .width(Length::Fill)
            .style(theme::notice_style(notice.kind));

            hud_col = hud_col.push(notice_toast);
        }

        hud_col = hud_col.push(space::vertical());

        // Bottom floating pill bar (always visible, centered)
        let is_stopping = self.ui_state.connection == ConnectionPhase::Stopping;
        let primary_icon = if self.ui_state.connection == ConnectionPhase::Idle {
            icons::play_icon()
        } else {
            icons::stop_icon()
        };
        let primary_label = match self.ui_state.connection {
            ConnectionPhase::Idle => "Bắt đầu",
            ConnectionPhase::Connecting => "Hủy",
            ConnectionPhase::Stopping => "Đang dừng",
            ConnectionPhase::Active => "Dừng",
        };
        let primary_ink = if is_stopping {
            Color::from_rgba(1.0, 1.0, 1.0, 0.45)
        } else {
            Color::WHITE
        };

        let mut primary_btn = if compact {
            button(
                svg(primary_icon)
                    .width(12)
                    .height(12)
                    .style(move |_t, _s| svg::Style {
                        color: Some(primary_ink),
                    }),
            )
            .padding(Padding::from([5, 7]))
            .style(theme::floating_icon_button_style)
        } else {
            button(
                row![
                    svg(primary_icon)
                        .width(13)
                        .height(13)
                        .style(move |_t, _s| svg::Style {
                            color: Some(primary_ink),
                        }),
                    text(primary_label)
                        .size(12)
                        .font(bold_font)
                        .wrapping(text::Wrapping::None)
                        .color(primary_ink),
                ]
                .spacing(5)
                .align_y(Alignment::Center),
            )
            .padding(Padding::from([6, 10]))
            .style(theme::floating_icon_button_style)
        };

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
        let mic_label = if muted { "Tắt mic" } else { "Mic" };

        let mut mic_btn = if compact {
            button(
                svg(mic_icon)
                    .width(12)
                    .height(12)
                    .style(move |_t, _s| svg::Style {
                        color: Some(mic_ink),
                    }),
            )
            .padding(Padding::from([5, 7]))
            .style(theme::floating_icon_button_style)
        } else {
            button(
                row![
                    svg(mic_icon)
                        .width(13)
                        .height(13)
                        .style(move |_t, _s| svg::Style {
                            color: Some(mic_ink),
                        }),
                    text(mic_label)
                        .size(12)
                        .wrapping(text::Wrapping::None)
                        .color(mic_ink),
                ]
                .spacing(4)
                .align_y(Alignment::Center),
            )
            .padding(Padding::from([6, 9]))
            .style(theme::floating_icon_button_style)
        };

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

        let hud_overlay = container(hud_col)
            .padding(if compact { 4 } else { 8 })
            .width(Length::Fill)
            .height(Length::Fill)
            .style(theme::transparent_container_style);

        stack![mapped_avatar_layer, hud_overlay]
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }
}

pub(crate) fn compact_status_label(kind: UiStatusKind) -> &'static str {
    match kind {
        UiStatusKind::Idle => "Sẵn sàng",
        UiStatusKind::Connecting => "Kết nối...",
        UiStatusKind::Stopping => "Đang dừng",
        UiStatusKind::Reconnecting => "Kết nối lại",
        UiStatusKind::Listening => "Đang nghe",
        UiStatusKind::Muted => "Tắt mic",
        UiStatusKind::Speaking => "Đang nói",
        UiStatusKind::ToolRunning => "Đang xử lý",
        UiStatusKind::Thinking => "Suy nghĩ...",
    }
}

fn build_avatar_backend_from_asset(
    asset: LoadedAvatarAsset,
    pose: &AvatarPose,
) -> AvatarBackend {
    match asset {
        LoadedAvatarAsset::Pack2D(pack) => AvatarBackend::TwoD(pack),
        LoadedAvatarAsset::Vrm3D(model) => {
            let mut rig = VrmRigState::new(&model);
            let _ = rig.evaluate(
                &model,
                pose,
                1.0 / 60.0,
                theme::WINDOW_WIDTH / theme::WINDOW_HEIGHT,
            );
            AvatarBackend::ThreeDVrm {
                model,
                rig: Box::new(rig),
            }
        }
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
    use std::fs;
    use std::path::Path;
    use std::sync::Arc;
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;
    use crate::audio::voice_fx::VoiceFxConfig;
    use crate::avatar::{
        AvatarConfig, AvatarEmotion, AvatarEntryKind, AvatarGesture, AvatarStateCommand,
        VowelWeights,
    };
    use crate::cursor::{CursorCoordinateSpace, GlobalCursorSample, WindowScreenRect};
    use crate::session::state::ServerActivity;
    use crate::tools::ToolRegistry;

    struct TempDirGuard {
        path: PathBuf,
    }

    impl TempDirGuard {
        fn new(prefix: &str) -> Self {
            let unique = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "gehihi_ui_test_{prefix}_{}_{}",
                std::process::id(),
                unique
            ));
            fs::create_dir_all(&path).unwrap();
            Self { path }
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn test_runtime_cfg(avatar_dir: &Path, startup_error: Option<&str>) -> RuntimeConfig {
        RuntimeConfig {
            app_config: None,
            avatar_config: AvatarConfig {
                avatar_dir: avatar_dir.to_path_buf(),
                avatar_model: None,
            },
            voice_fx_config: VoiceFxConfig::default(),
            startup_error: startup_error.map(ToString::to_string),
            tools: Arc::new(ToolRegistry::new()),
        }
    }

    #[test]
    fn missing_config_shows_startup_notice_without_panicking() {
        let tmp = TempDirGuard::new("missing_cfg");
        let app = DesktopApp::new(test_runtime_cfg(
            &tmp.path,
            Some("Thiếu cấu hình GEMINI_API_KEY"),
        ));
        assert_eq!(app.ui_state.connection, ConnectionPhase::Idle);
        let notice = app.notice.expect("startup notice should be present");
        assert_eq!(notice.kind, NoticeKind::Error);
        assert!(notice.message.contains("GEMINI_API_KEY"));
    }

    #[test]
    fn partial_startup_warning_with_valid_app_config_uses_warning_severity() {
        let tmp = TempDirGuard::new("partial_warn");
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
            avatar_config: AvatarConfig {
                avatar_dir: tmp.path.clone(),
                avatar_model: None,
            },
            voice_fx_config: VoiceFxConfig::default(),
            startup_error: Some("Không thể khởi tạo công cụ tra cứu web.".to_string()),
            tools: Arc::new(ToolRegistry::new()),
        });
        let notice = app.notice.expect("startup warning should be present");
        assert_eq!(notice.kind, NoticeKind::Warning);
    }

    #[test]
    fn session_lifecycle_stale_run_id_and_dismiss_notice() {
        let tmp = TempDirGuard::new("session_lifecycle");
        let mut app = DesktopApp::new(test_runtime_cfg(&tmp.path, None));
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
        let tmp = TempDirGuard::new("avatar_events");
        let mut app = DesktopApp::new(test_runtime_cfg(&tmp.path, None));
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
                coord_space: CursorCoordinateSpace::Logical,
                window_rect: None,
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

        let tmp = TempDirGuard::new("vrm_tick");
        let mut app = DesktopApp::new(test_runtime_cfg(&tmp.path, None));
        app.set_avatar_vrm_model(vrm_model);

        let mut now = Instant::now();
        for _ in 0..3 {
            now += Duration::from_millis(16);
            let _ = app.update(AppMessage::AnimationTick(now));
        }

        match &app.avatar_backend {
            Some(AvatarBackend::ThreeDVrm { rig, .. }) => {
                let snap = rig.latest_snapshot();
                assert_eq!(snap.model_id, model_id);
                assert_eq!(snap.total_vertex_count, 3);
                assert_eq!(snap.total_index_count, 3);
                assert!(!snap.skin_matrices.is_empty());
            }
            other => panic!("expected Some(ThreeDVrm) backend, got {other:?}"),
        }
    }

    fn build_minimal_vrm_bytes() -> Vec<u8> {
        let mut json_bytes = serde_json::to_vec(&serde_json::json!({
            "asset": { "version": "2.0" },
            "extensionsUsed": ["VRMC_vrm"],
            "extensions": {
                "VRMC_vrm": {
                    "specVersion": "1.0",
                    "meta": { "name": "UiCatalogVrm" },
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
        glb
    }

    fn build_test_vrm_model() -> Arc<VrmModel> {
        let glb = build_minimal_vrm_bytes();
        Arc::new(VrmModel::load_from_bytes(&glb).expect("minimal VRM should load"))
    }

    #[test]
    fn startup_with_empty_auto_created_folder_sets_none_backend_and_error_notice() {
        let tmp = TempDirGuard::new("empty_startup");
        let missing_dir = tmp.path.join("auto_avatars");
        assert!(!missing_dir.exists());

        let app = DesktopApp::new(test_runtime_cfg(&missing_dir, None));
        assert!(missing_dir.is_dir());
        assert!(app.avatar_backend.is_none());
        let notice = app.notice.expect("error notice expected");
        assert_eq!(notice.kind, NoticeKind::Error);
        assert!(notice.message.contains("Chưa có model nào"));
    }

    #[test]
    fn startup_with_single_valid_model_auto_loads_backend() {
        let tmp = TempDirGuard::new("single_startup");
        fs::write(tmp.path.join("Solo.vrm"), build_minimal_vrm_bytes()).unwrap();

        let app = DesktopApp::new(test_runtime_cfg(&tmp.path, None));
        assert!(matches!(
            app.avatar_backend,
            Some(AvatarBackend::ThreeDVrm { .. })
        ));
        assert!(app.notice.is_none());
    }

    #[test]
    fn startup_with_two_models_and_no_selection_sets_none_backend_and_error_notice() {
        let tmp = TempDirGuard::new("two_startup");
        fs::write(tmp.path.join("Alpha.vrm"), build_minimal_vrm_bytes()).unwrap();
        fs::write(tmp.path.join("Beta.vrm"), build_minimal_vrm_bytes()).unwrap();

        let app = DesktopApp::new(test_runtime_cfg(&tmp.path, None));
        assert!(app.avatar_backend.is_none());
        let notice = app.notice.expect("error notice expected");
        assert_eq!(notice.kind, NoticeKind::Error);
        assert!(notice.message.contains("GEHIHI_AVATAR_MODEL"));
    }

    #[test]
    fn startup_with_nonexistent_configured_model_sets_none_backend_and_error_notice() {
        let tmp = TempDirGuard::new("missing_model_startup");
        fs::write(tmp.path.join("Alpha.vrm"), build_minimal_vrm_bytes()).unwrap();

        let cfg = RuntimeConfig {
            app_config: None,
            avatar_config: AvatarConfig {
                avatar_dir: tmp.path.clone(),
                avatar_model: Some("DoesNotExist".to_string()),
            },
            voice_fx_config: VoiceFxConfig::default(),
            startup_error: None,
            tools: Arc::new(ToolRegistry::new()),
        };

        let app = DesktopApp::new(cfg);
        assert!(app.avatar_backend.is_none());
        let notice = app.notice.expect("error notice expected");
        assert_eq!(notice.kind, NoticeKind::Error);
        assert!(notice.message.contains("DoesNotExist"));
    }

    #[test]
    fn avatar_loaded_ignores_stale_seq_preserves_backend_on_err_and_switches_on_ok() {
        let tmp = TempDirGuard::new("avatar_loaded");
        let mut app = DesktopApp::new(test_runtime_cfg(&tmp.path, None));
        app.avatar_load_seq = 5;
        app.avatar_loading = true;

        let vrm_model = build_test_vrm_model();
        let model_id = vrm_model.id;
        let entry = AvatarEntry {
            label: "UiCatalogVrm".to_string(),
            kind: AvatarEntryKind::Vrm3D(PathBuf::from("mini.vrm")),
        };

        // Stale load_seq must be ignored
        let _ = app.update(AppMessage::AvatarLoaded {
            load_seq: 4,
            entry: entry.clone(),
            result: Ok(LoadedAvatarAsset::Vrm3D(Arc::clone(&vrm_model))),
        });
        assert!(app.avatar_loading);
        assert!(app.avatar_backend.is_none());

        // Matching Err keeps previous backend and sets Warning notice
        let _ = app.update(AppMessage::AvatarLoaded {
            load_seq: 5,
            entry: entry.clone(),
            result: Err("Không thể tải model 3D VRM".to_string()),
        });
        assert!(!app.avatar_loading);
        assert!(app.avatar_backend.is_none());
        let notice = app.notice.as_ref().expect("warning notice expected");
        assert_eq!(notice.kind, NoticeKind::Warning);

        // Matching Ok switches backend and clears notice
        app.avatar_load_seq = 6;
        app.avatar_loading = true;
        let _ = app.update(AppMessage::AvatarLoaded {
            load_seq: 6,
            entry,
            result: Ok(LoadedAvatarAsset::Vrm3D(vrm_model)),
        });
        assert!(!app.avatar_loading);
        assert!(app.notice.is_none());
        match &app.avatar_backend {
            Some(AvatarBackend::ThreeDVrm { model, .. }) => assert_eq!(model.id, model_id),
            other => panic!("expected Some(ThreeDVrm) backend, got {other:?}"),
        }
    }

    #[test]
    fn file_dropped_unsupported_path_sets_warning_notice() {
        let tmp = TempDirGuard::new("file_dropped");
        let mut app = DesktopApp::new(test_runtime_cfg(&tmp.path, None));
        let _ = app.update(AppMessage::FileDropped(PathBuf::from(
            "/nonexistent_gehihi_dropped_file.txt",
        )));
        let notice = app.notice.expect("warning notice expected");
        assert_eq!(notice.kind, NoticeKind::Warning);
        assert!(app.avatar_backend.is_none());
    }

    #[test]
    fn compact_status_label_covers_all_variants_concisely() {
        let variants = [
            UiStatusKind::Idle,
            UiStatusKind::Connecting,
            UiStatusKind::Stopping,
            UiStatusKind::Reconnecting,
            UiStatusKind::Listening,
            UiStatusKind::Muted,
            UiStatusKind::Speaking,
            UiStatusKind::ToolRunning,
            UiStatusKind::Thinking,
        ];

        for kind in variants {
            let label = compact_status_label(kind);
            assert!(!label.is_empty(), "label for {kind:?} must not be empty");
            assert!(
                label.chars().count() <= 12,
                "label '{label}' for {kind:?} exceeds 12 chars"
            );
        }
    }

    #[test]
    fn local_cursor_fallback_yields_to_global_and_resumes_after_stopped() {
        let tmp = TempDirGuard::new("local_cursor");
        let mut app = DesktopApp::new(test_runtime_cfg(&tmp.path, None));
        let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel();
        let _ = app.update(AppMessage::Runtime(UiRuntimeEvent::ControllerReady(cmd_tx)));

        let mut now = Instant::now();
        // While Idle: both LocalCursorMoved and CursorSample are ignored; gaze stays straight ahead
        let _ = app.update(AppMessage::LocalCursorMoved(Point::new(260.0, 20.0)));
        let _ = app.update(AppMessage::Runtime(UiRuntimeEvent::CursorSample(
            GlobalCursorSample {
                x: 20.0,
                y: 900.0,
                screen_width: 1920.0,
                screen_height: 1080.0,
                coord_space: CursorCoordinateSpace::Logical,
                window_rect: None,
            },
        )));
        for _ in 0..20 {
            now += Duration::from_millis(16);
            let _ = app.update(AppMessage::AnimationTick(now));
        }
        assert!(app.avatar_pose().eye_x.abs() < 0.01);
        assert!(app.avatar_pose().eye_y.abs() < 0.01);

        // While Connecting: both LocalCursorMoved and CursorSample are ignored
        let _ = app.update(AppMessage::ToggleSession);
        assert_eq!(app.ui_state.connection, ConnectionPhase::Connecting);
        let _ = app.update(AppMessage::LocalCursorMoved(Point::new(260.0, 20.0)));
        let _ = app.update(AppMessage::Runtime(UiRuntimeEvent::CursorSample(
            GlobalCursorSample {
                x: 20.0,
                y: 900.0,
                screen_width: 1920.0,
                screen_height: 1080.0,
                coord_space: CursorCoordinateSpace::Logical,
                window_rect: None,
            },
        )));
        for _ in 0..20 {
            now += Duration::from_millis(16);
            let _ = app.update(AppMessage::AnimationTick(now));
        }
        assert!(app.avatar_pose().eye_x.abs() < 0.01);
        assert!(app.avatar_pose().eye_y.abs() < 0.01);

        // After SessionReady (Active): LocalCursorMoved updates gaze
        let _ = app.update(AppMessage::Runtime(UiRuntimeEvent::SessionReady {
            run_id: 1,
            model: "m".to_string(),
            voice: "v".to_string(),
            web_search_enabled: false,
        }));
        assert_eq!(app.ui_state.connection, ConnectionPhase::Active);

        let _ = app.update(AppMessage::LocalCursorMoved(Point::new(260.0, 20.0)));
        for _ in 0..20 {
            now += Duration::from_millis(16);
            let _ = app.update(AppMessage::AnimationTick(now));
        }
        assert!(app.avatar_pose().eye_x > 0.2);

        // Fresh CursorSample overrides and suppresses LocalCursorMoved
        app.set_avatar_anchor(AvatarAnchor::TopLeft);
        let _ = app.update(AppMessage::Runtime(UiRuntimeEvent::CursorSample(
            GlobalCursorSample {
                x: 20.0,
                y: 900.0,
                screen_width: 1920.0,
                screen_height: 1080.0,
                coord_space: CursorCoordinateSpace::Logical,
                window_rect: None,
            },
        )));
        let _ = app.update(AppMessage::LocalCursorMoved(Point::new(260.0, 20.0)));
        for _ in 0..25 {
            now += Duration::from_millis(16);
            let _ = app.update(AppMessage::AnimationTick(now));
        }
        assert!(
            app.avatar_pose().eye_x < 0.0,
            "recent global cursor should suppress local cursor move"
        );

        // After Stopped (Idle): last_global_cursor_at is None, further cursor events are ignored,
        // and gaze smoothly returns straight ahead (0.0, 0.0)
        let _ = app.update(AppMessage::Runtime(UiRuntimeEvent::Stopped { run_id: 1 }));
        assert!(app.last_global_cursor_at.is_none());

        let _ = app.update(AppMessage::LocalCursorMoved(Point::new(260.0, 20.0)));
        let _ = app.update(AppMessage::Runtime(UiRuntimeEvent::CursorSample(
            GlobalCursorSample {
                x: 1700.0,
                y: 900.0,
                screen_width: 1920.0,
                screen_height: 1080.0,
                coord_space: CursorCoordinateSpace::Logical,
                window_rect: None,
            },
        )));
        for _ in 0..90 {
            now += Duration::from_millis(16);
            let _ = app.update(AppMessage::AnimationTick(now));
        }
        assert!(
            app.avatar_pose().eye_x.abs() < 0.02 && app.avatar_pose().eye_y.abs() < 0.02,
            "gaze should return straight ahead after Stopped, got ({}, {})",
            app.avatar_pose().eye_x,
            app.avatar_pose().eye_y
        );
    }

    #[test]
    fn cycle_window_scale_cycles_presets_and_updates_local_cursor_center() {
        let tmp = TempDirGuard::new("scale_cycle");
        let mut app = DesktopApp::new(test_runtime_cfg(&tmp.path, None));
        assert_eq!(app.window_scale(), theme::WindowScalePreset::OneX);

        let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel();
        let _ = app.update(AppMessage::Runtime(UiRuntimeEvent::ControllerReady(cmd_tx)));
        let _ = app.update(AppMessage::ToggleSession);
        let _ = app.update(AppMessage::Runtime(UiRuntimeEvent::SessionReady {
            run_id: 1,
            model: "m".to_string(),
            voice: "v".to_string(),
            web_search_enabled: false,
        }));

        // Cycle 1x -> 1.3x -> 1.6x -> 2x (520x640)
        let _ = app.update(AppMessage::CycleWindowScale);
        assert_eq!(app.window_scale(), theme::WindowScalePreset::OnePointThreeX);

        let _ = app.update(AppMessage::CycleWindowScale);
        assert_eq!(app.window_scale(), theme::WindowScalePreset::OnePointSixX);

        let _ = app.update(AppMessage::CycleWindowScale);
        assert_eq!(app.window_scale(), theme::WindowScalePreset::TwoX);

        // First move cursor to right edge of 2x window so gaze moves away from center
        let mut now = Instant::now();
        let _ = app.update(AppMessage::LocalCursorMoved(Point::new(520.0, 268.8)));
        for _ in 0..20 {
            now += Duration::from_millis(16);
            let _ = app.update(AppMessage::AnimationTick(now));
        }
        assert!(app.avatar_pose().eye_x > 0.2);

        // Moving cursor to (260.0, 268.8) at 2x (520x640) must target center, not right edge
        let _ = app.update(AppMessage::LocalCursorMoved(Point::new(260.0, 268.8)));
        for _ in 0..90 {
            now += Duration::from_millis(16);
            let _ = app.update(AppMessage::AnimationTick(now));
        }
        assert!(
            app.avatar_pose().eye_x.abs() < 0.02,
            "expected centered gaze at 2x (260.0, 268.8), got eye_x={}",
            app.avatar_pose().eye_x
        );

        // Continue cycling 2x -> 0.5x -> 1x
        let _ = app.update(AppMessage::CycleWindowScale);
        assert_eq!(app.window_scale(), theme::WindowScalePreset::Half);

        let _ = app.update(AppMessage::CycleWindowScale);
        assert_eq!(app.window_scale(), theme::WindowScalePreset::OneX);
    }

    fn build_full_body_vrm_model() -> Arc<VrmModel> {
        let mut bin = Vec::<u8>::new();
        let positions: [[f32; 3]; 3] = [[-0.25, 0.0, -0.1], [0.25, 0.0, 0.1], [0.0, 1.7, 0.0]];
        for p in positions {
            for f in p {
                bin.extend_from_slice(&f.to_le_bytes());
            }
        }
        let indices: [u16; 3] = [0, 1, 2];
        let idx_offset = bin.len();
        for i in indices {
            bin.extend_from_slice(&i.to_le_bytes());
        }
        while !bin.len().is_multiple_of(4) {
            bin.push(0);
        }
        let mut json_bytes = serde_json::to_vec(&serde_json::json!({
            "asset": { "version": "2.0" },
            "extensionsUsed": ["VRM"],
            "extensions": {
                "VRM": {
                    "meta": { "title": "FullBodyEyeVrm0" },
                    "humanoid": {
                        "humanBones": [
                            { "bone": "hips", "node": 0 },
                            { "bone": "head", "node": 1 },
                            { "bone": "leftEye", "node": 2 },
                            { "bone": "rightEye", "node": 3 }
                        ]
                    }
                }
            },
            "scene": 0,
            "scenes": [{ "nodes": [0, 4] }],
            "nodes": [
                { "translation": [0.0, 0.85, 0.0], "children": [1] },
                { "translation": [0.0, 0.65, 0.0], "children": [2, 3] },
                { "translation": [-0.03, 0.08, 0.0] },
                { "translation": [0.03, 0.08, 0.0] },
                { "mesh": 0 }
            ],
            "buffers": [{ "byteLength": bin.len() }],
            "bufferViews": [
                { "buffer": 0, "byteOffset": 0, "byteLength": 36 },
                { "buffer": 0, "byteOffset": idx_offset, "byteLength": 6 }
            ],
            "accessors": [
                { "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": [-0.25, 0.0, -0.1], "max": [0.25, 1.7, 0.1] },
                { "bufferView": 1, "componentType": 5123, "count": 3, "type": "SCALAR" }
            ],
            "meshes": [{
                "primitives": [{
                    "attributes": { "POSITION": 0 },
                    "indices": 1
                }]
            }]
        }))
        .unwrap();
        while !json_bytes.len().is_multiple_of(4) {
            json_bytes.push(b' ');
        }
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

        Arc::new(VrmModel::load_from_bytes(&glb).expect("full-body VRM 0.0 should load"))
    }

    fn activate_test_app(app: &mut DesktopApp) {
        let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel();
        let _ = app.update(AppMessage::Runtime(UiRuntimeEvent::ControllerReady(cmd_tx)));
        let _ = app.update(AppMessage::ToggleSession);
        let _ = app.update(AppMessage::Runtime(UiRuntimeEvent::SessionReady {
            run_id: 1,
            model: "m".to_string(),
            voice: "v".to_string(),
            web_search_enabled: false,
        }));
    }

    #[test]
    fn vrm_local_cursor_uses_projected_eye_uv_at_2x_scale() {
        let tmp = TempDirGuard::new("vrm_local_cursor");
        let mut app = DesktopApp::new(test_runtime_cfg(&tmp.path, None));
        let model = build_full_body_vrm_model();
        app.set_avatar_vrm_model(Arc::clone(&model));
        activate_test_app(&mut app);

        // Cycle 1x -> 1.3x -> 1.6x -> 2x (520x640)
        for _ in 0..3 {
            let _ = app.update(AppMessage::CycleWindowScale);
        }
        assert_eq!(app.window_scale(), theme::WindowScalePreset::TwoX);
        let sz = app.window_scale().window_size();
        let (eye_u, eye_v) = model.framing.eye_viewport_uv(sz.width / sz.height);
        assert!(eye_v < 0.25, "expected upper eye_v for full-body VRM, got {eye_v}");

        let eye_pt = Point::new(sz.width * eye_u, sz.height * eye_v);

        // First move away from center so smoothing settles away from (0, 0)
        let mut now = Instant::now();
        let _ = app.update(AppMessage::LocalCursorMoved(Point::new(sz.width, eye_pt.y)));
        for _ in 0..30 {
            now += Duration::from_millis(16);
            let _ = app.update(AppMessage::AnimationTick(now));
        }
        assert!(app.avatar_pose().eye_x > 0.2);

        // Moving directly to projected eye position centers gaze
        let _ = app.update(AppMessage::LocalCursorMoved(eye_pt));
        for _ in 0..120 {
            now += Duration::from_millis(16);
            let _ = app.update(AppMessage::AnimationTick(now));
        }
        assert!(
            app.avatar_pose().eye_x.abs() < 0.02 && app.avatar_pose().eye_y.abs() < 0.02,
            "expected centered gaze at VRM eye point, got ({}, {})",
            app.avatar_pose().eye_x,
            app.avatar_pose().eye_y
        );

        // Moving below the eye line (e.g., 42% height, which was the old hardcoded center) must look downward
        let _ = app.update(AppMessage::LocalCursorMoved(Point::new(eye_pt.x, sz.height * 0.42)));
        for _ in 0..60 {
            now += Duration::from_millis(16);
            let _ = app.update(AppMessage::AnimationTick(now));
        }
        assert!(
            app.avatar_pose().eye_y < -0.1,
            "expected downward gaze below VRM eye line, got {}",
            app.avatar_pose().eye_y
        );
    }

    #[test]
    fn vrm_physical_cursor_sample_without_window_rect_uses_display_scale_and_anchor() {
        let tmp = TempDirGuard::new("vrm_phys_scale");
        let mut app = DesktopApp::new(test_runtime_cfg(&tmp.path, None));
        let model = build_full_body_vrm_model();
        app.set_avatar_vrm_model(Arc::clone(&model));
        app.set_display_scale(1.5);
        app.set_avatar_anchor(AvatarAnchor::BottomRight);
        activate_test_app(&mut app);

        for _ in 0..3 {
            let _ = app.update(AppMessage::CycleWindowScale);
        }
        let sz = app.window_scale().window_size();
        let (eye_u, eye_v) = model.framing.eye_viewport_uv(sz.width / sz.height);

        // Physical screen 2560x1440, scale 1.5 -> 520x640 logical = 780x960 physical, margin = 15px
        let screen_w = 2560.0_f32;
        let screen_h = 1440.0_f32;
        let scale = 1.5_f32;
        let eye_phys_x = screen_w - 10.0 * scale - (sz.width * scale) * (1.0 - eye_u);
        let eye_phys_y = screen_h - 10.0 * scale - (sz.height * scale) * (1.0 - eye_v);

        let mut now = Instant::now();
        // Move away first
        let _ = app.update(AppMessage::Runtime(UiRuntimeEvent::CursorSample(
            GlobalCursorSample {
                x: 200.0,
                y: 200.0,
                screen_width: screen_w,
                screen_height: screen_h,
                coord_space: CursorCoordinateSpace::Physical,
                window_rect: None,
            },
        )));
        for _ in 0..30 {
            now += Duration::from_millis(16);
            let _ = app.update(AppMessage::AnimationTick(now));
        }
        assert!(app.avatar_pose().eye_x < -0.2);

        // Cursor right over scaled physical VRM eye point -> centers gaze
        let _ = app.update(AppMessage::Runtime(UiRuntimeEvent::CursorSample(
            GlobalCursorSample {
                x: eye_phys_x,
                y: eye_phys_y,
                screen_width: screen_w,
                screen_height: screen_h,
                coord_space: CursorCoordinateSpace::Physical,
                window_rect: None,
            },
        )));
        for _ in 0..120 {
            now += Duration::from_millis(16);
            let _ = app.update(AppMessage::AnimationTick(now));
        }
        assert!(
            app.avatar_pose().eye_x.abs() < 0.02 && app.avatar_pose().eye_y.abs() < 0.02,
            "expected centered gaze on scaled physical eye point, got ({}, {})",
            app.avatar_pose().eye_x,
            app.avatar_pose().eye_y
        );
    }

    #[test]
    fn vrm_physical_cursor_sample_with_window_rect_ignores_anchor() {
        let tmp = TempDirGuard::new("vrm_window_rect");
        let mut app = DesktopApp::new(test_runtime_cfg(&tmp.path, None));
        let model = build_full_body_vrm_model();
        app.set_avatar_vrm_model(Arc::clone(&model));
        activate_test_app(&mut app);

        let sz = app.window_scale().window_size();
        let (eye_u, eye_v) = model.framing.eye_viewport_uv(sz.width / sz.height);
        let rect = WindowScreenRect {
            x: 600.0,
            y: 300.0,
            width: 390.0,
            height: 480.0,
        };
        let eye_x = rect.x + rect.width * eye_u;
        let eye_y = rect.y + rect.height * eye_v;

        for anchor in [
            AvatarAnchor::TopLeft,
            AvatarAnchor::TopRight,
            AvatarAnchor::BottomLeft,
            AvatarAnchor::BottomRight,
        ] {
            app.set_avatar_anchor(anchor);
            let mut now = Instant::now();

            // Move away first
            let _ = app.update(AppMessage::Runtime(UiRuntimeEvent::CursorSample(
                GlobalCursorSample {
                    x: 100.0,
                    y: 900.0,
                    screen_width: 1920.0,
                    screen_height: 1080.0,
                    coord_space: CursorCoordinateSpace::Physical,
                    window_rect: Some(rect),
                },
            )));
            for _ in 0..30 {
                now += Duration::from_millis(16);
                let _ = app.update(AppMessage::AnimationTick(now));
            }
            assert!(app.avatar_pose().eye_x < -0.2);

            // Move to projected eye point inside window_rect -> centered regardless of anchor
            let _ = app.update(AppMessage::Runtime(UiRuntimeEvent::CursorSample(
                GlobalCursorSample {
                    x: eye_x,
                    y: eye_y,
                    screen_width: 1920.0,
                    screen_height: 1080.0,
                    coord_space: CursorCoordinateSpace::Physical,
                    window_rect: Some(rect),
                },
            )));
            for _ in 0..120 {
                now += Duration::from_millis(16);
                let _ = app.update(AppMessage::AnimationTick(now));
            }
            assert!(
                app.avatar_pose().eye_x.abs() < 0.02 && app.avatar_pose().eye_y.abs() < 0.02,
                "expected centered gaze for anchor {anchor:?}, got ({}, {})",
                app.avatar_pose().eye_x,
                app.avatar_pose().eye_y
            );
        }
    }
}
