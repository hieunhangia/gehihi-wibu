use std::f32::consts::PI;
use std::sync::Arc;

use glam::{Quat, Vec3};

use crate::avatar::gestures::{GestureSample, sample_procedural_gesture};
use crate::avatar::hands::{HandPose, HandSide, apply_hand_pose};
use crate::avatar::humanoid::{BoneMask, ExpressionKey, HumanoidBone, NormalizedPose, RigCalibration};
use crate::avatar::state::{AvatarGesture, AvatarPose};
use crate::avatar::vrma::{VrmaClip, VrmaLibrary};

#[derive(Debug, Clone)]
struct ActiveVrmaSlot {
    clip: Arc<VrmaClip>,
    elapsed: f32,
    looping: bool,
    weight: f32,
    fade_in_sec: f32,
    fade_out_sec: f32,
    fading_out: bool,
    is_explicit: bool,
}

impl ActiveVrmaSlot {
    fn new(
        clip: Arc<VrmaClip>,
        looping: bool,
        fade_in_sec: f32,
        fade_out_sec: f32,
        is_explicit: bool,
    ) -> Self {
        let initial_weight = if fade_in_sec <= 1e-4 { 1.0 } else { 0.0 };
        Self {
            clip,
            elapsed: 0.0,
            looping,
            weight: initial_weight,
            fade_in_sec,
            fade_out_sec,
            fading_out: false,
            is_explicit,
        }
    }

    fn step(&mut self, dt: f32) -> bool {
        if dt > 0.0 {
            self.elapsed += dt;
            if self.fading_out {
                let rate = 1.0 / self.fade_out_sec.max(0.001);
                self.weight = (self.weight - dt * rate).max(0.0);
            } else if !self.looping && self.clip.duration_sec > 0.0 {
                let fade_in = if self.fade_in_sec > 1e-4 {
                    (self.elapsed / self.fade_in_sec).clamp(0.0, 1.0)
                } else {
                    1.0
                };
                let remaining = (self.clip.duration_sec - self.elapsed).max(0.0);
                let fade_out = if self.fade_out_sec > 1e-4 {
                    (remaining / self.fade_out_sec).clamp(0.0, 1.0)
                } else {
                    1.0
                };
                self.weight = fade_in.min(fade_out);
            } else if self.fade_in_sec > 1e-4 {
                self.weight = (self.weight + dt / self.fade_in_sec).clamp(0.0, 1.0);
            } else {
                self.weight = 1.0;
            }
        }

        let finished_fade = self.fading_out && self.weight <= 0.0;
        let finished_oneshot = !self.looping && self.elapsed >= self.clip.duration_sec;
        !(finished_fade || finished_oneshot)
    }
}

#[derive(Debug, Clone)]
struct VrmaPlayer {
    vrma_library: Arc<VrmaLibrary>,
    idle_clip_time: f32,
    active_clip: Option<ActiveVrmaSlot>,
    prev_clip: Option<ActiveVrmaSlot>,
    last_triggered_gesture: AvatarGesture,
}

impl Default for VrmaPlayer {
    fn default() -> Self {
        Self {
            vrma_library: Arc::new(VrmaLibrary::new()),
            idle_clip_time: 0.0,
            active_clip: None,
            prev_clip: None,
            last_triggered_gesture: AvatarGesture::None,
        }
    }
}

impl VrmaPlayer {
    fn start_clip(
        &mut self,
        clip: Arc<VrmaClip>,
        looping: bool,
        fade_in_sec: f32,
        fade_out_sec: f32,
        is_explicit: bool,
    ) {
        if let Some(mut old) = self.active_clip.take() {
            old.fading_out = true;
            self.prev_clip = Some(old);
        }
        self.active_clip = Some(ActiveVrmaSlot::new(
            clip,
            looping,
            fade_in_sec,
            fade_out_sec,
            is_explicit,
        ));
    }

    fn step(&mut self, dt: f32) {
        if dt > 0.0 && self.vrma_library.get("idle").is_some() {
            self.idle_clip_time += dt;
        }
        if let Some(slot) = &mut self.active_clip
            && !slot.step(dt)
        {
            self.active_clip = None;
        }
        if let Some(slot) = &mut self.prev_clip
            && !slot.step(dt)
        {
            self.prev_clip = None;
        }
    }

    fn overlay_weight(&self) -> f32 {
        let a = self.active_clip.as_ref().map_or(0.0, |s| s.weight);
        let p = self.prev_clip.as_ref().map_or(0.0, |s| s.weight);
        a.max(p).clamp(0.0, 1.0)
    }
}

#[derive(Debug, Clone)]
pub struct VrmPoseEngine {
    elapsed: f32,
    listening_weight: f32,
    thinking_weight: f32,
    speaking_weight: f32,
    speech_energy: f32,
    speech_gesture_phase: f32,
    weight_shift_phase: f32,
    vrma: VrmaPlayer,
}

impl Default for VrmPoseEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl VrmPoseEngine {
    pub fn new() -> Self {
        Self {
            elapsed: 0.0,
            listening_weight: 0.0,
            thinking_weight: 0.0,
            speaking_weight: 0.0,
            speech_energy: 0.0,
            speech_gesture_phase: 0.0,
            weight_shift_phase: 0.0,
            vrma: VrmaPlayer::default(),
        }
    }

    pub fn set_vrma_library(&mut self, library: Arc<VrmaLibrary>) {
        self.vrma.vrma_library = library;
    }

    pub fn play_vrma_clip(&mut self, name: &str, looping: bool) -> bool {
        let Some(clip) = self.vrma.vrma_library.get(name) else {
            tracing::debug!(clip_name = name, "VRMA clip not found in library");
            return false;
        };
        self.vrma.start_clip(Arc::clone(clip), looping, 0.18, 0.22, true);
        true
    }

    pub fn stop_vrma_clip(&mut self) {
        if let Some(slot) = &mut self.vrma.active_clip {
            slot.fading_out = true;
        }
    }

    pub fn active_vrma_clip_name(&self) -> Option<&str> {
        self.vrma
            .active_clip
            .as_ref()
            .map(|slot| slot.clip.name.as_str())
    }

