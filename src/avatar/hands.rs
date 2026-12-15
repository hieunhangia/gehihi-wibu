use glam::Quat;

use crate::avatar::humanoid::{HumanoidBone, NormalizedPose};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandSide {
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct FingerPose {
    pub proximal_curl: f32,
    pub intermediate_curl: f32,
    pub distal_curl: f32,
    pub spread: f32,
}

impl FingerPose {
    #[inline]
    pub fn lerp(self, other: Self, t: f32) -> Self {
        let t = sanitize_unit(t);
        Self {
            proximal_curl: lerp_f32(self.proximal_curl, other.proximal_curl, t),
            intermediate_curl: lerp_f32(self.intermediate_curl, other.intermediate_curl, t),
            distal_curl: lerp_f32(self.distal_curl, other.distal_curl, t),
            spread: lerp_f32(self.spread, other.spread, t),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ThumbPose {
    pub metacarpal_curl: f32,
    pub proximal_curl: f32,
    pub distal_curl: f32,
    pub oppose: f32,
}

impl ThumbPose {
    #[inline]
    pub fn lerp(self, other: Self, t: f32) -> Self {
        let t = sanitize_unit(t);
        Self {
            metacarpal_curl: lerp_f32(self.metacarpal_curl, other.metacarpal_curl, t),
            proximal_curl: lerp_f32(self.proximal_curl, other.proximal_curl, t),
            distal_curl: lerp_f32(self.distal_curl, other.distal_curl, t),
            oppose: lerp_f32(self.oppose, other.oppose, t),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HandPose {
    pub thumb: ThumbPose,
    pub index: FingerPose,
    pub middle: FingerPose,
    pub ring: FingerPose,
    pub little: FingerPose,
}

impl Default for HandPose {
    fn default() -> Self {
        Self::relaxed()
    }
}

impl HandPose {
    #[inline]
    pub fn lerp(self, other: Self, t: f32) -> Self {
        let t = sanitize_unit(t);
        Self {
            thumb: self.thumb.lerp(other.thumb, t),
            index: self.index.lerp(other.index, t),
            middle: self.middle.lerp(other.middle, t),
            ring: self.ring.lerp(other.ring, t),
            little: self.little.lerp(other.little, t),
        }
    }

    pub const fn relaxed() -> Self {
        Self {
            thumb: ThumbPose {
                metacarpal_curl: 0.12,
                proximal_curl: 0.14,
                distal_curl: 0.10,
                oppose: 0.22,
            },
            index: FingerPose {
                proximal_curl: 0.18,
                intermediate_curl: 0.22,
                distal_curl: 0.14,
                spread: 0.04,
            },
            middle: FingerPose {
                proximal_curl: 0.24,
                intermediate_curl: 0.28,
                distal_curl: 0.18,
                spread: 0.01,
            },
            ring: FingerPose {
                proximal_curl: 0.30,
                intermediate_curl: 0.34,
                distal_curl: 0.22,
                spread: -0.02,
            },
            little: FingerPose {
                proximal_curl: 0.36,
                intermediate_curl: 0.40,
                distal_curl: 0.26,
                spread: -0.05,
            },
        }
    }

    pub const fn open_palm() -> Self {
        Self {
            thumb: ThumbPose {
                metacarpal_curl: 0.04,
                proximal_curl: 0.05,
                distal_curl: 0.03,
                oppose: 0.15,
            },
            index: FingerPose {
                proximal_curl: 0.04,
                intermediate_curl: 0.06,
                distal_curl: 0.04,
                spread: 0.12,
            },
            middle: FingerPose {
                proximal_curl: 0.05,
                intermediate_curl: 0.07,
                distal_curl: 0.05,
                spread: 0.03,
            },
            ring: FingerPose {
                proximal_curl: 0.07,
                intermediate_curl: 0.09,
                distal_curl: 0.06,
                spread: -0.06,
            },
            little: FingerPose {
                proximal_curl: 0.09,
                intermediate_curl: 0.10,
                distal_curl: 0.07,
                spread: -0.14,
            },
        }
    }

    pub const fn wave_open() -> Self {
        Self {
            thumb: ThumbPose {
                metacarpal_curl: 0.06,
                proximal_curl: 0.08,
                distal_curl: 0.05,
                oppose: 0.18,
            },
            index: FingerPose {
                proximal_curl: 0.08,
                intermediate_curl: 0.10,
                distal_curl: 0.07,
                spread: 0.09,
            },
            middle: FingerPose {
                proximal_curl: 0.09,
                intermediate_curl: 0.11,
                distal_curl: 0.08,
                spread: 0.02,
            },
            ring: FingerPose {
                proximal_curl: 0.11,
                intermediate_curl: 0.13,
                distal_curl: 0.09,
                spread: -0.04,
            },
            little: FingerPose {
                proximal_curl: 0.12,
                intermediate_curl: 0.14,
                distal_curl: 0.10,
                spread: -0.10,
            },
        }
    }

    pub const fn conversational() -> Self {
        Self {
            thumb: ThumbPose {
                metacarpal_curl: 0.10,
                proximal_curl: 0.12,
                distal_curl: 0.08,
                oppose: 0.25,
            },
            index: FingerPose {
                proximal_curl: 0.12,
                intermediate_curl: 0.16,
                distal_curl: 0.10,
                spread: 0.06,
            },
            middle: FingerPose {
                proximal_curl: 0.18,
                intermediate_curl: 0.22,
                distal_curl: 0.14,
                spread: 0.01,
            },
            ring: FingerPose {
                proximal_curl: 0.28,
                intermediate_curl: 0.34,
                distal_curl: 0.22,
                spread: -0.03,
            },
            little: FingerPose {
                proximal_curl: 0.35,
                intermediate_curl: 0.42,
                distal_curl: 0.28,
                spread: -0.06,
            },
        }
    }

    pub const fn thinking() -> Self {
        Self {
            thumb: ThumbPose {
                metacarpal_curl: 0.18,
                proximal_curl: 0.22,
                distal_curl: 0.16,
                oppose: 0.35,
            },
            index: FingerPose {
                proximal_curl: 0.22,
                intermediate_curl: 0.32,
                distal_curl: 0.24,
                spread: 0.03,
            },
            middle: FingerPose {
                proximal_curl: 0.68,
                intermediate_curl: 0.85,
                distal_curl: 0.55,
                spread: 0.0,
            },
            ring: FingerPose {
                proximal_curl: 0.78,
                intermediate_curl: 0.95,
                distal_curl: 0.62,
                spread: -0.02,
            },
            little: FingerPose {
                proximal_curl: 0.85,
                intermediate_curl: 1.00,
                distal_curl: 0.68,
                spread: -0.04,
            },
        }
    }

    pub const fn loose_fist() -> Self {
        Self {
            thumb: ThumbPose {
                metacarpal_curl: 0.35,
                proximal_curl: 0.45,
                distal_curl: 0.35,
                oppose: 0.55,
            },
            index: FingerPose {
                proximal_curl: 0.75,
                intermediate_curl: 0.95,
                distal_curl: 0.65,
                spread: 0.0,
            },
            middle: FingerPose {
                proximal_curl: 0.82,
                intermediate_curl: 1.02,
                distal_curl: 0.70,
                spread: 0.0,
            },
            ring: FingerPose {
                proximal_curl: 0.88,
                intermediate_curl: 1.08,
                distal_curl: 0.74,
                spread: 0.0,
            },
            little: FingerPose {
                proximal_curl: 0.92,
                intermediate_curl: 1.12,
                distal_curl: 0.78,
                spread: 0.0,
            },
        }
    }

    pub const fn point_index() -> Self {
        Self {
            thumb: ThumbPose {
                metacarpal_curl: 0.35,
                proximal_curl: 0.48,
                distal_curl: 0.35,
                oppose: 0.52,
            },
            index: FingerPose {
                proximal_curl: 0.04,
                intermediate_curl: 0.05,
                distal_curl: 0.03,
                spread: 0.02,
            },
            middle: FingerPose {
                proximal_curl: 1.00,
                intermediate_curl: 1.20,
                distal_curl: 0.85,
                spread: 0.0,
            },
            ring: FingerPose {
                proximal_curl: 1.05,
                intermediate_curl: 1.24,
                distal_curl: 0.88,
                spread: 0.0,
            },
            little: FingerPose {
                proximal_curl: 1.08,
                intermediate_curl: 1.25,
                distal_curl: 0.90,
                spread: 0.0,
            },
        }
    }

    pub const fn peace() -> Self {
        Self {
            thumb: ThumbPose {
                metacarpal_curl: 0.40,
                proximal_curl: 0.52,
                distal_curl: 0.40,
                oppose: 0.60,
            },
            index: FingerPose {
                proximal_curl: 0.05,
                intermediate_curl: 0.06,
                distal_curl: 0.04,
                spread: 0.14,
            },
            middle: FingerPose {
                proximal_curl: 0.06,
                intermediate_curl: 0.08,
                distal_curl: 0.05,
                spread: -0.10,
            },
            ring: FingerPose {
                proximal_curl: 1.02,
                intermediate_curl: 1.22,
                distal_curl: 0.85,
                spread: 0.0,
            },
            little: FingerPose {
                proximal_curl: 1.06,
                intermediate_curl: 1.25,
                distal_curl: 0.88,
                spread: 0.0,
            },
        }
    }

    pub const fn thumbs_up() -> Self {
        Self {
            thumb: ThumbPose {
                metacarpal_curl: -0.08,
                proximal_curl: -0.05,
                distal_curl: -0.02,
                oppose: 0.12,
            },
            index: FingerPose {
                proximal_curl: 1.02,
                intermediate_curl: 1.22,
                distal_curl: 0.85,
                spread: 0.0,
            },
            middle: FingerPose {
                proximal_curl: 1.06,
                intermediate_curl: 1.25,
                distal_curl: 0.88,
                spread: 0.0,
            },
            ring: FingerPose {
                proximal_curl: 1.08,
                intermediate_curl: 1.26,
                distal_curl: 0.90,
                spread: 0.0,
            },
            little: FingerPose {
                proximal_curl: 1.10,
                intermediate_curl: 1.28,
                distal_curl: 0.92,
                spread: 0.0,
            },
        }
    }

    pub const fn salute() -> Self {
        Self {
            thumb: ThumbPose {
                metacarpal_curl: 0.18,
                proximal_curl: 0.22,
                distal_curl: 0.15,
                oppose: 0.35,
            },
            index: FingerPose {
                proximal_curl: 0.04,
                intermediate_curl: 0.05,
                distal_curl: 0.03,
                spread: -0.02,
            },
            middle: FingerPose {
                proximal_curl: 0.04,
                intermediate_curl: 0.05,
                distal_curl: 0.03,
                spread: 0.0,
            },
            ring: FingerPose {
                proximal_curl: 0.05,
                intermediate_curl: 0.06,
                distal_curl: 0.04,
                spread: 0.01,
            },
            little: FingerPose {
                proximal_curl: 0.06,
                intermediate_curl: 0.07,
                distal_curl: 0.05,
                spread: 0.02,
            },
        }
    }
}

/// Writes all 15 finger bone rotations for `side` into `pose` in Canonical Normalized Humanoid Space.
pub fn apply_hand_pose(pose: &mut NormalizedPose, side: HandSide, hand: &HandPose) {
    let sign: f32 = match side {
        HandSide::Left => 1.0,
        HandSide::Right => -1.0,
    };

    let (
        thumb_meta,
        thumb_prox,
        thumb_dist,
        index_prox,
        index_inter,
        index_dist,
        middle_prox,
        middle_inter,
        middle_dist,
        ring_prox,
        ring_inter,
        ring_dist,
        little_prox,
        little_inter,
        little_dist,
    ) = match side {
        HandSide::Left => (
            HumanoidBone::LeftThumbMetacarpal,
            HumanoidBone::LeftThumbProximal,
            HumanoidBone::LeftThumbDistal,
            HumanoidBone::LeftIndexProximal,
            HumanoidBone::LeftIndexIntermediate,
            HumanoidBone::LeftIndexDistal,
            HumanoidBone::LeftMiddleProximal,
            HumanoidBone::LeftMiddleIntermediate,
            HumanoidBone::LeftMiddleDistal,
            HumanoidBone::LeftRingProximal,
            HumanoidBone::LeftRingIntermediate,
            HumanoidBone::LeftRingDistal,
            HumanoidBone::LeftLittleProximal,
            HumanoidBone::LeftLittleIntermediate,
            HumanoidBone::LeftLittleDistal,
        ),
        HandSide::Right => (
            HumanoidBone::RightThumbMetacarpal,
            HumanoidBone::RightThumbProximal,
            HumanoidBone::RightThumbDistal,
            HumanoidBone::RightIndexProximal,
            HumanoidBone::RightIndexIntermediate,
            HumanoidBone::RightIndexDistal,
            HumanoidBone::RightMiddleProximal,
            HumanoidBone::RightMiddleIntermediate,
            HumanoidBone::RightMiddleDistal,
            HumanoidBone::RightRingProximal,
            HumanoidBone::RightRingIntermediate,
            HumanoidBone::RightRingDistal,
            HumanoidBone::RightLittleProximal,
            HumanoidBone::RightLittleIntermediate,
            HumanoidBone::RightLittleDistal,
        ),
    };

    let oppose = finite_or(hand.thumb.oppose, 0.0);
    let t_meta = finite_or(hand.thumb.metacarpal_curl, 0.0);
    let t_prox = finite_or(hand.thumb.proximal_curl, 0.0);
    let t_dist = finite_or(hand.thumb.distal_curl, 0.0);

    pose.set_bone(
        thumb_meta,
        Quat::from_rotation_y(-sign * oppose)
            * Quat::from_rotation_x(t_meta * 0.65)
            * Quat::from_rotation_z(-sign * t_meta * 0.55),
    );
    pose.set_bone(
        thumb_prox,
        Quat::from_rotation_x(t_prox * 0.65) * Quat::from_rotation_z(-sign * t_prox * 0.45),
    );
    pose.set_bone(
        thumb_dist,
        Quat::from_rotation_x(t_dist * 0.60) * Quat::from_rotation_z(-sign * t_dist * 0.35),
    );

    apply_four_finger(pose, sign, &hand.index, index_prox, index_inter, index_dist);
    apply_four_finger(pose, sign, &hand.middle, middle_prox, middle_inter, middle_dist);
    apply_four_finger(pose, sign, &hand.ring, ring_prox, ring_inter, ring_dist);
    apply_four_finger(pose, sign, &hand.little, little_prox, little_inter, little_dist);
}

#[inline]
fn apply_four_finger(
    pose: &mut NormalizedPose,
    sign: f32,
    finger: &FingerPose,
    prox_bone: HumanoidBone,
    inter_bone: HumanoidBone,
    dist_bone: HumanoidBone,
) {
    let spread = finite_or(finger.spread, 0.0);
    let prox = finite_or(finger.proximal_curl, 0.0);
    let inter = finite_or(finger.intermediate_curl, 0.0);
    let dist = finite_or(finger.distal_curl, 0.0);

    pose.set_bone(
        prox_bone,
        Quat::from_rotation_y(-sign * spread) * Quat::from_rotation_z(-sign * prox),
    );
    pose.set_bone(inter_bone, Quat::from_rotation_z(-sign * inter));
    pose.set_bone(dist_bone, Quat::from_rotation_z(-sign * dist));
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
fn lerp_f32(a: f32, b: f32, t: f32) -> f32 {
    let a = finite_or(a, 0.0);
    let b = finite_or(b, 0.0);
    a + (b - a) * t
}

#[inline]
fn finite_or(v: f32, default: f32) -> f32 {
    if v.is_finite() { v } else { default }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::f32::consts::FRAC_PI_2;

    use glam::{Mat4, Vec3};

    use super::*;
    use crate::avatar::humanoid::RigCalibration;
    use crate::avatar::vrm::{VrmNode, VrmVersion};

    fn build_hand_test_rig(version: VrmVersion) -> (Vec<VrmNode>, Vec<usize>, RigCalibration) {
        let sign = if version == VrmVersion::Vrm0 { -1.0 } else { 1.0 };
        // Nodes:
        // 0: Hips
        // 1: LeftHand, 2: LeftIndexProximal, 3: LeftIndexIntermediate, 4: LeftIndexDistal
        // 5: RightHand, 6: RightIndexProximal, 7: RightIndexIntermediate, 8: RightIndexDistal
        let nodes = vec![
            VrmNode {
                parent: None,
                children: vec![1, 5],
                translation: Vec3::new(0.0, 0.85, 0.0),
                rotation: Quat::IDENTITY,
                scale: Vec3::ONE,
            },
            VrmNode {
                parent: Some(0),
                children: vec![2],
                translation: Vec3::new(0.6 * sign, 0.4, 0.0),
                rotation: Quat::IDENTITY,
                scale: Vec3::ONE,
            },
            VrmNode {
                parent: Some(1),
                children: vec![3],
                translation: Vec3::new(0.08 * sign, 0.0, 0.0),
                rotation: Quat::IDENTITY,
                scale: Vec3::ONE,
            },
            VrmNode {
                parent: Some(2),
                children: vec![4],
                translation: Vec3::new(0.04 * sign, 0.0, 0.0),
                rotation: Quat::IDENTITY,
                scale: Vec3::ONE,
            },
            VrmNode {
                parent: Some(3),
                children: vec![],
                translation: Vec3::new(0.03 * sign, 0.0, 0.0),
                rotation: Quat::IDENTITY,
                scale: Vec3::ONE,
            },
            VrmNode {
                parent: Some(0),
                children: vec![6],
                translation: Vec3::new(-0.6 * sign, 0.4, 0.0),
                rotation: Quat::IDENTITY,
                scale: Vec3::ONE,
            },
            VrmNode {
                parent: Some(5),
                children: vec![7],
                translation: Vec3::new(-0.08 * sign, 0.0, 0.0),
                rotation: Quat::IDENTITY,
                scale: Vec3::ONE,
            },
            VrmNode {
                parent: Some(6),
                children: vec![8],
                translation: Vec3::new(-0.04 * sign, 0.0, 0.0),
                rotation: Quat::IDENTITY,
                scale: Vec3::ONE,
            },
            VrmNode {
                parent: Some(7),
                children: vec![],
                translation: Vec3::new(-0.03 * sign, 0.0, 0.0),
                rotation: Quat::IDENTITY,
                scale: Vec3::ONE,
            },
        ];
        let topo_order: Vec<usize> = (0..nodes.len()).collect();
        let mut humanoid = HashMap::new();
        humanoid.insert(HumanoidBone::Hips, 0);
        humanoid.insert(HumanoidBone::LeftHand, 1);
        humanoid.insert(HumanoidBone::LeftIndexProximal, 2);
        humanoid.insert(HumanoidBone::LeftIndexIntermediate, 3);
        humanoid.insert(HumanoidBone::LeftIndexDistal, 4);
        humanoid.insert(HumanoidBone::RightHand, 5);
        humanoid.insert(HumanoidBone::RightIndexProximal, 6);
        humanoid.insert(HumanoidBone::RightIndexIntermediate, 7);
        humanoid.insert(HumanoidBone::RightIndexDistal, 8);

        let cal = RigCalibration::build(version, &nodes, &topo_order, &humanoid);
        (nodes, topo_order, cal)
    }

    #[test]
    fn curling_left_and_right_index_bends_toward_palm_in_both_vrm_versions() {
        for version in [VrmVersion::Vrm0, VrmVersion::Vrm1] {
            let (nodes, topo, cal) = build_hand_test_rig(version);
            let mut pose = NormalizedPose::default();
            let mut curled = HandPose::open_palm();
            curled.index.proximal_curl = FRAC_PI_2;
            curled.index.intermediate_curl = 0.0;
            curled.index.distal_curl = 0.0;
            curled.index.spread = 0.0;
            apply_hand_pose(&mut pose, HandSide::Left, &curled);
            apply_hand_pose(&mut pose, HandSide::Right, &curled);

            let mut local_trans = vec![Vec3::ZERO; nodes.len()];
            let mut local_rots = vec![Quat::IDENTITY; nodes.len()];
            let mut world = vec![Mat4::IDENTITY; nodes.len()];
            cal.apply_normalized_pose(
                &nodes,
                &topo,
                &pose,
                &mut local_trans,
                &mut local_rots,
                &mut world,
            );

            let l_dir = (world[4].w_axis.truncate() - world[2].w_axis.truncate()).normalize();
            let r_dir = (world[8].w_axis.truncate() - world[6].w_axis.truncate()).normalize();
            assert!(
                l_dir.y < -0.95,
                "{version:?} left index curl should point -Y (toward palm), got {l_dir:?}"
            );
            assert!(
                r_dir.y < -0.95,
                "{version:?} right index curl should point -Y (toward palm), got {r_dir:?}"
            );
        }
    }

    #[test]
    fn relaxed_hand_has_natural_cascade_and_lerp_interpolates_smoothly() {
        let relaxed = HandPose::relaxed();
        assert!(relaxed.index.proximal_curl > 0.0);
        assert!(relaxed.middle.proximal_curl > relaxed.index.proximal_curl);
        assert!(relaxed.ring.proximal_curl > relaxed.middle.proximal_curl);
        assert!(relaxed.little.proximal_curl > relaxed.ring.proximal_curl);
        assert!(relaxed.little.proximal_curl < 0.6);

        let open = HandPose::open_palm();
        let mid = open.lerp(HandPose::loose_fist(), 0.5);
        assert!(mid.index.proximal_curl > open.index.proximal_curl);
        assert!(mid.index.proximal_curl < HandPose::loose_fist().index.proximal_curl);

        // Non-finite t clamps safely to 0.0
        assert_eq!(open.lerp(HandPose::loose_fist(), f32::NAN), open);
    }

    #[test]
    fn apply_hand_pose_sets_all_15_finger_bones_per_side() {
        let mut pose = NormalizedPose::default();
        apply_hand_pose(&mut pose, HandSide::Left, &HandPose::relaxed());
        for bone in HumanoidBone::ALL.into_iter().filter(|b| b.is_left_finger()) {
            assert!(pose.bone_mask.contains(bone), "missing left bone {bone:?}");
            assert!(pose.bone_rotations[bone.index()].is_normalized());
        }
        for bone in HumanoidBone::ALL.into_iter().filter(|b| b.is_right_finger()) {
            assert!(!pose.bone_mask.contains(bone), "unexpected right bone {bone:?}");
        }

        apply_hand_pose(&mut pose, HandSide::Right, &HandPose::peace());
        for bone in HumanoidBone::ALL.into_iter().filter(|b| b.is_right_finger()) {
            assert!(pose.bone_mask.contains(bone), "missing right bone {bone:?}");
            assert!(pose.bone_rotations[bone.index()].is_normalized());
        }
    }
}
