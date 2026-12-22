use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::mpsc;

use crate::avatar::{
    AvatarAnimator, AvatarBackend, AvatarCatalog, AvatarEmotion, AvatarGesture, AvatarModel,
    AvatarPose, AvatarRig, GazeTarget, LipSyncSample, VrmaLibrary,
    format_avatar_load_error_vietnamese, format_missing_vrma_idle_error_vietnamese,
    load_avatar_entry,
};
use desktop_io::cursor::{
    AvatarAnchor, DEFAULT_EYE_VIEWPORT_UV, GlobalCursorSample, NormalizedGaze,
    cursor_to_gaze_with_eye_uv,
};
use live_session::ui_state::{ConnectionPhase, DesktopUiState, UiStatusKind};
use crate::ui::controller::{
    ControllerCommand, NoticeBanner, NoticeKind, RuntimeConfig, UiRuntimeEvent,
};
use crate::ui::hud::HudViewState;
use crate::ui::renderer::AvatarRenderInput;
use crate::ui::theme;

pub struct AvatarAppState {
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
    vrma_library: Arc<VrmaLibrary>,
    window_scale: theme::WindowScalePreset,
    display_scale: f32,
    text_input_open: bool,
    text_draft: String,
    focus_text_input_requested: bool,
    last_tick: Option<Instant>,
    last_global_cursor_at: Option<Instant>,
    last_global_cursor_sample: Option<GlobalCursorSample>,
}

impl AvatarAppState {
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
        let mut vrma_library = Arc::new(VrmaLibrary::new());
        let mut avatar_backend = None;

