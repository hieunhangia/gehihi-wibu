use std::f32::consts::PI;

use glam::{Quat, Vec3};

use crate::avatar::hands::{HandPose, HandSide, apply_hand_pose};
use crate::avatar::humanoid::{BoneMask, ExpressionKey, HumanoidBone, NormalizedPose, RigCalibration};
use crate::avatar::state::AvatarPose;

#[derive(Debug, Clone)]
pub struct VrmPoseEngine {
    elapsed: f32,
    listening_weight: f32,
    thinking_weight: f32,
    speaking_weight: f32,
    speech_energy: f32,
    speech_gesture_phase: f32,
    weight_shift_phase: f32,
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
        }
    }

    /// Deterministic static natural relaxed standing pose (Layer 0 baseline).
    pub fn build_default_standing_pose() -> NormalizedPose {
        let mut out = NormalizedPose {
            hips_translation: Vec3::new(0.0, -0.008, 0.0),
            ..Default::default()
        };
        out.set_bone(
            HumanoidBone::Hips,
            Quat::from_rotation_y(0.035) * Quat::from_rotation_z(-0.02),
        );

        out.set_bone(
            HumanoidBone::LeftUpperLeg,
            Quat::from_rotation_y(0.07) * Quat::from_rotation_z(0.025) * Quat::from_rotation_x(-0.025),
        );
        out.set_bone(HumanoidBone::LeftLowerLeg, Quat::from_rotation_x(0.05));
        out.set_bone(
            HumanoidBone::LeftFoot,
            Quat::from_rotation_x(-0.025) * Quat::from_rotation_y(0.03),
        );

        out.set_bone(
            HumanoidBone::RightUpperLeg,
            Quat::from_rotation_y(-0.08)
                * Quat::from_rotation_z(-0.035)
                * Quat::from_rotation_x(-0.045),
        );
        out.set_bone(HumanoidBone::RightLowerLeg, Quat::from_rotation_x(0.08));
        out.set_bone(
            HumanoidBone::RightFoot,
            Quat::from_rotation_x(-0.035) * Quat::from_rotation_y(-0.03),
        );

        // Torso
        out.set_bone(
            HumanoidBone::Spine,
            Quat::from_rotation_y(-0.025) * Quat::from_rotation_x(-0.015),
        );
        out.set_bone(HumanoidBone::Chest, Quat::from_rotation_x(-0.008));
        out.set_bone(HumanoidBone::UpperChest, Quat::from_rotation_x(-0.008));

        // Shoulders, arms & wrists
        out.set_bone(
            HumanoidBone::LeftShoulder,
            Quat::from_rotation_z(-0.035) * Quat::from_rotation_y(-0.02),
        );
        out.set_bone(
            HumanoidBone::RightShoulder,
            Quat::from_rotation_z(0.035) * Quat::from_rotation_y(0.02),
        );

        out.set_bone(
            HumanoidBone::LeftUpperArm,
            Quat::from_rotation_z(-1.34) * Quat::from_rotation_y(-0.06) * Quat::from_rotation_x(0.06),
        );
        out.set_bone(
            HumanoidBone::LeftLowerArm,
            Quat::from_rotation_y(-0.30) * Quat::from_rotation_x(-0.08),
        );
        out.set_bone(
            HumanoidBone::LeftHand,
            Quat::from_rotation_z(-0.05) * Quat::from_rotation_y(0.04),
        );

        out.set_bone(
            HumanoidBone::RightUpperArm,
            Quat::from_rotation_z(1.34) * Quat::from_rotation_y(0.06) * Quat::from_rotation_x(-0.06),
        );
        out.set_bone(
            HumanoidBone::RightLowerArm,
            Quat::from_rotation_y(0.30) * Quat::from_rotation_x(0.08),
        );
        out.set_bone(
            HumanoidBone::RightHand,
            Quat::from_rotation_z(0.05) * Quat::from_rotation_y(-0.04),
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

        // Layer 0: Natural relaxed default stance
        let mut out = Self::build_default_standing_pose();
        if has_chest && !has_upper_chest {
            out.set_bone(HumanoidBone::Chest, Quat::from_rotation_x(-0.016));
        } else if !has_chest && has_upper_chest {
            out.set_bone(HumanoidBone::UpperChest, Quat::from_rotation_x(-0.016));
        }

        let focused_w = sanitize_unit(pose.emotion_weights.focused);

        // Layer 1: Living idle & multi-phase organic micro-motion (additive)
        {
            let mut idle = NormalizedPose::default();
            let breath_delta = breath - 0.5;
            let breath_lag =
                (0.5 - 0.5 * ((self.elapsed - 0.25) * (2.0 * PI / 3.8)).cos()).clamp(0.0, 1.0);
            let combined_lag = (breath_lag * 0.5 + breath * 0.5) - 0.5;

            idle.hips_translation = Vec3::new(0.0, breath * 0.006, 0.0);

            // Primary chest expansion
            idle.set_bone(
                HumanoidBone::Spine,
                Quat::from_rotation_y(body_sway * 0.02)
                    * Quat::from_rotation_x(-breath_delta * 0.022)
                    * Quat::from_rotation_z(-body_sway * 0.015),
            );
            let chest_breath = Quat::from_rotation_x(-breath_delta * 0.018);
            if has_chest && has_upper_chest {
                idle.set_bone(HumanoidBone::Chest, chest_breath);
                idle.set_bone(HumanoidBone::UpperChest, chest_breath);
            } else if has_chest {
                idle.set_bone(HumanoidBone::Chest, Quat::from_rotation_x(-breath_delta * 0.032));
            } else if has_upper_chest {
                idle.set_bone(
                    HumanoidBone::UpperChest,
                    Quat::from_rotation_x(-breath_delta * 0.032),
                );
            }

            // Phase-lagged shoulder & arm breathing
            idle.set_bone(
                HumanoidBone::LeftShoulder,
                Quat::from_rotation_z(combined_lag * 0.022),
            );
            idle.set_bone(
                HumanoidBone::RightShoulder,
                Quat::from_rotation_z(-combined_lag * 0.022),
            );
            idle.set_bone(
                HumanoidBone::LeftUpperArm,
                Quat::from_rotation_z(combined_lag * 0.018 + body_sway * 0.015),
            );
            idle.set_bone(
                HumanoidBone::RightUpperArm,
                Quat::from_rotation_z(-combined_lag * 0.018 + body_sway * 0.015),
            );

            // Organic weight shift (contrapposto drift)
            let ws_raw = (self.weight_shift_phase * 0.42).sin() * 0.65
                + (self.weight_shift_phase * 0.19 + 0.8).sin() * 0.35;
            let ws = ws_raw * (1.0 - focused_w * 0.6);
            idle.hips_translation.x += ws * 0.012;
            idle.set_bone(
                HumanoidBone::Hips,
                Quat::from_rotation_z(-ws * 0.025 - body_sway * 0.012)
                    * Quat::from_rotation_y(ws * 0.020),
            );
            idle.mul_bone_additive(
                HumanoidBone::Spine,
                Quat::from_rotation_z(ws * 0.020) * Quat::from_rotation_y(-ws * 0.015),
            );
            idle.set_bone(HumanoidBone::LeftLowerLeg, Quat::from_rotation_x(ws * 0.025));
            idle.set_bone(HumanoidBone::RightLowerLeg, Quat::from_rotation_x(-ws * 0.025));
            idle.set_bone(HumanoidBone::LeftFoot, Quat::from_rotation_x(-ws * 0.015));
            idle.set_bone(HumanoidBone::RightFoot, Quat::from_rotation_x(ws * 0.015));

            // Subtle wrist & finger micro-life
            let micro_wrist = (self.elapsed * 0.37).sin() * 0.025;
            idle.set_bone(HumanoidBone::LeftHand, Quat::from_rotation_z(micro_wrist));
            idle.set_bone(
                HumanoidBone::RightHand,
                Quat::from_rotation_z(-micro_wrist * 0.85),
            );

            out.blend_additive(&idle, 1.0, BoneMask::ALL);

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

        let activity_arm_atten = (1.0 - wave) * (1.0 - shrug);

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
            let r_beat = (p * 0.73 + 1.4).sin();
            let l_wrist_lag = (p - 0.45).sin();
            let r_wrist_lag = (p * 0.73 + 1.4 - 0.45).sin();

            let mut speak_pose = NormalizedPose::default();
            speak_pose.set_bone(
                HumanoidBone::LeftUpperArm,
                Quat::from_rotation_z(-1.18 + l_beat * 0.12 * beat_amp)
                    * Quat::from_rotation_y(-0.14)
                    * Quat::from_rotation_x(0.14),
            );
            speak_pose.set_bone(
                HumanoidBone::LeftLowerArm,
                Quat::from_rotation_y(-0.78 - l_beat * 0.22 * beat_amp)
                    * Quat::from_rotation_z(0.12 + l_beat * 0.08 * beat_amp),
            );
            speak_pose.set_bone(
                HumanoidBone::LeftHand,
                Quat::from_rotation_x(0.18 + l_wrist_lag * 0.16 * beat_amp)
                    * Quat::from_rotation_z(-0.08 + l_wrist_lag * 0.10 * beat_amp),
            );

            speak_pose.set_bone(
                HumanoidBone::RightUpperArm,
                Quat::from_rotation_z(1.16 - r_beat * 0.14 * beat_amp)
                    * Quat::from_rotation_y(0.16)
                    * Quat::from_rotation_x(-0.14),
            );
            speak_pose.set_bone(
                HumanoidBone::RightLowerArm,
                Quat::from_rotation_y(0.82 + r_beat * 0.24 * beat_amp)
                    * Quat::from_rotation_z(-0.14 - r_beat * 0.08 * beat_amp),
            );
            speak_pose.set_bone(
                HumanoidBone::RightHand,
                Quat::from_rotation_x(-0.18 - r_wrist_lag * 0.16 * beat_amp)
                    * Quat::from_rotation_z(0.08 - r_wrist_lag * 0.10 * beat_amp),
            );

            let speak_arm_blend = (speaking_w * activity_arm_atten * 0.75).clamp(0.0, 1.0);
            out.blend_override(
                &speak_pose,
                speak_arm_blend,
                BoneMask::LEFT_ARM.union(BoneMask::RIGHT_ARM),
            );

            let mut speak_torso = NormalizedPose::default();
            speak_torso.set_bone(
                HumanoidBone::Spine,
                Quat::from_rotation_y((l_beat - r_beat) * 0.025 * beat_amp)
                    * Quat::from_rotation_x(0.02 * beat_amp),
            );
            out.blend_additive(&speak_torso, 1.0, BoneMask::TORSO);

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
            // Right arm smoothly raised toward chin/collarbone
            think_pose.set_bone(
                HumanoidBone::RightUpperArm,
                Quat::from_rotation_y(0.55)
                    * Quat::from_rotation_z(0.95)
                    * Quat::from_rotation_x(-0.12),
            );
            think_pose.set_bone(
                HumanoidBone::RightLowerArm,
                Quat::from_rotation_z(-1.65) * Quat::from_rotation_y(0.95),
            );
            think_pose.set_bone(
                HumanoidBone::RightHand,
                Quat::from_rotation_y(0.25)
                    * Quat::from_rotation_x(0.20)
                    * Quat::from_rotation_z(-0.15),
            );
            apply_hand_pose(&mut think_pose, HandSide::Right, &HandPose::thinking());

            // Left arm gently bent across lower torso
            think_pose.set_bone(
                HumanoidBone::LeftUpperArm,
                Quat::from_rotation_z(-1.28) * Quat::from_rotation_y(-0.15),
            );
            think_pose.set_bone(
                HumanoidBone::LeftLowerArm,
                Quat::from_rotation_y(-0.85) * Quat::from_rotation_z(0.18),
            );
            think_pose.set_bone(HumanoidBone::LeftHand, Quat::from_rotation_x(0.10));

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
                        * Quat::from_rotation_x(0.06 * happy_exc),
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
                apply_hand_pose(&mut out, HandSide::Left, &s_hand);
                if wave < 0.2 {
                    apply_hand_pose(&mut out, HandSide::Right, &s_hand);
                }
            } else if happy_exc > 0.35 {
                let h_hand = HandPose::relaxed().lerp(HandPose::open_palm(), happy_exc * 0.6);
                apply_hand_pose(&mut out, HandSide::Left, &h_hand);
                if wave < 0.2 && thinking_w < 0.2 {
                    apply_hand_pose(&mut out, HandSide::Right, &h_hand);
                }
            }
        }

        // Layer 4: One-shot gestures (Shrug, Wave)
        if shrug > 0.001 {
            let mut shrug_pose = NormalizedPose {
                hips_translation: Vec3::new(0.0, -0.010, 0.0),
                ..Default::default()
            };
            shrug_pose.set_bone(HumanoidBone::LeftShoulder, Quat::from_rotation_z(0.18));
            shrug_pose.set_bone(HumanoidBone::RightShoulder, Quat::from_rotation_z(-0.18));
            shrug_pose.set_bone(
                HumanoidBone::LeftUpperArm,
                Quat::from_rotation_z(-1.14) * Quat::from_rotation_y(-0.18),
            );
            shrug_pose.set_bone(
                HumanoidBone::RightUpperArm,
                Quat::from_rotation_z(1.14) * Quat::from_rotation_y(0.18),
            );
            shrug_pose.set_bone(
                HumanoidBone::LeftLowerArm,
                Quat::from_rotation_y(-1.05) * Quat::from_rotation_z(0.15),
            );
            shrug_pose.set_bone(
                HumanoidBone::RightLowerArm,
                Quat::from_rotation_y(1.05) * Quat::from_rotation_z(-0.15),
            );
            // Supinate palms upward
            shrug_pose.set_bone(
                HumanoidBone::LeftHand,
                Quat::from_rotation_x(-0.65) * Quat::from_rotation_z(-0.12),
            );
            shrug_pose.set_bone(
                HumanoidBone::RightHand,
                Quat::from_rotation_x(0.65) * Quat::from_rotation_z(0.12),
            );
            apply_hand_pose(&mut shrug_pose, HandSide::Left, &HandPose::open_palm());
            apply_hand_pose(&mut shrug_pose, HandSide::Right, &HandPose::open_palm());

            out.blend_override(
                &shrug_pose,
                shrug,
                BoneMask::LEFT_ARM
                    .union(BoneMask::RIGHT_ARM)
                    .union(BoneMask::LEFT_FINGERS)
                    .union(BoneMask::RIGHT_FINGERS),
            );
        }

        if wave > 0.001 {
            let mut wave_pose = NormalizedPose::default();
            let wave_osc = wave_phase.sin() * 0.34 * wave;
            let wrist_lag = (wave_phase - 0.55).sin() * 0.24 * wave;

            wave_pose.set_bone(
                HumanoidBone::RightUpperArm,
                Quat::from_rotation_y(0.42) * Quat::from_rotation_z(-0.48),
            );
            wave_pose.set_bone(
                HumanoidBone::RightLowerArm,
                Quat::from_rotation_z(-1.15 + wave_osc) * Quat::from_rotation_y(0.18),
            );
            wave_pose.set_bone(
                HumanoidBone::RightHand,
                Quat::from_rotation_z(wrist_lag) * Quat::from_rotation_y(0.12),
            );
            apply_hand_pose(&mut wave_pose, HandSide::Right, &HandPose::wave_open());

            out.blend_override(
                &wave_pose,
                wave,
                BoneMask::RIGHT_ARM.union(BoneMask::RIGHT_FINGERS),
            );

            // Subtle counter-lean in Chest & LeftUpperArm for natural balance
            let mut wave_balance = NormalizedPose::default();
            wave_balance.set_bone(HumanoidBone::Chest, Quat::from_rotation_z(0.04));
            wave_balance.set_bone(HumanoidBone::LeftUpperArm, Quat::from_rotation_z(-0.04));
            out.blend_additive(
                &wave_balance,
                wave,
                BoneMask::TORSO.union(BoneMask::LEFT_ARM),
            );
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

        // Arms hang downward with soft forward elbow bend
        let l_upper_dir = pose.bone_rotations[HumanoidBone::LeftUpperArm.index()] * Vec3::X;
        let l_lower_dir = (pose.bone_rotations[HumanoidBone::LeftUpperArm.index()]
            * pose.bone_rotations[HumanoidBone::LeftLowerArm.index()])
            * Vec3::X;
        assert!(l_upper_dir.y < -0.90 && l_upper_dir.x > 0.15);
        assert!(l_lower_dir.y < -0.85 && l_lower_dir.z > 0.15);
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
            forearm_dir.y > 0.35 && forearm_dir.z > 0.35,
            "expected thinking right forearm raised toward chin, got {forearm_dir:?}"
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
}
