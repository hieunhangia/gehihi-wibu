use std::collections::HashMap;
use std::f32::consts::PI;

use glam::{Mat4, Quat, Vec3};

use crate::model::{AvatarNode, evaluate_world_matrices};

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HumanoidBone {
    // Body / Head / Eyes / Jaw (9)
    Hips = 0,
    Spine = 1,
    Chest = 2,
    UpperChest = 3,
    Neck = 4,
    Head = 5,
    LeftEye = 6,
    RightEye = 7,
    Jaw = 8,

    // Arms / Hands (8)
    LeftShoulder = 9,
    RightShoulder = 10,
    LeftUpperArm = 11,
    RightUpperArm = 12,
    LeftLowerArm = 13,
    RightLowerArm = 14,
    LeftHand = 15,
    RightHand = 16,

    // Legs / Feet (8)
    LeftUpperLeg = 17,
    RightUpperLeg = 18,
    LeftLowerLeg = 19,
    RightLowerLeg = 20,
    LeftFoot = 21,
    RightFoot = 22,
    LeftToes = 23,
    RightToes = 24,

    // Left Fingers (15)
    LeftThumbMetacarpal = 25,
    LeftThumbProximal = 26,
    LeftThumbDistal = 27,
    LeftIndexProximal = 28,
    LeftIndexIntermediate = 29,
    LeftIndexDistal = 30,
    LeftMiddleProximal = 31,
    LeftMiddleIntermediate = 32,
    LeftMiddleDistal = 33,
    LeftRingProximal = 34,
    LeftRingIntermediate = 35,
    LeftRingDistal = 36,
    LeftLittleProximal = 37,
    LeftLittleIntermediate = 38,
    LeftLittleDistal = 39,

    // Right Fingers (15)
    RightThumbMetacarpal = 40,
    RightThumbProximal = 41,
    RightThumbDistal = 42,
    RightIndexProximal = 43,
    RightIndexIntermediate = 44,
    RightIndexDistal = 45,
    RightMiddleProximal = 46,
    RightMiddleIntermediate = 47,
    RightMiddleDistal = 48,
    RightRingProximal = 49,
    RightRingIntermediate = 50,
    RightRingDistal = 51,
    RightLittleProximal = 52,
    RightLittleIntermediate = 53,
    RightLittleDistal = 54,
}

impl HumanoidBone {
    pub const COUNT: usize = 55;

    pub const ALL: [HumanoidBone; Self::COUNT] = [
        Self::Hips,
        Self::Spine,
        Self::Chest,
        Self::UpperChest,
        Self::Neck,
        Self::Head,
        Self::LeftEye,
        Self::RightEye,
        Self::Jaw,
        Self::LeftShoulder,
        Self::RightShoulder,
        Self::LeftUpperArm,
        Self::RightUpperArm,
        Self::LeftLowerArm,
        Self::RightLowerArm,
        Self::LeftHand,
        Self::RightHand,
        Self::LeftUpperLeg,
        Self::RightUpperLeg,
        Self::LeftLowerLeg,
        Self::RightLowerLeg,
        Self::LeftFoot,
        Self::RightFoot,
        Self::LeftToes,
        Self::RightToes,
        Self::LeftThumbMetacarpal,
        Self::LeftThumbProximal,
        Self::LeftThumbDistal,
        Self::LeftIndexProximal,
        Self::LeftIndexIntermediate,
        Self::LeftIndexDistal,
        Self::LeftMiddleProximal,
        Self::LeftMiddleIntermediate,
        Self::LeftMiddleDistal,
        Self::LeftRingProximal,
        Self::LeftRingIntermediate,
        Self::LeftRingDistal,
        Self::LeftLittleProximal,
        Self::LeftLittleIntermediate,
        Self::LeftLittleDistal,
        Self::RightThumbMetacarpal,
        Self::RightThumbProximal,
        Self::RightThumbDistal,
        Self::RightIndexProximal,
        Self::RightIndexIntermediate,
        Self::RightIndexDistal,
        Self::RightMiddleProximal,
        Self::RightMiddleIntermediate,
        Self::RightMiddleDistal,
        Self::RightRingProximal,
        Self::RightRingIntermediate,
        Self::RightRingDistal,
        Self::RightLittleProximal,
        Self::RightLittleIntermediate,
        Self::RightLittleDistal,
    ];

    #[inline]
    pub const fn index(self) -> usize {
        self as usize
    }

    #[inline]
    pub const fn bit(self) -> u64 {
        1u64 << (self as u8)
    }

    #[inline]
    pub const fn is_left_finger(self) -> bool {
        let idx = self as u8;
        idx >= Self::LeftThumbMetacarpal as u8 && idx <= Self::LeftLittleDistal as u8
    }

    #[inline]
    pub const fn is_right_finger(self) -> bool {
        let idx = self as u8;
        idx >= Self::RightThumbMetacarpal as u8 && idx <= Self::RightLittleDistal as u8
    }

    #[inline]
    pub const fn is_finger(self) -> bool {
        self.is_left_finger() || self.is_right_finger()
    }

