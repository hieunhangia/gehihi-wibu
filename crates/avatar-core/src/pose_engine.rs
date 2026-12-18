use std::sync::Arc;

use glam::{Quat, Vec3};

use crate::formats::vrma::{REQUIRED_IDLE_CLIP, VrmaClip, VrmaLibrary};
use crate::humanoid::{
    BoneMask, ExpressionKey, ExpressionOverrideType, HumanoidBone, NormalizedPose, RigCalibration,
};
use crate::state::{AvatarGesture, AvatarPose};

const BASE_LOOP_INERTIAL_HALFLIFE_SEC: f32 = 0.11;
const ACTION_INERTIAL_HALFLIFE_SEC: f32 = 0.085;
const MAX_INERTIAL_ANG_VEL: f32 = 10.0;
const MAX_INERTIAL_HIPS_VEL: f32 = 2.0;
const MAX_INERTIAL_EXPR_VEL: f32 = 6.0;
const MAX_ARM_CLEARANCE_DEG: f32 = 30.0;

#[derive(Debug, Clone)]
struct LoopVrmaSlot {
    key: &'static str,
    clip: Arc<VrmaClip>,
    elapsed: f32,
}

#[derive(Debug, Clone)]
struct ActionVrmaSlot {
    clip: Arc<VrmaClip>,
    elapsed: f32,
    looping: bool,
    is_explicit: bool,
}

#[derive(Debug, Clone)]
struct InertialState {
    active: bool,
    omega: f32,
    bone_offset: [Vec3; HumanoidBone::COUNT],
    bone_vel: [Vec3; HumanoidBone::COUNT],
    hips_offset: Vec3,
    hips_vel: Vec3,
    expr_offset: [f32; ExpressionKey::COUNT],
    expr_vel: [f32; ExpressionKey::COUNT],
    prev_visual: NormalizedPose,
    prev_visual_ang_vel: [Vec3; HumanoidBone::COUNT],
    prev_visual_hips_vel: Vec3,
    prev_visual_expr_vel: [f32; ExpressionKey::COUNT],
    has_prev_visual: bool,
}

impl Default for InertialState {
    fn default() -> Self {
        Self {
            active: false,
            omega: (2.0 * std::f32::consts::LN_2) / BASE_LOOP_INERTIAL_HALFLIFE_SEC,
            bone_offset: [Vec3::ZERO; HumanoidBone::COUNT],
            bone_vel: [Vec3::ZERO; HumanoidBone::COUNT],
            hips_offset: Vec3::ZERO,
            hips_vel: Vec3::ZERO,
            expr_offset: [0.0; ExpressionKey::COUNT],
            expr_vel: [0.0; ExpressionKey::COUNT],
            prev_visual: NormalizedPose::default(),
            prev_visual_ang_vel: [Vec3::ZERO; HumanoidBone::COUNT],
            prev_visual_hips_vel: Vec3::ZERO,
            prev_visual_expr_vel: [0.0; ExpressionKey::COUNT],
            has_prev_visual: false,
        }
    }
}

impl InertialState {
    fn reset(&mut self) {
        self.active = false;
        self.bone_offset.fill(Vec3::ZERO);
        self.bone_vel.fill(Vec3::ZERO);
        self.hips_offset = Vec3::ZERO;
        self.hips_vel = Vec3::ZERO;
        self.expr_offset.fill(0.0);
        self.expr_vel.fill(0.0);
        self.prev_visual = NormalizedPose::default();
        self.prev_visual_ang_vel.fill(Vec3::ZERO);
        self.prev_visual_hips_vel = Vec3::ZERO;
        self.prev_visual_expr_vel.fill(0.0);
        self.has_prev_visual = false;
    }

    fn trigger(&mut self, target: &NormalizedPose, halflife_sec: f32) {
        if !self.has_prev_visual {
            return;
        }
        self.omega = (2.0 * std::f32::consts::LN_2) / halflife_sec.max(0.02);

        for bone in HumanoidBone::ALL {
            let bi = bone.index();
            let q_prev = if self.prev_visual.bone_mask.contains(bone) {
                sanitize_quat(self.prev_visual.bone_rotations[bi])
            } else {
                Quat::IDENTITY
            };
            let q_targ = if target.bone_mask.contains(bone) {
                sanitize_quat(target.bone_rotations[bi])
            } else {
                Quat::IDENTITY
            };
            let mut dq = sanitize_quat(q_prev * q_targ.inverse());
            if dq.w < 0.0 {
                dq = -dq;
            }
            self.bone_offset[bi] = sanitize_vec3(dq.to_scaled_axis());
            self.bone_vel[bi] = clamp_vec3_len(self.prev_visual_ang_vel[bi], MAX_INERTIAL_ANG_VEL);
        }

        self.hips_offset = sanitize_vec3(self.prev_visual.hips_translation - target.hips_translation);
        self.hips_vel = clamp_vec3_len(self.prev_visual_hips_vel, MAX_INERTIAL_HIPS_VEL);

        for k in 0..ExpressionKey::COUNT {
            self.expr_offset[k] = finite_or(self.prev_visual.expressions[k] - target.expressions[k], 0.0);
            self.expr_vel[k] = finite_or(self.prev_visual_expr_vel[k], 0.0)
                .clamp(-MAX_INERTIAL_EXPR_VEL, MAX_INERTIAL_EXPR_VEL);
        }

        self.active = true;
    }

