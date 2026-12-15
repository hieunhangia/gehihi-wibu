use std::f32::consts::PI;

use glam::{Quat, Vec3};

use crate::avatar::hands::{HandPose, HandSide, apply_hand_pose};
use crate::avatar::humanoid::{BoneMask, HumanoidBone, NormalizedPose};
use crate::avatar::state::AvatarGesture;

/// Evaluated procedural gesture sample in Canonical Normalized Humanoid Space.
#[derive(Debug, Clone, Copy)]
pub struct GestureSample {
    pub pose: NormalizedPose,
    pub override_mask: BoneMask,
    pub additive_delta: NormalizedPose,
    pub additive_mask: BoneMask,
    pub blend_weight: f32,
}

impl Default for GestureSample {
    fn default() -> Self {
        Self {
            pose: NormalizedPose::default(),
            override_mask: BoneMask::NONE,
            additive_delta: NormalizedPose::default(),
            additive_mask: BoneMask::NONE,
            blend_weight: 0.0,
        }
    }
}

#[inline]
fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let denom = edge1 - edge0;
    if denom.abs() < 1e-6 {
        return if x >= edge1 { 1.0 } else { 0.0 };
    }
    let t = ((x - edge0) / denom).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
fn bell_curve(p: f32, rise_end: f32, fall_start: f32) -> f32 {
    let rise = smoothstep(0.0, rise_end, p);
    let fall = 1.0 - smoothstep(fall_start, 1.0, p);
    (rise * fall).clamp(0.0, 1.0)
}

#[inline]
fn ease_out_back(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    let c1 = 1.15;
    let c3 = c1 + 1.0;
    let u = t - 1.0;
    (1.0 + c3 * u * u * u + c1 * u * u).clamp(0.0, 1.12)
}

