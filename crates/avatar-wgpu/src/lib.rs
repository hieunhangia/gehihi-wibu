pub mod pipeline;
pub mod texture;

pub use pipeline::{
    AvatarPipelineConfig, AvatarRenderInput, AvatarRenderPipeline, DEPTH_FORMAT, MAX_OFFSCREEN_DIM,
    MSAA_SAMPLE_COUNT, OFFSCREEN_FORMAT, TEXTURE_ANISOTROPY, compute_offscreen_size,
};
pub use texture::{generate_rgba_srgb_mip_chain, mip_level_count_for};
