use std::sync::Arc;

pub mod catalog;
pub mod gestures;
pub mod hands;
pub mod humanoid;
pub mod lipsync;
pub mod pack2d;
pub mod pose_engine;
pub mod spring;
pub mod state;
pub mod vrm;
pub mod vrma;

pub use catalog::{
    AvatarCatalog, AvatarConfig, AvatarEntry, AvatarEntryKind, DEFAULT_AVATAR_DIR,
    LoadedAvatarAsset, default_avatar_dir, format_avatar_load_error_vietnamese, load_avatar_entry,
};
pub use hands::{FingerPose, HandPose, HandSide};
pub use lipsync::{LipSyncAnalyzer, LipSyncSample, VowelWeights};
pub use pack2d::{
    AvatarPack2DManifest, BlinkState2D, Layer2DRole, Layer2DSpec, LoadedAvatarPack2D,
    LoadedLayer2D, MouthShape2D,
};
pub use pose_engine::VrmPoseEngine;
pub use spring::{
    SpringBoneRuntime, SpringBoneSystem, SpringChain, SpringCollider, SpringColliderGroup,
    SpringColliderShape, SpringJoint,
};
pub use state::{
    AvatarAnimator, AvatarEmotion, AvatarGesture, AvatarPose, AvatarStateCommand, EmotionWeights,
    GazeTarget,
};
pub use vrm::{
    AlphaMode, BoneMask, ExpressionKey, HumanoidBone, MorphBinding, NormalizedPose, RigCalibration,
    SparseMorphDelta, SparseMorphTarget, VrmCameraFraming, VrmDrawChunk, VrmFrameSnapshot,
    VrmGpuVertex, VrmMaterial, VrmModel, VrmNode, VrmPrimitive, VrmRigState, VrmSkin, VrmTexture,
    VrmVersion,
};
pub use vrma::{VrmaClip, VrmaInterpolation, VrmaLibrary};

#[derive(Debug)]
pub enum AvatarBackend {
    TwoD(Arc<LoadedAvatarPack2D>),
    ThreeDVrm {
        model: Arc<VrmModel>,
        rig: Box<VrmRigState>,
    },
}