#[inline]
fn sanitize_progress(p: f32) -> f32 {
    if p.is_finite() {
        p.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Samples procedural choreography for any of the 15 active `AvatarGesture` variants.
///
/// Returns `None` for `AvatarGesture::None`. Head-only gestures (`Nod`, `ShakeHead`, `TiltHead`)
/// return subtle additive torso/shoulder accompaniment while head yaw/pitch/roll remains driven by
/// `AvatarAnimator`'s spring-smoothed head channels.
pub fn sample_procedural_gesture(
    gesture: AvatarGesture,
    progress: f32,
    wave_phase_override: Option<f32>,
) -> Option<GestureSample> {
    let p = sanitize_progress(progress);
    match gesture {
        AvatarGesture::None => None,
        AvatarGesture::Nod => Some(sample_nod(p)),
        AvatarGesture::ShakeHead => Some(sample_shake_head(p)),
        AvatarGesture::TiltHead => Some(sample_tilt_head(p)),
        AvatarGesture::Wave => Some(sample_wave(p, wave_phase_override)),
        AvatarGesture::Shrug => Some(sample_shrug(p)),
        AvatarGesture::Bow => Some(sample_bow(p)),
        AvatarGesture::Cheer => Some(sample_cheer(p)),
        AvatarGesture::Think => Some(sample_think(p)),
        AvatarGesture::Point => Some(sample_point(p)),
        AvatarGesture::Clap => Some(sample_clap(p)),
        AvatarGesture::Stretch => Some(sample_stretch(p)),
        AvatarGesture::Shy => Some(sample_shy(p)),
        AvatarGesture::Peace => Some(sample_peace(p)),
        AvatarGesture::Salute => Some(sample_salute(p)),
        AvatarGesture::ThumbsUp => Some(sample_thumbs_up(p)),
    }
}

fn sample_nod(p: f32) -> GestureSample {
    let env = bell_curve(p, 0.2, 0.8);
    let nod_wave = (p * 2.0 * PI).sin() * env;
    let mut additive_delta = NormalizedPose::default();
    additive_delta.set_bone(HumanoidBone::Spine, Quat::from_rotation_x(0.025 * nod_wave));
    additive_delta.set_bone(HumanoidBone::Chest, Quat::from_rotation_x(0.020 * nod_wave));
    GestureSample {
        additive_delta,
        additive_mask: BoneMask::TORSO,
        blend_weight: env,
        ..Default::default()
    }
}

fn sample_shake_head(p: f32) -> GestureSample {
    let env = bell_curve(p, 0.2, 0.8);
    let shake_wave = (p * 2.5 * PI).sin() * env;
    let mut additive_delta = NormalizedPose::default();
    additive_delta.set_bone(HumanoidBone::Chest, Quat::from_rotation_y(-0.03 * shake_wave));
    GestureSample {
        additive_delta,
        additive_mask: BoneMask::TORSO,
        blend_weight: env,
        ..Default::default()
    }
}

fn sample_tilt_head(p: f32) -> GestureSample {
    let env = bell_curve(p, 0.25, 0.75);
    let mut additive_delta = NormalizedPose::default();
    additive_delta.set_bone(HumanoidBone::Chest, Quat::from_rotation_z(0.035));
    additive_delta.set_bone(HumanoidBone::LeftShoulder, Quat::from_rotation_z(-0.03));
    additive_delta.set_bone(HumanoidBone::RightShoulder, Quat::from_rotation_z(-0.03));
    GestureSample {
        additive_delta,
        additive_mask: BoneMask::TORSO
            .with(HumanoidBone::LeftShoulder)
            .with(HumanoidBone::RightShoulder),
        blend_weight: env,
        ..Default::default()
    }
}

fn sample_wave(p: f32, wave_phase_override: Option<f32>) -> GestureSample {
    let env = if wave_phase_override.is_some() {
        1.0
    } else {
        bell_curve(p, 0.22, 0.75)
    };
    let phase = wave_phase_override.unwrap_or(p * 4.0 * PI);
    let wave_osc = phase.sin() * 0.34 * env;
    let wrist_lag = (phase - 0.55).sin() * 0.24 * env;

    let mut pose = NormalizedPose::default();
    pose.set_bone(
        HumanoidBone::RightUpperArm,
        Quat::from_rotation_y(0.48)
            * Quat::from_rotation_z(-0.34)
            * Quat::from_rotation_x(-1.42),
    );
    pose.set_bone(
        HumanoidBone::RightLowerArm,
        Quat::from_rotation_y(1.48 + wave_osc),
    );
    pose.set_bone(
        HumanoidBone::RightHand,
        Quat::from_rotation_y(wrist_lag),
    );
    apply_hand_pose(&mut pose, HandSide::Right, &HandPose::wave_open());

    let mut additive_delta = NormalizedPose::default();
    additive_delta.set_bone(HumanoidBone::Chest, Quat::from_rotation_z(0.04));
    additive_delta.set_bone(HumanoidBone::LeftUpperArm, Quat::from_rotation_z(-0.04));

    GestureSample {
        pose,
        override_mask: BoneMask::RIGHT_ARM.union(BoneMask::RIGHT_FINGERS),
        additive_delta,
        additive_mask: BoneMask::TORSO.union(BoneMask::LEFT_ARM),
        blend_weight: env,
    }
}

fn sample_shrug(p: f32) -> GestureSample {
    let env = bell_curve(p, 0.24, 0.74);
    let antic = if p < 0.14 {
        -0.06 * (p / 0.14 * PI).sin()
    } else {
        0.0
    };

    let mut pose = NormalizedPose::default();
    pose.set_bone(HumanoidBone::LeftShoulder, Quat::from_rotation_z(0.18 + antic));
    pose.set_bone(HumanoidBone::RightShoulder, Quat::from_rotation_z(-0.18 - antic));
    pose.set_bone(
        HumanoidBone::LeftUpperArm,
        Quat::from_rotation_y(-0.24)
            * Quat::from_rotation_z(-1.18)
            * Quat::from_rotation_x(-0.72),
    );
    pose.set_bone(
        HumanoidBone::RightUpperArm,
        Quat::from_rotation_y(0.24)
            * Quat::from_rotation_z(1.18)
            * Quat::from_rotation_x(-0.72),
    );
    pose.set_bone(
        HumanoidBone::LeftLowerArm,
        Quat::from_rotation_y(-1.15),
    );
    pose.set_bone(
        HumanoidBone::RightLowerArm,
        Quat::from_rotation_y(1.15),
    );
    pose.set_bone(
        HumanoidBone::LeftHand,
        Quat::from_rotation_x(-0.35) * Quat::from_rotation_z(-0.12),
    );
    pose.set_bone(
        HumanoidBone::RightHand,
        Quat::from_rotation_x(-0.35) * Quat::from_rotation_z(0.12),
    );
    apply_hand_pose(&mut pose, HandSide::Left, &HandPose::open_palm());
    apply_hand_pose(&mut pose, HandSide::Right, &HandPose::open_palm());

    let mut additive_delta = NormalizedPose {
        hips_translation: Vec3::new(0.0, -0.010, 0.0),
        ..Default::default()
    };
    additive_delta.set_bone(HumanoidBone::Spine, Quat::from_rotation_x(0.03));

    GestureSample {
        pose,
        override_mask: BoneMask::LEFT_ARM
            .union(BoneMask::RIGHT_ARM)
            .union(BoneMask::LEFT_FINGERS)
            .union(BoneMask::RIGHT_FINGERS),
        additive_delta,
        additive_mask: BoneMask::TORSO.with(HumanoidBone::Hips),
        blend_weight: env,
    }
}

fn sample_bow(p: f32) -> GestureSample {
    // Hold at bottom during 0.38..0.60, smooth rise and settle
    let depth = if p < 0.38 {
        smoothstep(0.0, 0.38, p)
    } else if p <= 0.60 {
        1.0
    } else {
        1.0 - smoothstep(0.60, 1.0, p)
    };

    let mut pose = NormalizedPose::default();
    pose.set_bone(HumanoidBone::Spine, Quat::from_rotation_x(0.26));
    pose.set_bone(HumanoidBone::Chest, Quat::from_rotation_x(0.20));
    pose.set_bone(HumanoidBone::UpperChest, Quat::from_rotation_x(0.06));

    // Arms gently drawn forward/inward along thighs
    pose.set_bone(
        HumanoidBone::LeftUpperArm,
        Quat::from_rotation_y(-0.18)
            * Quat::from_rotation_z(-1.40)
            * Quat::from_rotation_x(0.12),
    );
    pose.set_bone(
        HumanoidBone::RightUpperArm,
        Quat::from_rotation_y(0.18)
            * Quat::from_rotation_z(1.40)
            * Quat::from_rotation_x(0.12),
    );
    pose.set_bone(
        HumanoidBone::LeftLowerArm,
        Quat::from_rotation_y(-0.36),
    );
    pose.set_bone(
        HumanoidBone::RightLowerArm,
        Quat::from_rotation_y(0.36),
    );
    pose.set_bone(HumanoidBone::LeftHand, Quat::from_rotation_z(-0.06));
    pose.set_bone(HumanoidBone::RightHand, Quat::from_rotation_z(0.06));
    apply_hand_pose(&mut pose, HandSide::Left, &HandPose::relaxed());
    apply_hand_pose(&mut pose, HandSide::Right, &HandPose::relaxed());

    let mut additive_delta = NormalizedPose {
        hips_translation: Vec3::new(0.0, -0.025, 0.0),
        ..Default::default()
    };
    additive_delta.set_bone(HumanoidBone::Hips, Quat::from_rotation_x(0.12));
    additive_delta.set_bone(HumanoidBone::LeftLowerLeg, Quat::from_rotation_x(0.08));
    additive_delta.set_bone(HumanoidBone::RightLowerLeg, Quat::from_rotation_x(0.10));
    additive_delta.set_bone(HumanoidBone::Neck, Quat::from_rotation_x(0.07));
    additive_delta.set_bone(HumanoidBone::Head, Quat::from_rotation_x(0.07));

    GestureSample {
        pose,
        override_mask: BoneMask::TORSO
            .union(BoneMask::LEFT_ARM)
            .union(BoneMask::RIGHT_ARM)
            .union(BoneMask::LEFT_FINGERS)
            .union(BoneMask::RIGHT_FINGERS),
        additive_delta,
        additive_mask: BoneMask::HEAD_NECK
            .with(HumanoidBone::Hips)
            .with(HumanoidBone::LeftLowerLeg)
            .with(HumanoidBone::RightLowerLeg),
        blend_weight: depth,
    }
}

fn sample_cheer(p: f32) -> GestureSample {
    let env = bell_curve(p, 0.20, 0.78);
    let bounce = (p * 4.0 * PI).sin().abs();
    let pump = (p * 4.0 * PI).sin() * 0.16 * env;

    let mut pose = NormalizedPose::default();
    pose.set_bone(
        HumanoidBone::LeftUpperArm,
        Quat::from_rotation_y(-0.42)
            * Quat::from_rotation_z(0.55 + pump)
            * Quat::from_rotation_x(-1.35),
    );
    pose.set_bone(
        HumanoidBone::RightUpperArm,
        Quat::from_rotation_y(0.42)
            * Quat::from_rotation_z(-0.55 - pump)
            * Quat::from_rotation_x(-1.35),
    );
    pose.set_bone(
        HumanoidBone::LeftLowerArm,
        Quat::from_rotation_y(-0.95 - pump * 0.5),
    );
    pose.set_bone(
        HumanoidBone::RightLowerArm,
        Quat::from_rotation_y(0.95 + pump * 0.5),
    );
    pose.set_bone(HumanoidBone::LeftHand, Quat::from_rotation_z(0.10));
    pose.set_bone(HumanoidBone::RightHand, Quat::from_rotation_z(-0.10));
    apply_hand_pose(&mut pose, HandSide::Left, &HandPose::loose_fist());
    apply_hand_pose(&mut pose, HandSide::Right, &HandPose::loose_fist());

    let mut additive_delta = NormalizedPose {
        hips_translation: Vec3::new(0.0, 0.025 * bounce, 0.0),
        ..Default::default()
    };
    additive_delta.set_bone(HumanoidBone::Chest, Quat::from_rotation_x(-0.06));
    additive_delta.set_bone(HumanoidBone::Spine, Quat::from_rotation_x(-0.04));

    GestureSample {
        pose,
        override_mask: BoneMask::LEFT_ARM
            .union(BoneMask::RIGHT_ARM)
            .union(BoneMask::LEFT_FINGERS)
            .union(BoneMask::RIGHT_FINGERS),
        additive_delta,
        additive_mask: BoneMask::TORSO.with(HumanoidBone::Hips),
        blend_weight: env,
    }
}

fn sample_think(p: f32) -> GestureSample {
    let env = bell_curve(p, 0.22, 0.78);
    let tap = (p * 3.0 * PI).sin() * 0.04 * env;

    let mut pose = NormalizedPose::default();
    pose.set_bone(
        HumanoidBone::RightUpperArm,
        Quat::from_rotation_y(1.05)
            * Quat::from_rotation_z(0.85)
            * Quat::from_rotation_x(-0.75),
    );
    pose.set_bone(
        HumanoidBone::RightLowerArm,
        Quat::from_rotation_y(2.05 + tap),
    );
    pose.set_bone(
        HumanoidBone::RightHand,
        Quat::from_rotation_x(-0.18)
            * Quat::from_rotation_y(0.16)
            * Quat::from_rotation_z(-0.10 + tap),
    );
    apply_hand_pose(&mut pose, HandSide::Right, &HandPose::thinking());

    pose.set_bone(
        HumanoidBone::LeftUpperArm,
        Quat::from_rotation_y(-0.42)
            * Quat::from_rotation_z(-1.34)
            * Quat::from_rotation_x(-0.25),
    );
    pose.set_bone(
        HumanoidBone::LeftLowerArm,
        Quat::from_rotation_y(-1.25),
    );
    pose.set_bone(HumanoidBone::LeftHand, Quat::from_rotation_z(-0.08));
    apply_hand_pose(&mut pose, HandSide::Left, &HandPose::relaxed());

    let mut additive_delta = NormalizedPose {
        hips_translation: Vec3::new(-0.015, 0.0, 0.0),
        ..Default::default()
    };
    additive_delta.set_bone(
        HumanoidBone::Spine,
        Quat::from_rotation_x(-0.03) * Quat::from_rotation_y(-0.06),
    );
    additive_delta.set_bone(HumanoidBone::Chest, Quat::from_rotation_z(-0.04));

    GestureSample {
        pose,
        override_mask: BoneMask::LEFT_ARM
            .union(BoneMask::RIGHT_ARM)
            .union(BoneMask::LEFT_FINGERS)
            .union(BoneMask::RIGHT_FINGERS),
        additive_delta,
        additive_mask: BoneMask::TORSO.with(HumanoidBone::Hips),
        blend_weight: env,
    }
}

fn sample_point(p: f32) -> GestureSample {
    let env = bell_curve(p, 0.20, 0.76);
    let reach = if p < 0.25 {
        ease_out_back(p / 0.25)
    } else {
        1.0
    };
    let antic_pull = if p < 0.15 {
        -0.15 * (p / 0.15 * PI).sin()
    } else {
        0.0
    };

    let mut pose = NormalizedPose::default();
    pose.set_bone(
        HumanoidBone::RightUpperArm,
        Quat::from_rotation_y(1.15 * reach + antic_pull)
            * Quat::from_rotation_z(0.35)
            * Quat::from_rotation_x(-0.30),
    );
    pose.set_bone(
        HumanoidBone::RightLowerArm,
        Quat::from_rotation_y(0.28),
    );
    pose.set_bone(
        HumanoidBone::RightHand,
        Quat::from_rotation_y(0.08) * Quat::from_rotation_z(-0.05),
    );
    apply_hand_pose(&mut pose, HandSide::Right, &HandPose::point_index());

    pose.set_bone(
        HumanoidBone::LeftUpperArm,
        Quat::from_rotation_y(-0.12)
            * Quat::from_rotation_z(-1.38)
            * Quat::from_rotation_x(0.12),
    );
    pose.set_bone(
        HumanoidBone::LeftLowerArm,
        Quat::from_rotation_y(-0.42),
    );
    apply_hand_pose(&mut pose, HandSide::Left, &HandPose::relaxed());

    let mut additive_delta = NormalizedPose::default();
    additive_delta.set_bone(HumanoidBone::Spine, Quat::from_rotation_y(0.07));
    additive_delta.set_bone(HumanoidBone::Chest, Quat::from_rotation_y(0.06));

    GestureSample {
        pose,
        override_mask: BoneMask::LEFT_ARM
            .union(BoneMask::RIGHT_ARM)
            .union(BoneMask::LEFT_FINGERS)
            .union(BoneMask::RIGHT_FINGERS),
        additive_delta,
        additive_mask: BoneMask::TORSO,
        blend_weight: env,
    }
}

fn sample_clap(p: f32) -> GestureSample {
    let env = bell_curve(p, 0.18, 0.80);
    // 3 rhythmic clap pulses
    let beat = (p * 3.0 * PI).sin().abs();
    let apart = (1.0 - beat) * 0.24 * env;
    let wrist_recoil = beat * 0.12 * env;

    let mut pose = NormalizedPose::default();
    pose.set_bone(
        HumanoidBone::LeftUpperArm,
        Quat::from_rotation_y(-0.68 + apart * 0.4)
            * Quat::from_rotation_z(-1.12)
            * Quat::from_rotation_x(-0.45),
    );
    pose.set_bone(
        HumanoidBone::RightUpperArm,
        Quat::from_rotation_y(0.68 - apart * 0.4)
            * Quat::from_rotation_z(1.12)
            * Quat::from_rotation_x(-0.45),
    );
    pose.set_bone(
        HumanoidBone::LeftLowerArm,
        Quat::from_rotation_y(-1.28 + apart),
    );
    pose.set_bone(
        HumanoidBone::RightLowerArm,
        Quat::from_rotation_y(1.28 - apart),
    );
    pose.set_bone(
        HumanoidBone::LeftHand,
        Quat::from_rotation_z(-0.15 - wrist_recoil),
    );
    pose.set_bone(
        HumanoidBone::RightHand,
        Quat::from_rotation_z(0.15 + wrist_recoil),
    );
    apply_hand_pose(&mut pose, HandSide::Left, &HandPose::open_palm());
    apply_hand_pose(&mut pose, HandSide::Right, &HandPose::open_palm());

    let mut additive_delta = NormalizedPose {
        hips_translation: Vec3::new(0.0, 0.010 * beat, 0.0),
        ..Default::default()
    };
    additive_delta.set_bone(HumanoidBone::Chest, Quat::from_rotation_x(-0.03 * beat));

    GestureSample {
        pose,
        override_mask: BoneMask::LEFT_ARM
            .union(BoneMask::RIGHT_ARM)
            .union(BoneMask::LEFT_FINGERS)
            .union(BoneMask::RIGHT_FINGERS),
        additive_delta,
        additive_mask: BoneMask::TORSO.with(HumanoidBone::Hips),
        blend_weight: env,
    }
}

fn sample_stretch(p: f32) -> GestureSample {
    let env = bell_curve(p, 0.28, 0.72);
    let peak = smoothstep(0.25, 0.50, p) * (1.0 - smoothstep(0.58, 0.85, p));
    let hand_pose = HandPose::relaxed().lerp(HandPose::open_palm(), peak);

    let mut pose = NormalizedPose::default();
    pose.set_bone(HumanoidBone::LeftShoulder, Quat::from_rotation_z(0.16));
    pose.set_bone(HumanoidBone::RightShoulder, Quat::from_rotation_z(-0.16));
    pose.set_bone(
        HumanoidBone::LeftUpperArm,
        Quat::from_rotation_y(-0.24)
            * Quat::from_rotation_z(0.96)
            * Quat::from_rotation_x(-1.25),
    );
    pose.set_bone(
        HumanoidBone::RightUpperArm,
        Quat::from_rotation_y(0.24)
            * Quat::from_rotation_z(-0.96)
            * Quat::from_rotation_x(-1.25),
    );
    pose.set_bone(
        HumanoidBone::LeftLowerArm,
        Quat::from_rotation_y(-0.48),
    );
    pose.set_bone(
        HumanoidBone::RightLowerArm,
        Quat::from_rotation_y(0.48),
    );
    pose.set_bone(HumanoidBone::LeftHand, Quat::from_rotation_z(0.15));
    pose.set_bone(HumanoidBone::RightHand, Quat::from_rotation_z(-0.15));
    apply_hand_pose(&mut pose, HandSide::Left, &hand_pose);
    apply_hand_pose(&mut pose, HandSide::Right, &hand_pose);

    let mut additive_delta = NormalizedPose {
        hips_translation: Vec3::new(0.0, 0.015, 0.0),
        ..Default::default()
    };
    additive_delta.set_bone(HumanoidBone::Spine, Quat::from_rotation_x(-0.07));
    additive_delta.set_bone(HumanoidBone::Chest, Quat::from_rotation_x(-0.08));

    GestureSample {
        pose,
        override_mask: BoneMask::LEFT_ARM
            .union(BoneMask::RIGHT_ARM)
            .union(BoneMask::LEFT_FINGERS)
            .union(BoneMask::RIGHT_FINGERS),
        additive_delta,
        additive_mask: BoneMask::TORSO.with(HumanoidBone::Hips),
        blend_weight: env,
    }
}

fn sample_shy(p: f32) -> GestureSample {
    let env = bell_curve(p, 0.25, 0.75);
    let fidget = (p * 5.0 * PI).sin() * 0.08 * env;
    let shy_hand = HandPose::relaxed().lerp(HandPose::loose_fist(), 0.45);

    let mut pose = NormalizedPose::default();
    pose.set_bone(HumanoidBone::LeftShoulder, Quat::from_rotation_z(0.10));
    pose.set_bone(HumanoidBone::RightShoulder, Quat::from_rotation_z(-0.10));
    pose.set_bone(
        HumanoidBone::LeftUpperArm,
        Quat::from_rotation_y(-0.48)
            * Quat::from_rotation_z(-1.32)
            * Quat::from_rotation_x(-0.20),
    );
    pose.set_bone(
        HumanoidBone::RightUpperArm,
        Quat::from_rotation_y(0.48)
            * Quat::from_rotation_z(1.32)
            * Quat::from_rotation_x(-0.20),
    );
    pose.set_bone(
        HumanoidBone::LeftLowerArm,
        Quat::from_rotation_y(-1.42),
    );
    pose.set_bone(
        HumanoidBone::RightLowerArm,
        Quat::from_rotation_y(1.42),
    );
    pose.set_bone(
        HumanoidBone::LeftHand,
        Quat::from_rotation_z(-0.10 + fidget),
    );
    pose.set_bone(
        HumanoidBone::RightHand,
        Quat::from_rotation_z(0.10 + fidget),
    );
    apply_hand_pose(&mut pose, HandSide::Left, &shy_hand);
    apply_hand_pose(&mut pose, HandSide::Right, &shy_hand);

    let mut additive_delta = NormalizedPose {
        hips_translation: Vec3::new(0.0, -0.012, 0.0),
        ..Default::default()
    };
    additive_delta.set_bone(
        HumanoidBone::Hips,
        Quat::from_rotation_y(-0.07) * Quat::from_rotation_z(0.03),
    );
    additive_delta.set_bone(HumanoidBone::Spine, Quat::from_rotation_x(0.06));
    additive_delta.set_bone(HumanoidBone::Chest, Quat::from_rotation_x(0.04));

    GestureSample {
        pose,
        override_mask: BoneMask::LEFT_ARM
            .union(BoneMask::RIGHT_ARM)
            .union(BoneMask::LEFT_FINGERS)
            .union(BoneMask::RIGHT_FINGERS),
        additive_delta,
        additive_mask: BoneMask::TORSO.with(HumanoidBone::Hips),
        blend_weight: env,
    }
}

fn sample_peace(p: f32) -> GestureSample {
    let env = bell_curve(p, 0.22, 0.76);
    let mut pose = NormalizedPose::default();
    pose.set_bone(
        HumanoidBone::RightUpperArm,
        Quat::from_rotation_y(0.75)
            * Quat::from_rotation_z(0.55)
            * Quat::from_rotation_x(-1.15),
    );
    pose.set_bone(
        HumanoidBone::RightLowerArm,
        Quat::from_rotation_y(1.88),
    );
    pose.set_bone(
        HumanoidBone::RightHand,
        Quat::from_rotation_y(0.20) * Quat::from_rotation_z(0.10),
    );
    apply_hand_pose(&mut pose, HandSide::Right, &HandPose::peace());

    pose.set_bone(
        HumanoidBone::LeftUpperArm,
        Quat::from_rotation_y(-0.16)
            * Quat::from_rotation_z(-1.26)
            * Quat::from_rotation_x(0.10),
    );
    pose.set_bone(
        HumanoidBone::LeftLowerArm,
        Quat::from_rotation_y(-0.55),
    );
    apply_hand_pose(&mut pose, HandSide::Left, &HandPose::relaxed());

    let mut additive_delta = NormalizedPose::default();
    additive_delta.set_bone(HumanoidBone::Hips, Quat::from_rotation_z(-0.04));
    additive_delta.set_bone(HumanoidBone::Spine, Quat::from_rotation_z(0.04));

    GestureSample {
        pose,
        override_mask: BoneMask::LEFT_ARM
            .union(BoneMask::RIGHT_ARM)
            .union(BoneMask::LEFT_FINGERS)
            .union(BoneMask::RIGHT_FINGERS),
        additive_delta,
        additive_mask: BoneMask::TORSO.with(HumanoidBone::Hips),
        blend_weight: env,
    }
}

fn sample_salute(p: f32) -> GestureSample {
    let env = bell_curve(p, 0.20, 0.78);
    let mut pose = NormalizedPose::default();
    pose.set_bone(
        HumanoidBone::RightUpperArm,
        Quat::from_rotation_y(0.55)
            * Quat::from_rotation_z(0.05)
            * Quat::from_rotation_x(-1.25),
    );
    pose.set_bone(
        HumanoidBone::RightLowerArm,
        Quat::from_rotation_y(2.05),
    );
    pose.set_bone(
        HumanoidBone::RightHand,
        Quat::from_rotation_y(0.15) * Quat::from_rotation_z(-0.06),
    );
    apply_hand_pose(&mut pose, HandSide::Right, &HandPose::salute());

    pose.set_bone(
        HumanoidBone::LeftUpperArm,
        Quat::from_rotation_y(-0.08)
            * Quat::from_rotation_z(-1.40)
            * Quat::from_rotation_x(0.12),
    );
    pose.set_bone(
        HumanoidBone::LeftLowerArm,
        Quat::from_rotation_y(-0.25),
    );
    apply_hand_pose(&mut pose, HandSide::Left, &HandPose::relaxed());

    let mut additive_delta = NormalizedPose::default();
    additive_delta.set_bone(HumanoidBone::Spine, Quat::from_rotation_x(-0.03));
    additive_delta.set_bone(HumanoidBone::Chest, Quat::from_rotation_x(-0.02));

    GestureSample {
        pose,
        override_mask: BoneMask::LEFT_ARM
            .union(BoneMask::RIGHT_ARM)
            .union(BoneMask::LEFT_FINGERS)
            .union(BoneMask::RIGHT_FINGERS),
        additive_delta,
        additive_mask: BoneMask::TORSO,
        blend_weight: env,
    }
}

fn sample_thumbs_up(p: f32) -> GestureSample {
    let env = bell_curve(p, 0.20, 0.78);
    let mut pose = NormalizedPose::default();
    pose.set_bone(
        HumanoidBone::RightUpperArm,
        Quat::from_rotation_y(0.72)
            * Quat::from_rotation_z(0.88)
            * Quat::from_rotation_x(-0.92),
    );
    pose.set_bone(
        HumanoidBone::RightLowerArm,
        Quat::from_rotation_y(1.55),
    );
    pose.set_bone(
        HumanoidBone::RightHand,
        Quat::from_rotation_x(-0.25) * Quat::from_rotation_z(-0.12),
    );
    apply_hand_pose(&mut pose, HandSide::Right, &HandPose::thumbs_up());

    pose.set_bone(
        HumanoidBone::LeftUpperArm,
        Quat::from_rotation_y(-0.10)
            * Quat::from_rotation_z(-1.38)
            * Quat::from_rotation_x(0.12),
    );
    pose.set_bone(
        HumanoidBone::LeftLowerArm,
        Quat::from_rotation_y(-0.36),
    );
    apply_hand_pose(&mut pose, HandSide::Left, &HandPose::relaxed());

    let mut additive_delta = NormalizedPose::default();
    additive_delta.set_bone(HumanoidBone::Chest, Quat::from_rotation_y(0.04));

    GestureSample {
        pose,
        override_mask: BoneMask::LEFT_ARM
            .union(BoneMask::RIGHT_ARM)
            .union(BoneMask::LEFT_FINGERS)
            .union(BoneMask::RIGHT_FINGERS),
        additive_delta,
        additive_mask: BoneMask::TORSO,
        blend_weight: env,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_15_active_gestures_produce_finite_normalized_quaternions() {
        assert!(sample_procedural_gesture(AvatarGesture::None, 0.5, None).is_none());

        for g in AvatarGesture::ALL {
            if g == AvatarGesture::None {
                continue;
            }
            for &p in &[0.0, 0.25, 0.5, 0.75, 1.0] {
                let sample = sample_procedural_gesture(g, p, None)
                    .unwrap_or_else(|| panic!("expected sample for {g:?} at {p}"));
                assert!(sample.blend_weight.is_finite());
                assert!((0.0..=1.0).contains(&sample.blend_weight));
                assert!(sample.pose.hips_translation.is_finite());
                assert!(sample.additive_delta.hips_translation.is_finite());
                for bone in HumanoidBone::ALL {
                    let q1 = sample.pose.bone_rotations[bone.index()];
                    let q2 = sample.additive_delta.bone_rotations[bone.index()];
                    assert!(q1.is_finite() && q1.is_normalized(), "{g:?} {bone:?} invalid");
                    assert!(q2.is_finite() && q2.is_normalized(), "{g:?} {bone:?} delta invalid");
                }
            }
        }
    }

    #[test]
    fn gesture_silhouettes_match_anatomy() {
        // Bow: forward spine pitch (> 0 on X axis) and additive Hips/legs/head masks + downward hips_translation
        let bow = sample_procedural_gesture(AvatarGesture::Bow, 0.5, None).unwrap();
        let bow_spine_x = bow.pose.bone_rotations[HumanoidBone::Spine.index()]
            .to_euler(glam::EulerRot::XYZ)
            .0;
        assert!(bow_spine_x > 0.20, "expected bow spine pitch > 0.20, got {bow_spine_x}");
        assert!(bow.additive_mask.contains(HumanoidBone::Hips));
        assert!(bow.additive_mask.contains(HumanoidBone::LeftLowerLeg));
        assert!(bow.additive_mask.contains(HumanoidBone::RightLowerLeg));
        assert!(bow.additive_mask.contains(HumanoidBone::Neck));
        assert!(bow.additive_mask.contains(HumanoidBone::Head));
        assert!(bow.additive_delta.hips_translation.y < -0.01);

        // Cheer: both arms raised (arm bone directions have positive Y) and Hips bounce
        let cheer = sample_procedural_gesture(AvatarGesture::Cheer, 0.375, None).unwrap();
        let l_arm = cheer.pose.bone_rotations[HumanoidBone::LeftUpperArm.index()] * Vec3::X;
        let r_arm = cheer.pose.bone_rotations[HumanoidBone::RightUpperArm.index()] * Vec3::NEG_X;
        assert!(l_arm.y > 0.35 && r_arm.y > 0.35, "expected cheer arms raised: {l_arm:?} {r_arm:?}");
        assert!(cheer.additive_mask.contains(HumanoidBone::Hips));
        assert!(cheer.additive_delta.hips_translation.y > 0.0);

        // Point: index extended (small curl), middle curled (large curl)
        let point = sample_procedural_gesture(AvatarGesture::Point, 0.5, None).unwrap();
        let r_idx = point.pose.bone_rotations[HumanoidBone::RightIndexProximal.index()].angle_between(Quat::IDENTITY);
        let r_mid = point.pose.bone_rotations[HumanoidBone::RightMiddleProximal.index()].angle_between(Quat::IDENTITY);
        assert!(r_mid > r_idx + 0.5, "expected middle curled more than index in Point");

        // Peace: index & middle extended, ring curled
        let peace = sample_procedural_gesture(AvatarGesture::Peace, 0.5, None).unwrap();
        let p_mid = peace.pose.bone_rotations[HumanoidBone::RightMiddleProximal.index()].angle_between(Quat::IDENTITY);
        let p_ring = peace.pose.bone_rotations[HumanoidBone::RightRingProximal.index()].angle_between(Quat::IDENTITY);
        assert!(p_ring > p_mid + 0.5, "expected ring curled more than middle in Peace");

        // ThumbsUp: index curled, thumb extended
        let thumbs = sample_procedural_gesture(AvatarGesture::ThumbsUp, 0.5, None).unwrap();
        let t_idx = thumbs.pose.bone_rotations[HumanoidBone::RightIndexProximal.index()].angle_between(Quat::IDENTITY);
        let t_thumb = thumbs.pose.bone_rotations[HumanoidBone::RightThumbProximal.index()].angle_between(Quat::IDENTITY);
        assert!(t_idx > t_thumb + 0.5, "expected index curled more than thumb in ThumbsUp");

        // Salute: right hand raised near head, straight fingers
        let salute = sample_procedural_gesture(AvatarGesture::Salute, 0.5, None).unwrap();
        let s_forearm = (salute.pose.bone_rotations[HumanoidBone::RightUpperArm.index()]
            * salute.pose.bone_rotations[HumanoidBone::RightLowerArm.index()])
            * Vec3::NEG_X;
        assert!(s_forearm.y > 0.5, "expected salute forearm raised, got {s_forearm:?}");

        // Clap: both forearms drawn inward toward center
        let clap = sample_procedural_gesture(AvatarGesture::Clap, 0.5, None).unwrap();
        let c_l_fore = (clap.pose.bone_rotations[HumanoidBone::LeftUpperArm.index()]
            * clap.pose.bone_rotations[HumanoidBone::LeftLowerArm.index()])
            * Vec3::X;
        let c_r_fore = (clap.pose.bone_rotations[HumanoidBone::RightUpperArm.index()]
            * clap.pose.bone_rotations[HumanoidBone::RightLowerArm.index()])
            * Vec3::NEG_X;
        assert!(c_l_fore.z > 0.4 && c_r_fore.z > 0.4, "expected clap forearms forward/inward");
    }

    #[test]
    fn all_15_gestures_obey_1dof_elbow_hinge_kinematics() {
        for g in AvatarGesture::ALL {
            if g == AvatarGesture::None {
                continue;
            }
            for &p in &[0.15, 0.35, 0.5, 0.65, 0.85] {
                let sample = sample_procedural_gesture(g, p, None)
                    .unwrap_or_else(|| panic!("expected sample for {g:?} at {p}"));
                let l_rot = sample.pose.bone_rotations[HumanoidBone::LeftLowerArm.index()];
                let (ly, lx, lz) = l_rot.to_euler(glam::EulerRot::YXZ);
                assert!(
                    lx.abs() < 0.05 && lz.abs() < 0.05 && ly <= 0.01,
                    "{g:?} p={p} LeftLowerArm violated 1-DOF Y hinge: euler_yxz=({ly}, {lx}, {lz})"
                );

                let r_rot = sample.pose.bone_rotations[HumanoidBone::RightLowerArm.index()];
                let (ry, rx, rz) = r_rot.to_euler(glam::EulerRot::YXZ);
                assert!(
                    rx.abs() < 0.05 && rz.abs() < 0.05 && ry >= -0.01,
                    "{g:?} p={p} RightLowerArm violated 1-DOF Y hinge: euler_yxz=({ry}, {rx}, {rz})"
                );
            }
        }
    }
}
