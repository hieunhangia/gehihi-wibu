use std::sync::Arc;

use glam::Quat;

use crate::avatar::humanoid::{BoneMask, ExpressionKey, HumanoidBone, NormalizedPose, RigCalibration};
use crate::avatar::state::{AvatarGesture, AvatarPose};
use crate::avatar::vrma::{REQUIRED_IDLE_CLIP, VrmaClip, VrmaLibrary};

const BASE_LOOP_CROSSFADE_SEC: f32 = 0.30;
const ACTION_FADE_IN_SEC: f32 = 0.18;
const ACTION_FADE_OUT_SEC: f32 = 0.22;
const MAX_ARM_CLEARANCE_DEG: f32 = 30.0;

#[derive(Debug, Clone)]
struct LoopVrmaSlot {
    key: &'static str,
    clip: Arc<VrmaClip>,
    elapsed: f32,
    weight: f32,
}

impl LoopVrmaSlot {
    fn new(key: &'static str, clip: Arc<VrmaClip>, initial_weight: f32) -> Self {
        Self {
            key,
            clip,
            elapsed: 0.0,
            weight: initial_weight.clamp(0.0, 1.0),
        }
    }
}

#[derive(Debug, Clone)]
struct ActionVrmaSlot {
    clip: Arc<VrmaClip>,
    elapsed: f32,
    looping: bool,
    weight: f32,
    fade_in_sec: f32,
    fade_out_sec: f32,
    fading_out: bool,
    is_explicit: bool,
}

impl ActionVrmaSlot {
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

/// Pure 2-layer VRMA-driven pose engine:
/// - Layer 1: 100% VRMA body loops (`idle`/`listening`/`thinking`/`speaking`) + action `.vrma` clips
///   + optional `GEHIHI_VRM_ARM_CLEARANCE` outward upper-arm offset.
/// - Layer 2: Real-time additive gaze, head/neck follow, jaw, blink, 5-vowel lip-sync, and facial emotions.
#[derive(Debug, Clone)]
pub struct VrmPoseEngine {
    vrma_library: Arc<VrmaLibrary>,
    base_loop: Option<LoopVrmaSlot>,
    prev_base_loop: Option<LoopVrmaSlot>,
    active_action: Option<ActionVrmaSlot>,
    prev_action: Option<ActionVrmaSlot>,
    last_triggered_gesture: AvatarGesture,
    arm_clearance_rad: f32,
}

impl Default for VrmPoseEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl VrmPoseEngine {
    pub fn new() -> Self {
        let deg = std::env::var("GEHIHI_VRM_ARM_CLEARANCE")
            .ok()
            .and_then(|s| s.trim().parse::<f32>().ok())
            .unwrap_or(0.0);
        Self::with_arm_clearance_deg(deg)
    }

    /// Creates a `VrmPoseEngine` with a deterministic outward upper-arm clearance angle (clamped `0..=30` deg).
    pub fn with_arm_clearance_deg(deg: f32) -> Self {
        let clamped_deg = if deg.is_finite() {
            deg.clamp(0.0, MAX_ARM_CLEARANCE_DEG)
        } else {
            0.0
        };
        Self {
            vrma_library: Arc::new(VrmaLibrary::new()),
            base_loop: None,
            prev_base_loop: None,
            active_action: None,
            prev_action: None,
            last_triggered_gesture: AvatarGesture::None,
            arm_clearance_rad: clamped_deg.to_radians(),
        }
    }

    pub fn set_vrma_library(&mut self, library: Arc<VrmaLibrary>) {
        self.vrma_library = library;
        self.prev_base_loop = None;
        self.base_loop = self
            .vrma_library
            .get(REQUIRED_IDLE_CLIP)
            .map(|clip| LoopVrmaSlot::new(REQUIRED_IDLE_CLIP, Arc::clone(clip), 1.0));
        self.active_action = None;
        self.prev_action = None;
        self.last_triggered_gesture = AvatarGesture::None;
    }