    /// Deterministic static natural relaxed standing pose (Layer 0 baseline).
    pub fn build_default_standing_pose() -> NormalizedPose {
        let mut out = NormalizedPose {
            hips_translation: Vec3::new(0.008, -0.014, 0.0),
            ..Default::default()
        };
        out.set_bone(
            HumanoidBone::Hips,
            Quat::from_rotation_y(0.055) * Quat::from_rotation_z(-0.038),
        );

        out.set_bone(
            HumanoidBone::LeftUpperLeg,
            Quat::from_rotation_y(0.09)
                * Quat::from_rotation_z(0.032)
                * Quat::from_rotation_x(-0.04),
        );
        out.set_bone(HumanoidBone::LeftLowerLeg, Quat::from_rotation_x(0.07));
        out.set_bone(
            HumanoidBone::LeftFoot,
            Quat::from_rotation_x(-0.035)
                * Quat::from_rotation_y(0.04)
                * Quat::from_rotation_z(-0.025),
        );

        out.set_bone(
            HumanoidBone::RightUpperLeg,
            Quat::from_rotation_y(-0.11)
                * Quat::from_rotation_z(-0.055)
                * Quat::from_rotation_x(-0.09),
        );
        out.set_bone(HumanoidBone::RightLowerLeg, Quat::from_rotation_x(0.15));
        out.set_bone(
            HumanoidBone::RightFoot,
            Quat::from_rotation_x(-0.06)
                * Quat::from_rotation_y(-0.05)
                * Quat::from_rotation_z(0.04),
        );

        // Torso
        out.set_bone(
            HumanoidBone::Spine,
            Quat::from_rotation_y(-0.04)
                * Quat::from_rotation_z(0.028)
                * Quat::from_rotation_x(-0.015),
        );
        out.set_bone(HumanoidBone::Chest, Quat::from_rotation_x(-0.012));
        out.set_bone(HumanoidBone::UpperChest, Quat::from_rotation_x(-0.012));

        // Shoulders, arms & wrists (closer to body, 1-DOF elbow hinge, same-sign Rx pronation)
        out.set_bone(
            HumanoidBone::LeftShoulder,
            Quat::from_rotation_z(-0.045) * Quat::from_rotation_y(-0.025),
        );
        out.set_bone(
            HumanoidBone::RightShoulder,
            Quat::from_rotation_z(0.045) * Quat::from_rotation_y(0.025),
        );

        out.set_bone(
            HumanoidBone::LeftUpperArm,
            Quat::from_rotation_y(-0.08)
                * Quat::from_rotation_z(-1.41)
                * Quat::from_rotation_x(0.14),
        );
        out.set_bone(
            HumanoidBone::LeftLowerArm,
            Quat::from_rotation_y(-0.36),
        );
        out.set_bone(
            HumanoidBone::LeftHand,
            Quat::from_rotation_z(-0.07)
                * Quat::from_rotation_y(0.05)
                * Quat::from_rotation_x(0.06),
        );

        out.set_bone(
            HumanoidBone::RightUpperArm,
            Quat::from_rotation_y(0.10)
                * Quat::from_rotation_z(1.41)
                * Quat::from_rotation_x(0.12),
        );
        out.set_bone(
            HumanoidBone::RightLowerArm,
            Quat::from_rotation_y(0.42),
        );
        out.set_bone(
            HumanoidBone::RightHand,
            Quat::from_rotation_z(0.07)
                * Quat::from_rotation_y(-0.05)
                * Quat::from_rotation_x(0.06),
        );

        // 30 finger bones with tiny organic left/right asymmetry
        let left_relaxed = HandPose::relaxed();
        let mut right_relaxed = HandPose::relaxed();
        right_relaxed.index.proximal_curl += 0.02;
        right_relaxed.middle.intermediate_curl += 0.02;
        right_relaxed.ring.proximal_curl -= 0.015;
        apply_hand_pose(&mut out, HandSide::Left, &left_relaxed);
        apply_hand_pose(&mut out, HandSide::Right, &right_relaxed);

        out
    }

