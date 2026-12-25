pub mod pipeline;
pub mod texture;

pub use pipeline::{
    AvatarPipelineConfig, AvatarRenderInput, AvatarRenderPipeline, DEPTH_FORMAT, MAX_OFFSCREEN_DIM,
    MSAA_SAMPLE_COUNT, OFFSCREEN_FORMAT, TEXTURE_ANISOTROPY, compute_offscreen_size,
};
pub use texture::{generate_rgba_srgb_mip_chain, mip_level_count_for};

/// Select the best available composite alpha mode for transparent window/surface presentation.
pub fn select_transparent_alpha_mode(
    alpha_modes: &[wgpu::CompositeAlphaMode],
) -> wgpu::CompositeAlphaMode {
    const PRIORITY: [wgpu::CompositeAlphaMode; 4] = [
        wgpu::CompositeAlphaMode::PreMultiplied,
        wgpu::CompositeAlphaMode::PostMultiplied,
        wgpu::CompositeAlphaMode::Inherit,
        wgpu::CompositeAlphaMode::Auto,
    ];
    for candidate in PRIORITY {
        if alpha_modes.contains(&candidate) {
            return candidate;
        }
    }
    wgpu::CompositeAlphaMode::Auto
}

/// Select the preferred surface texture format, favoring non-sRGB `Bgra8Unorm`/`Rgba8Unorm`
/// for `egui-wgpu` and DXGI DirectComposition compatibility (and Vulkan/GLES surfaces on Android).
pub fn select_surface_format(formats: &[wgpu::TextureFormat]) -> Option<wgpu::TextureFormat> {
    const PRIORITY: [wgpu::TextureFormat; 4] = [
        wgpu::TextureFormat::Bgra8Unorm,
        wgpu::TextureFormat::Rgba8Unorm,
        wgpu::TextureFormat::Bgra8UnormSrgb,
        wgpu::TextureFormat::Rgba8UnormSrgb,
    ];
    for candidate in PRIORITY {
        if formats.contains(&candidate) {
            return Some(candidate);
        }
    }
    formats.first().copied()
}