    pub fn from_vrm1_name(name: &str) -> Option<Self> {
        match name {
            "hips" => Some(Self::Hips),
            "spine" => Some(Self::Spine),
            "chest" => Some(Self::Chest),
            "upperChest" => Some(Self::UpperChest),
            "neck" => Some(Self::Neck),
            "head" => Some(Self::Head),
            "leftEye" => Some(Self::LeftEye),
            "rightEye" => Some(Self::RightEye),
            "jaw" => Some(Self::Jaw),
            "leftShoulder" => Some(Self::LeftShoulder),
            "rightShoulder" => Some(Self::RightShoulder),
            "leftUpperArm" => Some(Self::LeftUpperArm),
            "rightUpperArm" => Some(Self::RightUpperArm),
            "leftLowerArm" => Some(Self::LeftLowerArm),
            "rightLowerArm" => Some(Self::RightLowerArm),
            "leftHand" => Some(Self::LeftHand),
            "rightHand" => Some(Self::RightHand),
            "leftUpperLeg" => Some(Self::LeftUpperLeg),
            "rightUpperLeg" => Some(Self::RightUpperLeg),
            "leftLowerLeg" => Some(Self::LeftLowerLeg),
            "rightLowerLeg" => Some(Self::RightLowerLeg),
            "leftFoot" => Some(Self::LeftFoot),
            "rightFoot" => Some(Self::RightFoot),
            "leftToes" => Some(Self::LeftToes),
            "rightToes" => Some(Self::RightToes),
            "leftThumbMetacarpal" => Some(Self::LeftThumbMetacarpal),
            "leftThumbProximal" => Some(Self::LeftThumbProximal),
            "leftThumbDistal" => Some(Self::LeftThumbDistal),
            "leftIndexProximal" => Some(Self::LeftIndexProximal),
            "leftIndexIntermediate" => Some(Self::LeftIndexIntermediate),
            "leftIndexDistal" => Some(Self::LeftIndexDistal),
            "leftMiddleProximal" => Some(Self::LeftMiddleProximal),
            "leftMiddleIntermediate" => Some(Self::LeftMiddleIntermediate),
            "leftMiddleDistal" => Some(Self::LeftMiddleDistal),
            "leftRingProximal" => Some(Self::LeftRingProximal),
            "leftRingIntermediate" => Some(Self::LeftRingIntermediate),
            "leftRingDistal" => Some(Self::LeftRingDistal),
            "leftLittleProximal" => Some(Self::LeftLittleProximal),
            "leftLittleIntermediate" => Some(Self::LeftLittleIntermediate),
            "leftLittleDistal" => Some(Self::LeftLittleDistal),
            "rightThumbMetacarpal" => Some(Self::RightThumbMetacarpal),
            "rightThumbProximal" => Some(Self::RightThumbProximal),
            "rightThumbDistal" => Some(Self::RightThumbDistal),
            "rightIndexProximal" => Some(Self::RightIndexProximal),
            "rightIndexIntermediate" => Some(Self::RightIndexIntermediate),
            "rightIndexDistal" => Some(Self::RightIndexDistal),
            "rightMiddleProximal" => Some(Self::RightMiddleProximal),
            "rightMiddleIntermediate" => Some(Self::RightMiddleIntermediate),
            "rightMiddleDistal" => Some(Self::RightMiddleDistal),
            "rightRingProximal" => Some(Self::RightRingProximal),
            "rightRingIntermediate" => Some(Self::RightRingIntermediate),
            "rightRingDistal" => Some(Self::RightRingDistal),
            "rightLittleProximal" => Some(Self::RightLittleProximal),
            "rightLittleIntermediate" => Some(Self::RightLittleIntermediate),
            "rightLittleDistal" => Some(Self::RightLittleDistal),
            _ => None,
        }
    }

    pub fn from_vrm0_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "hips" => Some(Self::Hips),
            "spine" => Some(Self::Spine),
            "chest" => Some(Self::Chest),
            "upperchest" => Some(Self::UpperChest),
            "neck" => Some(Self::Neck),
            "head" => Some(Self::Head),
            "lefteye" => Some(Self::LeftEye),
            "righteye" => Some(Self::RightEye),
            "jaw" => Some(Self::Jaw),
            "leftshoulder" => Some(Self::LeftShoulder),
            "rightshoulder" => Some(Self::RightShoulder),
            "leftupperarm" => Some(Self::LeftUpperArm),
            "rightupperarm" => Some(Self::RightUpperArm),
            "leftlowerarm" => Some(Self::LeftLowerArm),
            "rightlowerarm" => Some(Self::RightLowerArm),
            "lefthand" => Some(Self::LeftHand),
            "righthand" => Some(Self::RightHand),
            "leftupperleg" => Some(Self::LeftUpperLeg),
            "rightupperleg" => Some(Self::RightUpperLeg),
            "leftlowerleg" => Some(Self::LeftLowerLeg),
            "rightlowerleg" => Some(Self::RightLowerLeg),
            "leftfoot" => Some(Self::LeftFoot),
            "rightfoot" => Some(Self::RightFoot),
            "lefttoes" => Some(Self::LeftToes),
            "righttoes" => Some(Self::RightToes),
            // VRM 0.0 -> 1.0 thumb mapping compatibility:
            // VRM 0.0 uses Proximal/Intermediate/Distal whereas VRM 1.0 uses Metacarpal/Proximal/Distal.
            "leftthumbmetacarpal" | "leftthumbproximal" => Some(Self::LeftThumbMetacarpal),
            "leftthumbintermediate" => Some(Self::LeftThumbProximal),
            "leftthumbdistal" => Some(Self::LeftThumbDistal),
            "leftindexproximal" => Some(Self::LeftIndexProximal),
            "leftindexintermediate" => Some(Self::LeftIndexIntermediate),
            "leftindexdistal" => Some(Self::LeftIndexDistal),
            "leftmiddleproximal" => Some(Self::LeftMiddleProximal),
            "leftmiddleintermediate" => Some(Self::LeftMiddleIntermediate),
            "leftmiddledistal" => Some(Self::LeftMiddleDistal),
            "leftringproximal" => Some(Self::LeftRingProximal),
            "leftringintermediate" => Some(Self::LeftRingIntermediate),
            "leftringdistal" => Some(Self::LeftRingDistal),
            "leftlittleproximal" => Some(Self::LeftLittleProximal),
            "leftlittleintermediate" => Some(Self::LeftLittleIntermediate),
            "leftlittledistal" => Some(Self::LeftLittleDistal),
            "rightthumbmetacarpal" | "rightthumbproximal" => Some(Self::RightThumbMetacarpal),
            "rightthumbintermediate" => Some(Self::RightThumbProximal),
            "rightthumbdistal" => Some(Self::RightThumbDistal),
            "rightindexproximal" => Some(Self::RightIndexProximal),
            "rightindexintermediate" => Some(Self::RightIndexIntermediate),
            "rightindexdistal" => Some(Self::RightIndexDistal),
            "rightmiddleproximal" => Some(Self::RightMiddleProximal),
            "rightmiddleintermediate" => Some(Self::RightMiddleIntermediate),
            "rightmiddledistal" => Some(Self::RightMiddleDistal),
            "rightringproximal" => Some(Self::RightRingProximal),
            "rightringintermediate" => Some(Self::RightRingIntermediate),
            "rightringdistal" => Some(Self::RightRingDistal),
            "rightlittleproximal" => Some(Self::RightLittleProximal),
            "rightlittleintermediate" => Some(Self::RightLittleIntermediate),
            "rightlittledistal" => Some(Self::RightLittleDistal),
            _ => None,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub struct BoneMask(pub u64);

impl BoneMask {
    pub const NONE: Self = Self(0);
    pub const ALL: Self = Self((1u64 << HumanoidBone::COUNT) - 1);