    pub fn has_required_idle_vrma(&self) -> bool {
        self.vrma_library.has_required_idle()
    }

    pub fn play_vrma_clip(&mut self, name: &str, looping: bool) -> bool {
        let Some(clip) = self.vrma_library.get(name) else {
            tracing::debug!(clip_name = name, "VRMA clip not found in library");
            return false;
        };
        self.start_action_clip(Arc::clone(clip), looping, true);
        true
    }

    pub fn stop_vrma_clip(&mut self) {
        if let Some(slot) = &mut self.active_action {
            slot.fading_out = true;
        }
    }

    pub fn active_vrma_clip_name(&self) -> Option<&str> {
        self.active_action
            .as_ref()
            .map(|slot| slot.clip.name.as_str())
    }

    pub fn active_base_loop_name(&self) -> Option<&str> {
        self.base_loop.as_ref().map(|slot| slot.key)
    }

    fn start_action_clip(&mut self, clip: Arc<VrmaClip>, looping: bool, is_explicit: bool) {
        if let Some(mut old) = self.active_action.take() {
            old.fading_out = true;
            self.prev_action = Some(old);
        }
        self.active_action = Some(ActionVrmaSlot::new(
            clip,
            looping,
            ACTION_FADE_IN_SEC,
            ACTION_FADE_OUT_SEC,
            is_explicit,
        ));
    }

    fn select_base_loop_key(&self, pose: &AvatarPose) -> &'static str {
        if pose.is_speaking && self.vrma_library.contains("speaking") {
            "speaking"
        } else if pose.is_thinking && self.vrma_library.contains("thinking") {
            "thinking"
        } else if pose.is_listening && self.vrma_library.contains("listening") {
            "listening"
        } else {
            REQUIRED_IDLE_CLIP
        }
    }

    fn step_base_loops(&mut self, pose: &AvatarPose, dt: f32) {
        let target_key = self.select_base_loop_key(pose);
        let needs_switch = self
            .base_loop
            .as_ref()
            .is_none_or(|slot| slot.key != target_key);

        if needs_switch && let Some(clip) = self.vrma_library.get(target_key) {
            if let Some(old) = self.base_loop.take() {
                self.prev_base_loop = Some(old);
                self.base_loop = Some(LoopVrmaSlot::new(target_key, Arc::clone(clip), 0.0));
            } else {
                self.base_loop = Some(LoopVrmaSlot::new(target_key, Arc::clone(clip), 1.0));
            }
        }

        if dt > 0.0 {
            if let Some(prev) = &mut self.prev_base_loop {
                prev.elapsed += dt;
                prev.weight = (prev.weight - dt / BASE_LOOP_CROSSFADE_SEC).max(0.0);
                if prev.weight <= 0.0 {
                    self.prev_base_loop = None;
                }
            }
            if let Some(base) = &mut self.base_loop {
                base.elapsed += dt;
                base.weight = (base.weight + dt / BASE_LOOP_CROSSFADE_SEC).min(1.0);
            }
        }
    }