    fn step_and_apply(&mut self, target: &NormalizedPose, dt: f32) -> NormalizedPose {
        let dt = if dt.is_finite() && dt > 0.0 { dt } else { 0.0 };
        let mut visual = *target;

        if self.active {
            let omega = self.omega;
            let exp = (-omega * dt).exp();
            let mut still_active = false;

            for bone in HumanoidBone::ALL {
                let bi = bone.index();
                if dt > 0.0 {
                    let off = self.bone_offset[bi];
                    let vel = self.bone_vel[bi];
                    let j1 = vel + off * omega;
                    self.bone_offset[bi] = sanitize_vec3((off + j1 * dt) * exp);
                    self.bone_vel[bi] = sanitize_vec3((vel - j1 * (omega * dt)) * exp);
                }

                let off = self.bone_offset[bi];
                let vel = self.bone_vel[bi];
                if off.length_squared() > 1e-8 || vel.length_squared() > 1e-6 {
                    still_active = true;
                    let q_targ = if target.bone_mask.contains(bone) {
                        sanitize_quat(target.bone_rotations[bi])
                    } else {
                        Quat::IDENTITY
                    };
                    visual.set_bone(bone, sanitize_quat(Quat::from_scaled_axis(off) * q_targ));
                } else {
                    self.bone_offset[bi] = Vec3::ZERO;
                    self.bone_vel[bi] = Vec3::ZERO;
                }
            }

            if dt > 0.0 {
                let j1 = self.hips_vel + self.hips_offset * omega;
                self.hips_offset = sanitize_vec3((self.hips_offset + j1 * dt) * exp);
                self.hips_vel = sanitize_vec3((self.hips_vel - j1 * (omega * dt)) * exp);
            }
            if self.hips_offset.length_squared() > 1e-8 || self.hips_vel.length_squared() > 1e-6 {
                still_active = true;
                visual.hips_translation = sanitize_vec3(target.hips_translation + self.hips_offset);
            } else {
                self.hips_offset = Vec3::ZERO;
                self.hips_vel = Vec3::ZERO;
            }

            for k in 0..ExpressionKey::COUNT {
                if dt > 0.0 {
                    let j1 = self.expr_vel[k] + self.expr_offset[k] * omega;
                    self.expr_offset[k] = finite_or((self.expr_offset[k] + j1 * dt) * exp, 0.0);
                    self.expr_vel[k] =
                        finite_or((self.expr_vel[k] - j1 * (omega * dt)) * exp, 0.0);
                }
                if self.expr_offset[k].abs() > 1e-4 || self.expr_vel[k].abs() > 1e-3 {
                    still_active = true;
                    visual.expressions[k] =
                        finite_or(target.expressions[k] + self.expr_offset[k], 0.0).clamp(0.0, 1.0);
                } else {
                    self.expr_offset[k] = 0.0;
                    self.expr_vel[k] = 0.0;
                }
            }

            self.active = still_active;
        }

        if self.has_prev_visual && dt >= 1e-4 {
            let inv_dt = 1.0 / dt;
            for bone in HumanoidBone::ALL {
                let bi = bone.index();
                let q_prev = if self.prev_visual.bone_mask.contains(bone) {
                    sanitize_quat(self.prev_visual.bone_rotations[bi])
                } else {
                    Quat::IDENTITY
                };
                let q_cur = if visual.bone_mask.contains(bone) {
                    sanitize_quat(visual.bone_rotations[bi])
                } else {
                    Quat::IDENTITY
                };
                let mut dq = sanitize_quat(q_cur * q_prev.inverse());
                if dq.w < 0.0 {
                    dq = -dq;
                }
                self.prev_visual_ang_vel[bi] = clamp_vec3_len(
                    sanitize_vec3(dq.to_scaled_axis()) * inv_dt,
                    MAX_INERTIAL_ANG_VEL,
                );
            }

            self.prev_visual_hips_vel = clamp_vec3_len(
                sanitize_vec3(visual.hips_translation - self.prev_visual.hips_translation) * inv_dt,
                MAX_INERTIAL_HIPS_VEL,
            );

            for k in 0..ExpressionKey::COUNT {
                self.prev_visual_expr_vel[k] = finite_or(
                    (visual.expressions[k] - self.prev_visual.expressions[k]) * inv_dt,
                    0.0,
                )
                .clamp(-MAX_INERTIAL_EXPR_VEL, MAX_INERTIAL_EXPR_VEL);
            }
        }

        self.prev_visual = visual;
        self.has_prev_visual = true;
        visual
    }
}

/// Pure 2-layer VRMA-driven pose engine:
/// - Layer 1: 100% VRMA body loops (`idle`/`listening`/`thinking`/`speaking`) + action `.vrma` clips
///   + optional `GEHIHI_VRM_ARM_CLEARANCE` outward upper-arm offset, with critically-damped inertialization.
/// - Layer 2: Real-time additive gaze, head/neck follow, jaw, blink, 5-vowel lip-sync, and facial emotions.
#[derive(Debug, Clone)]
pub struct AvatarPoseEngine {
    vrma_library: Arc<VrmaLibrary>,
    base_loop: Option<LoopVrmaSlot>,
    active_action: Option<ActionVrmaSlot>,
    last_triggered_gesture: AvatarGesture,
    last_triggered_gesture_seq: u64,
    arm_clearance_rad: f32,
    inertial: InertialState,
    pending_transition_halflife: Option<f32>,
}

pub type VrmPoseEngine = AvatarPoseEngine;

impl Default for AvatarPoseEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl AvatarPoseEngine {
    pub fn new() -> Self {
        let deg = std::env::var("GEHIHI_VRM_ARM_CLEARANCE")
            .ok()
            .and_then(|s| s.trim().parse::<f32>().ok())
            .unwrap_or(0.0);
        Self::with_arm_clearance_deg(deg)
    }

    /// Creates an `AvatarPoseEngine` with a deterministic outward upper-arm clearance angle (clamped `0..=30` deg).
    pub fn with_arm_clearance_deg(deg: f32) -> Self {
        let clamped_deg = if deg.is_finite() {
            deg.clamp(0.0, MAX_ARM_CLEARANCE_DEG)
        } else {
            0.0
        };
        Self {
            vrma_library: Arc::new(VrmaLibrary::new()),
            base_loop: None,
            active_action: None,
            last_triggered_gesture: AvatarGesture::None,
            last_triggered_gesture_seq: 0,
            arm_clearance_rad: clamped_deg.to_radians(),
            inertial: InertialState::default(),
            pending_transition_halflife: None,
        }
    }

    fn queue_transition(&mut self, halflife_sec: f32) {
        self.pending_transition_halflife = Some(match self.pending_transition_halflife {
            Some(cur) => cur.min(halflife_sec),
            None => halflife_sec,
        });
    }