    pub const LOWER_BODY: Self = Self(
        HumanoidBone::Hips.bit()
            | HumanoidBone::LeftUpperLeg.bit()
            | HumanoidBone::RightUpperLeg.bit()
            | HumanoidBone::LeftLowerLeg.bit()
            | HumanoidBone::RightLowerLeg.bit()
            | HumanoidBone::LeftFoot.bit()
            | HumanoidBone::RightFoot.bit()
            | HumanoidBone::LeftToes.bit()
            | HumanoidBone::RightToes.bit(),
    );

    pub const TORSO: Self = Self(
        HumanoidBone::Spine.bit()
            | HumanoidBone::Chest.bit()
            | HumanoidBone::UpperChest.bit(),
    );

    pub const HEAD_NECK: Self = Self(HumanoidBone::Neck.bit() | HumanoidBone::Head.bit());

    pub const EYES: Self = Self(HumanoidBone::LeftEye.bit() | HumanoidBone::RightEye.bit());

    pub const JAW: Self = Self(HumanoidBone::Jaw.bit());

    pub const LEFT_ARM: Self = Self(
        HumanoidBone::LeftShoulder.bit()
            | HumanoidBone::LeftUpperArm.bit()
            | HumanoidBone::LeftLowerArm.bit()
            | HumanoidBone::LeftHand.bit(),
    );

    pub const RIGHT_ARM: Self = Self(
        HumanoidBone::RightShoulder.bit()
            | HumanoidBone::RightUpperArm.bit()
            | HumanoidBone::RightLowerArm.bit()
            | HumanoidBone::RightHand.bit(),
    );

    pub const LEFT_FINGERS: Self = Self(
        HumanoidBone::LeftThumbMetacarpal.bit()
            | HumanoidBone::LeftThumbProximal.bit()
            | HumanoidBone::LeftThumbDistal.bit()
            | HumanoidBone::LeftIndexProximal.bit()
            | HumanoidBone::LeftIndexIntermediate.bit()
            | HumanoidBone::LeftIndexDistal.bit()
            | HumanoidBone::LeftMiddleProximal.bit()
            | HumanoidBone::LeftMiddleIntermediate.bit()
            | HumanoidBone::LeftMiddleDistal.bit()
            | HumanoidBone::LeftRingProximal.bit()
            | HumanoidBone::LeftRingIntermediate.bit()
            | HumanoidBone::LeftRingDistal.bit()
            | HumanoidBone::LeftLittleProximal.bit()
            | HumanoidBone::LeftLittleIntermediate.bit()
            | HumanoidBone::LeftLittleDistal.bit(),
    );

    pub const RIGHT_FINGERS: Self = Self(
        HumanoidBone::RightThumbMetacarpal.bit()
            | HumanoidBone::RightThumbProximal.bit()
            | HumanoidBone::RightThumbDistal.bit()
            | HumanoidBone::RightIndexProximal.bit()
            | HumanoidBone::RightIndexIntermediate.bit()
            | HumanoidBone::RightIndexDistal.bit()
            | HumanoidBone::RightMiddleProximal.bit()
            | HumanoidBone::RightMiddleIntermediate.bit()
            | HumanoidBone::RightMiddleDistal.bit()
            | HumanoidBone::RightRingProximal.bit()
            | HumanoidBone::RightRingIntermediate.bit()
            | HumanoidBone::RightRingDistal.bit()
            | HumanoidBone::RightLittleProximal.bit()
            | HumanoidBone::RightLittleIntermediate.bit()
            | HumanoidBone::RightLittleDistal.bit(),
    );

    pub const UPPER_BODY: Self = Self(
        Self::TORSO.0
            | Self::HEAD_NECK.0
            | Self::EYES.0
            | Self::JAW.0
            | Self::LEFT_ARM.0
            | Self::RIGHT_ARM.0
            | Self::LEFT_FINGERS.0
            | Self::RIGHT_FINGERS.0,
    );

    #[inline]
    pub const fn from_bone(bone: HumanoidBone) -> Self {
        Self(bone.bit())
    }

    #[inline]
    pub const fn with(self, bone: HumanoidBone) -> Self {
        Self(self.0 | bone.bit())
    }

    #[inline]
    pub const fn without(self, bone: HumanoidBone) -> Self {
        Self(self.0 & !bone.bit())
    }

    #[inline]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    #[inline]
    pub const fn intersect(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }

    #[inline]
    pub const fn contains(self, bone: HumanoidBone) -> bool {
        (self.0 & bone.bit()) != 0
    }

    #[inline]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExpressionKey {
    Neutral = 0,
    Happy = 1,
    Angry = 2,
    Sad = 3,
    Relaxed = 4,
    Surprised = 5,
    Blink = 6,
    BlinkLeft = 7,
    BlinkRight = 8,
    Aa = 9,
    Ih = 10,
    Ou = 11,
    Ee = 12,
    Oh = 13,
    LookUp = 14,
    LookDown = 15,
    LookLeft = 16,
    LookRight = 17,
}

impl ExpressionKey {
    pub const COUNT: usize = 18;

    pub const ALL: [ExpressionKey; Self::COUNT] = [
        Self::Neutral,
        Self::Happy,
        Self::Angry,
        Self::Sad,
        Self::Relaxed,
        Self::Surprised,
        Self::Blink,
        Self::BlinkLeft,
        Self::BlinkRight,
        Self::Aa,
        Self::Ih,
        Self::Ou,
        Self::Ee,
        Self::Oh,
        Self::LookUp,
        Self::LookDown,
        Self::LookLeft,
        Self::LookRight,
    ];