    fn step_action_clips(&mut self, pose: &AvatarPose, dt: f32) {
        if pose.gesture != self.last_triggered_gesture {
            self.last_triggered_gesture = pose.gesture;
            let can_auto_trigger = self
                .active_action
                .as_ref()
                .is_none_or(|s| !s.is_explicit || s.fading_out);
            if can_auto_trigger
                && pose.gesture != AvatarGesture::None
                && let Some(clip) = self.vrma_library.get(pose.gesture.as_str())
            {
                self.start_action_clip(Arc::clone(clip), false, false);
            }
        }

        if let Some(slot) = &mut self.active_action
            && !slot.step(dt)
        {
            self.active_action = None;
        }
        if let Some(slot) = &mut self.prev_action
            && !slot.step(dt)
        {
            self.prev_action = None;
        }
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

        self.step_base_loops(pose, dt);
        self.step_action_clips(pose, dt);

        // Layer 1: 100% VRMA Body + VRMA Expressions
        let mut out = NormalizedPose::default();
        let mut vrma_expr = NormalizedPose::default();

        match (&self.prev_base_loop, &self.base_loop) {
            (Some(prev), Some(base)) if prev.weight > 0.001 => {
                let prev_s = prev.clip.sample(prev.elapsed, true, calibration.hips_rest_height);
                let base_s = base.clip.sample(base.elapsed, true, calibration.hips_rest_height);

                let shared_mask = prev_s.bone_mask.intersect(base_s.bone_mask);
                let prev_only_mask = BoneMask(prev_s.bone_mask.0 & !base_s.bone_mask.0);
                let base_only_mask = BoneMask(base_s.bone_mask.0 & !prev_s.bone_mask.0);

                if !shared_mask.is_empty() {
                    out.blend_override(&prev_s, 1.0, shared_mask);
                }
                if !prev_only_mask.is_empty() {
                    out.blend_override(&prev_s, prev.weight, prev_only_mask);
                }
                let denom = (prev.weight + base.weight).max(1e-5);
                let crossfade_t = (base.weight / denom).clamp(0.0, 1.0);
                if !shared_mask.is_empty() && crossfade_t > 0.001 {
                    out.blend_override(&base_s, crossfade_t, shared_mask);
                }
                if !base_only_mask.is_empty() && base.weight > 0.001 {
                    out.blend_override(&base_s, base.weight, base_only_mask);
                }

                vrma_expr.blend_expressions_max(&prev_s, prev.weight);
                vrma_expr.blend_expressions_max(&base_s, base.weight);
            }
            (Some(prev), None) if prev.weight > 0.001 => {
                let prev_s = prev.clip.sample(prev.elapsed, true, calibration.hips_rest_height);
                out.blend_override(&prev_s, prev.weight, prev_s.bone_mask);
                vrma_expr.blend_expressions_max(&prev_s, prev.weight);
            }
            (_, Some(base)) => {
                let base_s = base.clip.sample(base.elapsed, true, calibration.hips_rest_height);
                out.blend_override(&base_s, 1.0, base_s.bone_mask);
                if base.weight > 0.001 {
                    vrma_expr.blend_expressions_max(&base_s, base.weight);
                }
            }
            _ => {}
        }

        if let Some(prev_act) = &self.prev_action
            && prev_act.weight > 0.001
        {
            let sampled = prev_act.clip.sample(
                prev_act.elapsed,
                prev_act.looping,
                calibration.hips_rest_height,
            );
            out.blend_override(&sampled, prev_act.weight, sampled.bone_mask);
            vrma_expr.blend_expressions_max(&sampled, prev_act.weight);
        }

        if let Some(act) = &self.active_action
            && act.weight > 0.001
        {
            let sampled =
                act.clip
                    .sample(act.elapsed, act.looping, calibration.hips_rest_height);
            out.blend_override(&sampled, act.weight, sampled.bone_mask);
            vrma_expr.blend_expressions_max(&sampled, act.weight);
        }

        if self.arm_clearance_rad > 1e-4 {
            let mut clearance = NormalizedPose::default();
            clearance.set_bone(
                HumanoidBone::LeftUpperArm,
                Quat::from_rotation_z(self.arm_clearance_rad),
            );
            clearance.set_bone(
                HumanoidBone::RightUpperArm,
                Quat::from_rotation_z(-self.arm_clearance_rad),
            );
            out.blend_additive(
                &clearance,
                1.0,
                BoneMask::from_bone(HumanoidBone::LeftUpperArm)
                    .with(HumanoidBone::RightUpperArm),
            );
        }

        // Layer 2: Real-Time Reactive Gaze, Head/Neck Follow, Jaw, Blink, Lip-Sync & Emotions
        let head_yaw = finite_or(pose.head_yaw, 0.0).clamp(-1.5, 1.5);
        let head_pitch = finite_or(pose.head_pitch, 0.0).clamp(-1.5, 1.5);
        let head_roll = finite_or(pose.head_roll, 0.0).clamp(-1.5, 1.5);
        let eye_x = finite_or(pose.eye_x, 0.0).clamp(-1.0, 1.0);
        let eye_y = finite_or(pose.eye_y, 0.0).clamp(-1.0, 1.0);
        let mouth_open = sanitize_unit(pose.mouth_open);
        let blink = sanitize_unit(pose.blink);

        let has_eye_bones = calibration.bone_nodes[HumanoidBone::LeftEye.index()].is_some()
            || calibration.bone_nodes[HumanoidBone::RightEye.index()].is_some();

        {
            let mut gaze = NormalizedPose::default();
            gaze.set_bone(
                HumanoidBone::Neck,
                Quat::from_rotation_y(head_yaw * 0.35)
                    * Quat::from_rotation_x(-head_pitch * 0.35)
                    * Quat::from_rotation_z(-head_roll * 0.35),
            );
            gaze.set_bone(
                HumanoidBone::Head,
                Quat::from_rotation_y(head_yaw * 0.65)
                    * Quat::from_rotation_x(-head_pitch * 0.65)
                    * Quat::from_rotation_z(-head_roll * 0.65),
            );
            let eye_rot =
                Quat::from_rotation_y(eye_x * 0.24) * Quat::from_rotation_x(-eye_y * 0.16);
            gaze.set_bone(HumanoidBone::LeftEye, eye_rot);
            gaze.set_bone(HumanoidBone::RightEye, eye_rot);
            gaze.set_bone(HumanoidBone::Jaw, Quat::from_rotation_x(mouth_open * 0.14));

            out.blend_additive(
                &gaze,
                1.0,
                BoneMask::HEAD_NECK
                    .union(BoneMask::EYES)
                    .union(BoneMask::JAW),
            );
        }

        let w = &pose.emotion_weights;
        let surprised = sanitize_unit(w.surprised);
        let playful = sanitize_unit(w.playful);
        let confused = sanitize_unit(w.confused);
        let focused_w = sanitize_unit(w.focused);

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

        out.blend_expressions_max(&vrma_expr, 1.0);
        out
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

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::f32::consts::PI;

    use glam::Vec3;

    use super::*;
    use crate::avatar::lipsync::VowelWeights;
    use crate::avatar::vrm::{VrmNode, VrmVersion};
    use crate::avatar::vrma::{
        QuatTrack, Vec3Track, VrmaBoneTrack, VrmaExpressionTrack, VrmaInterpolation,
    };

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

    fn make_test_vrma_clip(
        name: &str,
        duration_sec: f32,
        bone: HumanoidBone,
        q0: Quat,
        q1: Quat,
    ) -> VrmaClip {
        VrmaClip {
            name: name.to_string(),
            duration_sec,
            bone_mask: BoneMask::from_bone(bone),
            bone_tracks: vec![VrmaBoneTrack {
                bone,
                rotation: QuatTrack {
                    times: vec![0.0, duration_sec],
                    values: vec![q0.into(), q1.into()],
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
    fn idle_vrma_starts_at_full_weight_on_frame_zero_and_loops() {
        let cal = test_calibration();
        let mut engine = VrmPoseEngine::new();
        assert!(!engine.has_required_idle_vrma());

        let mut lib = VrmaLibrary::new();
        let q0 = Quat::from_rotation_z(-1.35);
        let q1 = Quat::from_rotation_z(-1.15);
        lib.insert(
            "idle",
            Arc::new(make_test_vrma_clip(
                "idle",
                1.0,
                HumanoidBone::LeftUpperArm,
                q0,
                q1,
            )),
        );
        engine.set_vrma_library(Arc::new(lib));
        assert!(engine.has_required_idle_vrma());
        assert_eq!(engine.active_base_loop_name(), Some("idle"));

        // Frame 0 (dt = 0.0): must already be in full idle.vrma pose, not T-pose
        let f0 = engine.evaluate(&AvatarPose::default(), &cal, 0.0);
        assert!(
            f0.bone_rotations[HumanoidBone::LeftUpperArm.index()].abs_diff_eq(q0, 1e-4),
            "frame 0 must start at full idle.vrma pose without T-pose flash"
        );

        // Advance 0.5s -> halfway to q1
        for _ in 0..10 {
            let _ = engine.evaluate(&AvatarPose::default(), &cal, 0.05);
        }
        let f_mid = engine.evaluate(&AvatarPose::default(), &cal, 0.0);
        let expected_mid = q0.slerp(q1, 0.5);
        assert!(
            f_mid.bone_rotations[HumanoidBone::LeftUpperArm.index()]
                .abs_diff_eq(expected_mid, 1e-3)
        );

        // Advance another 0.5s -> wraps back to 0.0s (q0) cleanly
        for _ in 0..10 {
            let _ = engine.evaluate(&AvatarPose::default(), &cal, 0.05);
        }
        let f_wrap = engine.evaluate(&AvatarPose::default(), &cal, 0.0);
        assert!(
            f_wrap.bone_rotations[HumanoidBone::LeftUpperArm.index()].abs_diff_eq(q0, 1e-3)
        );
    }

    #[test]
    fn base_loop_crossfades_smoothly_and_falls_back_to_idle() {
        let cal = test_calibration();
        let mut engine = VrmPoseEngine::new();
        let mut lib = VrmaLibrary::new();

        let q_idle = Quat::from_rotation_z(-1.35);
        let q_speak = Quat::from_rotation_z(-0.55);
        lib.insert(
            "idle",
            Arc::new(make_test_vrma_clip(
                "idle",
                1.0,
                HumanoidBone::LeftUpperArm,
                q_idle,
                q_idle,
            )),
        );
        lib.insert(
            "speaking",
            Arc::new(make_test_vrma_clip(
                "speaking",
                1.0,
                HumanoidBone::LeftUpperArm,
                q_speak,
                q_speak,
            )),
        );
        engine.set_vrma_library(Arc::new(lib));

        // Thinking is absent -> must seamlessly remain on idle.vrma
        let thinking_pose = AvatarPose {
            is_thinking: true,
            ..Default::default()
        };
        let p_think = engine.evaluate(&thinking_pose, &cal, 1.0 / 60.0);
        assert_eq!(engine.active_base_loop_name(), Some("idle"));
        assert!(p_think.bone_rotations[HumanoidBone::LeftUpperArm.index()].abs_diff_eq(q_idle, 1e-4));

        // Switch to speaking -> smooth 0.30s crossfade
        let speaking_pose = AvatarPose {
            is_speaking: true,
            ..Default::default()
        };
        let mut prev_rot = p_think.bone_rotations[HumanoidBone::LeftUpperArm.index()];
        let mut max_step_delta = 0.0f32;
        for _ in 0..18 {
            let p = engine.evaluate(&speaking_pose, &cal, 1.0 / 60.0);
            let cur_rot = p.bone_rotations[HumanoidBone::LeftUpperArm.index()];
            max_step_delta = max_step_delta.max(prev_rot.angle_between(cur_rot));
            prev_rot = cur_rot;
        }
        assert_eq!(engine.active_base_loop_name(), Some("speaking"));
        assert!(
            max_step_delta < 0.08,
            "crossfade per-frame angular delta too large: {max_step_delta}"
        );
        // After 0.30s (18 frames at 60fps), should reach speaking pose
        assert!(
            prev_rot.abs_diff_eq(q_speak, 0.02),
            "expected speaking pose after 0.30s crossfade"
        );
    }

    #[test]
    fn explicit_play_vrma_clip_preserves_expressions_lipsync_gaze_and_fades_back() {
        let cal = test_calibration();
        let mut engine = VrmPoseEngine::new();
        let mut lib = VrmaLibrary::new();

        let q_idle_l = Quat::from_rotation_z(-1.35);
        let q_wave_r = Quat::from_rotation_z(0.60);
        lib.insert(
            "idle",
            Arc::new(make_test_vrma_clip(
                "idle",
                1.0,
                HumanoidBone::LeftUpperArm,
                q_idle_l,
                q_idle_l,
            )),
        );
        let mut wave_clip = make_test_vrma_clip(
            "wave",
            0.8,
            HumanoidBone::RightUpperArm,
            q_wave_r,
            q_wave_r,
        );
        wave_clip.expression_tracks.push(VrmaExpressionTrack {
            key: ExpressionKey::Happy,
            weight_track: Vec3Track {
                times: vec![0.0, 0.8],
                values: vec![Vec3::new(0.85, 0.0, 0.0), Vec3::new(0.85, 0.0, 0.0)],
                interpolation: VrmaInterpolation::Linear,
            },
        });
        lib.insert("wave", Arc::new(wave_clip));
        engine.set_vrma_library(Arc::new(lib));

        assert!(!engine.play_vrma_clip("nonexistent", false));
        assert!(engine.play_vrma_clip("wave", false));
        assert_eq!(engine.active_vrma_clip_name(), Some("wave"));

        let pose = AvatarPose {
            head_yaw: 0.4,
            eye_x: 0.5,
            vowels: VowelWeights {
                aa: 0.85,
                ..Default::default()
            },
            ..Default::default()
        };

        let dt = 1.0 / 60.0;
        let mut mid = NormalizedPose::default();
        for _ in 0..18 {
            mid = engine.evaluate(&pose, &cal, dt);
        }
        // Unmasked LeftUpperArm stays in idle.vrma pose
        assert!(mid.bone_rotations[HumanoidBone::LeftUpperArm.index()].abs_diff_eq(q_idle_l, 1e-4));
        // Masked RightUpperArm follows wave.vrma
        assert!(mid.bone_rotations[HumanoidBone::RightUpperArm.index()].abs_diff_eq(q_wave_r, 0.02));
        // VRMA expression + live lip-sync + additive gaze all preserved
        assert!(mid.expression(ExpressionKey::Happy) > 0.75);
        assert!((mid.expression(ExpressionKey::Aa) - 0.85).abs() < 1e-4);
        let (head_y, _, _) =
            mid.bone_rotations[HumanoidBone::Head.index()].to_euler(glam::EulerRot::YXZ);
        assert!(head_y > 0.20, "expected additive head yaw, got {head_y}");

        // Run past 0.8s duration -> action clears and returns to idle.vrma
        for _ in 0..35 {
            let _ = engine.evaluate(&pose, &cal, dt);
        }
        assert_eq!(engine.active_vrma_clip_name(), None);
        assert_eq!(engine.active_base_loop_name(), Some("idle"));
    }

    #[test]
    fn explicit_play_vrma_clip_is_not_clobbered_by_auto_gesture() {
        let cal = test_calibration();
        let mut engine = VrmPoseEngine::new();
        let mut lib = VrmaLibrary::new();
        lib.insert(
            "idle",
            Arc::new(make_test_vrma_clip(
                "idle",
                1.0,
                HumanoidBone::LeftUpperArm,
                Quat::IDENTITY,
                Quat::IDENTITY,
            )),
        );
        lib.insert(
            "custom_dance",
            Arc::new(make_test_vrma_clip(
                "custom_dance",
                1.2,
                HumanoidBone::RightUpperArm,
                Quat::from_rotation_z(0.5),
                Quat::from_rotation_z(0.5),
            )),
        );
        lib.insert(
            "wave",
            Arc::new(make_test_vrma_clip(
                "wave",
                1.0,
                HumanoidBone::RightUpperArm,
                Quat::from_rotation_z(-0.4),
                Quat::from_rotation_z(-0.4),
            )),
        );
        engine.set_vrma_library(Arc::new(lib));

        assert!(engine.play_vrma_clip("custom_dance", false));
        let wave_pose = AvatarPose {
            gesture: AvatarGesture::Wave,
            gesture_progress: 0.3,
            gesture_weight: 1.0,
            ..Default::default()
        };
        for _ in 0..15 {
            let _ = engine.evaluate(&wave_pose, &cal, 1.0 / 60.0);
        }
        assert_eq!(engine.active_vrma_clip_name(), Some("custom_dance"));
    }

    #[test]
    fn arm_clearance_applies_symmetric_outward_offset_and_clamps_bad_inputs() {
        let cal = test_calibration();
        let mut base_engine = VrmPoseEngine::with_arm_clearance_deg(0.0);
        let mut clear_engine = VrmPoseEngine::with_arm_clearance_deg(10.0);

        let mut lib = VrmaLibrary::new();
        lib.insert(
            "idle",
            Arc::new(make_test_vrma_clip(
                "idle",
                1.0,
                HumanoidBone::LeftUpperArm,
                Quat::from_rotation_z(-1.3),
                Quat::from_rotation_z(-1.3),
            )),
        );
        let lib = Arc::new(lib);
        base_engine.set_vrma_library(Arc::clone(&lib));
        clear_engine.set_vrma_library(lib);

        let p0 = base_engine.evaluate(&AvatarPose::default(), &cal, 0.0);
        let p1 = clear_engine.evaluate(&AvatarPose::default(), &cal, 0.0);

        let expected_rad = 10.0_f32.to_radians();
        let l0 = p0.bone_rotations[HumanoidBone::LeftUpperArm.index()];
        let l1 = p1.bone_rotations[HumanoidBone::LeftUpperArm.index()];
        let r0 = p0.bone_rotations[HumanoidBone::RightUpperArm.index()];
        let r1 = p1.bone_rotations[HumanoidBone::RightUpperArm.index()];

        assert!(l1.abs_diff_eq(Quat::from_rotation_z(expected_rad) * l0, 1e-4));
        assert!(r1.abs_diff_eq(Quat::from_rotation_z(-expected_rad) * r0, 1e-4));

        // Bad inputs clamp cleanly to [0, 30] deg
        let nan_engine = VrmPoseEngine::with_arm_clearance_deg(f32::NAN);
        assert_eq!(nan_engine.arm_clearance_rad, 0.0);

        let neg_engine = VrmPoseEngine::with_arm_clearance_deg(-5.0);
        assert_eq!(neg_engine.arm_clearance_rad, 0.0);

        let high_engine = VrmPoseEngine::with_arm_clearance_deg(90.0);
        assert!((high_engine.arm_clearance_rad - 30.0_f32.to_radians()).abs() < 1e-6);
        assert!(high_engine.arm_clearance_rad < PI);
    }

    #[test]
    fn zero_morph_churn_on_idle_frames_without_vrma_expression_tracks() {
        let cal = test_calibration();
        let mut engine = VrmPoseEngine::new();
        let mut lib = VrmaLibrary::new();
        lib.insert(
            "idle",
            Arc::new(make_test_vrma_clip(
                "idle",
                1.0,
                HumanoidBone::Hips,
                Quat::IDENTITY,
                Quat::IDENTITY,
            )),
        );
        engine.set_vrma_library(Arc::new(lib));

        for _ in 0..120 {
            let p = engine.evaluate(&AvatarPose::default(), &cal, 1.0 / 60.0);
            for &expr in &p.expressions {
                assert_eq!(expr, 0.0);
            }
        }
    }
}