        let mut preloaded_vrma = runtime_cfg.preloaded_vrma;
        match AvatarCatalog::ensure_and_discover(&runtime_cfg.avatar_config.avatar_dir) {
            Ok(catalog) => {
                let (animations_dir, loaded_vrma) = match preloaded_vrma.take() {
                    Some((dir, lib)) => (dir, lib),
                    None => {
                        let (dir, lib) = VrmaLibrary::ensure_and_load_from_avatar_dir(
                            &runtime_cfg.avatar_config.avatar_dir,
                        );
                        (dir, Arc::new(lib))
                    }
                };
                vrma_library = loaded_vrma;

                match catalog.resolve_selected_entry(
                    runtime_cfg.avatar_config.avatar_model.as_deref(),
                    &runtime_cfg.avatar_config.avatar_dir,
                ) {
                    Ok(entry) => match load_avatar_entry(entry) {
                        Ok(model) => {
                            if !vrma_library.has_required_idle() {
                                tracing::warn!(
                                    animations_dir = %animations_dir.display(),
                                    "3D VRM avatar requires idle.vrma in animations directory"
                                );
                                if notice.is_none() {
                                    notice = Some(NoticeBanner {
                                        kind: NoticeKind::Error,
                                        message: format_missing_vrma_idle_error_vietnamese(
                                            &animations_dir,
                                        ),
                                    });
                                }
                            } else {
                                avatar_backend = Some(build_avatar_backend(
                                    model,
                                    &avatar_pose,
                                    &vrma_library,
                                ));
                            }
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
            vrma_library,
            window_scale: theme::WindowScalePreset::OneX,
            display_scale: 1.0,
            text_input_open: false,
            text_draft: String::new(),
            focus_text_input_requested: false,
            last_tick: None,
            last_global_cursor_at: None,
            last_global_cursor_sample: None,
        }
    }

    pub fn set_controller_sender(&mut self, tx: mpsc::UnboundedSender<ControllerCommand>) {
        self.controller_tx = Some(tx);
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

    pub fn set_display_scale(&mut self, scale: f32) {
        if !scale.is_finite() || scale <= 0.0 {
            return;
        }
        let clamped = scale.clamp(0.5, 4.0);
        if (clamped - self.display_scale).abs() <= 1e-4 {
            return;
        }
        self.display_scale = clamped;
        if self.ui_state.connection == ConnectionPhase::Active
            && let Some(sample) = self.last_global_cursor_sample
            && sample.window_rect.is_none()
        {
            self.apply_global_cursor_sample(sample);
        }
    }

    pub fn display_scale(&self) -> f32 {
        self.display_scale
    }

    pub fn window_scale(&self) -> theme::WindowScalePreset {
        self.window_scale
    }

    pub fn window_size_logical(&self) -> (f32, f32) {
        let (w, h) = self.window_scale.window_size_px();
        (w as f32, h as f32)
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

    pub fn set_avatar_model(&mut self, model: Arc<AvatarModel>) {
        let mut rig = AvatarRig::new(&model);
        rig.set_vrma_library(Arc::clone(&self.vrma_library));
        let (w, h) = self.window_size_logical();
        let aspect = if h > 0.0 {
            w / h
        } else {
            theme::WINDOW_WIDTH / theme::WINDOW_HEIGHT
        };
        let _ = rig.evaluate(&model, &self.avatar_pose, 1.0 / 60.0, aspect);
        self.avatar_backend = Some(AvatarBackend {
            model,
            rig: Box::new(rig),
        });
    }

    pub fn avatar_pose(&self) -> AvatarPose {
        self.avatar_pose
    }

    pub fn hud_view_state(
        &self,
        show_corner_button: bool,
        focus_text_input: bool,
        ime_preedit_active: bool,
    ) -> HudViewState<'_> {
        let status = self.ui_state.derive_status();
        HudViewState {
            status_kind: status.kind,
            status_tone: status.tone,
            connection: self.ui_state.connection,
            mic_muted: self.ui_state.mic_muted,
            notice: self.notice.as_ref(),
            window_scale: self.window_scale,
            show_corner_button,
            text_input_open: self.text_input_open,
            focus_text_input,
            ime_preedit_active,
        }
    }

    pub fn hud_view_state_and_draft_mut(
        &mut self,
        show_corner_button: bool,
        focus_text_input: bool,
        ime_preedit_active: bool,
    ) -> (HudViewState<'_>, &mut String) {
        let status = self.ui_state.derive_status();
        let hud_state = HudViewState {
            status_kind: status.kind,
            status_tone: status.tone,
            connection: self.ui_state.connection,
            mic_muted: self.ui_state.mic_muted,
            notice: self.notice.as_ref(),
            window_scale: self.window_scale,
            show_corner_button,
            text_input_open: self.text_input_open,
            focus_text_input,
            ime_preedit_active,
        };
        (hud_state, &mut self.text_draft)
    }

    pub fn render_input(&self) -> Option<AvatarRenderInput<'_>> {
        self.avatar_backend
            .as_ref()
            .map(|backend| AvatarRenderInput {
                model: &backend.model,
                snapshot: backend.rig.latest_snapshot(),
            })
    }

    /// Release CPU-side raw textures and primitives once the GPU pipeline confirms upload.
    pub fn release_cpu_assets_if_uploaded(&mut self, cached_model_id: Option<u64>) {
        let Some(uploaded_id) = cached_model_id else {
            return;
        };
        if let Some(backend) = &mut self.avatar_backend
            && backend.model.id == uploaded_id
            && (!backend.model.textures.is_empty() || !backend.model.primitives.is_empty())
            && let Some(model_mut) = Arc::get_mut(&mut backend.model)
        {
            model_mut.release_cpu_upload_assets();
            tracing::debug!(
                model_id = uploaded_id,
                "Released CPU-side avatar upload assets after GPU upload"
            );
        }
    }

    /// Adaptive frame interval: 60 FPS when active/animating, 30 FPS when completely idle.
    pub fn target_frame_interval(&self) -> Duration {
        let active = self.ui_state.connection != ConnectionPhase::Idle
            || self.text_input_open
            || self.avatar_pose.gesture != AvatarGesture::None
            || self.avatar_pose.prev_gesture != AvatarGesture::None
            || self.avatar_pose.emotion != AvatarEmotion::Neutral
            || self
                .avatar_backend
                .as_ref()
                .is_some_and(|b| b.rig.is_busy_animating());
        if active {
            Duration::from_millis(16)
        } else {
            Duration::from_millis(33)
        }
    }

    pub fn toggle_session(&mut self) {
        match self.ui_state.connection {
            ConnectionPhase::Idle => {
                let Some(tx) = self.controller_tx.as_ref() else {
                    self.notice = Some(NoticeBanner {
                        kind: NoticeKind::Info,
                        message: "Đang khởi động dịch vụ, bạn vui lòng bấm lại sau một giây."
                            .to_string(),
                    });
                    return;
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
                        message: "Không thể kết nối tới bộ điều khiển nền. Bạn vui lòng mở lại ứng dụng."
                            .to_string(),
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

    pub fn toggle_mic(&mut self) {
        if self.ui_state.connection == ConnectionPhase::Stopping {
            return;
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

    pub fn dismiss_notice(&mut self) {
        self.notice = None;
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

    pub fn text_draft(&self) -> &str {
        &self.text_draft
    }

    pub fn text_draft_mut(&mut self) -> &mut String {
        &mut self.text_draft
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
                    message: "Đang kết nối tới trợ lý, bạn vui lòng chờ một chút...".to_string(),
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

    pub fn tick(&mut self, now: Instant) {
        let dt = self.last_tick.map_or(1.0 / 60.0, |prev| {
            now.saturating_duration_since(prev).as_secs_f32()
        });
        self.last_tick = Some(now);
        self.avatar_pose = self.avatar_animator.step(dt);
        let (w, h) = self.window_size_logical();
        let aspect = if h > 0.0 {
            w / h
        } else {
            theme::WINDOW_WIDTH / theme::WINDOW_HEIGHT
        };
        if let Some(backend) = &mut self.avatar_backend {
            let _ = backend
                .rig
                .evaluate(&backend.model, &self.avatar_pose, dt, aspect);
        }
    }

    pub fn on_local_cursor_moved(&mut self, x_logical: f32, y_logical: f32) {
        if self.ui_state.connection == ConnectionPhase::Active
            && self
                .last_global_cursor_at
                .is_none_or(|t| t.elapsed() >= Duration::from_millis(1500))
        {
            let (w, h) = self.window_size_logical();
            let (eye_u, eye_v) = self.avatar_eye_viewport_uv();
            let cx = w * eye_u;
            let cy = h * eye_v;
            let denom_x = (w * 0.5).max(1.0);
            let denom_y = (h * 0.5).max(1.0);
            let x = ((x_logical - cx) / denom_x).clamp(-1.0, 1.0);
            let y = ((cy - y_logical) / denom_y).clamp(-1.0, 1.0);
            self.avatar_animator.set_gaze_target(GazeTarget {
                x,
                y,
                active: true,
            });
        }
    }

    pub fn handle_runtime_event(&mut self, event: UiRuntimeEvent) {
        match event {
            UiRuntimeEvent::ControllerReady(tx) => {
                self.controller_tx = Some(tx);
            }
            UiRuntimeEvent::SessionReady {
                run_id,
                web_search_enabled,
                ..
            } => {
                if run_id != self.current_run_id {
                    return;
                }
                self.web_search_enabled = web_search_enabled;
                self.ui_state.on_ready();
                self.sync_animator_activity();
            }
            UiRuntimeEvent::Activity { run_id, activity } => {
                if run_id != self.current_run_id {
                    return;
                }
                self.ui_state.on_server_activity(activity);
                self.sync_animator_activity();
            }
            UiRuntimeEvent::OutputTranscript { run_id, text } => {
                if run_id != self.current_run_id {
                    return;
                }
                self.ui_state.subtitle.apply_delta(
                    &text,
                    live_session::ui_state::SubtitleSource::OutputTranscript,
                );
            }
            UiRuntimeEvent::TextDelta { run_id, text } => {
                if run_id != self.current_run_id {
                    return;
                }
                self.ui_state.subtitle.apply_delta(
                    &text,
                    live_session::ui_state::SubtitleSource::TextDelta,
                );
            }
            UiRuntimeEvent::Interrupted { run_id } => {
                if run_id != self.current_run_id {
                    return;
                }
                self.ui_state.on_interrupted();
                self.avatar_animator.set_lip_sync(LipSyncSample::silent());
                self.sync_animator_activity();
            }
            UiRuntimeEvent::TurnComplete { run_id } => {
                if run_id != self.current_run_id {
                    return;
                }
                self.ui_state.on_turn_complete();
                self.sync_animator_activity();
            }
            UiRuntimeEvent::PlaybackChanged { run_id, playing } => {
                if run_id != self.current_run_id {
                    return;
                }
                self.ui_state.on_playback_changed(playing);
                self.sync_animator_activity();
            }
            UiRuntimeEvent::BargeInChanged { run_id, active } => {
                if run_id != self.current_run_id {
                    return;
                }
                self.ui_state.on_barge_in_changed(active);
                self.sync_animator_activity();
            }
            UiRuntimeEvent::InputLevel { run_id, level } => {
                if run_id != self.current_run_id {
                    return;
                }
                self.input_level = if self.ui_state.mic_muted {
                    0.0
                } else {
                    level.clamp(0.0, 1.0)
                };
            }
            UiRuntimeEvent::OutputLipSync { run_id, sample } => {
                if run_id != self.current_run_id {
                    return;
                }
                self.avatar_animator.set_lip_sync(sample);
            }
            UiRuntimeEvent::AvatarCommand { run_id, command } => {
                if run_id != self.current_run_id {
                    return;
                }
                if let Some(clip_name) = command.animation_clip.as_deref()
                    && let Some(backend) = &mut self.avatar_backend
                {
                    backend.rig.play_vrma_clip(clip_name, false);
                }
                self.avatar_animator.apply_command(command);
            }
            UiRuntimeEvent::CursorSample(sample) => {
                if self.ui_state.connection != ConnectionPhase::Active {
                    return;
                }
                self.last_global_cursor_at = Some(Instant::now());
                self.last_global_cursor_sample = Some(sample);
                self.apply_global_cursor_sample(sample);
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
                self.input_level = 0.0;
                self.last_global_cursor_at = None;
                self.last_global_cursor_sample = None;
                self.ui_state.on_stopped();
                self.avatar_animator.set_lip_sync(LipSyncSample::silent());
                self.sync_animator_activity();
            }
        }
    }

    fn avatar_eye_viewport_uv(&self) -> (f32, f32) {
        if let Some(backend) = &self.avatar_backend {
            let (w, h) = self.window_size_logical();
            let aspect = if h > 0.0 {
                w / h
            } else {
                theme::WINDOW_WIDTH / theme::WINDOW_HEIGHT
            };
            backend.model.framing.eye_viewport_uv(aspect)
        } else {
            DEFAULT_EYE_VIEWPORT_UV
        }
    }

    fn apply_global_cursor_sample(&mut self, sample: GlobalCursorSample) {
        let (w, h) = self.window_size_logical();
        let eye_uv = self.avatar_eye_viewport_uv();
        let gaze = cursor_to_gaze_with_eye_uv(
            sample,
            self.avatar_anchor,
            w,
            h,
            self.display_scale,
            eye_uv,
        );
        self.avatar_animator
            .set_gaze_target(normalized_gaze_to_target(gaze));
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
            UiStatusKind::Thinking | UiStatusKind::ToolRunning
        ));
    }
}

fn normalized_gaze_to_target(gaze: NormalizedGaze) -> GazeTarget {
    GazeTarget {
        x: gaze.x,
        y: gaze.y,
        active: gaze.active,
    }
}

fn build_avatar_backend(
    model: Arc<AvatarModel>,
    pose: &AvatarPose,
    vrma_library: &Arc<VrmaLibrary>,
) -> AvatarBackend {
    let mut rig = AvatarRig::new(&model);
    rig.set_vrma_library(Arc::clone(vrma_library));
    let _ = rig.evaluate(
        &model,
        pose,
        1.0 / 60.0,
        theme::WINDOW_WIDTH / theme::WINDOW_HEIGHT,
    );
    AvatarBackend {
        model,
        rig: Box::new(rig),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;
    use voice_audio::voice_fx::VoiceFxConfig;
    use crate::avatar::AvatarConfig;
    use desktop_io::cursor::{CursorCoordinateSpace, GlobalCursorSample, WindowScreenRect};
    use live_session::state::ServerActivity;
    use live_session::ToolRegistry;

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
                "gehihi_app_state_test_{prefix}_{}_{}",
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
            avatar_state_tx: None,
            preloaded_vrma: None,
        }
    }

    fn build_full_body_vrm_model() -> Arc<AvatarModel> {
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

        Arc::new(crate::avatar::load_vrm_from_bytes(&glb).expect("full-body VRM 0.0 should load"))
    }

    fn activate_test_app(app: &mut AvatarAppState) {
        let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel();
        app.handle_runtime_event(UiRuntimeEvent::ControllerReady(cmd_tx));
        app.toggle_session();
        app.handle_runtime_event(UiRuntimeEvent::SessionReady {
            run_id: 1,
            model: "m".to_string(),
            voice: "v".to_string(),
            web_search_enabled: false,
        });
    }

    #[test]
    fn missing_config_shows_startup_notice_without_panicking() {
        let tmp = TempDirGuard::new("missing_cfg");
        let app = AvatarAppState::new(test_runtime_cfg(
            &tmp.path,
            Some("Thiếu cấu hình GEMINI_API_KEY"),
        ));
        assert_eq!(app.ui_state.connection, ConnectionPhase::Idle);
        let notice = app.notice.expect("startup notice should be present");
        assert_eq!(notice.kind, NoticeKind::Error);
        assert!(notice.message.contains("GEMINI_API_KEY"));
    }

    #[test]
    fn session_lifecycle_stale_run_id_and_dismiss_notice() {
        let tmp = TempDirGuard::new("session_lifecycle");
        let mut app = AvatarAppState::new(test_runtime_cfg(&tmp.path, None));
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();

        app.handle_runtime_event(UiRuntimeEvent::ControllerReady(cmd_tx));

        // Start session -> Connecting, bumps run_id = 1, sends Start command
        app.toggle_session();
        assert_eq!(app.current_run_id, 1);
        assert_eq!(app.ui_state.connection, ConnectionPhase::Connecting);
        app.tick(Instant::now());
        assert!(
            !app.avatar_pose().is_thinking,
            "Connecting must not trigger thinking pose"
        );
        match cmd_rx.try_recv().expect("Start command expected") {
            ControllerCommand::Start { run_id, mic_muted } => {
                assert_eq!(run_id, 1);
                assert!(!mic_muted);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        // Stale event from run_id = 99 must be ignored
        app.handle_runtime_event(UiRuntimeEvent::SessionReady {
            run_id: 99,
            model: "m".to_string(),
            voice: "v".to_string(),
            web_search_enabled: true,
        });
        assert_eq!(app.ui_state.connection, ConnectionPhase::Connecting);
        assert!(!app.web_search_enabled);

        // Matching SessionReady -> Active
        app.handle_runtime_event(UiRuntimeEvent::SessionReady {
            run_id: 1,
            model: "m".to_string(),
            voice: "v".to_string(),
            web_search_enabled: true,
        });
        assert_eq!(app.ui_state.connection, ConnectionPhase::Active);
        assert!(app.web_search_enabled);
        assert_eq!(app.ui_state.derive_status().kind, UiStatusKind::Listening);

        // ToolRunning activity displays tool label
        app.handle_runtime_event(UiRuntimeEvent::Activity {
            run_id: 1,
            activity: ServerActivity::tool_running("web_search", "Đang tra cứu thông tin..."),
        });
        let status = app.ui_state.derive_status();
        assert_eq!(status.kind, UiStatusKind::ToolRunning);
        assert_eq!(status.status_text, "Đang tra cứu thông tin...");

        // PlaybackChanged(true) -> Speaking
        app.handle_runtime_event(UiRuntimeEvent::PlaybackChanged {
            run_id: 1,
            playing: true,
        });
        assert_eq!(app.ui_state.derive_status().kind, UiStatusKind::Speaking);

        // Clear playback & activity, then toggle_mic -> Muted and sends SetMicMuted(true)
        app.handle_runtime_event(UiRuntimeEvent::PlaybackChanged {
            run_id: 1,
            playing: false,
        });
        app.handle_runtime_event(UiRuntimeEvent::Activity {
            run_id: 1,
            activity: ServerActivity::idle(),
        });
        app.toggle_mic();
        assert_eq!(app.ui_state.derive_status().kind, UiStatusKind::Muted);
        match cmd_rx.try_recv().expect("SetMicMuted command expected") {
            ControllerCommand::SetMicMuted(muted) => assert!(muted),
            other => panic!("unexpected command: {other:?}"),
        }

        // Notice + dismiss_notice
        app.handle_runtime_event(UiRuntimeEvent::Notice {
            run_id: Some(1),
            notice: NoticeBanner {
                kind: NoticeKind::Warning,
                message: "Thông báo thử".to_string(),
            },
        });
        assert!(app.notice.is_some());
        app.dismiss_notice();
        assert!(app.notice.is_none());

        // toggle_session -> Stopping and sends Stop
        app.toggle_session();
        assert_eq!(app.ui_state.connection, ConnectionPhase::Stopping);
        match cmd_rx.try_recv().expect("Stop command expected") {
            ControllerCommand::Stop { run_id } => assert_eq!(run_id, 1),
            other => panic!("unexpected command: {other:?}"),
        }

        // Stopped -> Idle
        app.handle_runtime_event(UiRuntimeEvent::Stopped { run_id: 1 });
        assert_eq!(app.ui_state.connection, ConnectionPhase::Idle);
    }

    #[test]
    fn vrm_local_cursor_uses_projected_eye_uv_at_2x_scale() {
        let tmp = TempDirGuard::new("vrm_local_cursor");
        let mut app = AvatarAppState::new(test_runtime_cfg(&tmp.path, None));
        let model = build_full_body_vrm_model();
        app.set_avatar_model(Arc::clone(&model));
        activate_test_app(&mut app);

        // Cycle 1x -> 1.3x -> 1.6x -> 2x (520x640)
        for _ in 0..3 {
            app.cycle_window_scale();
        }
        assert_eq!(app.window_scale(), theme::WindowScalePreset::TwoX);
        let (w, h) = app.window_size_logical();
        let (eye_u, eye_v) = model.framing.eye_viewport_uv(w / h);
        assert!(eye_v < 0.25, "expected upper eye_v for full-body VRM, got {eye_v}");

        let eye_x = w * eye_u;
        let eye_y = h * eye_v;

        // First move away from center so smoothing settles away from (0, 0)
        let mut now = Instant::now();
        app.on_local_cursor_moved(w, eye_y);
        for _ in 0..30 {
            now += Duration::from_millis(16);
            app.tick(now);
        }
        assert!(app.avatar_pose().eye_x > 0.2);

        // Moving directly to projected eye position centers gaze
        app.on_local_cursor_moved(eye_x, eye_y);
        for _ in 0..120 {
            now += Duration::from_millis(16);
            app.tick(now);
        }
        assert!(
            app.avatar_pose().eye_x.abs() < 0.02 && app.avatar_pose().eye_y.abs() < 0.02,
            "expected centered gaze at VRM eye point, got ({}, {})",
            app.avatar_pose().eye_x,
            app.avatar_pose().eye_y
        );

        // Moving below the eye line must look downward
        app.on_local_cursor_moved(eye_x, h * 0.42);
        for _ in 0..60 {
            now += Duration::from_millis(16);
            app.tick(now);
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
        let mut app = AvatarAppState::new(test_runtime_cfg(&tmp.path, None));
        let model = build_full_body_vrm_model();
        app.set_avatar_model(Arc::clone(&model));
        app.set_display_scale(1.5);
        app.set_avatar_anchor(AvatarAnchor::BottomRight);
        activate_test_app(&mut app);

        for _ in 0..3 {
            app.cycle_window_scale();
        }
        let (w, h) = app.window_size_logical();
        let (eye_u, eye_v) = model.framing.eye_viewport_uv(w / h);

        let screen_w = 2560.0_f32;
        let screen_h = 1440.0_f32;
        let scale = 1.5_f32;
        let eye_phys_x = screen_w - 10.0 * scale - (w * scale) * (1.0 - eye_u);
        let eye_phys_y = screen_h - 10.0 * scale - (h * scale) * (1.0 - eye_v);

        let mut now = Instant::now();
        app.handle_runtime_event(UiRuntimeEvent::CursorSample(GlobalCursorSample {
            x: 200.0,
            y: 200.0,
            screen_width: screen_w,
            screen_height: screen_h,
            coord_space: CursorCoordinateSpace::Physical,
            window_rect: None,
        }));
        for _ in 0..30 {
            now += Duration::from_millis(16);
            app.tick(now);
        }
        assert!(app.avatar_pose().eye_x < -0.2);

        app.handle_runtime_event(UiRuntimeEvent::CursorSample(GlobalCursorSample {
            x: eye_phys_x,
            y: eye_phys_y,
            screen_width: screen_w,
            screen_height: screen_h,
            coord_space: CursorCoordinateSpace::Physical,
            window_rect: None,
        }));
        for _ in 0..120 {
            now += Duration::from_millis(16);
            app.tick(now);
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
        let mut app = AvatarAppState::new(test_runtime_cfg(&tmp.path, None));
        let model = build_full_body_vrm_model();
        app.set_avatar_model(Arc::clone(&model));
        activate_test_app(&mut app);

        let (w, h) = app.window_size_logical();
        let (eye_u, eye_v) = model.framing.eye_viewport_uv(w / h);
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

            app.handle_runtime_event(UiRuntimeEvent::CursorSample(GlobalCursorSample {
                x: 100.0,
                y: 900.0,
                screen_width: 1920.0,
                screen_height: 1080.0,
                coord_space: CursorCoordinateSpace::Physical,
                window_rect: Some(rect),
            }));
            for _ in 0..30 {
                now += Duration::from_millis(16);
                app.tick(now);
            }
            assert!(app.avatar_pose().eye_x < -0.2);

            app.handle_runtime_event(UiRuntimeEvent::CursorSample(GlobalCursorSample {
                x: eye_x,
                y: eye_y,
                screen_width: 1920.0,
                screen_height: 1080.0,
                coord_space: CursorCoordinateSpace::Physical,
                window_rect: Some(rect),
            }));
            for _ in 0..120 {
                now += Duration::from_millis(16);
                app.tick(now);
            }
            assert!(
                app.avatar_pose().eye_x.abs() < 0.02 && app.avatar_pose().eye_y.abs() < 0.02,
                "expected centered gaze for anchor {anchor:?}, got ({}, {})",
                app.avatar_pose().eye_x,
                app.avatar_pose().eye_y
            );
        }
    }

    fn build_minimal_vrm_bytes_for_startup() -> Vec<u8> {
        let mut json_bytes = serde_json::to_vec(&serde_json::json!({
            "asset": { "version": "2.0" },
            "extensionsUsed": ["VRMC_vrm"],
            "extensions": {
                "VRMC_vrm": {
                    "specVersion": "1.0",
                    "meta": { "name": "StartupTestVrm" },
                    "humanoid": { "humanBones": { "head": { "node": 0 } } }
                }
            },
            "scenes": [{ "nodes": [0] }],
            "nodes": [{ "translation": [0.0, 1.5, 0.0], "mesh": 0 }],
            "buffers": [{ "byteLength": 36 }],
            "bufferViews": [{ "buffer": 0, "byteOffset": 0, "byteLength": 36 }],
            "accessors": [{
                "bufferView": 0,
                "componentType": 5126,
                "count": 3,
                "type": "VEC3",
                "min": [0.0, 0.0, 0.0],
                "max": [0.1, 0.1, 0.0]
            }],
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

    fn build_minimal_idle_vrma_bytes_for_startup() -> Vec<u8> {
        let mut bin = Vec::new();
        for t in [0.0f32, 1.0f32] {
            bin.extend_from_slice(&t.to_le_bytes());
        }
        for _ in 0..2 {
            for f in [0.0f32, 0.0, 0.0, 1.0] {
                bin.extend_from_slice(&f.to_le_bytes());
            }
        }
        let mut json_bytes = serde_json::to_vec(&serde_json::json!({
            "asset": { "version": "2.0" },
            "extensionsUsed": ["VRMC_vrm_animation"],
            "extensions": {
                "VRMC_vrm_animation": {
                    "specVersion": "1.0",
                    "humanoid": {
                        "humanBones": {
                            "head": { "node": 0 }
                        }
                    }
                }
            },
            "nodes": [{}],
            "buffers": [{ "byteLength": bin.len() }],
            "bufferViews": [
                { "buffer": 0, "byteOffset": 0, "byteLength": 8 },
                { "buffer": 0, "byteOffset": 8, "byteLength": 32 }
            ],
            "accessors": [
                { "bufferView": 0, "componentType": 5126, "count": 2, "type": "SCALAR" },
                { "bufferView": 1, "componentType": 5126, "count": 2, "type": "VEC4" }
            ],
            "animations": [{
                "name": "idle",
                "samplers": [{ "input": 0, "output": 1, "interpolation": "LINEAR" }],
                "channels": [{ "sampler": 0, "target": { "node": 0, "path": "rotation" } }]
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
        glb
    }

    #[test]
    fn startup_vrm_without_idle_vrma_refuses_to_mount_and_shows_error_notice() {
        let tmp = TempDirGuard::new("vrm_missing_idle_vrma");
        fs::write(tmp.path.join("sample.vrm"), build_minimal_vrm_bytes_for_startup()).unwrap();

        let app = AvatarAppState::new(test_runtime_cfg(&tmp.path, None));
        assert!(
            app.render_input().is_none(),
            "3D VRM without idle.vrma must refuse to mount backend"
        );
        let notice = app.notice.expect("expected missing idle.vrma error notice");
        assert_eq!(notice.kind, NoticeKind::Error);
        assert!(notice.message.contains("idle.vrma"));
    }

    #[test]
    fn startup_vrm_with_valid_idle_vrma_mounts_3d_backend_cleanly() {
        let tmp = TempDirGuard::new("vrm_with_idle_vrma");
        fs::write(tmp.path.join("sample.vrm"), build_minimal_vrm_bytes_for_startup()).unwrap();
        let anim_dir = tmp.path.join("animations");
        fs::create_dir_all(&anim_dir).unwrap();
        fs::write(
            anim_dir.join("idle.vrma"),
            build_minimal_idle_vrma_bytes_for_startup(),
        )
        .unwrap();

        let app = AvatarAppState::new(test_runtime_cfg(&tmp.path, None));
        assert!(
            app.render_input().is_some(),
            "expected 3D VRM backend when idle.vrma is present"
        );
        assert!(app.notice.is_none(), "expected no error notice");
    }

    fn build_minimal_pmx_bytes_for_startup(texture_rel_path: &str) -> Vec<u8> {
        use crate::avatar::formats::pmx::{
            PmxBone, PmxBoneFlags, PmxBoneTail, PmxDocument, PmxEnvBlendMode, PmxHeader,
            PmxMaterial, PmxMaterialFlags, PmxModelInfo, PmxMorph, PmxMorphKind, PmxSkinWeight,
            PmxTextEncoding, PmxToonRef, PmxVertex, PmxVertexMorphOffset,
        };

        let f_rot = PmxBoneFlags(0x0002 | 0x0008 | 0x0010);
        let doc = PmxDocument {
            header: PmxHeader {
                version: 2.0,
                encoding: PmxTextEncoding::Utf8,
                additional_vec4_count: 0,
                vertex_index_size: 2,
                texture_index_size: 1,
                material_index_size: 1,
                bone_index_size: 1,
                morph_index_size: 1,
                rigid_body_index_size: 1,
            },
            info: PmxModelInfo {
                name_local: "ミク".to_string(),
                name_universal: "MikuStartupTest".to_string(),
                comment_local: String::new(),
                comment_universal: String::new(),
            },
            vertices: vec![
                PmxVertex {
                    position: [-0.5, 18.0, -1.0],
                    normal: [0.0, 0.0, -1.0],
                    uv: [0.0, 0.0],
                    skin: PmxSkinWeight::Bdef1 { bone: Some(1) },
                    edge_scale: 1.0,
                },
                PmxVertex {
                    position: [0.0, 19.0, -1.0],
                    normal: [0.0, 0.0, -1.0],
                    uv: [0.5, 1.0],
                    skin: PmxSkinWeight::Bdef1 { bone: Some(1) },
                    edge_scale: 1.0,
                },
                PmxVertex {
                    position: [0.5, 18.0, -1.0],
                    normal: [0.0, 0.0, -1.0],
                    uv: [1.0, 0.0],
                    skin: PmxSkinWeight::Bdef1 { bone: Some(1) },
                    edge_scale: 1.0,
                },
            ],
            indices: vec![0, 1, 2],
            textures: vec![texture_rel_path.to_string()],
            materials: vec![PmxMaterial {
                name_local: "顔".to_string(),
                name_universal: "Face".to_string(),
                diffuse: [1.0, 1.0, 1.0, 1.0],
                specular: [0.0; 3],
                specular_strength: 0.0,
                ambient: [0.6, 0.6, 0.6],
                flags: PmxMaterialFlags(0x10),
                edge_color: [0.1, 0.1, 0.1, 1.0],
                edge_scale: 1.0,
                texture_index: Some(0),
                env_texture_index: None,
                env_blend_mode: PmxEnvBlendMode::Disabled,
                toon: PmxToonRef::Shared(0),
                memo: String::new(),
                index_count: 3,
            }],
            bones: vec![
                PmxBone {
                    name_local: "腰".to_string(),
                    name_universal: "hips".to_string(),
                    position: [0.0, 10.0, 0.0],
                    parent_index: None,
                    layer: 0,
                    flags: f_rot,
                    tail: PmxBoneTail::Offset([0.0, 1.0, 0.0]),
                    inherit: None,
                    fixed_axis: None,
                    local_axes: None,
                    external_parent_key: None,
                    ik: None,
                },
                PmxBone {
                    name_local: "頭".to_string(),
                    name_universal: "head".to_string(),
                    position: [0.0, 17.5, 0.0],
                    parent_index: Some(0),
                    layer: 0,
                    flags: f_rot,
                    tail: PmxBoneTail::Offset([0.0, 2.0, 0.0]),
                    inherit: None,
                    fixed_axis: None,
                    local_axes: None,
                    external_parent_key: None,
                    ik: None,
                },
                PmxBone {
                    name_local: "左目".to_string(),
                    name_universal: "eye_L".to_string(),
                    position: [0.4, 18.5, -0.8],
                    parent_index: Some(1),
                    layer: 0,
                    flags: f_rot,
                    tail: PmxBoneTail::Offset([0.0, 0.0, -0.5]),
                    inherit: None,
                    fixed_axis: None,
                    local_axes: None,
                    external_parent_key: None,
                    ik: None,
                },
                PmxBone {
                    name_local: "右目".to_string(),
                    name_universal: "eye_R".to_string(),
                    position: [-0.4, 18.5, -0.8],
                    parent_index: Some(1),
                    layer: 0,
                    flags: f_rot,
                    tail: PmxBoneTail::Offset([0.0, 0.0, -0.5]),
                    inherit: None,
                    fixed_axis: None,
                    local_axes: None,
                    external_parent_key: None,
                    ik: None,
                },
            ],
            morphs: vec![
                PmxMorph {
                    name_local: "あ".to_string(),
                    name_universal: "a".to_string(),
                    panel: 3,
                    kind: PmxMorphKind::Vertex(vec![PmxVertexMorphOffset {
                        vertex_index: 0,
                        translation: [0.0, -0.5, -0.25],
                    }]),
                },
                PmxMorph {
                    name_local: "笑い".to_string(),
                    name_universal: "happy".to_string(),
                    panel: 2,
                    kind: PmxMorphKind::Vertex(vec![PmxVertexMorphOffset {
                        vertex_index: 2,
                        translation: [0.25, 0.5, 0.0],
                    }]),
                },
            ],
            rigid_bodies: Vec::new(),
            joints: Vec::new(),
        };

        let mut buf = Vec::new();
        let push_i32 = |b: &mut Vec<u8>, v: i32| b.extend_from_slice(&v.to_le_bytes());
        let push_f32 = |b: &mut Vec<u8>, v: f32| b.extend_from_slice(&v.to_le_bytes());
        let push_vec2 = |b: &mut Vec<u8>, v: [f32; 2]| {
            push_f32(b, v[0]);
            push_f32(b, v[1]);
        };
        let push_vec3 = |b: &mut Vec<u8>, v: [f32; 3]| {
            push_f32(b, v[0]);
            push_f32(b, v[1]);
            push_f32(b, v[2]);
        };
        let push_vec4 = |b: &mut Vec<u8>, v: [f32; 4]| {
            push_f32(b, v[0]);
            push_f32(b, v[1]);
            push_f32(b, v[2]);
            push_f32(b, v[3]);
        };
        let push_text = |b: &mut Vec<u8>, s: &str| {
            let bytes = s.as_bytes();
            push_i32(b, bytes.len() as i32);
            b.extend_from_slice(bytes);
        };
        let push_i8_opt = |b: &mut Vec<u8>, v: Option<usize>| match v {
            Some(idx) => b.push(idx as u8),
            None => b.push(0xFF),
        };

        buf.extend_from_slice(b"PMX ");
        push_f32(&mut buf, 2.0);
        buf.extend_from_slice(&[8, 1, 0, 2, 1, 1, 1, 1, 1]);
        push_text(&mut buf, &doc.info.name_local);
        push_text(&mut buf, &doc.info.name_universal);
        push_text(&mut buf, &doc.info.comment_local);
        push_text(&mut buf, &doc.info.comment_universal);

        push_i32(&mut buf, doc.vertices.len() as i32);
        for v in &doc.vertices {
            push_vec3(&mut buf, v.position);
            push_vec3(&mut buf, v.normal);
            push_vec2(&mut buf, v.uv);
            match v.skin {
                PmxSkinWeight::Bdef1 { bone } => {
                    buf.push(0);
                    push_i8_opt(&mut buf, bone);
                }
                _ => unreachable!(),
            }
            push_f32(&mut buf, v.edge_scale);
        }

        push_i32(&mut buf, doc.indices.len() as i32);
        for &idx in &doc.indices {
            buf.extend_from_slice(&(idx as u16).to_le_bytes());
        }

        push_i32(&mut buf, doc.textures.len() as i32);
        for tex in &doc.textures {
            push_text(&mut buf, tex);
        }

        push_i32(&mut buf, doc.materials.len() as i32);
        for mat in &doc.materials {
            push_text(&mut buf, &mat.name_local);
            push_text(&mut buf, &mat.name_universal);
            push_vec4(&mut buf, mat.diffuse);
            push_vec3(&mut buf, mat.specular);
            push_f32(&mut buf, mat.specular_strength);
            push_vec3(&mut buf, mat.ambient);
            buf.push(mat.flags.0);
            push_vec4(&mut buf, mat.edge_color);
            push_f32(&mut buf, mat.edge_scale);
            push_i8_opt(&mut buf, mat.texture_index);
            push_i8_opt(&mut buf, mat.env_texture_index);
            buf.push(0);
            buf.push(1);
            buf.push(0);
            push_text(&mut buf, &mat.memo);
            push_i32(&mut buf, mat.index_count as i32);
        }

        push_i32(&mut buf, doc.bones.len() as i32);
        for b in &doc.bones {
            push_text(&mut buf, &b.name_local);
            push_text(&mut buf, &b.name_universal);
            push_vec3(&mut buf, b.position);
            push_i8_opt(&mut buf, b.parent_index);
            push_i32(&mut buf, b.layer);
            buf.extend_from_slice(&b.flags.0.to_le_bytes());
            match b.tail {
                PmxBoneTail::Offset(off) => push_vec3(&mut buf, off),
                PmxBoneTail::Bone(idx) => push_i8_opt(&mut buf, idx),
            }
        }

        push_i32(&mut buf, doc.morphs.len() as i32);
        for m in &doc.morphs {
            push_text(&mut buf, &m.name_local);
            push_text(&mut buf, &m.name_universal);
            buf.push(m.panel);
            match &m.kind {
                PmxMorphKind::Vertex(offs) => {
                    buf.push(1);
                    push_i32(&mut buf, offs.len() as i32);
                    for o in offs {
                        buf.extend_from_slice(&(o.vertex_index as u16).to_le_bytes());
                        push_vec3(&mut buf, o.translation);
                    }
                }
                _ => unreachable!(),
            }
        }

        push_i32(&mut buf, 0); // display frames
        push_i32(&mut buf, 0); // rigid bodies
        push_i32(&mut buf, 0); // joints
        buf
    }

    fn write_pmx_folder_fixture(root: &Path, with_idle_vrma: bool) {
        let miku_dir = root.join("miku");
        let tex_dir = miku_dir.join("tex");
        fs::create_dir_all(&tex_dir).unwrap();

        let img = image::RgbaImage::from_pixel(2, 2, image::Rgba([240, 210, 200, 255]));
        img.write_to(
            &mut fs::File::create(tex_dir.join("face.png")).unwrap(),
            image::ImageFormat::Png,
        )
        .unwrap();

        fs::write(
            miku_dir.join("miku.pmx"),
            build_minimal_pmx_bytes_for_startup("tex/face.png"),
        )
        .unwrap();

        if with_idle_vrma {
            let anim_dir = root.join("animations");
            fs::create_dir_all(&anim_dir).unwrap();
            fs::write(
                anim_dir.join("idle.vrma"),
                build_minimal_idle_vrma_bytes_for_startup(),
            )
            .unwrap();
        }
    }

    #[test]
    fn startup_pmx_folder_with_idle_vrma_mounts_and_tracks_cursor_and_lipsync() {
        let tmp = TempDirGuard::new("pmx_with_idle_vrma");
        write_pmx_folder_fixture(&tmp.path, true);

        let mut app = AvatarAppState::new(test_runtime_cfg(&tmp.path, None));
        assert!(app.notice.is_none(), "expected no error notice");
        let initial_input = app
            .render_input()
            .expect("expected PMX backend to mount when idle.vrma is present");
        assert_eq!(initial_input.model.format, crate::avatar::AvatarFormat::Pmx);
        assert_eq!(initial_input.model.textures.len(), 1);

        activate_test_app(&mut app);

        app.handle_runtime_event(UiRuntimeEvent::PlaybackChanged {
            run_id: 1,
            playing: true,
        });
        app.handle_runtime_event(UiRuntimeEvent::OutputLipSync {
            run_id: 1,
            sample: LipSyncSample {
                openness: 0.9,
                vowels: crate::avatar::VowelWeights {
                    aa: 1.0,
                    ..Default::default()
                },
            },
        });
        app.handle_runtime_event(UiRuntimeEvent::AvatarCommand {
            run_id: 1,
            command: crate::avatar::AvatarStateCommand {
                emotion: crate::avatar::AvatarEmotion::Happy,
                intensity: 1.0,
                gesture: crate::avatar::AvatarGesture::Nod,
                duration_sec: 4.0,
                animation_clip: None,
            },
        });
        app.handle_runtime_event(UiRuntimeEvent::CursorSample(GlobalCursorSample {
            x: 100.0,
            y: 100.0,
            screen_width: 1920.0,
            screen_height: 1080.0,
            coord_space: CursorCoordinateSpace::Physical,
            window_rect: None,
        }));

        let mut now = Instant::now();
        for _ in 0..10 {
            now += Duration::from_millis(16);
            app.tick(now);
        }

        let pose = app.avatar_pose();
        assert!(
            pose.vowels.aa > 0.1,
            "expected responsive Aa lip-sync weight, got {}",
            pose.vowels.aa
        );
        assert!(
            pose.eye_x.abs() > 0.02 || pose.eye_y.abs() > 0.02,
            "expected responsive cursor gaze, got ({}, {})",
            pose.eye_x,
            pose.eye_y
        );

        let render_input = app.render_input().expect("render_input should remain present");
        assert_eq!(render_input.model.format, crate::avatar::AvatarFormat::Pmx);
        assert!(render_input.snapshot.morph_revision > 0);
        for mat in &render_input.snapshot.skin_matrices {
            for col in mat {
                assert!(col.iter().all(|f| f.is_finite()));
            }
        }
    }

    #[test]
    fn startup_pmx_without_idle_vrma_refuses_to_mount_and_shows_error_notice() {
        let tmp = TempDirGuard::new("pmx_missing_idle_vrma");
        write_pmx_folder_fixture(&tmp.path, false);

        let app = AvatarAppState::new(test_runtime_cfg(&tmp.path, None));
        assert!(
            app.render_input().is_none(),
            "PMX without idle.vrma must refuse to mount backend"
        );
        let notice = app.notice.expect("expected missing idle.vrma error notice");
        assert_eq!(notice.kind, NoticeKind::Error);
        assert!(notice.message.contains("idle.vrma"));
    }

    #[test]
    fn startup_pmx_zip_with_idle_vrma_mounts_and_loads_textures() {
        use std::io::Write;
        use zip::ZipWriter;
        use zip::write::SimpleFileOptions;

        let tmp = TempDirGuard::new("pmx_zip_with_idle_vrma");
        let anim_dir = tmp.path.join("animations");
        fs::create_dir_all(&anim_dir).unwrap();
        fs::write(
            anim_dir.join("idle.vrma"),
            build_minimal_idle_vrma_bytes_for_startup(),
        )
        .unwrap();

        let img = image::RgbaImage::from_pixel(2, 2, image::Rgba([240, 210, 200, 255]));
        let mut png_bytes = Vec::new();
        img.write_to(
            &mut std::io::Cursor::new(&mut png_bytes),
            image::ImageFormat::Png,
        )
        .unwrap();
        let pmx_bytes = build_minimal_pmx_bytes_for_startup("tex/face.png");

        let zip_path = tmp.path.join("miku.zip");
        {
            let file = fs::File::create(&zip_path).unwrap();
            let mut writer = ZipWriter::new(file);
            let options = SimpleFileOptions::default();
            writer.start_file("Tda Miku/miku.pmx", options).unwrap();
            writer.write_all(&pmx_bytes).unwrap();
            writer.start_file("Tda Miku/tex/face.png", options).unwrap();
            writer.write_all(&png_bytes).unwrap();
            writer
                .start_file("__MACOSX/Tda Miku/._miku.pmx", options)
                .unwrap();
            writer.write_all(b"appledouble junk").unwrap();
            writer.finish().unwrap();
        }

        let mut app = AvatarAppState::new(test_runtime_cfg(&tmp.path, None));
        assert!(app.notice.is_none(), "expected no error notice");
        let initial_input = app
            .render_input()
            .expect("expected PMX ZIP backend to mount when idle.vrma is present");
        assert_eq!(initial_input.model.format, crate::avatar::AvatarFormat::Pmx);
        assert_eq!(initial_input.model.textures.len(), 1);

        app.tick(Instant::now());
        let render_input = app.render_input().expect("render_input should remain present");
        assert!(!render_input.snapshot.skin_matrices.is_empty());
        for mat in &render_input.snapshot.skin_matrices {
            for col in mat {
                assert!(col.iter().all(|f| f.is_finite()));
            }
        }
    }

    #[test]
    fn app_state_hot_swaps_between_vrm_and_pmx_models() {
        let tmp = TempDirGuard::new("hot_swap_vrm_pmx");
        write_pmx_folder_fixture(&tmp.path, true);

        let mut app = AvatarAppState::new(test_runtime_cfg(&tmp.path, None));
        let vrm = build_full_body_vrm_model();
        let pmx = Arc::new(
            crate::avatar::load_pmx_from_path(&tmp.path.join("miku").join("miku.pmx"))
                .expect("PMX folder model should load"),
        );

        app.set_avatar_model(Arc::clone(&vrm));
        let vrm_input = app.render_input().expect("VRM render_input expected");
        assert!(matches!(
            vrm_input.model.format,
            crate::avatar::AvatarFormat::Vrm0 | crate::avatar::AvatarFormat::Vrm1
        ));

        app.set_avatar_model(Arc::clone(&pmx));
        app.tick(Instant::now());
        let pmx_input = app.render_input().expect("PMX render_input expected");
        assert_eq!(pmx_input.model.format, crate::avatar::AvatarFormat::Pmx);
        assert_eq!(pmx_input.snapshot.model_id, pmx.id);
        for mat in &pmx_input.snapshot.skin_matrices {
            for col in mat {
                assert!(col.iter().all(|f| f.is_finite()));
            }
        }
    }

    #[test]
    fn normalized_gaze_maps_fields_to_avatar_gaze_target() {
        let inactive = NormalizedGaze::default();
        assert_eq!(
            normalized_gaze_to_target(inactive),
            GazeTarget {
                x: 0.0,
                y: 0.0,
                active: false,
            }
        );

        let active = NormalizedGaze {
            x: -0.42,
            y: 0.73,
            active: true,
        };
        assert_eq!(
            normalized_gaze_to_target(active),
            GazeTarget {
                x: -0.42,
                y: 0.73,
                active: true,
            }
        );
    }

    #[test]
    fn target_frame_interval_paces_idle_30fps_and_active_60fps() {
        let tmp = TempDirGuard::new("frame_interval");
        let mut app = AvatarAppState::new(test_runtime_cfg(&tmp.path, None));
        assert_eq!(app.target_frame_interval(), Duration::from_millis(33));

        activate_test_app(&mut app);
        assert_eq!(app.target_frame_interval(), Duration::from_millis(16));

        app.handle_runtime_event(UiRuntimeEvent::Stopped { run_id: 1 });
        assert_eq!(app.target_frame_interval(), Duration::from_millis(33));
    }

    #[test]
    fn release_cpu_assets_if_uploaded_only_releases_matching_model_id() {
        let tmp = TempDirGuard::new("release_cpu_assets");
        write_pmx_folder_fixture(&tmp.path, true);
        let mut app = AvatarAppState::new(test_runtime_cfg(&tmp.path, None));

        let model_id = app.render_input().unwrap().model.id;
        assert!(!app.render_input().unwrap().model.textures.is_empty());

        // Mismatched model ID must not release
        app.release_cpu_assets_if_uploaded(Some(model_id.wrapping_add(999)));
        assert!(!app.render_input().unwrap().model.textures.is_empty());

        // Matching model ID releases CPU textures & primitives while keeping GPU mesh
        app.release_cpu_assets_if_uploaded(Some(model_id));
        let after = app.render_input().unwrap().model;
        assert!(after.textures.is_empty());
        assert!(after.primitives.is_empty());
        assert!(!after.gpu_mesh.base_vertices.is_empty());
    }

    #[test]
    fn text_input_toggle_focus_and_frame_interval() {
        let tmp = TempDirGuard::new("text_input_toggle");
        let mut app = AvatarAppState::new(test_runtime_cfg(&tmp.path, None));
        assert!(!app.is_text_input_open());
        assert!(!app.take_focus_text_input_request());
        assert_eq!(app.target_frame_interval(), Duration::from_millis(33));

        app.toggle_text_input();
        assert!(app.is_text_input_open());
        assert!(app.take_focus_text_input_request());
        assert!(!app.take_focus_text_input_request());
        assert_eq!(app.target_frame_interval(), Duration::from_millis(16));

        app.close_text_input();
        assert!(!app.is_text_input_open());
        assert!(!app.take_focus_text_input_request());
        assert_eq!(app.target_frame_interval(), Duration::from_millis(33));
    }

    #[test]
    fn submit_text_draft_validates_phase_and_sends_trimmed_text() {
        let tmp = TempDirGuard::new("submit_text_draft");
        let mut app = AvatarAppState::new(test_runtime_cfg(&tmp.path, None));
        app.notice = None;
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        app.handle_runtime_event(UiRuntimeEvent::ControllerReady(cmd_tx));

        // Blank draft is a no-op
        *app.text_draft_mut() = "   \n\t  ".to_string();
        app.submit_text_draft();
        assert!(app.notice.is_none());
        assert!(cmd_rx.try_recv().is_err());

        // Idle preserves draft and displays Info notice
        *app.text_draft_mut() = "  Xin chào Gemini  ".to_string();
        app.submit_text_draft();
        assert_eq!(app.text_draft(), "  Xin chào Gemini  ");
        assert_eq!(app.notice.as_ref().map(|n| n.kind), Some(NoticeKind::Info));
        assert!(cmd_rx.try_recv().is_err());

        // Connecting preserves draft and displays Info notice
        app.toggle_session();
        let _ = cmd_rx.try_recv(); // Start
        app.submit_text_draft();
        assert_eq!(app.text_draft(), "  Xin chào Gemini  ");
        assert_eq!(app.notice.as_ref().map(|n| n.kind), Some(NoticeKind::Info));
        assert!(cmd_rx.try_recv().is_err());

        // Active sends trimmed text, clears draft, clears Info notice, requests focus
        app.handle_runtime_event(UiRuntimeEvent::SessionReady {
            run_id: 1,
            model: "m".to_string(),
            voice: "v".to_string(),
            web_search_enabled: false,
        });
        app.submit_text_draft();
        assert!(app.text_draft().is_empty());
        assert!(app.notice.is_none());
        assert!(app.take_focus_text_input_request());
        match cmd_rx.try_recv().expect("expected SendText command") {
            ControllerCommand::SendText { run_id, text } => {
                assert_eq!(run_id, 1);
                assert_eq!(text, "Xin chào Gemini");
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }
}
