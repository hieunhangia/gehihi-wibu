use std::sync::Arc;

pub mod lipsync;
pub mod pack2d;
pub mod state;
pub mod vrm;

pub use lipsync::{LipSyncAnalyzer, LipSyncSample, VowelWeights};
pub use pack2d::{
    Avatar2DModel, AvatarPack2DManifest, BlinkState2D, Layer2DRole, Layer2DSpec,
    LoadedAvatarPack2D, LoadedLayer2D, MouthShape2D,
};
pub use state::{
    AvatarAnimator, AvatarEmotion, AvatarGesture, AvatarPose, AvatarStateCommand, EmotionWeights,
    GazeTarget,
};
pub use vrm::{
    AlphaMode, ExpressionKey, HumanoidBone, MorphBinding, MorphTargetDelta, SpringJointSpec,
    VrmCameraFraming, VrmDrawChunk, VrmFrameSnapshot, VrmGpuVertex, VrmMaterial, VrmModel,
    VrmNode, VrmPrimitive, VrmRigState, VrmSkin, VrmTexture, VrmVersion,
};

#[derive(Debug)]
pub enum AvatarBackend {
    TwoD(Avatar2DModel),
    ThreeDVrm {
        model: Arc<VrmModel>,
        rig: Box<VrmRigState>,
    },
}