    pub fn evaluate(
        &mut self,
        pose: &AvatarPose,
        calibration: &RigCalibration,
        dt_sec: f32,
    ) -> NormalizedPose {
        let dt = if dt_sec.is_finite() && dt_sec > 0.0 {
            dt_sec.clamp(0.0, 0.05)
        } else {
            0.0
        };

        let breath = sanitize_unit(pose.breath);
        let body_sway = finite_or(pose.body_sway, 0.0).clamp(-1.0, 1.0);
        let head_yaw = finite_or(pose.head_yaw, 0.0).clamp(-1.5, 1.5);
        let head_pitch = finite_or(pose.head_pitch, 0.0).clamp(-1.5, 1.5);
        let head_roll = finite_or(pose.head_roll, 0.0).clamp(-1.5, 1.5);
        let eye_x = finite_or(pose.eye_x, 0.0).clamp(-1.0, 1.0);
        let eye_y = finite_or(pose.eye_y, 0.0).clamp(-1.0, 1.0);
        let mouth_open = sanitize_unit(pose.mouth_open);
        let blink = sanitize_unit(pose.blink);
        let shrug = sanitize_unit(pose.gesture_shrug);
        let wave = sanitize_unit(pose.gesture_wave);
        let wave_phase = finite_or(pose.gesture_wave_phase, 0.0);

        let has_upper_chest =
            calibration.bone_nodes[HumanoidBone::UpperChest.index()].is_some();
        let has_chest = calibration.bone_nodes[HumanoidBone::Chest.index()].is_some();
        let has_eye_bones = calibration.bone_nodes[HumanoidBone::LeftEye.index()].is_some()
            || calibration.bone_nodes[HumanoidBone::RightEye.index()].is_some();

        // Advance internal clocks & smooth activity weights only when dt > 0
        if dt > 0.0 {
            self.elapsed += dt;
            self.weight_shift_phase += dt;

            let listen_target = if pose.is_listening { 1.0 } else { 0.0 };
            let think_target = if pose.is_thinking { 1.0 } else { 0.0 };
            let speak_target = if pose.is_speaking { 1.0 } else { 0.0 };

            self.listening_weight = exp_smooth(self.listening_weight, listen_target, 4.5, 3.0, dt);
            self.thinking_weight = exp_smooth(self.thinking_weight, think_target, 4.5, 3.0, dt);
            self.speaking_weight = exp_smooth(self.speaking_weight, speak_target, 4.5, 3.0, dt);

            let energy_target = if pose.is_speaking {
                (mouth_open * 1.4).clamp(0.0, 1.0)
            } else {
                0.0
            };
            self.speech_energy = exp_smooth(self.speech_energy, energy_target, 8.0, 4.0, dt);
            if pose.is_speaking {
                self.speech_gesture_phase += dt * (1.8 + self.speech_energy * 2.4);
            }
        }

        // Auto-trigger matching <gesture>.vrma if present in library (without clobbering active explicit clip)
        if pose.gesture != self.vrma.last_triggered_gesture {
            self.vrma.last_triggered_gesture = pose.gesture;
            let can_auto_trigger = self
                .vrma
                .active_clip
                .as_ref()
                .is_none_or(|s| !s.is_explicit || s.fading_out);
            if can_auto_trigger
                && pose.gesture != AvatarGesture::None
                && let Some(clip) = self.vrma.vrma_library.get(pose.gesture.as_str())
            {
                self.vrma
                    .start_clip(Arc::clone(clip), false, 0.18, 0.22, false);
            }
        }
        self.vrma.step(dt);
        let vrma_overlay_weight = self.vrma.overlay_weight();
        let mut vrma_expr = NormalizedPose::default();

        // Layer 0: Natural relaxed default stance (or idle.vrma if present)
        let mut out = Self::build_default_standing_pose();
        if has_chest && !has_upper_chest {
            out.set_bone(HumanoidBone::Chest, Quat::from_rotation_x(-0.016));
        } else if !has_chest && has_upper_chest {
            out.set_bone(HumanoidBone::UpperChest, Quat::from_rotation_x(-0.016));
        }
        let has_idle_vrma = if let Some(idle_clip) = self.vrma.vrma_library.get("idle") {
            let idle_vrma =
                idle_clip.sample(self.vrma.idle_clip_time, true, calibration.hips_rest_height);
            out.blend_override(&idle_vrma, 1.0, idle_vrma.bone_mask);
            vrma_expr.blend_expressions_max(&idle_vrma, 1.0);
            true
        } else {
            false
        };

        let focused_w = sanitize_unit(pose.emotion_weights.focused);

        // Layer 1: Living idle & multi-phase organic micro-motion (additive)
        {
            let idle_scale = if has_idle_vrma { 0.35 } else { 1.0 };
            let mut idle = NormalizedPose::default();
            let breath_delta = breath - 0.5;
            let breath_lag =
                (0.5 - 0.5 * ((self.elapsed - 0.25) * (2.0 * PI / 3.8)).cos()).clamp(0.0, 1.0);
            let combined_lag = (breath_lag * 0.5 + breath * 0.5) - 0.5;

            idle.hips_translation = Vec3::new(0.0, breath * 0.010, 0.0);

            // Primary chest expansion
            idle.set_bone(
                HumanoidBone::Spine,
                Quat::from_rotation_y(body_sway * 0.02)
                    * Quat::from_rotation_x(-breath_delta * 0.032)
                    * Quat::from_rotation_z(-body_sway * 0.015),
            );
            let chest_breath = Quat::from_rotation_x(-breath_delta * 0.028);
            if has_chest && has_upper_chest {
                idle.set_bone(HumanoidBone::Chest, chest_breath);
                idle.set_bone(HumanoidBone::UpperChest, chest_breath);
            } else if has_chest {
                idle.set_bone(HumanoidBone::Chest, Quat::from_rotation_x(-breath_delta * 0.048));
            } else if has_upper_chest {
                idle.set_bone(
                    HumanoidBone::UpperChest,
                    Quat::from_rotation_x(-breath_delta * 0.048),
                );
            }

            // Phase-lagged shoulder & arm breathing
            idle.set_bone(
                HumanoidBone::LeftShoulder,
                Quat::from_rotation_z(combined_lag * 0.036),
            );
            idle.set_bone(
                HumanoidBone::RightShoulder,
                Quat::from_rotation_z(-combined_lag * 0.036),
            );
            idle.set_bone(
                HumanoidBone::LeftUpperArm,
                Quat::from_rotation_z(combined_lag * 0.022 + body_sway * 0.015),
            );
            idle.set_bone(
                HumanoidBone::RightUpperArm,
                Quat::from_rotation_z(-combined_lag * 0.022 + body_sway * 0.015),
            );

            // Organic weight shift (contrapposto drift)
            let ws_raw = (self.weight_shift_phase * 0.42).sin() * 0.65
                + (self.weight_shift_phase * 0.19 + 0.8).sin() * 0.35;
            let ws = ws_raw * (1.0 - focused_w * 0.6);
            idle.hips_translation.x += ws * 0.020;
            idle.set_bone(
                HumanoidBone::Hips,
                Quat::from_rotation_z(-ws * 0.038 - body_sway * 0.012)
                    * Quat::from_rotation_y(ws * 0.030),
            );
            idle.mul_bone_additive(
                HumanoidBone::Spine,
                Quat::from_rotation_z(ws * 0.032) * Quat::from_rotation_y(-ws * 0.022),
            );
            idle.set_bone(HumanoidBone::LeftLowerLeg, Quat::from_rotation_x(ws * 0.045));
            idle.set_bone(HumanoidBone::RightLowerLeg, Quat::from_rotation_x(-ws * 0.045));
            idle.set_bone(HumanoidBone::LeftFoot, Quat::from_rotation_x(-ws * 0.025));
            idle.set_bone(HumanoidBone::RightFoot, Quat::from_rotation_x(ws * 0.025));

            // Subtle wrist & elbow micro-life
            let micro_wrist = (self.elapsed * 0.37).sin() * 0.04;
            idle.set_bone(HumanoidBone::LeftLowerArm, Quat::from_rotation_y(-micro_wrist * 0.45));
            idle.set_bone(HumanoidBone::RightLowerArm, Quat::from_rotation_y(-micro_wrist * 0.35));
            idle.set_bone(HumanoidBone::LeftHand, Quat::from_rotation_z(micro_wrist));
            idle.set_bone(
                HumanoidBone::RightHand,
                Quat::from_rotation_z(-micro_wrist * 0.85),
            );

            out.blend_additive(&idle, idle_scale, BoneMask::ALL);

            if !has_idle_vrma {
                // Subtle breath-coupled finger curl modulation
                let finger_mod = breath_delta * 0.04;
                let mut l_hand = HandPose::relaxed();
                l_hand.index.proximal_curl += finger_mod;
                l_hand.middle.proximal_curl += finger_mod;
                l_hand.ring.proximal_curl += finger_mod;
                l_hand.little.proximal_curl += finger_mod;
                let mut r_hand = l_hand;
                r_hand.index.proximal_curl += 0.02;
                r_hand.middle.intermediate_curl += 0.02;
                apply_hand_pose(&mut out, HandSide::Left, &l_hand);
                apply_hand_pose(&mut out, HandSide::Right, &r_hand);
            }
        }

        let active_gesture_arm_w = if !matches!(
            pose.gesture,
            AvatarGesture::None
                | AvatarGesture::Nod
                | AvatarGesture::ShakeHead
                | AvatarGesture::TiltHead
        ) {
            sanitize_unit(pose.gesture_weight)
        } else {
            0.0
        };
        let prev_gesture_arm_w = if !matches!(
            pose.prev_gesture,
            AvatarGesture::None
                | AvatarGesture::Nod
                | AvatarGesture::ShakeHead
                | AvatarGesture::TiltHead
        ) {
            sanitize_unit(pose.prev_gesture_weight)
        } else {
            0.0
        };
        let max_gesture_arm_weight = active_gesture_arm_w
            .max(prev_gesture_arm_w)
            .max(wave)
            .max(shrug)
            .clamp(0.0, 1.0);
        let activity_arm_atten =
            ((1.0 - max_gesture_arm_weight) * (1.0 - vrma_overlay_weight)).clamp(0.0, 1.0);

        // Layer 2: Activity body language (Listening, Thinking, Speaking)
        let listening_w = self.listening_weight.clamp(0.0, 1.0);
        if listening_w > 0.001 {
            let mut listen_delta = NormalizedPose::default();
            let micro_nod = (self.elapsed * 1.35).sin() * 0.018;
            listen_delta.set_bone(
                HumanoidBone::Spine,
                Quat::from_rotation_x(0.035),
            );
            listen_delta.set_bone(
                HumanoidBone::Chest,
                Quat::from_rotation_x(0.020),
            );
            listen_delta.set_bone(
                HumanoidBone::Head,
                Quat::from_rotation_z(0.045) * Quat::from_rotation_x(micro_nod),
            );
            out.blend_additive(&listen_delta, listening_w, BoneMask::TORSO.union(BoneMask::HEAD_NECK));

            let open_listen = HandPose::relaxed().lerp(HandPose::conversational(), 0.45 * listening_w);
            apply_hand_pose(&mut out, HandSide::Left, &open_listen);
            apply_hand_pose(&mut out, HandSide::Right, &open_listen);
        }

        let speaking_w = self.speaking_weight.clamp(0.0, 1.0);
        if speaking_w > 0.001 {
            let p = self.speech_gesture_phase;
            let beat_amp = (0.35 + 0.65 * self.speech_energy) * speaking_w * activity_arm_atten;
            let l_beat = p.sin();
            let r_beat = (p * 0.73 + 2.1).sin();
            let l_lag = (p - 0.45).sin();
            let r_lag = (p * 0.73 + 2.1 - 0.45).sin();

            let mut speak_pose = NormalizedPose::default();
            speak_pose.set_bone(
                HumanoidBone::LeftUpperArm,
                Quat::from_rotation_y(-0.48 - l_beat * 0.08 * beat_amp)
                    * Quat::from_rotation_z(-1.32 + l_beat * 0.10 * beat_amp)
                    * Quat::from_rotation_x(-0.52 - l_beat * 0.12 * beat_amp),
            );
            speak_pose.set_bone(
                HumanoidBone::LeftLowerArm,
                Quat::from_rotation_y(-1.28 - l_beat * 0.28 * beat_amp),
            );
            speak_pose.set_bone(
                HumanoidBone::LeftHand,
                Quat::from_rotation_x(-0.12 - l_lag * 0.14 * beat_amp)
                    * Quat::from_rotation_z(-0.08 + l_lag * 0.12 * beat_amp),
            );

            speak_pose.set_bone(
                HumanoidBone::RightUpperArm,
                Quat::from_rotation_y(0.50 + r_beat * 0.08 * beat_amp)
                    * Quat::from_rotation_z(1.30 - r_beat * 0.10 * beat_amp)
                    * Quat::from_rotation_x(-0.55 - r_beat * 0.12 * beat_amp),
            );
            speak_pose.set_bone(
                HumanoidBone::RightLowerArm,
                Quat::from_rotation_y(1.32 + r_beat * 0.28 * beat_amp),
            );
            speak_pose.set_bone(
                HumanoidBone::RightHand,
                Quat::from_rotation_x(-0.12 - r_lag * 0.14 * beat_amp)
                    * Quat::from_rotation_z(0.08 - r_lag * 0.12 * beat_amp),
            );

            let speak_arm_blend = (speaking_w * activity_arm_atten * 0.85).clamp(0.0, 1.0);
            out.blend_override(
                &speak_pose,
                speak_arm_blend,
                BoneMask::LEFT_ARM.union(BoneMask::RIGHT_ARM),
            );

            let mut speak_torso = NormalizedPose::default();
            speak_torso.set_bone(
                HumanoidBone::Spine,
                Quat::from_rotation_y((l_beat - r_beat) * 0.025 * beat_amp)
                    * Quat::from_rotation_x(0.025 * beat_amp),
            );
            speak_torso.set_bone(
                HumanoidBone::Chest,
                Quat::from_rotation_x(0.012 * beat_amp),
            );
            speak_torso.set_bone(
                HumanoidBone::Head,
                Quat::from_rotation_x(-0.015 * beat_amp),
            );
            out.blend_additive(
                &speak_torso,
                1.0,
                BoneMask::TORSO.union(BoneMask::HEAD_NECK),
            );

            let speak_hand = HandPose::relaxed().lerp(
                HandPose::conversational().lerp(HandPose::open_palm(), self.speech_energy * 0.5),
                speaking_w,
            );
            apply_hand_pose(&mut out, HandSide::Left, &speak_hand);
            apply_hand_pose(&mut out, HandSide::Right, &speak_hand);
        }

        let thinking_w = self.thinking_weight.clamp(0.0, 1.0);
        if thinking_w > 0.001 {
            let mut think_pose = NormalizedPose::default();
            // Right arm smoothly raised with hand near chin/jaw (pure 1-DOF elbow hinge)
            think_pose.set_bone(
                HumanoidBone::RightUpperArm,
                Quat::from_rotation_y(1.05)
                    * Quat::from_rotation_z(0.85)
                    * Quat::from_rotation_x(-0.75),
            );
            think_pose.set_bone(
                HumanoidBone::RightLowerArm,
                Quat::from_rotation_y(2.05),
            );
            think_pose.set_bone(
                HumanoidBone::RightHand,
                Quat::from_rotation_x(-0.18)
                    * Quat::from_rotation_y(0.16)
                    * Quat::from_rotation_z(-0.10),
            );
            apply_hand_pose(&mut think_pose, HandSide::Right, &HandPose::thinking());

            // Left arm softly folded across lower torso supporting near ribs/waist
            think_pose.set_bone(
                HumanoidBone::LeftUpperArm,
                Quat::from_rotation_y(-0.42)
                    * Quat::from_rotation_z(-1.34)
                    * Quat::from_rotation_x(-0.25),
            );
            think_pose.set_bone(
                HumanoidBone::LeftLowerArm,
                Quat::from_rotation_y(-1.25),
            );
            think_pose.set_bone(HumanoidBone::LeftHand, Quat::from_rotation_z(-0.08));

            let r_arm_w = (thinking_w * activity_arm_atten).clamp(0.0, 1.0);
            out.blend_override(
                &think_pose,
                r_arm_w,
                BoneMask::RIGHT_ARM.union(BoneMask::RIGHT_FINGERS),
            );
            out.blend_override(
                &think_pose,
                (thinking_w * (1.0 - shrug) * 0.75).clamp(0.0, 1.0),
                BoneMask::LEFT_ARM,
            );

            let mut think_torso = NormalizedPose::default();
            think_torso.set_bone(
                HumanoidBone::Spine,
                Quat::from_rotation_x(-0.03) * Quat::from_rotation_y(-0.06),
            );
            think_torso.set_bone(
                HumanoidBone::Head,
                Quat::from_rotation_z(-0.06) * Quat::from_rotation_x(-0.04),
            );
            out.blend_additive(
                &think_torso,
                thinking_w,
                BoneMask::TORSO.union(BoneMask::HEAD_NECK),
            );
        }

        // Layer 3: Emotional full-body posture & hand modulation
        let w = &pose.emotion_weights;
        let happy_exc = (sanitize_unit(w.happy) * 0.7 + sanitize_unit(w.excited)).clamp(0.0, 1.0);
        let sad_conc = (sanitize_unit(w.sad) + sanitize_unit(w.concerned) * 0.65).clamp(0.0, 1.0);
        let surprised = sanitize_unit(w.surprised);
        let playful = sanitize_unit(w.playful);
        let confused = sanitize_unit(w.confused);

        if happy_exc > 0.001 || sad_conc > 0.001 || surprised > 0.001 || playful > 0.001 || confused > 0.001 || focused_w > 0.001 {
            let mut emo = NormalizedPose::default();
            // Happy / Excited
            let bounce = (self.elapsed * 4.2).sin().abs() * 0.005 * happy_exc;
            emo.hips_translation.y += bounce;
            emo.set_bone(
                HumanoidBone::Spine,
                Quat::from_rotation_x(-0.04 * happy_exc + 0.06 * sad_conc - 0.05 * surprised - 0.02 * focused_w),
            );
            emo.set_bone(
                HumanoidBone::Chest,
                Quat::from_rotation_x(-0.03 * happy_exc + 0.04 * sad_conc),
            );
            emo.set_bone(
                HumanoidBone::Head,
                Quat::from_rotation_x(0.07 * sad_conc)
                    * Quat::from_rotation_z(0.11 * confused + 0.06 * playful),
            );
            emo.set_bone(
                HumanoidBone::LeftShoulder,
                Quat::from_rotation_z(-0.06 * sad_conc + 0.08 * surprised + 0.04 * confused),
            );
            emo.set_bone(
                HumanoidBone::RightShoulder,
                Quat::from_rotation_z(0.06 * sad_conc - 0.08 * surprised),
            );
            if activity_arm_atten > 0.05 {
                emo.set_bone(
                    HumanoidBone::LeftUpperArm,
                    Quat::from_rotation_z(0.08 * happy_exc - 0.05 * sad_conc + 0.12 * surprised)
                        * Quat::from_rotation_x(-0.06 * happy_exc),
                );
                emo.set_bone(
                    HumanoidBone::RightUpperArm,
                    Quat::from_rotation_z(-0.08 * happy_exc + 0.05 * sad_conc - 0.12 * surprised)
                        * Quat::from_rotation_x(-0.06 * happy_exc),
                );
                emo.set_bone(
                    HumanoidBone::LeftLowerArm,
                    Quat::from_rotation_y(-0.22 * happy_exc - 0.35 * surprised),
                );
                emo.set_bone(
                    HumanoidBone::RightLowerArm,
                    Quat::from_rotation_y(0.22 * happy_exc + 0.35 * surprised),
                );
            }
            if playful > 0.001 {
                let jaunty = (self.elapsed * 2.1).sin() * 0.025 * playful;
                emo.set_bone(HumanoidBone::Hips, Quat::from_rotation_z(jaunty));
                emo.set_bone(HumanoidBone::LeftHand, Quat::from_rotation_z(0.08 * playful));
                emo.set_bone(HumanoidBone::RightHand, Quat::from_rotation_z(-0.08 * playful));
            }
            out.blend_additive(&emo, 1.0, BoneMask::ALL);

            if surprised > 0.2 {
                let s_hand = HandPose::relaxed().lerp(HandPose::open_palm(), surprised);
                if max_gesture_arm_weight < 0.2 && vrma_overlay_weight < 0.2 {
                    apply_hand_pose(&mut out, HandSide::Left, &s_hand);
                    apply_hand_pose(&mut out, HandSide::Right, &s_hand);
                }
            } else if happy_exc > 0.35 {
                let h_hand = HandPose::relaxed().lerp(HandPose::open_palm(), happy_exc * 0.6);
                if max_gesture_arm_weight < 0.2 && vrma_overlay_weight < 0.2 {
                    apply_hand_pose(&mut out, HandSide::Left, &h_hand);
                    if thinking_w < 0.2 {
                        apply_hand_pose(&mut out, HandSide::Right, &h_hand);
                    }
                }
            }
        }

        // Layer 4: Dual-slot Gestures & VRMA Overlay
        if self.vrma.active_clip.is_some() || self.vrma.prev_clip.is_some() {
            if let Some(prev_slot) = &self.vrma.prev_clip
                && prev_slot.weight > 0.001
            {
                let sampled = prev_slot.clip.sample(
                    prev_slot.elapsed,
                    prev_slot.looping,
                    calibration.hips_rest_height,
                );
                out.blend_override(&sampled, prev_slot.weight, sampled.bone_mask);
                vrma_expr.blend_expressions_max(&sampled, prev_slot.weight);
            }
            if let Some(active_slot) = &self.vrma.active_clip
                && active_slot.weight > 0.001
            {
                let sampled = active_slot.clip.sample(
                    active_slot.elapsed,
                    active_slot.looping,
                    calibration.hips_rest_height,
                );
                out.blend_override(&sampled, active_slot.weight, sampled.bone_mask);
                vrma_expr.blend_expressions_max(&sampled, active_slot.weight);
            }
        } else {
            if pose.prev_gesture != AvatarGesture::None
                && pose.prev_gesture_weight > 0.001
                && let Some(sample) = sample_procedural_gesture(
                    pose.prev_gesture,
                    pose.prev_gesture_progress,
                    None,
                )
            {
                apply_gesture_sample(&mut out, &sample, sanitize_unit(pose.prev_gesture_weight));
            }
            if pose.gesture != AvatarGesture::None
                && pose.gesture_weight > 0.001
                && let Some(sample) =
                    sample_procedural_gesture(pose.gesture, pose.gesture_progress, None)
            {
                apply_gesture_sample(&mut out, &sample, sanitize_unit(pose.gesture_weight));
            }
            // Legacy direct test inputs (when AvatarPose is constructed directly without AvatarAnimator)
            if pose.gesture == AvatarGesture::None {
                if wave > 0.001
                    && let Some(sample) =
                        sample_procedural_gesture(AvatarGesture::Wave, 0.5, Some(wave_phase))
                {
                    apply_gesture_sample(&mut out, &sample, wave);
                }
                if shrug > 0.001
                    && let Some(sample) =
                        sample_procedural_gesture(AvatarGesture::Shrug, 0.5, None)
                {
                    apply_gesture_sample(&mut out, &sample, shrug);
                }
            }
        }

        // Layer 5: Gaze, Head/Neck/Chest coupling, Jaw & Facial Expressions
        {
            let mut gaze = NormalizedPose::default();
            let torso_gaze =
                Quat::from_rotation_y(head_yaw * 0.10) * Quat::from_rotation_x(-head_pitch * 0.10);
            if has_upper_chest {
                gaze.set_bone(HumanoidBone::UpperChest, torso_gaze);
            } else if has_chest {
                gaze.set_bone(HumanoidBone::Chest, torso_gaze);
            }
            gaze.set_bone(
                HumanoidBone::Neck,
                Quat::from_rotation_y(head_yaw * 0.32)
                    * Quat::from_rotation_x(-head_pitch * 0.32)
                    * Quat::from_rotation_z(-head_roll * 0.32),
            );
            gaze.set_bone(
                HumanoidBone::Head,
                Quat::from_rotation_y(head_yaw * 0.58)
                    * Quat::from_rotation_x(-head_pitch * 0.58)
                    * Quat::from_rotation_z(-head_roll * 0.58),
            );
            let eye_rot =
                Quat::from_rotation_y(eye_x * 0.24) * Quat::from_rotation_x(-eye_y * 0.16);
            gaze.set_bone(HumanoidBone::LeftEye, eye_rot);
            gaze.set_bone(HumanoidBone::RightEye, eye_rot);
            gaze.set_bone(HumanoidBone::Jaw, Quat::from_rotation_x(mouth_open * 0.14));

            out.blend_additive(
                &gaze,
                1.0,
                BoneMask::TORSO
                    .union(BoneMask::HEAD_NECK)
                    .union(BoneMask::EYES)
                    .union(BoneMask::JAW),
            );
        }

        // Expressions (strictly from pose inputs — zero idle noise so morph_revision stays 0 when idle)
        out.set_expression(
            ExpressionKey::Happy,
            sanitize_unit(w.happy) + sanitize_unit(w.excited) * 0.9 + playful * 0.65,
        );
        out.set_expression(
            ExpressionKey::Surprised,
            surprised + sanitize_unit(w.excited) * 0.25,
        );
        out.set_expression(
            ExpressionKey::Sad,
            sanitize_unit(w.sad) + sanitize_unit(w.concerned) * 0.65,
        );
        out.set_expression(
            ExpressionKey::Relaxed,
            playful * 0.45 + sanitize_unit(w.neutral) * 0.15,
        );
        out.set_expression(
            ExpressionKey::Angry,
            focused_w * 0.25 + confused * 0.20,
        );
        out.set_expression(ExpressionKey::Blink, blink);
        if playful > 0.55 && blink < 0.05 {
            out.set_expression(
                ExpressionKey::BlinkLeft,
                ((playful - 0.55) * 1.4).clamp(0.0, 0.75),
            );
        }

        out.set_expression(ExpressionKey::Aa, sanitize_unit(pose.vowels.aa));
        out.set_expression(ExpressionKey::Ih, sanitize_unit(pose.vowels.ih));
        out.set_expression(ExpressionKey::Ou, sanitize_unit(pose.vowels.ou));
        out.set_expression(ExpressionKey::Ee, sanitize_unit(pose.vowels.ee));
        out.set_expression(ExpressionKey::Oh, sanitize_unit(pose.vowels.oh));

        if !has_eye_bones {
            out.set_expression(ExpressionKey::LookRight, eye_x.max(0.0));
            out.set_expression(ExpressionKey::LookLeft, (-eye_x).max(0.0));
            out.set_expression(ExpressionKey::LookUp, eye_y.max(0.0));
            out.set_expression(ExpressionKey::LookDown, (-eye_y).max(0.0));
        }

        // Merge any VRMA expression tracks on top via max so they are never wiped by Layer 5
        // while live lip-sync, blink, and AvatarEmotion remain active.
        out.blend_expressions_max(&vrma_expr, 1.0);

        out
    }
}