    #[inline]
    pub const fn index(self) -> usize {
        self as usize
    }

    pub fn from_vrm1_preset(name: &str) -> Option<Self> {
        match name {
            "neutral" => Some(Self::Neutral),
            "happy" => Some(Self::Happy),
            "angry" => Some(Self::Angry),
            "sad" => Some(Self::Sad),
            "relaxed" => Some(Self::Relaxed),
            "surprised" => Some(Self::Surprised),
            "blink" => Some(Self::Blink),
            "blinkLeft" => Some(Self::BlinkLeft),
            "blinkRight" => Some(Self::BlinkRight),
            "aa" => Some(Self::Aa),
            "ih" => Some(Self::Ih),
            "ou" => Some(Self::Ou),
            "ee" => Some(Self::Ee),
            "oh" => Some(Self::Oh),
            "lookUp" => Some(Self::LookUp),
            "lookDown" => Some(Self::LookDown),
            "lookLeft" => Some(Self::LookLeft),
            "lookRight" => Some(Self::LookRight),
            _ => None,
        }
    }

    pub fn from_vrm0_preset(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "neutral" => Some(Self::Neutral),
            "joy" | "happy" => Some(Self::Happy),
            "angry" => Some(Self::Angry),
            "sorrow" | "sad" => Some(Self::Sad),
            "fun" | "relaxed" => Some(Self::Relaxed),
            "surprised" => Some(Self::Surprised),
            "blink" => Some(Self::Blink),
            "blink_l" | "blinkleft" => Some(Self::BlinkLeft),
            "blink_r" | "blinkright" => Some(Self::BlinkRight),
            "a" | "aa" => Some(Self::Aa),
            "i" | "ih" => Some(Self::Ih),
            "u" | "ou" => Some(Self::Ou),
            "e" | "ee" => Some(Self::Ee),
            "o" | "oh" => Some(Self::Oh),
            "lookup" => Some(Self::LookUp),
            "lookdown" => Some(Self::LookDown),
            "lookleft" => Some(Self::LookLeft),
            "lookright" => Some(Self::LookRight),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ExpressionOverrideType {
    #[default]
    None,
    Block,
    Blend,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ExpressionMetadata {
    pub is_binary: bool,
    pub override_blink: ExpressionOverrideType,
    pub override_look_at: ExpressionOverrideType,
    pub override_mouth: ExpressionOverrideType,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LookAtRangeConfig {
    pub horizontal_outer_rad: f32,
    pub horizontal_inner_rad: f32,
    pub vertical_up_rad: f32,
    pub vertical_down_rad: f32,
}

impl Default for LookAtRangeConfig {
    fn default() -> Self {
        let h = 8.0_f32.to_radians();
        let v = 10.0_f32.to_radians();
        Self {
            horizontal_outer_rad: h,
            horizontal_inner_rad: h,
            vertical_up_rad: v,
            vertical_down_rad: v,
        }
    }
}

impl LookAtRangeConfig {
    pub fn from_degrees(h_outer: f32, h_inner: f32, v_up: f32, v_down: f32) -> Self {
        let deg_to_rad = |deg: f32, fallback: f32| -> f32 {
            if deg.is_finite() {
                deg.clamp(0.0, 45.0).to_radians()
            } else {
                fallback
            }
        };
        let def = Self::default();
        Self {
            horizontal_outer_rad: deg_to_rad(h_outer, def.horizontal_outer_rad),
            horizontal_inner_rad: deg_to_rad(h_inner, def.horizontal_inner_rad),
            vertical_up_rad: deg_to_rad(v_up, def.vertical_up_rad),
            vertical_down_rad: deg_to_rad(v_down, def.vertical_down_rad),
        }
    }
}

/// Character pose in Canonical Normalized Humanoid Space:
/// +Y up, +Z toward camera/character-forward, +X character-left/viewer-right.
/// T-pose is `Quat::IDENTITY` on every bone.
#[derive(Debug, Clone, Copy)]
pub struct NormalizedPose {
    pub bone_rotations: [Quat; HumanoidBone::COUNT],
    pub bone_mask: BoneMask,
    pub hips_translation: Vec3,
    pub expressions: [f32; ExpressionKey::COUNT],
}

impl Default for NormalizedPose {
    fn default() -> Self {
        Self {
            bone_rotations: [Quat::IDENTITY; HumanoidBone::COUNT],
            bone_mask: BoneMask::NONE,
            hips_translation: Vec3::ZERO,
            expressions: [0.0; ExpressionKey::COUNT],
        }
    }
}

impl NormalizedPose {
    #[inline]
    pub fn set_bone(&mut self, bone: HumanoidBone, rot: Quat) {
        self.bone_rotations[bone.index()] = sanitize_quat(rot);
        self.bone_mask = self.bone_mask.with(bone);
    }

    #[inline]
    pub fn mul_bone_additive(&mut self, bone: HumanoidBone, delta: Quat) {
        let i = bone.index();
        let d = sanitize_quat(delta);
        let cur = sanitize_quat(self.bone_rotations[i]);
        self.bone_rotations[i] = sanitize_quat(d * cur);
        self.bone_mask = self.bone_mask.with(bone);
    }

    #[inline]
    pub fn set_expression(&mut self, key: ExpressionKey, weight: f32) {
        let w = if weight.is_finite() {
            weight.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.expressions[key.index()] = w;
    }

    #[inline]
    pub fn expression(&self, key: ExpressionKey) -> f32 {
        self.expressions[key.index()]
    }

    pub fn blend_override(&mut self, other: &NormalizedPose, weight: f32, mask: BoneMask) {
        let w = if weight.is_finite() {
            weight.clamp(0.0, 1.0)
        } else {
            0.0
        };
        if w <= 1e-6 {
            return;
        }
        for bone in HumanoidBone::ALL {
            if mask.contains(bone) && other.bone_mask.contains(bone) {
                let bi = bone.index();
                let target = sanitize_quat(other.bone_rotations[bi]);
                let base = if self.bone_mask.contains(bone) {
                    sanitize_quat(self.bone_rotations[bi])
                } else {
                    Quat::IDENTITY
                };
                self.bone_rotations[bi] = sanitize_quat(base.slerp(target, w));
                self.bone_mask = self.bone_mask.with(bone);
            }
        }
        if mask.contains(HumanoidBone::Hips) && other.hips_translation.is_finite() {
            let base_hips = if self.hips_translation.is_finite() {
                self.hips_translation
            } else {
                Vec3::ZERO
            };
            self.hips_translation = base_hips.lerp(other.hips_translation, w);
        }
    }

    pub fn blend_additive(&mut self, delta: &NormalizedPose, weight: f32, mask: BoneMask) {
        let w = if weight.is_finite() {
            weight.clamp(0.0, 1.0)
        } else {
            0.0
        };
        if w <= 1e-6 {
            return;
        }
        for bone in HumanoidBone::ALL {
            if mask.contains(bone) && delta.bone_mask.contains(bone) {
                let bi = bone.index();
                let scaled = Quat::IDENTITY.slerp(sanitize_quat(delta.bone_rotations[bi]), w);
                let base = if self.bone_mask.contains(bone) {
                    sanitize_quat(self.bone_rotations[bi])
                } else {
                    Quat::IDENTITY
                };
                self.bone_rotations[bi] = sanitize_quat(scaled * base);
                self.bone_mask = self.bone_mask.with(bone);
            }
        }
        if mask.contains(HumanoidBone::Hips) && delta.hips_translation.is_finite() {
            if !self.hips_translation.is_finite() {
                self.hips_translation = Vec3::ZERO;
            }
            self.hips_translation += delta.hips_translation * w;
        }
    }

    pub fn blend_expressions_override(&mut self, other: &NormalizedPose, weight: f32) {
        let w = if weight.is_finite() {
            weight.clamp(0.0, 1.0)
        } else {
            0.0
        };
        if w <= 1e-6 {
            return;
        }
        for i in 0..ExpressionKey::COUNT {
            let a = if self.expressions[i].is_finite() {
                self.expressions[i].clamp(0.0, 1.0)
            } else {
                0.0
            };
            let b = if other.expressions[i].is_finite() {
                other.expressions[i].clamp(0.0, 1.0)
            } else {
                0.0
            };
            self.expressions[i] = (a + (b - a) * w).clamp(0.0, 1.0);
        }
    }

    pub fn blend_expressions_max(&mut self, other: &NormalizedPose, weight: f32) {
        let w = if weight.is_finite() {
            weight.clamp(0.0, 1.0)
        } else {
            0.0
        };
        if w <= 1e-6 {
            return;
        }
        for i in 0..ExpressionKey::COUNT {
            let a = if self.expressions[i].is_finite() {
                self.expressions[i].clamp(0.0, 1.0)
            } else {
                0.0
            };
            let b = if other.expressions[i].is_finite() {
                other.expressions[i].clamp(0.0, 1.0)
            } else {
                0.0
            } * w;
            self.expressions[i] = a.max(b).clamp(0.0, 1.0);
        }
    }
}

/// One-time T-pose calibration computed at model load time.
#[derive(Debug, Clone)]
pub struct RigCalibration {
    pub root_facing_rot: Quat,
    pub bone_nodes: [Option<usize>; HumanoidBone::COUNT],
    pub rest_local_trans: Vec<Vec3>,
    pub tpose_local_rots: Vec<Quat>,
    pub bone_tpose_world: [Quat; HumanoidBone::COUNT],
    pub parent_tpose_world_inv: [Quat; HumanoidBone::COUNT],
    pub hips_rest_height: f32,
    pub hips_parent_world_scale_inv: Vec3,
    pub expression_meta: [ExpressionMetadata; ExpressionKey::COUNT],
    pub look_at: LookAtRangeConfig,
}

impl RigCalibration {
    pub fn build(
        root_facing_rot: Quat,
        nodes: &[AvatarNode],
        topo_order: &[usize],
        humanoid: &HashMap<HumanoidBone, usize>,
    ) -> Self {
        let root_facing_rot = sanitize_quat(root_facing_rot);
        let root_mat = Mat4::from_quat(root_facing_rot);

        let mut bone_nodes = [None; HumanoidBone::COUNT];
        for (&bone, &idx) in humanoid {
            if idx < nodes.len() {
                bone_nodes[bone.index()] = Some(idx);
            }
        }

        let rest_local_trans: Vec<Vec3> = nodes
            .iter()
            .map(|n| {
                if n.translation.is_finite() {
                    n.translation
                } else {
                    Vec3::ZERO
                }
            })
            .collect();
        let mut tpose_local_rots: Vec<Quat> =
            nodes.iter().map(|n| sanitize_quat(n.rotation)).collect();

        let mut world = vec![Mat4::IDENTITY; nodes.len()];
        evaluate_world_matrices(
            nodes,
            topo_order,
            root_mat,
            &rest_local_trans,
            &tpose_local_rots,
            &mut world,
        );

        // Calibrate arms top-down in canonical world space only when a child reference exists.
        let arm_targets = [
            (
                HumanoidBone::LeftUpperArm,
                HumanoidBone::LeftLowerArm,
                Vec3::X,
            ),
            (HumanoidBone::LeftLowerArm, HumanoidBone::LeftHand, Vec3::X),
            (
                HumanoidBone::RightUpperArm,
                HumanoidBone::RightLowerArm,
                Vec3::NEG_X,
            ),
            (
                HumanoidBone::RightLowerArm,
                HumanoidBone::RightHand,
                Vec3::NEG_X,
            ),
        ];

        for (bone, child_bone, target_dir) in arm_targets {
            let Some(bone_idx) = bone_nodes[bone.index()] else {
                continue;
            };
            let Some(child_idx) = bone_nodes[child_bone.index()] else {
                continue;
            };
            let dir = world[child_idx].w_axis.truncate() - world[bone_idx].w_axis.truncate();
            if !dir.is_finite() || dir.length_squared() <= 1e-12 {
                continue;
            }
            let cur_dir = dir.normalize();
            let dot = cur_dir.dot(target_dir).clamp(-1.0, 1.0);
            if dot.acos() <= 0.01 {
                continue;
            }
            let delta_world = safe_rotation_arc(cur_dir, target_dir, Vec3::Z);
            let parent_rot = parent_world_rotation(nodes, root_facing_rot, &world, bone_idx);
            let current_world_rot = sanitize_quat(parent_rot * tpose_local_rots[bone_idx]);
            let target_world_rot = sanitize_quat(delta_world * current_world_rot);
            tpose_local_rots[bone_idx] = sanitize_quat(parent_rot.inverse() * target_world_rot);

            update_subtree_world_matrices_once(
                nodes,
                root_mat,
                &rest_local_trans,
                &tpose_local_rots,
                &mut world,
                bone_idx,
            );
        }

        let tpose_world_rots: Vec<Quat> = world
            .iter()
            .map(|m| {
                let (_, r, _) = m.to_scale_rotation_translation();
                if r.is_finite() && r.length_squared() > 1e-8 {
                    r.normalize()
                } else {
                    root_facing_rot
                }
            })
            .collect();

        let mut bone_tpose_world = [Quat::IDENTITY; HumanoidBone::COUNT];
        let mut parent_tpose_world_inv = [Quat::IDENTITY; HumanoidBone::COUNT];

        for bone in HumanoidBone::ALL {
            let bi = bone.index();
            if let Some(idx) = bone_nodes[bi] {
                bone_tpose_world[bi] = tpose_world_rots[idx];
                parent_tpose_world_inv[bi] = match nodes[idx].parent {
                    Some(p) => tpose_world_rots[p].inverse(),
                    None => root_facing_rot.inverse(),
                };
            }
        }

        let hips_rest_height = bone_nodes[HumanoidBone::Hips.index()]
            .and_then(|hips_idx| world.get(hips_idx))
            .map(|m| m.w_axis.y)
            .filter(|y| y.is_finite() && *y > 0.05)
            .unwrap_or(0.85);

        let hips_parent_world_scale_inv = bone_nodes[HumanoidBone::Hips.index()]
            .and_then(|hips_idx| nodes.get(hips_idx).and_then(|n| n.parent))
            .and_then(|p_idx| world.get(p_idx))
            .map(|m| {
                let (s, _, _) = m.to_scale_rotation_translation();
                let inv = |c: f32| {
                    if c.is_finite() && c.abs() > 1e-5 {
                        1.0 / c
                    } else {
                        1.0
                    }
                };
                Vec3::new(inv(s.x), inv(s.y), inv(s.z))
            })
            .unwrap_or(Vec3::ONE);

        Self {
            root_facing_rot,
            bone_nodes,
            rest_local_trans,
            tpose_local_rots,
            bone_tpose_world,
            parent_tpose_world_inv,
            hips_rest_height,
            hips_parent_world_scale_inv,
            expression_meta: [ExpressionMetadata::default(); ExpressionKey::COUNT],
            look_at: LookAtRangeConfig::default(),
        }
    }

    pub fn apply_normalized_pose_local(
        &self,
        pose: &NormalizedPose,
        out_local_trans: &mut [Vec3],
        out_local_rots: &mut [Quat],
    ) {
        out_local_trans.copy_from_slice(&self.rest_local_trans);
        out_local_rots.copy_from_slice(&self.tpose_local_rots);

        for bone in HumanoidBone::ALL {
            let bi = bone.index();
            if let Some(node_idx) = self.bone_nodes[bi]
                && pose.bone_mask.contains(bone)
            {
                let q_norm = sanitize_quat(pose.bone_rotations[bi]);
                out_local_rots[node_idx] =
                    sanitize_quat(self.parent_tpose_world_inv[bi] * q_norm * self.bone_tpose_world[bi]);
            }
        }

        if pose.hips_translation.is_finite()
            && pose.hips_translation.length_squared() > 1e-12
            && let Some(hips_idx) = self.bone_nodes[HumanoidBone::Hips.index()]
        {
            let local_delta =
                self.parent_tpose_world_inv[HumanoidBone::Hips.index()] * pose.hips_translation;
            out_local_trans[hips_idx] += local_delta * self.hips_parent_world_scale_inv;
        }
    }

    pub fn apply_normalized_pose(
        &self,
        nodes: &[AvatarNode],
        topo_order: &[usize],
        pose: &NormalizedPose,
        out_local_trans: &mut [Vec3],
        out_local_rots: &mut [Quat],
        out_world: &mut [Mat4],
    ) {
        self.apply_normalized_pose_local(pose, out_local_trans, out_local_rots);

        let root_mat = Mat4::from_quat(self.root_facing_rot);
        evaluate_world_matrices(
            nodes,
            topo_order,
            root_mat,
            out_local_trans,
            out_local_rots,
            out_world,
        );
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

pub(crate) fn safe_rotation_arc(from: Vec3, to: Vec3, fallback_axis: Vec3) -> Quat {
    if from.length_squared() < 1e-8 || to.length_squared() < 1e-8 {
        return Quat::IDENTITY;
    }
    let a = from.normalize();
    let b = to.normalize();
    let dot = a.dot(b).clamp(-1.0, 1.0);
    if dot > 0.99995 {
        return Quat::IDENTITY;
    }
    if dot < -0.99995 {
        let mut ortho = fallback_axis - a * fallback_axis.dot(a);
        if ortho.length_squared() < 1e-6 {
            ortho = Vec3::Z - a * Vec3::Z.dot(a);
        }
        if ortho.length_squared() < 1e-6 {
            ortho = Vec3::Y - a * Vec3::Y.dot(a);
        }
        if ortho.length_squared() < 1e-6 {
            ortho = Vec3::X - a * Vec3::X.dot(a);
        }
        let axis = ortho.normalize_or_zero();
        return if axis.length_squared() > 1e-8 {
            Quat::from_axis_angle(axis, PI)
        } else {
            Quat::IDENTITY
        };
    }
    Quat::from_rotation_arc(a, b).normalize()
}

fn parent_world_rotation(nodes: &[AvatarNode], root_rot: Quat, world: &[Mat4], idx: usize) -> Quat {
    match nodes[idx].parent {
        Some(p) => {
            let (_, r, _) = world[p].to_scale_rotation_translation();
            if r.is_finite() && r.length_squared() > 1e-8 {
                r.normalize()
            } else {
                root_rot
            }
        }
        None => root_rot,
    }
}

fn update_subtree_world_matrices_once(
    nodes: &[AvatarNode],
    root_mat: Mat4,
    local_trans: &[Vec3],
    local_rots: &[Quat],
    world: &mut [Mat4],
    start_idx: usize,
) {
    let mut stack = vec![start_idx];
    while let Some(idx) = stack.pop() {
        let node = &nodes[idx];
        let local_mat =
            Mat4::from_scale_rotation_translation(node.scale, local_rots[idx], local_trans[idx]);
        world[idx] = match node.parent {
            Some(p) => world[p] * local_mat,
            None => root_mat * local_mat,
        };
        for &child in &node.children {
            stack.push(child);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn humanoid_bone_counts_and_indices_are_consistent() {
        assert_eq!(HumanoidBone::ALL.len(), HumanoidBone::COUNT);
        assert_eq!(HumanoidBone::COUNT, 55);
        for (i, &bone) in HumanoidBone::ALL.iter().enumerate() {
            assert_eq!(bone.index(), i);
            assert_eq!(bone.bit(), 1u64 << i);
        }

        let finger_count = HumanoidBone::ALL.iter().filter(|b| b.is_finger()).count();
        let left_finger_count = HumanoidBone::ALL
            .iter()
            .filter(|b| b.is_left_finger())
            .count();
        let right_finger_count = HumanoidBone::ALL
            .iter()
            .filter(|b| b.is_right_finger())
            .count();
        assert_eq!(finger_count, 30);
        assert_eq!(left_finger_count, 15);
        assert_eq!(right_finger_count, 15);
    }

    #[test]
    fn parses_all_55_vrm1_and_vrm0_bones_including_thumbs_and_jaw() {
        let vrm1_names = [
            "hips",
            "spine",
            "chest",
            "upperChest",
            "neck",
            "head",
            "leftEye",
            "rightEye",
            "jaw",
            "leftShoulder",
            "rightShoulder",
            "leftUpperArm",
            "rightUpperArm",
            "leftLowerArm",
            "rightLowerArm",
            "leftHand",
            "rightHand",
            "leftUpperLeg",
            "rightUpperLeg",
            "leftLowerLeg",
            "rightLowerLeg",
            "leftFoot",
            "rightFoot",
            "leftToes",
            "rightToes",
            "leftThumbMetacarpal",
            "leftThumbProximal",
            "leftThumbDistal",
            "leftIndexProximal",
            "leftIndexIntermediate",
            "leftIndexDistal",
            "leftMiddleProximal",
            "leftMiddleIntermediate",
            "leftMiddleDistal",
            "leftRingProximal",
            "leftRingIntermediate",
            "leftRingDistal",
            "leftLittleProximal",
            "leftLittleIntermediate",
            "leftLittleDistal",
            "rightThumbMetacarpal",
            "rightThumbProximal",
            "rightThumbDistal",
            "rightIndexProximal",
            "rightIndexIntermediate",
            "rightIndexDistal",
            "rightMiddleProximal",
            "rightMiddleIntermediate",
            "rightMiddleDistal",
            "rightRingProximal",
            "rightRingIntermediate",
            "rightRingDistal",
            "rightLittleProximal",
            "rightLittleIntermediate",
            "rightLittleDistal",
        ];
        assert_eq!(vrm1_names.len(), HumanoidBone::COUNT);
        for (i, name) in vrm1_names.iter().enumerate() {
            assert_eq!(
                HumanoidBone::from_vrm1_name(name),
                Some(HumanoidBone::ALL[i]),
                "VRM 1.0 mismatch for {name}"
            );
        }
        assert_eq!(HumanoidBone::from_vrm1_name("unknownBone"), None);

        // VRM 0.0 thumb remapping
        assert_eq!(
            HumanoidBone::from_vrm0_name("  LeftThumbProximal "),
            Some(HumanoidBone::LeftThumbMetacarpal)
        );
        assert_eq!(
            HumanoidBone::from_vrm0_name("leftThumbIntermediate"),
            Some(HumanoidBone::LeftThumbProximal)
        );
        assert_eq!(
            HumanoidBone::from_vrm0_name("leftThumbDistal"),
            Some(HumanoidBone::LeftThumbDistal)
        );
        assert_eq!(
            HumanoidBone::from_vrm0_name("rightThumbProximal"),
            Some(HumanoidBone::RightThumbMetacarpal)
        );
        assert_eq!(
            HumanoidBone::from_vrm0_name("rightThumbIntermediate"),
            Some(HumanoidBone::RightThumbProximal)
        );
        assert_eq!(
            HumanoidBone::from_vrm0_name("rightThumbDistal"),
            Some(HumanoidBone::RightThumbDistal)
        );
        assert_eq!(
            HumanoidBone::from_vrm0_name("JAW"),
            Some(HumanoidBone::Jaw)
        );
        assert_eq!(
            HumanoidBone::from_vrm0_name("leftThumbMetacarpal"),
            Some(HumanoidBone::LeftThumbMetacarpal)
        );
        assert_eq!(
            HumanoidBone::from_vrm0_name("rightThumbMetacarpal"),
            Some(HumanoidBone::RightThumbMetacarpal)
        );
    }

    #[test]
    fn parses_all_18_expression_keys_including_blink_left_and_right() {
        assert_eq!(ExpressionKey::ALL.len(), ExpressionKey::COUNT);
        assert_eq!(ExpressionKey::COUNT, 18);

        assert_eq!(
            ExpressionKey::from_vrm1_preset("blinkLeft"),
            Some(ExpressionKey::BlinkLeft)
        );
        assert_eq!(
            ExpressionKey::from_vrm1_preset("blinkRight"),
            Some(ExpressionKey::BlinkRight)
        );
        assert_eq!(
            ExpressionKey::from_vrm0_preset("  BLINK_L "),
            Some(ExpressionKey::BlinkLeft)
        );
        assert_eq!(
            ExpressionKey::from_vrm0_preset("blinkRight"),
            Some(ExpressionKey::BlinkRight)
        );
        assert_eq!(
            ExpressionKey::from_vrm0_preset("joy"),
            Some(ExpressionKey::Happy)
        );
    }

    #[test]
    fn bone_mask_operations_and_regions_work() {
        let m = BoneMask::from_bone(HumanoidBone::Head)
            .with(HumanoidBone::Neck)
            .without(HumanoidBone::Head);
        assert!(m.contains(HumanoidBone::Neck));
        assert!(!m.contains(HumanoidBone::Head));
        assert!(!m.is_empty());

        let arms = BoneMask::LEFT_ARM.union(BoneMask::RIGHT_ARM);
        assert!(arms.contains(HumanoidBone::LeftHand));
        assert!(arms.contains(HumanoidBone::RightShoulder));
        assert!(!arms.contains(HumanoidBone::Head));

        assert_eq!(
            BoneMask::UPPER_BODY.intersect(BoneMask::LOWER_BODY),
            BoneMask::NONE
        );
        assert_eq!(
            BoneMask::UPPER_BODY.union(BoneMask::LOWER_BODY),
            BoneMask::ALL
        );
        assert!(BoneMask::JAW.contains(HumanoidBone::Jaw));
        assert!(BoneMask::EYES.contains(HumanoidBone::LeftEye));
        assert!(BoneMask::LEFT_FINGERS.contains(HumanoidBone::LeftLittleDistal));
        assert!(BoneMask::RIGHT_FINGERS.contains(HumanoidBone::RightThumbMetacarpal));
    }

    #[test]
    fn normalized_pose_sanitizes_non_finite_inputs() {
        let mut pose = NormalizedPose::default();
        pose.set_bone(
            HumanoidBone::Head,
            Quat::from_xyzw(f32::NAN, 0.0, 0.0, 1.0),
        );
        assert_eq!(pose.bone_rotations[HumanoidBone::Head.index()], Quat::IDENTITY);
        assert!(pose.bone_mask.contains(HumanoidBone::Head));

        pose.mul_bone_additive(
            HumanoidBone::Head,
            Quat::from_xyzw(0.0, f32::INFINITY, 0.0, 1.0),
        );
        assert_eq!(pose.bone_rotations[HumanoidBone::Head.index()], Quat::IDENTITY);

        pose.set_expression(ExpressionKey::Happy, f32::NAN);
        assert_eq!(pose.expression(ExpressionKey::Happy), 0.0);
        pose.set_expression(ExpressionKey::Sad, 2.5);
        assert_eq!(pose.expression(ExpressionKey::Sad), 1.0);
        pose.set_expression(ExpressionKey::Angry, -0.5);
        assert_eq!(pose.expression(ExpressionKey::Angry), 0.0);
    }

    #[test]
    fn blend_override_and_additive_respect_mask_and_non_finite_weights() {
        let mut base = NormalizedPose::default();
        base.set_bone(HumanoidBone::Head, Quat::from_rotation_y(0.4));
        base.set_bone(HumanoidBone::Spine, Quat::from_rotation_x(0.2));
        base.hips_translation = Vec3::new(0.0, 0.1, 0.0);
        base.set_expression(ExpressionKey::Happy, 0.8);

        let mut other = NormalizedPose::default();
        other.set_bone(HumanoidBone::Head, Quat::from_rotation_y(-0.4));
        other.set_bone(HumanoidBone::Spine, Quat::from_rotation_x(-0.6));
        other.hips_translation = Vec3::new(0.2, -0.1, 0.0);
        other.set_expression(ExpressionKey::Happy, 0.2);
        other.set_expression(ExpressionKey::Surprised, 0.9);

        // Non-finite weight is a no-op
        let mut unchanged = base;
        unchanged.blend_override(&other, f32::NAN, BoneMask::ALL);
        assert!(unchanged.bone_rotations[HumanoidBone::Head.index()]
            .abs_diff_eq(base.bone_rotations[HumanoidBone::Head.index()], 1e-6));
        assert_eq!(unchanged.hips_translation, base.hips_translation);

        // Override only Head (not Spine or Hips)
        let mut overridden = base;
        overridden.blend_override(&other, 0.5, BoneMask::from_bone(HumanoidBone::Head));
        let expected_head = Quat::from_rotation_y(0.4).slerp(Quat::from_rotation_y(-0.4), 0.5);
        assert!(overridden.bone_rotations[HumanoidBone::Head.index()].abs_diff_eq(expected_head, 1e-5));
        assert!(overridden.bone_rotations[HumanoidBone::Spine.index()]
            .abs_diff_eq(Quat::from_rotation_x(0.2), 1e-6));
        assert_eq!(overridden.hips_translation, base.hips_translation);

        // Additive on Spine + Hips
        let mut delta = NormalizedPose::default();
        delta.set_bone(HumanoidBone::Spine, Quat::from_rotation_x(0.4));
        delta.hips_translation = Vec3::new(0.1, 0.0, 0.0);
        let mut added = base;
        added.blend_additive(&delta, 0.5, BoneMask::TORSO.union(BoneMask::LOWER_BODY));
        let expected_spine = Quat::from_rotation_x(0.2) * Quat::from_rotation_x(0.2);
        assert!(added.bone_rotations[HumanoidBone::Spine.index()].abs_diff_eq(expected_spine, 1e-5));
        assert!((added.hips_translation - Vec3::new(0.05, 0.1, 0.0)).length() < 1e-5);

        // Expression blends
        let mut expr_ov = base;
        expr_ov.blend_expressions_override(&other, 0.5);
        assert!((expr_ov.expression(ExpressionKey::Happy) - 0.5).abs() < 1e-5);
        assert!((expr_ov.expression(ExpressionKey::Surprised) - 0.45).abs() < 1e-5);

        let mut expr_max = base;
        expr_max.blend_expressions_max(&other, 0.5);
        assert!((expr_max.expression(ExpressionKey::Happy) - 0.8).abs() < 1e-5);
        assert!((expr_max.expression(ExpressionKey::Surprised) - 0.45).abs() < 1e-5);
    }
}
