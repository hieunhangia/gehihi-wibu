use std::sync::Arc;

pub mod catalog;

pub use avatar_core::*;
pub use catalog::*;

#[derive(Debug)]
pub struct AvatarBackend {
    pub model: Arc<AvatarModel>,
    pub rig: Box<AvatarRig>,
}