    pub fn set_vrma_library(&mut self, library: Arc<VrmaLibrary>) {
        self.vrma_library = library;
        self.inertial.reset();
        self.pending_transition_halflife = None;
        self.active_action = None;
        self.last_triggered_gesture = AvatarGesture::None;
        self.last_triggered_gesture_seq = 0;
        self.base_loop = self
            .vrma_library
            .get(REQUIRED_IDLE_CLIP)
            .map(|clip| LoopVrmaSlot {
                key: REQUIRED_IDLE_CLIP,
                clip: Arc::clone(clip),
                elapsed: 0.0,
            });
    }

    pub fn has_required_idle_vrma(&self) -> bool {
        self.vrma_library.has_required_idle()
    }

    pub fn play_vrma_clip(&mut self, name: &str, looping: bool) -> bool {
        let Some(clip) = self.vrma_library.get(name) else {
            tracing::debug!(clip_name = name, "VRMA clip not found in library");
            return false;
        };
        self.active_action = Some(ActionVrmaSlot {
            clip: Arc::clone(clip),
            elapsed: 0.0,
            looping,
            is_explicit: true,
        });
        self.queue_transition(ACTION_INERTIAL_HALFLIFE_SEC);
        true
    }

    pub fn stop_vrma_clip(&mut self) {
        if self.active_action.take().is_some() {
            self.queue_transition(ACTION_INERTIAL_HALFLIFE_SEC);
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

    pub fn is_busy_animating(&self) -> bool {
        self.active_action.is_some() || self.inertial.active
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

    fn step_base_loop(&mut self, pose: &AvatarPose, dt: f32) {
        let target_key = self.select_base_loop_key(pose);
        let needs_switch = self
            .base_loop
            .as_ref()
            .is_none_or(|slot| slot.key != target_key);

        if needs_switch {
            if let Some(clip) = self.vrma_library.get(target_key) {
                let had_base = self.base_loop.is_some();
                self.base_loop = Some(LoopVrmaSlot {
                    key: target_key,
                    clip: Arc::clone(clip),
                    elapsed: 0.0,
                });
                if had_base {
                    self.queue_transition(BASE_LOOP_INERTIAL_HALFLIFE_SEC);
                }
            }
        } else if dt > 0.0
            && let Some(slot) = &mut self.base_loop
        {
            slot.elapsed += dt;
        }
    }

    fn step_action_clip(&mut self, pose: &AvatarPose, dt: f32) {
        let gesture_triggered = if pose.gesture_seq != 0 {
            if pose.gesture_seq != self.last_triggered_gesture_seq {
                self.last_triggered_gesture_seq = pose.gesture_seq;
                self.last_triggered_gesture = pose.gesture;
                true
            } else {
                false
            }
        } else if pose.gesture != self.last_triggered_gesture {
            self.last_triggered_gesture = pose.gesture;
            true
        } else {
            false
        };

        if gesture_triggered {
            let can_auto_trigger = self
                .active_action
                .as_ref()
                .is_none_or(|s| !s.is_explicit);
            if can_auto_trigger
                && pose.gesture != AvatarGesture::None
                && let Some(clip) = self.vrma_library.get(pose.gesture.as_str())
            {
                self.active_action = Some(ActionVrmaSlot {
                    clip: Arc::clone(clip),
                    elapsed: 0.0,
                    looping: false,
                    is_explicit: false,
                });
                self.queue_transition(ACTION_INERTIAL_HALFLIFE_SEC);
            }
        }

        if let Some(slot) = &mut self.active_action {
            if dt > 0.0 {
                slot.elapsed += dt;
            }
            if !slot.looping && slot.elapsed >= slot.clip.duration_sec {
                self.active_action = None;
                self.queue_transition(ACTION_INERTIAL_HALFLIFE_SEC);
            }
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

        self.step_base_loop(pose, dt);
        self.step_action_clip(pose, dt);

        // Layer 1: 100% VRMA Body + VRMA Expressions
        let mut target_layer1 = NormalizedPose::default();

        if let Some(base) = &self.base_loop {
            let base_s = base
                .clip
                .sample_looping_smooth(base.elapsed, calibration.hips_rest_height);
            target_layer1.blend_override(&base_s, 1.0, base_s.bone_mask);
            if base.clip.hips_translation.is_some() {
                target_layer1.hips_translation = base_s.hips_translation;
            }
            target_layer1.blend_expressions_override(&base_s, 1.0);
        }

        if let Some(act) = &self.active_action {
            let act_s = if act.looping {
                act.clip
                    .sample_looping_smooth(act.elapsed, calibration.hips_rest_height)
            } else {
                act.clip
                    .sample(act.elapsed, false, calibration.hips_rest_height)
            };
            target_layer1.blend_override(&act_s, 1.0, act_s.bone_mask);
            if act.clip.hips_translation.is_some() {
                target_layer1.hips_translation = act_s.hips_translation;
            }
            target_layer1.blend_expressions_max(&act_s, 1.0);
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
            target_layer1.blend_additive(
                &clearance,
                1.0,
                BoneMask::from_bone(HumanoidBone::LeftUpperArm)
                    .with(HumanoidBone::RightUpperArm),
            );
        }

        if let Some(halflife) = self.pending_transition_halflife.take() {
            self.inertial.trigger(&target_layer1, halflife);
        }

        let mut out = self.inertial.step_and_apply(&target_layer1, dt);
        let vrma_expr_arr = out.expressions;

        // Layer 2: Real-Time Reactive Gaze, Head/Neck Follow, Jaw, Blink, Lip-Sync & Emotions
        let action_drives_head_or_neck = self.active_action.as_ref().is_some_and(|slot| {
            slot.clip
                .bone_tracks
                .iter()
                .any(|bt| bt.bone == HumanoidBone::Head || bt.bone == HumanoidBone::Neck)
        });
        let (head_yaw, head_pitch, head_roll) = if action_drives_head_or_neck {
            (
                (finite_or(pose.head_yaw, 0.0) - finite_or(pose.gesture_head_yaw, 0.0))
                    .clamp(-1.5, 1.5)
                    * 0.25,
                (finite_or(pose.head_pitch, 0.0) - finite_or(pose.gesture_head_pitch, 0.0))
                    .clamp(-1.5, 1.5)
                    * 0.25,
                (finite_or(pose.head_roll, 0.0) - finite_or(pose.gesture_head_roll, 0.0))
                    .clamp(-1.5, 1.5)
                    * 0.25,
            )
        } else {
            (
                finite_or(pose.head_yaw, 0.0).clamp(-1.5, 1.5),
                finite_or(pose.head_pitch, 0.0).clamp(-1.5, 1.5),
                finite_or(pose.head_roll, 0.0).clamp(-1.5, 1.5),
            )
        };
        let eye_x = finite_or(pose.eye_x, 0.0).clamp(-1.0, 1.0);
        let eye_y = finite_or(pose.eye_y, 0.0).clamp(-1.0, 1.0);
        let mouth_open = sanitize_unit(pose.mouth_open);
        let blink = sanitize_unit(pose.blink);

        let has_eye_bones = calibration.bone_nodes[HumanoidBone::LeftEye.index()].is_some()
            || calibration.bone_nodes[HumanoidBone::RightEye.index()].is_some();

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
        out.set_expression(ExpressionKey::Relaxed, playful * 0.45);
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

        for k in 0..ExpressionKey::COUNT {
            let mut val = out.expressions[k].max(vrma_expr_arr[k]).clamp(0.0, 1.0);
            if calibration.expression_meta[k].is_binary {
                val = if val >= 0.5 { 1.0 } else { 0.0 };
            }
            out.expressions[k] = val;
        }

        let mut blink_mult = 1.0_f32;
        let mut mouth_mult = 1.0_f32;
        let mut look_at_mult = 1.0_f32;
        for k in 0..ExpressionKey::COUNT {
            let weight = out.expressions[k];
            if weight <= 1e-3 {
                continue;
            }
            let meta = calibration.expression_meta[k];
            let apply_override = |mult: &mut f32, ov: ExpressionOverrideType| match ov {
                ExpressionOverrideType::None => {}
                ExpressionOverrideType::Block => {
                    *mult = (*mult).min((1.0 - weight).clamp(0.0, 1.0));
                }
                ExpressionOverrideType::Blend => {
                    *mult *= (1.0 - 0.5 * weight).clamp(0.0, 1.0);
                }
            };
            apply_override(&mut blink_mult, meta.override_blink);
            apply_override(&mut mouth_mult, meta.override_mouth);
            apply_override(&mut look_at_mult, meta.override_look_at);
        }

        for key in [
            ExpressionKey::Blink,
            ExpressionKey::BlinkLeft,
            ExpressionKey::BlinkRight,
        ] {
            out.expressions[key.index()] *= blink_mult;
        }
        for key in [
            ExpressionKey::Aa,
            ExpressionKey::Ih,
            ExpressionKey::Ou,
            ExpressionKey::Ee,
            ExpressionKey::Oh,
        ] {
            out.expressions[key.index()] *= mouth_mult;
        }
        if !has_eye_bones {
            for key in [
                ExpressionKey::LookUp,
                ExpressionKey::LookDown,
                ExpressionKey::LookLeft,
                ExpressionKey::LookRight,
            ] {
                out.expressions[key.index()] *= look_at_mult;
            }
        }

        let has_neck_bone = calibration.bone_nodes[HumanoidBone::Neck.index()].is_some();
        let (neck_share, head_share) = if has_neck_bone {
            (0.35, 0.65)
        } else {
            (0.0, 1.0)
        };
        let torso_follow_bone = if calibration.bone_nodes[HumanoidBone::UpperChest.index()].is_some()
        {
            Some(HumanoidBone::UpperChest)
        } else if calibration.bone_nodes[HumanoidBone::Chest.index()].is_some() {
            Some(HumanoidBone::Chest)
        } else {
            None
        };

        {
            let mut gaze = NormalizedPose::default();
            let mut gaze_mask = BoneMask::from_bone(HumanoidBone::Head)
                .union(BoneMask::EYES)
                .union(BoneMask::JAW);

            if let Some(torso_bone) = torso_follow_bone {
                gaze.set_bone(
                    torso_bone,
                    Quat::from_rotation_y(head_yaw * 0.15)
                        * Quat::from_rotation_x(-head_pitch * 0.10),
                );
                gaze_mask = gaze_mask.with(torso_bone);
            }
            if has_neck_bone {
                gaze.set_bone(
                    HumanoidBone::Neck,
                    Quat::from_rotation_y(head_yaw * neck_share)
                        * Quat::from_rotation_x(-head_pitch * neck_share)
                        * Quat::from_rotation_z(-head_roll * neck_share),
                );
                gaze_mask = gaze_mask.with(HumanoidBone::Neck);
            }
            gaze.set_bone(
                HumanoidBone::Head,
                Quat::from_rotation_y(head_yaw * head_share)
                    * Quat::from_rotation_x(-head_pitch * head_share)
                    * Quat::from_rotation_z(-head_roll * head_share),
            );

            let eye_x_eff = eye_x * look_at_mult;
            let eye_y_eff = eye_y * look_at_mult;
            let look_at = &calibration.look_at;
            let v_limit = if eye_y_eff >= 0.0 {
                look_at.vertical_up_rad
            } else {
                look_at.vertical_down_rad
            };
            let left_h_limit = if eye_x_eff >= 0.0 {
                look_at.horizontal_inner_rad
            } else {
                look_at.horizontal_outer_rad
            };
            let right_h_limit = if eye_x_eff >= 0.0 {
                look_at.horizontal_outer_rad
            } else {
                look_at.horizontal_inner_rad
            };
            let pitch_rot = Quat::from_rotation_x(-eye_y_eff * v_limit);
            gaze.set_bone(
                HumanoidBone::LeftEye,
                Quat::from_rotation_y(eye_x_eff * left_h_limit) * pitch_rot,
            );
            gaze.set_bone(
                HumanoidBone::RightEye,
                Quat::from_rotation_y(eye_x_eff * right_h_limit) * pitch_rot,
            );
            gaze.set_bone(
                HumanoidBone::Jaw,
                Quat::from_rotation_x(mouth_open * mouth_mult * 0.14),
            );

            out.blend_additive(&gaze, 1.0, gaze_mask);
        }

        out
    }
}

#[inline]
fn sanitize_quat(q: Quat) -> Quat {
    if q.is_finite() && q.length_squared() > 1e-8 {
        q.normalize()
    } else {
        Quat::IDENTITY
    }
}

#[inline]
fn sanitize_vec3(v: Vec3) -> Vec3 {
    if v.is_finite() { v } else { Vec3::ZERO }
}

#[inline]
fn clamp_vec3_len(v: Vec3, max_len: f32) -> Vec3 {
    let v = sanitize_vec3(v);
    let len_sq = v.length_squared();
    if len_sq > max_len * max_len {
        v * (max_len / len_sq.sqrt())
    } else {
        v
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
    use crate::formats::vrma::{
        QuatTrack, Vec3Track, VrmaBoneTrack, VrmaExpressionTrack, VrmaInterpolation,
    };
    use crate::lipsync::VowelWeights;
    use crate::model::AvatarNode;

    fn test_calibration() -> RigCalibration {
        let mut nodes = Vec::new();
        for i in 0..HumanoidBone::COUNT {
            nodes.push(AvatarNode {
                parent: if i == 0 { None } else { Some(0) },
                translation: Vec3::new(0.0, 0.85, 0.0),
                ..Default::default()
            });
        }
        let topo: Vec<usize> = (0..nodes.len()).collect();
        let mut humanoid = HashMap::new();
        for (i, &bone) in HumanoidBone::ALL.iter().enumerate() {
            humanoid.insert(bone, i);
        }
        RigCalibration::build(Quat::IDENTITY, &nodes, &topo, &humanoid)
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
            loop_seam_blend_sec: 0.0,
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
        let mut engine = AvatarPoseEngine::new();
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
        let mut engine = AvatarPoseEngine::new();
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

        // Switch to speaking -> smooth critically-damped inertial transition
        let speaking_pose = AvatarPose {
            is_speaking: true,
            ..Default::default()
        };
        let mut prev_rot = p_think.bone_rotations[HumanoidBone::LeftUpperArm.index()];
        let mut max_step_delta = 0.0f32;
        for _ in 0..28 {
            let p = engine.evaluate(&speaking_pose, &cal, 1.0 / 60.0);
            let cur_rot = p.bone_rotations[HumanoidBone::LeftUpperArm.index()];
            max_step_delta = max_step_delta.max(prev_rot.angle_between(cur_rot));
            prev_rot = cur_rot;
        }
        assert_eq!(engine.active_base_loop_name(), Some("speaking"));
        assert!(
            max_step_delta < 0.08,
            "inertial transition per-frame angular delta too large: {max_step_delta}"
        );
        assert!(
            prev_rot.abs_diff_eq(q_speak, 0.02),
            "expected speaking pose after inertial transition"
        );

        // Switch back to idle -> smooth C1 return
        let idle_pose = AvatarPose::default();
        let mut max_return_delta = 0.0f32;
        for _ in 0..28 {
            let p = engine.evaluate(&idle_pose, &cal, 1.0 / 60.0);
            let cur_rot = p.bone_rotations[HumanoidBone::LeftUpperArm.index()];
            max_return_delta = max_return_delta.max(prev_rot.angle_between(cur_rot));
            prev_rot = cur_rot;
        }
        assert_eq!(engine.active_base_loop_name(), Some("idle"));
        assert!(
            max_return_delta < 0.08,
            "return per-frame angular delta too large: {max_return_delta}"
        );
        assert!(
            prev_rot.abs_diff_eq(q_idle, 0.02),
            "expected idle pose after return transition"
        );
    }

    #[test]
    fn explicit_play_vrma_clip_preserves_expressions_lipsync_gaze_and_fades_back() {
        let cal = test_calibration();
        let mut engine = AvatarPoseEngine::new();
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
        let mut engine = AvatarPoseEngine::new();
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
        let mut base_engine = AvatarPoseEngine::with_arm_clearance_deg(0.0);
        let mut clear_engine = AvatarPoseEngine::with_arm_clearance_deg(10.0);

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
        let nan_engine = AvatarPoseEngine::with_arm_clearance_deg(f32::NAN);
        assert_eq!(nan_engine.arm_clearance_rad, 0.0);

        let neg_engine = AvatarPoseEngine::with_arm_clearance_deg(-5.0);
        assert_eq!(neg_engine.arm_clearance_rad, 0.0);

        let high_engine = AvatarPoseEngine::with_arm_clearance_deg(90.0);
        assert!((high_engine.arm_clearance_rad - 30.0_f32.to_radians()).abs() < 1e-6);
        assert!(high_engine.arm_clearance_rad < PI);
    }

    #[test]
    fn zero_morph_churn_on_idle_frames_without_vrma_expression_tracks() {
        let cal = test_calibration();
        let mut engine = AvatarPoseEngine::new();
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

    #[test]
    fn non_seamless_idle_vrma_starts_at_full_weight_and_loops_without_snap() {
        let cal = test_calibration();
        let mut engine = AvatarPoseEngine::new();
        let mut lib = VrmaLibrary::new();

        let q0 = Quat::from_rotation_z(-1.4);
        let q1 = Quat::from_rotation_z(-0.5);
        let idle = make_test_vrma_clip("idle", 1.0, HumanoidBone::LeftUpperArm, q0, q1)
            .with_auto_loop_seam();
        assert!(idle.loop_seam_blend_sec > 0.15);
        lib.insert("idle", Arc::new(idle));
        engine.set_vrma_library(Arc::new(lib));

        let f0 = engine.evaluate(&AvatarPose::default(), &cal, 0.0);
        assert!(
            f0.bone_rotations[HumanoidBone::LeftUpperArm.index()].abs_diff_eq(q0, 1e-4),
            "non-seamless idle must still start at full q0 on frame 0"
        );

        let dt = 1.0 / 60.0;
        let mut prev = f0.bone_rotations[HumanoidBone::LeftUpperArm.index()];
        let mut max_delta = 0.0f32;
        for _ in 0..180 {
            let p = engine.evaluate(&AvatarPose::default(), &cal, dt);
            let cur = p.bone_rotations[HumanoidBone::LeftUpperArm.index()];
            max_delta = max_delta.max(prev.angle_between(cur));
            prev = cur;
        }
        assert!(
            max_delta < 0.08,
            "non-seamless idle loop produced snap: max_delta={max_delta}"
        );
    }

    #[test]
    fn rapid_multi_interrupt_stress_test_is_c1_continuous_without_snap_or_tpose_dip() {
        let cal = test_calibration();
        let mut engine = AvatarPoseEngine::new();
        let mut lib = VrmaLibrary::new();

        let q_idle_l = Quat::from_rotation_z(-1.35);
        let q_idle_r = Quat::from_rotation_z(1.35);
        let q_a = Quat::from_rotation_z(0.45);
        let q_b = Quat::from_rotation_y(0.80) * Quat::from_rotation_z(0.45);
        let q_c = Quat::from_rotation_z(0.95);

        let mut idle_clip = make_test_vrma_clip(
            "idle",
            1.0,
            HumanoidBone::LeftUpperArm,
            q_idle_l,
            q_idle_l,
        );
        idle_clip.bone_mask = idle_clip.bone_mask.with(HumanoidBone::RightUpperArm);
        idle_clip.bone_tracks.push(VrmaBoneTrack {
            bone: HumanoidBone::RightUpperArm,
            rotation: QuatTrack {
                times: vec![0.0, 1.0],
                values: vec![q_idle_r.into(), q_idle_r.into()],
                interpolation: VrmaInterpolation::Linear,
            },
            parent_rest_world_rot: Quat::IDENTITY,
            node_rest_world_rot_inv: Quat::IDENTITY,
        });
        lib.insert("idle", Arc::new(idle_clip));
        lib.insert(
            "action_a",
            Arc::new(make_test_vrma_clip(
                "action_a",
                0.8,
                HumanoidBone::RightUpperArm,
                q_a,
                q_a,
            )),
        );
        lib.insert(
            "action_b",
            Arc::new(make_test_vrma_clip(
                "action_b",
                0.8,
                HumanoidBone::RightUpperArm,
                q_b,
                q_b,
            )),
        );
        lib.insert(
            "action_c",
            Arc::new(make_test_vrma_clip(
                "action_c",
                0.35,
                HumanoidBone::RightUpperArm,
                q_c,
                q_c,
            )),
        );
        engine.set_vrma_library(Arc::new(lib));

        let dt = 1.0 / 60.0;
        let pose = AvatarPose::default();
        let mut prev = engine.evaluate(&pose, &cal, dt);
        let mut max_delta_all_bones = 0.0f32;

        let mut step_and_check = |eng: &mut AvatarPoseEngine, frames: usize, check_no_tpose: bool| {
            for _ in 0..frames {
                let cur = eng.evaluate(&pose, &cal, dt);
                for bone in HumanoidBone::ALL {
                    let bi = bone.index();
                    let d = prev.bone_rotations[bi].angle_between(cur.bone_rotations[bi]);
                    assert!(d.is_finite());
                    max_delta_all_bones = max_delta_all_bones.max(d);
                }
                // LeftUpperArm must remain steady in idle without dipping toward T-pose
                assert!(
                    cur.bone_rotations[HumanoidBone::LeftUpperArm.index()]
                        .abs_diff_eq(q_idle_l, 1e-4)
                );
                if check_no_tpose {
                    let r_angle_from_tpose = cur.bone_rotations[HumanoidBone::RightUpperArm.index()]
                        .angle_between(Quat::IDENTITY);
                    assert!(
                        r_angle_from_tpose > 0.25,
                        "RightUpperArm dipped toward T-pose during interrupt: {r_angle_from_tpose}"
                    );
                }
                prev = cur;
            }
        };

        // idle -> action_a (6 frames) -> action_b (5 frames) -> action_c (finish + settle to idle)
        assert!(engine.play_vrma_clip("action_a", false));
        step_and_check(&mut engine, 6, true);
        assert!(engine.play_vrma_clip("action_b", false));
        step_and_check(&mut engine, 5, true);
        assert!(engine.play_vrma_clip("action_c", false));
        step_and_check(&mut engine, 25, false);
        step_and_check(&mut engine, 40, false);

        assert_eq!(engine.active_vrma_clip_name(), None);
        assert!(
            max_delta_all_bones < 0.18,
            "rapid multi-interrupt produced angular snap: {max_delta_all_bones}"
        );
        assert!(
            prev.bone_rotations[HumanoidBone::RightUpperArm.index()]
                .abs_diff_eq(q_idle_r, 0.02),
            "expected RightUpperArm to settle back to idle rest"
        );
    }

    #[test]
    fn mismatched_bone_mask_glides_finger_smoothly_back_to_rest() {
        let cal = test_calibration();
        let mut engine = AvatarPoseEngine::new();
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
        let q_finger = Quat::from_rotation_z(0.85);
        lib.insert(
            "point",
            Arc::new(make_test_vrma_clip(
                "point",
                0.25,
                HumanoidBone::RightIndexProximal,
                q_finger,
                q_finger,
            )),
        );
        engine.set_vrma_library(Arc::new(lib));

        let dt = 1.0 / 60.0;
        let pose = AvatarPose::default();
        let _ = engine.evaluate(&pose, &cal, dt);
        assert!(engine.play_vrma_clip("point", false));

        // Run past 0.25s so action finishes (inertializes toward Quat::IDENTITY)
        let mut prev_rot = Quat::IDENTITY;
        for _ in 0..14 {
            let p = engine.evaluate(&pose, &cal, dt);
            prev_rot = p.bone_rotations[HumanoidBone::RightIndexProximal.index()];
        }
        assert!(prev_rot.angle_between(q_finger) < 0.25);

        // Next frame finishes action -> must NOT snap to IDENTITY in 1 frame
        let first_return = engine.evaluate(&pose, &cal, dt);
        assert_eq!(engine.active_vrma_clip_name(), None);
        let r_first = first_return.bone_rotations[HumanoidBone::RightIndexProximal.index()];
        assert!(
            r_first.angle_between(Quat::IDENTITY) > 0.4,
            "finger snapped back to rest in 1 frame instead of gliding: {r_first:?}"
        );
        assert!(prev_rot.angle_between(r_first) < 0.10);

        // Continue stepping -> smoothly settles to Quat::IDENTITY
        let mut prev = r_first;
        let mut max_return_delta = 0.0f32;
        for _ in 0..35 {
            let p = engine.evaluate(&pose, &cal, dt);
            let cur = p.bone_rotations[HumanoidBone::RightIndexProximal.index()];
            max_return_delta = max_return_delta.max(prev.angle_between(cur));
            prev = cur;
        }
        assert!(max_return_delta < 0.12);
        assert!(prev.abs_diff_eq(Quat::IDENTITY, 0.02));
    }

    #[test]
    fn explicit_stop_vrma_clip_glides_smoothly_back_to_idle_and_handles_bad_dt() {
        let cal = test_calibration();
        let mut engine = AvatarPoseEngine::new();
        let mut lib = VrmaLibrary::new();

        let q_idle = Quat::from_rotation_z(-1.3);
        let q_pose = Quat::from_rotation_z(0.5);
        lib.insert(
            "idle",
            Arc::new(make_test_vrma_clip(
                "idle",
                1.0,
                HumanoidBone::RightUpperArm,
                q_idle,
                q_idle,
            )),
        );
        let mut cheer = make_test_vrma_clip(
            "cheer",
            2.0,
            HumanoidBone::RightUpperArm,
            q_pose,
            q_pose,
        );
        cheer.expression_tracks.push(VrmaExpressionTrack {
            key: ExpressionKey::Happy,
            weight_track: Vec3Track {
                times: vec![0.0, 2.0],
                values: vec![Vec3::new(0.8, 0.0, 0.0), Vec3::new(0.8, 0.0, 0.0)],
                interpolation: VrmaInterpolation::Linear,
            },
        });
        lib.insert("cheer", Arc::new(cheer));
        engine.set_vrma_library(Arc::new(lib));

        let dt = 1.0 / 60.0;
        let pose = AvatarPose::default();
        let _ = engine.evaluate(&pose, &cal, dt);
        assert!(engine.play_vrma_clip("cheer", true));

        for _ in 0..25 {
            let _ = engine.evaluate(&pose, &cal, dt);
        }
        let before_stop = engine.evaluate(&pose, &cal, dt);
        assert!(before_stop.bone_rotations[HumanoidBone::RightUpperArm.index()].abs_diff_eq(q_pose, 0.03));
        assert!(before_stop.expression(ExpressionKey::Happy) > 0.70);

        // Stop explicit looping action -> must glide smoothly back to idle, not snap
        engine.stop_vrma_clip();
        assert_eq!(engine.active_vrma_clip_name(), None);

        let after_stop_1 = engine.evaluate(&pose, &cal, dt);
        let first_step = before_stop.bone_rotations[HumanoidBone::RightUpperArm.index()]
            .angle_between(after_stop_1.bone_rotations[HumanoidBone::RightUpperArm.index()]);
        assert!(
            first_step < 0.08,
            "stop_vrma_clip snapped on first frame: {first_step}"
        );
        assert!(
            after_stop_1.expression(ExpressionKey::Happy) > 0.60,
            "expression should decay smoothly after stop_vrma_clip"
        );

        // Non-finite and zero dt must keep offsets intact and produce finite output
        for bad_dt in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            let frozen = engine.evaluate(&pose, &cal, bad_dt);
            for bone in HumanoidBone::ALL {
                assert!(frozen.bone_rotations[bone.index()].is_finite());
            }
            assert!(frozen.hips_translation.is_finite());
            assert!(frozen.expressions.iter().all(|e| e.is_finite()));
            assert!(
                frozen.bone_rotations[HumanoidBone::RightUpperArm.index()]
                    .abs_diff_eq(after_stop_1.bone_rotations[HumanoidBone::RightUpperArm.index()], 1e-6)
            );
        }

        // Advance to settle back to idle
        let mut prev = after_stop_1.bone_rotations[HumanoidBone::RightUpperArm.index()];
        let mut max_delta = 0.0f32;
        for _ in 0..40 {
            let p = engine.evaluate(&pose, &cal, dt);
            let cur = p.bone_rotations[HumanoidBone::RightUpperArm.index()];
            max_delta = max_delta.max(prev.angle_between(cur));
            prev = cur;
        }
        assert!(max_delta < 0.18, "unexpectedly large per-frame delta: {max_delta}");
        assert!(prev.abs_diff_eq(q_idle, 0.02));
    }

    #[test]
    fn gaze_transfers_full_rotation_to_head_when_neck_missing_and_applies_torso_follow() {
        let mut cal_no_neck = test_calibration();
        cal_no_neck.bone_nodes[HumanoidBone::Neck.index()] = None;
        cal_no_neck.bone_nodes[HumanoidBone::UpperChest.index()] = None;

        let mut engine = AvatarPoseEngine::new();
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

        let pose = AvatarPose {
            head_yaw: 0.6,
            head_pitch: 0.4,
            head_roll: -0.1,
            ..Default::default()
        };

        // Without Neck and UpperChest: Head receives 100%, Chest receives torso follow (0.15 yaw, 0.10 pitch)
        let out_no_neck = engine.evaluate(&pose, &cal_no_neck, 1.0 / 60.0);
        let expected_head = Quat::from_rotation_y(0.6)
            * Quat::from_rotation_x(-0.4)
            * Quat::from_rotation_z(0.1);
        assert!(
            out_no_neck.bone_rotations[HumanoidBone::Head.index()].abs_diff_eq(expected_head, 1e-4),
            "expected Head to receive 100% gaze rotation when Neck is absent"
        );
        let expected_chest =
            Quat::from_rotation_y(0.6 * 0.15) * Quat::from_rotation_x(-0.4 * 0.10);
        assert!(
            out_no_neck.bone_rotations[HumanoidBone::Chest.index()]
                .abs_diff_eq(expected_chest, 1e-4),
            "expected Chest fallback to receive subtle torso follow"
        );

        // With UpperChest present: UpperChest receives torso follow instead of Chest
        let cal_full = test_calibration();
        let out_full = engine.evaluate(&pose, &cal_full, 1.0 / 60.0);
        assert!(
            out_full.bone_rotations[HumanoidBone::UpperChest.index()]
                .abs_diff_eq(expected_chest, 1e-4),
            "expected UpperChest to receive subtle torso follow"
        );
        assert!(
            out_full.bone_rotations[HumanoidBone::Chest.index()].abs_diff_eq(Quat::IDENTITY, 1e-5),
            "expected Chest to stay untouched when UpperChest is mapped"
        );
    }

    #[test]
    fn repeated_same_gesture_retriggers_vrma_via_gesture_seq() {
        let mut engine = AvatarPoseEngine::with_arm_clearance_deg(0.0);
        let mut lib = VrmaLibrary::new();
        lib.insert(
            REQUIRED_IDLE_CLIP,
            Arc::new(make_test_vrma_clip(
                REQUIRED_IDLE_CLIP,
                1.0,
                HumanoidBone::Spine,
                Quat::from_rotation_x(0.1),
                Quat::from_rotation_x(0.1),
            )),
        );
        lib.insert(
            "nod",
            Arc::new(make_test_vrma_clip(
                "nod",
                0.5,
                HumanoidBone::Head,
                Quat::from_rotation_x(0.4),
                Quat::from_rotation_x(0.4),
            )),
        );
        engine.set_vrma_library(Arc::new(lib));

        let cal = test_calibration();
        let mut animator = crate::state::AvatarAnimator::new();

        animator.apply_command(crate::state::AvatarStateCommand {
            gesture: AvatarGesture::Nod,
            ..Default::default()
        });
        let pose1 = animator.step(1.0 / 60.0);
        assert_eq!(pose1.gesture_seq, 1);
        let _ = engine.evaluate(&pose1, &cal, 1.0 / 60.0);
        assert!(engine.active_action.is_some());

        // Let the clip finish.
        for _ in 0..35 {
            let p = animator.step(1.0 / 60.0);
            let _ = engine.evaluate(&p, &cal, 1.0 / 60.0);
        }
        assert!(engine.active_action.is_none());

        // Trigger Nod again: same gesture variant, new gesture_seq must retrigger!
        animator.apply_command(crate::state::AvatarStateCommand {
            gesture: AvatarGesture::Nod,
            ..Default::default()
        });
        let pose2 = animator.step(1.0 / 60.0);
        assert_eq!(pose2.gesture_seq, 2);
        let _ = engine.evaluate(&pose2, &cal, 1.0 / 60.0);
        assert!(
            engine.active_action.is_some(),
            "repeating the same gesture must retrigger VRMA clip when gesture_seq increments"
        );
    }

    #[test]
    fn head_vrma_action_suppresses_double_nod_and_attenuates_gaze() {
        let mut engine = AvatarPoseEngine::with_arm_clearance_deg(0.0);
        let mut lib = VrmaLibrary::new();
        lib.insert(
            REQUIRED_IDLE_CLIP,
            Arc::new(make_test_vrma_clip(
                REQUIRED_IDLE_CLIP,
                1.0,
                HumanoidBone::Spine,
                Quat::IDENTITY,
                Quat::IDENTITY,
            )),
        );
        lib.insert(
            "nod",
            Arc::new(make_test_vrma_clip(
                "nod",
                0.8,
                HumanoidBone::Head,
                Quat::IDENTITY,
                Quat::IDENTITY,
            )),
        );
        engine.set_vrma_library(Arc::new(lib));

        let mut cal = test_calibration();
        cal.bone_nodes[HumanoidBone::Neck.index()] = None;
        cal.bone_nodes[HumanoidBone::UpperChest.index()] = None;

        // With active Head VRMA action: gesture_head_pitch is subtracted and gaze is attenuated to 25%.
        assert!(engine.play_vrma_clip("nod", false));
        let pose = AvatarPose {
            head_yaw: 0.4,
            head_pitch: 0.5,
            gesture_head_pitch: 0.3,
            ..Default::default()
        };
        let out = engine.evaluate(&pose, &cal, 1.0 / 60.0);
        let expected_yaw = 0.4 * 0.25;
        let expected_pitch = (0.5 - 0.3) * 0.25;
        let expected_head = Quat::from_rotation_y(expected_yaw) * Quat::from_rotation_x(-expected_pitch);
        assert!(
            out.bone_rotations[HumanoidBone::Head.index()].abs_diff_eq(expected_head, 1e-2),
            "expected Head gaze to be attenuated to 25% with gesture_head subtracted, got {:?}",
            out.bone_rotations[HumanoidBone::Head.index()]
        );
    }

    #[test]
    fn expression_override_blocks_blink_and_blends_mouth_without_relaxed_drift() {
        let mut engine = AvatarPoseEngine::with_arm_clearance_deg(0.0);
        let mut lib = VrmaLibrary::new();
        lib.insert(
            REQUIRED_IDLE_CLIP,
            Arc::new(make_test_vrma_clip(
                REQUIRED_IDLE_CLIP,
                1.0,
                HumanoidBone::Spine,
                Quat::IDENTITY,
                Quat::IDENTITY,
            )),
        );
        engine.set_vrma_library(Arc::new(lib));

        let mut cal = test_calibration();
        cal.expression_meta[ExpressionKey::Happy.index()].override_blink =
            ExpressionOverrideType::Block;
        cal.expression_meta[ExpressionKey::Happy.index()].override_mouth =
            ExpressionOverrideType::Blend;

        let pose = AvatarPose {
            emotion_weights: crate::state::EmotionWeights {
                neutral: 1.0,
                happy: 1.0,
                ..Default::default()
            },
            blink: 1.0,
            vowels: crate::VowelWeights {
                aa: 1.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let out = engine.evaluate(&pose, &cal, 1.0 / 60.0);
        assert!(
            out.expressions[ExpressionKey::Relaxed.index()] < 1e-5,
            "neutral emotion must not drift into Relaxed expression"
        );
        assert!(
            out.expressions[ExpressionKey::Blink.index()] < 1e-5,
            "overrideBlink=block on Happy must block blink"
        );
        assert!(
            (out.expressions[ExpressionKey::Aa.index()] - 0.5).abs() < 1e-4,
            "overrideMouth=blend on Happy must halve mouth vowel weight, got {}",
            out.expressions[ExpressionKey::Aa.index()]
        );
    }
}