#[inline]
fn apply_gesture_sample(out: &mut NormalizedPose, sample: &GestureSample, weight: f32) {
    let w = (weight * sample.blend_weight).clamp(0.0, 1.0);
    if w <= 0.001 {
        return;
    }
    if !sample.override_mask.is_empty() {
        out.blend_override(&sample.pose, w, sample.override_mask);
    }
    if !sample.additive_mask.is_empty() {
        out.blend_additive(&sample.additive_delta, w, sample.additive_mask);
    }
}

#[inline]
fn sanitize_unit(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

#[inline]
fn finite_or(v: f32, default: f32) -> f32 {
    if v.is_finite() { v } else { default }
}

#[inline]
fn exp_smooth(current: f32, target: f32, attack_rate: f32, release_rate: f32, dt: f32) -> f32 {
    if dt <= 0.0 {
        return current;
    }
    let rate = if target > current {
        attack_rate
    } else {
        release_rate
    };
    let alpha = 1.0 - (-rate * dt).exp();
    current + (target - current) * alpha
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::avatar::state::EmotionWeights;
    use crate::avatar::vrm::{VrmNode, VrmVersion};

    fn test_calibration() -> RigCalibration {
        let mut nodes = Vec::new();
        for i in 0..HumanoidBone::COUNT {
            nodes.push(VrmNode {
                parent: if i == 0 { None } else { Some(0) },
                children: Vec::new(),
                translation: Vec3::new(0.0, 0.85, 0.0),
                rotation: Quat::IDENTITY,
                scale: Vec3::ONE,
            });
        }
        let topo: Vec<usize> = (0..nodes.len()).collect();
        let mut humanoid = HashMap::new();
        for (i, &bone) in HumanoidBone::ALL.iter().enumerate() {
            humanoid.insert(bone, i);
        }
        RigCalibration::build(VrmVersion::Vrm1, &nodes, &topo, &humanoid)
    }

    #[test]
    fn default_standing_pose_has_relaxed_arms_knees_and_30_fingers() {
        let pose = VrmPoseEngine::build_default_standing_pose();
        for bone in HumanoidBone::ALL {
            let q = pose.bone_rotations[bone.index()];
            assert!(q.is_finite() && q.is_normalized(), "bone {bone:?} not unit: {q:?}");
            if bone.is_finger() {
                assert!(pose.bone_mask.contains(bone), "finger {bone:?} missing");
                assert!(
                    !q.abs_diff_eq(Quat::IDENTITY, 1e-4),
                    "finger {bone:?} should not be identity"
                );
            }
        }

        // Knees have subtle soft bend (> 0)
        let l_knee = pose.bone_rotations[HumanoidBone::LeftLowerLeg.index()];
        let r_knee = pose.bone_rotations[HumanoidBone::RightLowerLeg.index()];
        assert!(!l_knee.abs_diff_eq(Quat::IDENTITY, 1e-3));
        assert!(!r_knee.abs_diff_eq(Quat::IDENTITY, 1e-3));
        assert!(l_knee.to_euler(glam::EulerRot::XYZ).0 > 0.01);
        assert!(r_knee.to_euler(glam::EulerRot::XYZ).0 > 0.01);

        // Arms hang downward close to torso with soft forward elbow bend
        let l_upper_dir = pose.bone_rotations[HumanoidBone::LeftUpperArm.index()] * Vec3::X;
        let l_lower_dir = (pose.bone_rotations[HumanoidBone::LeftUpperArm.index()]
            * pose.bone_rotations[HumanoidBone::LeftLowerArm.index()])
            * Vec3::X;
        assert!(l_upper_dir.y < -0.95 && l_upper_dir.x > 0.10);
        assert!(l_upper_dir.y < -0.90 && l_upper_dir.x > 0.15);
        assert!(l_lower_dir.y < -0.88 && l_lower_dir.z > 0.25);
    }

    #[test]
    fn thinking_raises_right_arm_and_returns_smoothly() {
        let cal = test_calibration();
        let mut engine = VrmPoseEngine::new();
        let dt = 1.0 / 60.0;

        let baseline = engine.evaluate(&AvatarPose::default(), &cal, 0.0);
        let base_r_lower = baseline.bone_rotations[HumanoidBone::RightLowerArm.index()];

        let thinking_pose = AvatarPose {
            is_thinking: true,
            ..Default::default()
        };
        let mut mid = baseline;
        for _ in 0..35 {
            mid = engine.evaluate(&thinking_pose, &cal, dt);
        }
        let think_r_upper = mid.bone_rotations[HumanoidBone::RightUpperArm.index()];
        let think_r_lower = mid.bone_rotations[HumanoidBone::RightLowerArm.index()];
        let forearm_dir = (think_r_upper * think_r_lower) * Vec3::NEG_X;
        assert!(
            forearm_dir.x > 0.25 && forearm_dir.y > 0.55 && forearm_dir.z > 0.25,
            "expected thinking right forearm inward, upward, and forward toward chin, got {forearm_dir:?}"
        );
        assert!(!think_r_lower.abs_diff_eq(base_r_lower, 0.2));

        // Return when is_thinking = false
        let mut returned = mid;
        for _ in 0..90 {
            returned = engine.evaluate(&AvatarPose::default(), &cal, dt);
        }
        let ret_r_lower = returned.bone_rotations[HumanoidBone::RightLowerArm.index()];
        assert!(
            ret_r_lower.angle_between(base_r_lower) < 0.15,
            "expected right lower arm to return near rest"
        );
    }

    #[test]
    fn speaking_drives_asymmetric_living_hand_motion() {
        let cal = test_calibration();
        let mut engine = VrmPoseEngine::new();
        let dt = 1.0 / 60.0;
        let speaking = AvatarPose {
            is_speaking: true,
            mouth_open: 0.7,
            ..Default::default()
        };

        let p1 = engine.evaluate(&speaking, &cal, dt);
        let mut p2 = p1;
        for _ in 0..25 {
            p2 = engine.evaluate(&speaking, &cal, dt);
        }
        let l1 = p1.bone_rotations[HumanoidBone::LeftLowerArm.index()];
        let l2 = p2.bone_rotations[HumanoidBone::LeftLowerArm.index()];
        let r2 = p2.bone_rotations[HumanoidBone::RightLowerArm.index()];

        assert!(l1.angle_between(l2) > 0.05, "expected speaking hand motion across frames");
        // Left and right should not be exact mirror images
        let l2_mirrored = Quat::from_xyzw(l2.x, -l2.y, -l2.z, l2.w);
        assert!(
            l2_mirrored.angle_between(r2) > 0.03,
            "expected asymmetric speaking motion between left and right arms"
        );

        // Both forearms stay naturally in front of torso rather than flapping out sideways
        for step_idx in 0..45 {
            let sp = engine.evaluate(&speaking, &cal, dt);
            if step_idx >= 25 {
                let l_fore = (sp.bone_rotations[HumanoidBone::LeftUpperArm.index()]
                    * sp.bone_rotations[HumanoidBone::LeftLowerArm.index()])
                    * Vec3::X;
                let r_fore = (sp.bone_rotations[HumanoidBone::RightUpperArm.index()]
                    * sp.bone_rotations[HumanoidBone::RightLowerArm.index()])
                    * Vec3::NEG_X;
                assert!(
                    l_fore.z > 0.70 && l_fore.x.abs() < 0.45,
                    "speaking left forearm should point forward in front of torso, got {l_fore:?}"
                );
                assert!(
                    r_fore.z > 0.70 && r_fore.x.abs() < 0.45,
                    "speaking right forearm should point forward in front of torso, got {r_fore:?}"
                );
            }
        }
    }

    #[test]
    fn listening_and_emotions_differentiate_posture_safely() {
        let cal = test_calibration();
        let mut engine = VrmPoseEngine::new();
        let dt = 1.0 / 60.0;

        let listening = AvatarPose {
            is_listening: true,
            ..Default::default()
        };
        let mut lp = NormalizedPose::default();
        for _ in 0..30 {
            lp = engine.evaluate(&listening, &cal, dt);
        }
        assert!(lp.bone_rotations[HumanoidBone::Spine.index()].is_finite());

        let happy_pose = AvatarPose {
            emotion_weights: EmotionWeights {
                happy: 0.9,
                excited: 0.6,
                ..Default::default()
            },
            ..Default::default()
        };
        let sad_pose = AvatarPose {
            emotion_weights: EmotionWeights {
                sad: 0.9,
                ..Default::default()
            },
            ..Default::default()
        };
        let hp = engine.evaluate(&happy_pose, &cal, 0.0);
        let sp = engine.evaluate(&sad_pose, &cal, 0.0);

        let h_spine_x = hp.bone_rotations[HumanoidBone::Spine.index()]
            .to_euler(glam::EulerRot::XYZ)
            .0;
        let s_spine_x = sp.bone_rotations[HumanoidBone::Spine.index()]
            .to_euler(glam::EulerRot::XYZ)
            .0;
        assert!(
            h_spine_x < s_spine_x,
            "expected happy chest lift ({h_spine_x}) < sad slump ({s_spine_x})"
        );
    }

    #[test]
    fn multi_frame_idle_is_smooth_finite_and_has_zero_expressions() {
        let cal = test_calibration();
        let mut engine = VrmPoseEngine::new();
        let dt = 1.0 / 60.0;

        let mut min_hips_x = f32::INFINITY;
        let mut max_hips_x = f32::NEG_INFINITY;
        for _ in 0..600 {
            let p = engine.evaluate(&AvatarPose::default(), &cal, dt);
            assert!(p.hips_translation.is_finite());
            min_hips_x = min_hips_x.min(p.hips_translation.x);
            max_hips_x = max_hips_x.max(p.hips_translation.x);
            for bone in HumanoidBone::ALL {
                let q = p.bone_rotations[bone.index()];
                assert!(q.is_finite() && q.is_normalized());
            }
            for &expr in &p.expressions {
                assert!(expr.is_finite() && expr >= 0.0);
            }
            // No phantom expressions when neutral & default
            assert_eq!(p.expression(ExpressionKey::Happy), 0.0);
            assert_eq!(p.expression(ExpressionKey::Blink), 0.0);
            assert_eq!(p.expression(ExpressionKey::BlinkLeft), 0.0);
        }
        assert!(
            (max_hips_x - min_hips_x) > 0.005,
            "expected continuous weight shift across 10s idle"
        );
    }

    fn make_test_vrma_clip(name: &str, duration_sec: f32, angle_z: f32) -> VrmaClip {
        use crate::avatar::vrma::{QuatTrack, VrmaBoneTrack, VrmaInterpolation};
        let q = Quat::from_rotation_z(angle_z);
        VrmaClip {
            name: name.to_string(),
            duration_sec,
            bone_mask: BoneMask::from_bone(HumanoidBone::RightUpperArm),
            bone_tracks: vec![VrmaBoneTrack {
                bone: HumanoidBone::RightUpperArm,
                rotation: QuatTrack {
                    times: vec![0.0, duration_sec],
                    values: vec![q.into(), q.into()],
                    interpolation: VrmaInterpolation::Linear,
                },
                parent_rest_world_rot: Quat::IDENTITY,
                node_rest_world_rot_inv: Quat::IDENTITY,
            }],
            hips_translation: None,
            expression_tracks: Vec::new(),
        }
    }

    #[test]
    fn mid_gesture_crossfade_has_bounded_per_frame_angular_delta() {
        use crate::avatar::state::{AvatarAnimator, AvatarEmotion, AvatarStateCommand};
        let cal = test_calibration();
        let mut anim = AvatarAnimator::with_seed(11);
        let mut engine = VrmPoseEngine::new();
        let dt = 1.0 / 60.0;

        anim.apply_command(AvatarStateCommand {
            emotion: AvatarEmotion::Neutral,
            gesture: AvatarGesture::Wave,
            ..Default::default()
        });
        let mut prev_pose = engine.evaluate(&anim.step(dt), &cal, dt);
        for _ in 0..25 {
            prev_pose = engine.evaluate(&anim.step(dt), &cal, dt);
        }

        // Interrupt Wave with Cheer mid-way
        anim.apply_command(AvatarStateCommand {
            emotion: AvatarEmotion::Neutral,
            gesture: AvatarGesture::Cheer,
            ..Default::default()
        });

        let arm_bones = [
            HumanoidBone::LeftUpperArm,
            HumanoidBone::LeftLowerArm,
            HumanoidBone::RightUpperArm,
            HumanoidBone::RightLowerArm,
        ];
        let mut max_delta = 0.0f32;
        for _ in 0..30 {
            let cur_pose = engine.evaluate(&anim.step(dt), &cal, dt);
            for bone in arm_bones {
                let d = prev_pose.bone_rotations[bone.index()]
                    .angle_between(cur_pose.bone_rotations[bone.index()]);
                max_delta = max_delta.max(d);
            }
            prev_pose = cur_pose;
        }
        assert!(
            max_delta < 0.35,
            "expected smooth crossfade without single-frame snap, max_delta={max_delta}"
        );
    }

    #[test]
    fn vrma_auto_override_plays_clip_and_preserves_unmasked_bones_and_lipsync() {
        use crate::avatar::lipsync::VowelWeights;
        use crate::avatar::vrma::{Vec3Track, VrmaExpressionTrack, VrmaInterpolation};
        let cal = test_calibration();
        let mut engine = VrmPoseEngine::new();
        let mut lib = VrmaLibrary::new();
        let mut clip = make_test_vrma_clip("wave", 1.0, -0.4);
        clip.expression_tracks.push(VrmaExpressionTrack {
            key: ExpressionKey::Happy,
            weight_track: Vec3Track {
                times: vec![0.0, 1.0],
                values: vec![Vec3::new(0.85, 0.0, 0.0), Vec3::new(0.85, 0.0, 0.0)],
                interpolation: VrmaInterpolation::Linear,
            },
        });
        lib.insert("wave", Arc::new(clip));
        engine.set_vrma_library(Arc::new(lib));

        let dt = 1.0 / 60.0;
        let base = engine.evaluate(&AvatarPose::default(), &cal, dt);
        let base_left_arm = base.bone_rotations[HumanoidBone::LeftUpperArm.index()];

        let wave_pose = AvatarPose {
            gesture: AvatarGesture::Wave,
            gesture_progress: 0.3,
            gesture_weight: 1.0,
            vowels: VowelWeights {
                aa: 0.85,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut mid = base;
        for _ in 0..20 {
            mid = engine.evaluate(&wave_pose, &cal, dt);
        }
        assert_eq!(engine.active_vrma_clip_name(), Some("wave"));
        // Unmasked left upper arm stays near natural standing pose
        assert!(
            mid.bone_rotations[HumanoidBone::LeftUpperArm.index()].angle_between(base_left_arm)
                < 0.15
        );
        // VRMA expression track (Happy) is preserved alongside live lip-sync (Aa)
        assert!(
            mid.expression(ExpressionKey::Happy) > 0.75,
            "expected VRMA Happy expression > 0.75, got {}",
            mid.expression(ExpressionKey::Happy)
        );
        assert!((mid.expression(ExpressionKey::Aa) - 0.85).abs() < 1e-4);
    }

    #[test]
    fn explicit_play_vrma_clip_is_not_clobbered_by_auto_gesture() {
        let cal = test_calibration();
        let mut engine = VrmPoseEngine::new();
        let mut lib = VrmaLibrary::new();
        lib.insert("custom_dance", Arc::new(make_test_vrma_clip("custom_dance", 1.2, 0.5)));
        lib.insert("wave", Arc::new(make_test_vrma_clip("wave", 1.0, -0.4)));
        engine.set_vrma_library(Arc::new(lib));

        assert!(engine.play_vrma_clip("custom_dance", false));
        let wave_pose = AvatarPose {
            gesture: AvatarGesture::Wave,
            gesture_progress: 0.3,
            gesture_weight: 1.0,
            ..Default::default()
        };
        let dt = 1.0 / 60.0;
        for _ in 0..15 {
            let _ = engine.evaluate(&wave_pose, &cal, dt);
        }
        assert_eq!(engine.active_vrma_clip_name(), Some("custom_dance"));
    }

    #[test]
    fn bow_and_cheer_shift_hips_translation_y() {
        let cal = test_calibration();
        let mut engine = VrmPoseEngine::new();
        let dt = 1.0 / 60.0;
        let baseline = engine.evaluate(&AvatarPose::default(), &cal, dt);

        let bow_pose = AvatarPose {
            gesture: AvatarGesture::Bow,
            gesture_progress: 0.5,
            gesture_weight: 1.0,
            ..Default::default()
        };
        let bow_eval = engine.evaluate(&bow_pose, &cal, 0.0);
        assert!(
            bow_eval.hips_translation.y < baseline.hips_translation.y - 0.01,
            "expected Bow to lower hips_translation.y: bow={} vs base={}",
            bow_eval.hips_translation.y,
            baseline.hips_translation.y
        );

        let cheer_pose = AvatarPose {
            gesture: AvatarGesture::Cheer,
            gesture_progress: 0.375, // sin(1.5*PI).abs() == 1.0 peak bounce
            gesture_weight: 1.0,
            ..Default::default()
        };
        let cheer_eval = engine.evaluate(&cheer_pose, &cal, 0.0);
        assert!(
            cheer_eval.hips_translation.y > baseline.hips_translation.y + 0.01,
            "expected Cheer to raise hips_translation.y: cheer={} vs base={}",
            cheer_eval.hips_translation.y,
            baseline.hips_translation.y
        );
    }

    #[test]
    fn explicit_play_vrma_clip_blends_and_unknown_clip_returns_false() {
        let cal = test_calibration();
        let mut engine = VrmPoseEngine::new();
        let mut lib = VrmaLibrary::new();
        lib.insert("custom_dance", Arc::new(make_test_vrma_clip("custom_dance", 0.6, 0.5)));
        engine.set_vrma_library(Arc::new(lib));

        assert!(!engine.play_vrma_clip("nonexistent", false));
        assert_eq!(engine.active_vrma_clip_name(), None);

        assert!(engine.play_vrma_clip("custom_dance", false));
        assert_eq!(engine.active_vrma_clip_name(), Some("custom_dance"));

        let dt = 1.0 / 60.0;
        for _ in 0..20 {
            let _ = engine.evaluate(&AvatarPose::default(), &cal, dt);
        }
        assert_eq!(engine.active_vrma_clip_name(), Some("custom_dance"));

        // Run past 0.6s duration so one-shot clip fades out and clears
        for _ in 0..30 {
            let _ = engine.evaluate(&AvatarPose::default(), &cal, dt);
        }
        assert_eq!(engine.active_vrma_clip_name(), None);
    }
}
