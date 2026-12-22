use avatar_core::{
    AlphaMode, AvatarMaterial, AvatarModel, CameraMatrices, FrameSnapshot, GpuSkinAttr, GpuVertex,
    SphereMapMode,
};
use bytemuck::{Pod, Zeroable};
use wgpu::util::DeviceExt;

use crate::texture::upload_rgba_texture;

pub const OFFSCREEN_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
pub const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
pub const MSAA_SAMPLE_COUNT: u32 = 4;
pub const MAX_OFFSCREEN_DIM: u32 = 2048;
pub const TEXTURE_ANISOTROPY: u16 = 8;

const MTOON_WGSL: &str = include_str!("shaders/mtoon.wgsl");
const BLIT_WGSL: &str = include_str!("shaders/blit.wgsl");

/// Avatar state passed to [`AvatarRenderPipeline::prepare`] for the current frame.
pub struct AvatarRenderInput<'a> {
    pub model: &'a AvatarModel,
    pub snapshot: &'a FrameSnapshot,
}

/// Configuration for constructing an [`AvatarRenderPipeline`].
#[derive(Debug, Clone, Copy)]
pub struct AvatarPipelineConfig {
    pub surface_format: wgpu::TextureFormat,
    pub ssaa_override: Option<u32>,
    pub post_multiplied: bool,
}

impl AvatarPipelineConfig {
    pub fn new(surface_format: wgpu::TextureFormat) -> Self {
        Self {
            surface_format,
            ssaa_override: None,
            post_multiplied: false,
        }
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct FrameUniforms {
    view_proj: [[f32; 4]; 4],
    view: [[f32; 4]; 4],
    camera_pos: [f32; 4],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct MaterialUniforms {
    base_color: [f32; 4],
    shade_color: [f32; 4],
    params: [f32; 4],        // x = alpha_mode (0=opaque, 1=mask, 2=blend), y = alpha_cutoff, z = unlit, w = outline_width
    outline_color: [f32; 4], // rgba (linear/srgb color as authored; clamped 0..=1)
    mmd_params: [f32; 4],    // x = has_toon_tex (0/1), y = sphere_mode (0=none, 1=multiply, 2=additive), z = 0, w = 0
}

fn clamp01(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn build_frame_uniforms(cam: CameraMatrices) -> FrameUniforms {
    let view = glam::Mat4::look_at_rh(cam.eye, cam.target, glam::Vec3::Y);
    FrameUniforms {
        view_proj: cam.view_proj.to_cols_array_2d(),
        view: view.to_cols_array_2d(),
        camera_pos: [cam.eye.x, cam.eye.y, cam.eye.z, 1.0],
    }
}

fn build_material_uniforms(mat: &AvatarMaterial, texture_count: usize) -> MaterialUniforms {
    let alpha_mode_val = match mat.alpha_mode {
        AlphaMode::Opaque => 0.0,
        AlphaMode::Mask => 1.0,
        AlphaMode::Blend => 2.0,
    };
    let has_toon = if mat.toon_texture_index.is_some_and(|i| i < texture_count) {
        1.0
    } else {
        0.0
    };
    let sphere_mode_val = if mat.sphere_texture_index.is_some_and(|i| i < texture_count) {
        match mat.sphere_mode {
            SphereMapMode::Multiply => 1.0,
            SphereMapMode::Additive => 2.0,
            SphereMapMode::None => 0.0,
        }
    } else {
        0.0
    };
    let (outline_color, outline_width) = match mat.outline {
        Some(out)
            if out.width.is_finite()
                && out.width > 0.0
                && out.color.iter().all(|c| c.is_finite())
                && out.color[3] > 0.01 =>
        {
            (
                [
                    clamp01(out.color[0]),
                    clamp01(out.color[1]),
                    clamp01(out.color[2]),
                    clamp01(out.color[3]),
                ],
                out.width.clamp(0.0, 0.05),
            )
        }
        _ => ([0.0, 0.0, 0.0, 0.0], 0.0),
    };

    MaterialUniforms {
        base_color: mat.base_color_factor,
        shade_color: mat.shade_color_factor,
        params: [
            alpha_mode_val,
            mat.alpha_cutoff,
            if mat.unlit { 1.0 } else { 0.0 },
            outline_width,
        ],
        outline_color,
        mmd_params: [has_toon, sphere_mode_val, 0.0, 0.0],
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct BlitUniforms {
    encode_srgb: f32,
    filter_radius: f32,
    unpremultiply: f32,
    _pad: f32,
}

/// Compute the adaptive offscreen render target dimensions and blit filter radius.
pub fn compute_offscreen_size(
    base_w: u32,
    base_h: u32,
    pixels_per_point: f32,
    max_tex_dim: u32,
    ssaa_override: Option<u32>,
) -> (u32, u32, f32) {
    let safe_w = base_w.max(1);
    let safe_h = base_h.max(1);
    let max_dim = max_tex_dim.clamp(1, MAX_OFFSCREEN_DIM);
    let scale = match ssaa_override {
        Some(1) => 1,
        Some(2) => 2,
        _ => {
            if (pixels_per_point.is_finite() && pixels_per_point >= 1.5)
                || safe_w.max(safe_h) >= 900
            {
                1
            } else {
                2
            }
        }
    };
    let w = safe_w.saturating_mul(scale).min(max_dim).max(1);
    let h = safe_h.saturating_mul(scale).min(max_dim).max(1);
    let filter_radius = if w > safe_w || h > safe_h { 0.5 } else { 0.0 };
    (w, h, filter_radius)
}

struct MaterialGpu {
    _uniform_buffer: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    double_sided: bool,
    has_outline: bool,
}

/// Reusable 3D avatar `wgpu` rendering pipeline (offscreen MSAA/SSAA pass + surface blit).
pub struct AvatarRenderPipeline {
    opaque_cull_back: wgpu::RenderPipeline,
    opaque_double_sided: wgpu::RenderPipeline,
    blend_cull_back: wgpu::RenderPipeline,
    blend_double_sided: wgpu::RenderPipeline,
    outline_cull_front: wgpu::RenderPipeline,
    blit_pipeline: wgpu::RenderPipeline,

    frame_bgl: wgpu::BindGroupLayout,
    frame_uniform_buffer: wgpu::Buffer,
    skin_matrix_buffer: wgpu::Buffer,
    skin_matrix_capacity: usize,
    frame_bind_group: wgpu::BindGroup,

    material_bgl: wgpu::BindGroupLayout,
    blit_bgl: wgpu::BindGroupLayout,
    blit_uniform_buffer: wgpu::Buffer,
    sampler: wgpu::Sampler,
    clamp_sampler: wgpu::Sampler,
    blit_sampler: wgpu::Sampler,
    fallback_white_view: wgpu::TextureView,

    offscreen_size: (u32, u32),
    offscreen_msaa_color_view: wgpu::TextureView,
    offscreen_color_view: wgpu::TextureView,
    offscreen_depth_view: wgpu::TextureView,
    blit_bind_group: wgpu::BindGroup,

    cached_model_id: Option<u64>,
    _model_textures: Vec<wgpu::Texture>,
    model_materials: Vec<MaterialGpu>,
    model_has_outlines: bool,

    vertex_buffer: Option<wgpu::Buffer>,
    skin_attr_buffer: Option<wgpu::Buffer>,
    index_buffer: Option<wgpu::Buffer>,
    uploaded_morph_revision: u64,
    uploaded_span_revisions: Vec<u64>,
    last_camera_key: Option<(u64, u32, u32)>,
    ssaa_override: Option<u32>,
    max_texture_dimension_2d: u32,
    encode_srgb: f32,
    unpremultiply: f32,
    last_blit_filter_radius: f32,
}

impl AvatarRenderPipeline {
    /// Create a new 3D avatar rendering pipeline targeting `config.surface_format`.
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        config: AvatarPipelineConfig,
    ) -> Self {
        let mtoon_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("avatar_wgpu_mtoon_shader"),
            source: wgpu::ShaderSource::Wgsl(MTOON_WGSL.into()),
        });
        let blit_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("avatar_wgpu_blit_shader"),
            source: wgpu::ShaderSource::Wgsl(BLIT_WGSL.into()),
        });

        let frame_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("avatar_wgpu_frame_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });

        let material_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("avatar_wgpu_material_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let blit_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("avatar_wgpu_blit_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });

        let mtoon_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("avatar_wgpu_mtoon_layout"),
            bind_group_layouts: &[&frame_bgl, &material_bgl],
            push_constant_ranges: &[],
        });

        let vertex_layout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<GpuVertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &[
                wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32x3,
                    offset: 0,
                    shader_location: 0,
                },
                wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32x3,
                    offset: 12,
                    shader_location: 1,
                },
                wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32x2,
                    offset: 24,
                    shader_location: 2,
                },
            ],
        };

        let skin_attr_layout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<GpuSkinAttr>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &[
                wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Uint32x4,
                    offset: 0,
                    shader_location: 3,
                },
                wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32x4,
                    offset: 16,
                    shader_location: 4,
                },
            ],
        };
        let vertex_layouts = [vertex_layout, skin_attr_layout];

        let make_3d_pipeline = |label: &str,
                                vs_entry: &str,
                                fs_entry: &str,
                                cull_mode: Option<wgpu::Face>,
                                depth_write_enabled: bool,
                                blend: wgpu::BlendState| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&mtoon_layout),
                vertex: wgpu::VertexState {
                    module: &mtoon_shader,
                    entry_point: Some(vs_entry),
                    buffers: &vertex_layouts,
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &mtoon_shader,
                    entry_point: Some(fs_entry),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: OFFSCREEN_FORMAT,
                        blend: Some(blend),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    cull_mode,
                    front_face: wgpu::FrontFace::Ccw,
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled,
                    depth_compare: wgpu::CompareFunction::LessEqual,
                    stencil: wgpu::StencilState::default(),
                    bias: wgpu::DepthBiasState::default(),
                }),
                multisample: wgpu::MultisampleState {
                    count: MSAA_SAMPLE_COUNT,
                    mask: !0,
                    alpha_to_coverage_enabled: false,
                },
                multiview: None,
                cache: None,
            })
        };

        let opaque_cull_back = make_3d_pipeline(
            "avatar_wgpu_opaque_cull_back",
            "vs_main",
            "fs_main",
            Some(wgpu::Face::Back),
            true,
            wgpu::BlendState::REPLACE,
        );
        let opaque_double_sided = make_3d_pipeline(
            "avatar_wgpu_opaque_double_sided",
            "vs_main",
            "fs_main",
            None,
            true,
            wgpu::BlendState::REPLACE,
        );
        let blend_cull_back = make_3d_pipeline(
            "avatar_wgpu_blend_cull_back",
            "vs_main",
            "fs_main",
            Some(wgpu::Face::Back),
            false,
            wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING,
        );
        let blend_double_sided = make_3d_pipeline(
            "avatar_wgpu_blend_double_sided",
            "vs_main",
            "fs_main",
            None,
            false,
            wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING,
        );
        let outline_cull_front = make_3d_pipeline(
            "avatar_wgpu_outline_cull_front",
            "vs_outline",
            "fs_outline",
            Some(wgpu::Face::Front),
            true,
            wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING,
        );

        let blit_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("avatar_wgpu_blit_layout"),
            bind_group_layouts: &[&blit_bgl],
            push_constant_ranges: &[],
        });

        let blit_blend = if config.post_multiplied {
            wgpu::BlendState::REPLACE
        } else {
            wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING
        };

        let blit_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("avatar_wgpu_blit_pipeline"),
            layout: Some(&blit_layout),
            vertex: wgpu::VertexState {
                module: &blit_shader,
                entry_point: Some("vs_blit"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &blit_shader,
                entry_point: Some("fs_blit"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: config.surface_format,
                    blend: Some(blit_blend),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
            cache: None,
        });

        let frame_uniform_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("avatar_wgpu_frame_uniforms"),
            contents: bytemuck::bytes_of(&FrameUniforms {
                view_proj: glam::Mat4::IDENTITY.to_cols_array_2d(),
                view: glam::Mat4::IDENTITY.to_cols_array_2d(),
                camera_pos: [0.0, 0.0, 1.0, 1.0],
            }),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });

        let initial_skin_mat = glam::Mat4::IDENTITY.to_cols_array_2d();
        let skin_matrix_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("avatar_wgpu_skin_matrices"),
            contents: bytemuck::bytes_of(&initial_skin_mat),
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        });
        let skin_matrix_capacity = std::mem::size_of::<[[f32; 4]; 4]>();

        let frame_bind_group = create_frame_bind_group(
            device,
            &frame_bgl,
            &frame_uniform_buffer,
            &skin_matrix_buffer,
        );

        let encode_srgb = if config.surface_format.is_srgb() {
            0.0
        } else {
            1.0
        };
        let unpremultiply = if config.post_multiplied { 1.0 } else { 0.0 };
        let initial_filter_radius = 0.5_f32;
        let blit_uniform_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("avatar_wgpu_blit_uniforms"),
            contents: bytemuck::bytes_of(&BlitUniforms {
                encode_srgb,
                filter_radius: initial_filter_radius,
                unpremultiply,
                _pad: 0.0,
            }),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("avatar_wgpu_linear_sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::FilterMode::Linear,
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            anisotropy_clamp: TEXTURE_ANISOTROPY,
            ..Default::default()
        });

        let clamp_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("avatar_wgpu_clamp_sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::FilterMode::Linear,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            anisotropy_clamp: 1,
            ..Default::default()
        });

        let blit_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("avatar_wgpu_blit_sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::FilterMode::Nearest,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            anisotropy_clamp: 1,
            ..Default::default()
        });

        let max_dim = device.limits().max_texture_dimension_2d;
        let fallback_tex =
            upload_rgba_texture(device, queue, 1, 1, &[255, 255, 255, 255], max_dim);
        let fallback_white_view = fallback_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let (
            offscreen_msaa_color_view,
            offscreen_color_view,
            offscreen_depth_view,
            blit_bind_group,
        ) = create_offscreen_targets(
            device,
            &blit_bgl,
            &blit_sampler,
            &blit_uniform_buffer,
            1,
            1,
        );

        Self {
            opaque_cull_back,
            opaque_double_sided,
            blend_cull_back,
            blend_double_sided,
            outline_cull_front,
            blit_pipeline,
            frame_bgl,
            frame_uniform_buffer,
            skin_matrix_buffer,
            skin_matrix_capacity,
            frame_bind_group,
            material_bgl,
            blit_bgl,
            blit_uniform_buffer,
            sampler,
            clamp_sampler,
            blit_sampler,
            fallback_white_view,
            offscreen_size: (1, 1),
            offscreen_msaa_color_view,
            offscreen_color_view,
            offscreen_depth_view,
            blit_bind_group,
            cached_model_id: None,
            _model_textures: Vec::new(),
            model_materials: Vec::new(),
            model_has_outlines: false,
            vertex_buffer: None,
            skin_attr_buffer: None,
            index_buffer: None,
            uploaded_morph_revision: 0,
            uploaded_span_revisions: Vec::new(),
            last_camera_key: None,
            ssaa_override: config.ssaa_override,
            max_texture_dimension_2d: max_dim,
            encode_srgb,
            unpremultiply,
            last_blit_filter_radius: initial_filter_radius,
        }
    }

    /// Return the current offscreen render target dimensions `(width, height)`.
    pub fn offscreen_size(&self) -> (u32, u32) {
        self.offscreen_size
    }

    /// Return the model ID currently uploaded to GPU buffers, if any.
    pub fn cached_model_id(&self) -> Option<u64> {
        self.cached_model_id
    }

    /// Synchronize offscreen targets, model resources, camera uniforms, skin matrices, and morph patches.
    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        input: AvatarRenderInput<'_>,
        size_px: [u32; 2],
        pixels_per_point: f32,
    ) {
        let AvatarRenderInput { model, snapshot } = input;
        let base_w = size_px[0].max(1);
        let base_h = size_px[1].max(1);
        let (w, h, filter_radius) = compute_offscreen_size(
            base_w,
            base_h,
            pixels_per_point,
            self.max_texture_dimension_2d,
            self.ssaa_override,
        );
        if (filter_radius - self.last_blit_filter_radius).abs() > 1e-4 {
            queue.write_buffer(
                &self.blit_uniform_buffer,
                0,
                bytemuck::bytes_of(&BlitUniforms {
                    encode_srgb: self.encode_srgb,
                    filter_radius,
                    unpremultiply: self.unpremultiply,
                    _pad: 0.0,
                }),
            );
            self.last_blit_filter_radius = filter_radius;
        }
        if self.offscreen_size != (w, h) {
            let (mcv, cv, dv, bg) = create_offscreen_targets(
                device,
                &self.blit_bgl,
                &self.blit_sampler,
                &self.blit_uniform_buffer,
                w,
                h,
            );
            self.offscreen_msaa_color_view = mcv;
            self.offscreen_color_view = cv;
            self.offscreen_depth_view = dv;
            self.blit_bind_group = bg;
            self.offscreen_size = (w, h);
        }

        if self.cached_model_id != Some(model.id) {
            self.rebuild_model_resources(device, queue, model);
        }

        let camera_key = (model.id, base_w, base_h);
        if self.last_camera_key != Some(camera_key) {
            let actual_aspect = (base_w as f32) / (base_h as f32);
            let cam = model.framing.camera_for_aspect(actual_aspect);

            queue.write_buffer(
                &self.frame_uniform_buffer,
                0,
                bytemuck::bytes_of(&build_frame_uniforms(cam)),
            );
            self.last_camera_key = Some(camera_key);
        }

        let mat_bytes = bytemuck::cast_slice(&snapshot.skin_matrices);
        if !mat_bytes.is_empty() {
            if mat_bytes.len() > self.skin_matrix_capacity {
                let new_cap = mat_bytes.len().next_power_of_two().max(64);
                self.skin_matrix_buffer = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("avatar_wgpu_skin_matrices"),
                    size: new_cap as u64,
                    usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                self.skin_matrix_capacity = new_cap;
                self.frame_bind_group = create_frame_bind_group(
                    device,
                    &self.frame_bgl,
                    &self.frame_uniform_buffer,
                    &self.skin_matrix_buffer,
                );
            }
            queue.write_buffer(&self.skin_matrix_buffer, 0, mat_bytes);
        }

        if self.uploaded_morph_revision != snapshot.morph_revision {
            if self.uploaded_span_revisions.len() != snapshot.morph_patches.len() {
                self.uploaded_span_revisions
                    .resize(snapshot.morph_patches.len(), 0);
            }
            if let Some(vb) = &self.vertex_buffer {
                for (i, patch) in snapshot.morph_patches.iter().enumerate() {
                    if self.uploaded_span_revisions[i] == patch.revision {
                        continue;
                    }
                    let byte_offset =
                        (patch.vertex_offset as u64) * (std::mem::size_of::<GpuVertex>() as u64);
                    let patch_bytes = bytemuck::cast_slice(&patch.vertices);
                    if !patch_bytes.is_empty() {
                        queue.write_buffer(vb, byte_offset, patch_bytes);
                    }
                    self.uploaded_span_revisions[i] = patch.revision;
                }
            }
            self.uploaded_morph_revision = snapshot.morph_revision;
        }
    }

    /// Encode the offscreen MSAA 3D avatar pass into `encoder`.
    pub fn render_offscreen(&self, encoder: &mut wgpu::CommandEncoder, model: &AvatarModel) {
        let mut offscreen_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("avatar_wgpu_offscreen_pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &self.offscreen_msaa_color_view,
                resolve_target: Some(&self.offscreen_color_view),
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Discard,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &self.offscreen_depth_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Discard,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
        });

        if let (Some(vb), Some(sb), Some(ib)) = (
            &self.vertex_buffer,
            &self.skin_attr_buffer,
            &self.index_buffer,
        ) && !model.gpu_mesh.indices.is_empty()
        {
            offscreen_pass.set_vertex_buffer(0, vb.slice(..));
            offscreen_pass.set_vertex_buffer(1, sb.slice(..));
            offscreen_pass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
            offscreen_pass.set_bind_group(0, &self.frame_bind_group, &[]);

            let mut active_double_sided: Option<bool> = None;
            let mut active_mat_idx: Option<usize> = None;
            for chunk in &model.gpu_mesh.opaque_chunks {
                if chunk.index_count == 0 {
                    continue;
                }
                if let Some(mat_gpu) = self.model_materials.get(chunk.material_index) {
                    if active_double_sided != Some(mat_gpu.double_sided) {
                        let pipe = if mat_gpu.double_sided {
                            &self.opaque_double_sided
                        } else {
                            &self.opaque_cull_back
                        };
                        offscreen_pass.set_pipeline(pipe);
                        active_double_sided = Some(mat_gpu.double_sided);
                    }
                    if active_mat_idx != Some(chunk.material_index) {
                        offscreen_pass.set_bind_group(1, &mat_gpu.bind_group, &[]);
                        active_mat_idx = Some(chunk.material_index);
                    }
                    offscreen_pass.draw_indexed(
                        chunk.index_offset..(chunk.index_offset + chunk.index_count),
                        chunk.vertex_offset as i32,
                        0..1,
                    );
                }
            }

            if self.model_has_outlines {
                offscreen_pass.set_pipeline(&self.outline_cull_front);
                let mut active_outline_mat_idx: Option<usize> = None;
                for chunk in &model.gpu_mesh.opaque_chunks {
                    if chunk.index_count == 0 {
                        continue;
                    }
                    if let Some(mat_gpu) = self.model_materials.get(chunk.material_index)
                        && mat_gpu.has_outline
                    {
                        if active_outline_mat_idx != Some(chunk.material_index) {
                            offscreen_pass.set_bind_group(1, &mat_gpu.bind_group, &[]);
                            active_outline_mat_idx = Some(chunk.material_index);
                        }
                        offscreen_pass.draw_indexed(
                            chunk.index_offset..(chunk.index_offset + chunk.index_count),
                            chunk.vertex_offset as i32,
                            0..1,
                        );
                    }
                }
            }

            let mut active_blend_double_sided: Option<bool> = None;
            let mut active_blend_mat_idx: Option<usize> = None;
            for chunk in &model.gpu_mesh.blend_chunks {
                if chunk.index_count == 0 {
                    continue;
                }
                if let Some(mat_gpu) = self.model_materials.get(chunk.material_index) {
                    if active_blend_double_sided != Some(mat_gpu.double_sided) {
                        let pipe = if mat_gpu.double_sided {
                            &self.blend_double_sided
                        } else {
                            &self.blend_cull_back
                        };
                        offscreen_pass.set_pipeline(pipe);
                        active_blend_double_sided = Some(mat_gpu.double_sided);
                    }
                    if active_blend_mat_idx != Some(chunk.material_index) {
                        offscreen_pass.set_bind_group(1, &mat_gpu.bind_group, &[]);
                        active_blend_mat_idx = Some(chunk.material_index);
                    }
                    offscreen_pass.draw_indexed(
                        chunk.index_offset..(chunk.index_offset + chunk.index_count),
                        chunk.vertex_offset as i32,
                        0..1,
                    );
                }
            }
        }
    }

    /// Blit the resolved offscreen avatar texture onto the active surface render pass.
    pub fn render_blit(&self, pass: &mut wgpu::RenderPass<'_>) {
        pass.set_pipeline(&self.blit_pipeline);
        pass.set_bind_group(0, &self.blit_bind_group, &[]);
        pass.draw(0..3, 0..1);
    }

    fn rebuild_model_resources(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        model: &AvatarModel,
    ) {
        self._model_textures.clear();
        self.model_materials.clear();
        self.model_has_outlines = false;

        let max_dim = device.limits().max_texture_dimension_2d;
        let mut tex_views = Vec::with_capacity(model.textures.len());
        for tex in &model.textures {
            let gpu_tex =
                upload_rgba_texture(device, queue, tex.width, tex.height, &tex.rgba, max_dim);
            tex_views.push(gpu_tex.create_view(&wgpu::TextureViewDescriptor::default()));
            self._model_textures.push(gpu_tex);
        }

        let tex_count = tex_views.len();
        for mat in &model.materials {
            let uniforms = build_material_uniforms(mat, tex_count);
            let has_outline = uniforms.params[3] > 0.0 && uniforms.outline_color[3] > 0.01;
            let uniform_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("avatar_wgpu_material_uniform"),
                contents: bytemuck::bytes_of(&uniforms),
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            });

            let base_view = mat
                .texture_index
                .and_then(|idx| tex_views.get(idx))
                .unwrap_or(&self.fallback_white_view);
            let toon_view = mat
                .toon_texture_index
                .and_then(|idx| tex_views.get(idx))
                .unwrap_or(&self.fallback_white_view);
            let sphere_view = mat
                .sphere_texture_index
                .and_then(|idx| tex_views.get(idx))
                .unwrap_or(&self.fallback_white_view);

            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("avatar_wgpu_material_bg"),
                layout: &self.material_bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: uniform_buffer.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(base_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Sampler(&self.sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::TextureView(toon_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: wgpu::BindingResource::TextureView(sphere_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 5,
                        resource: wgpu::BindingResource::Sampler(&self.clamp_sampler),
                    },
                ],
            });

            self.model_materials.push(MaterialGpu {
                _uniform_buffer: uniform_buffer,
                bind_group,
                double_sided: mat.double_sided,
                has_outline,
            });
        }
        self.model_has_outlines = self.model_materials.iter().any(|m| m.has_outline);

        self.vertex_buffer = if !model.gpu_mesh.base_vertices.is_empty() {
            Some(
                device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("avatar_wgpu_static_vertex_buffer"),
                    contents: bytemuck::cast_slice(&model.gpu_mesh.base_vertices),
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                }),
            )
        } else {
            None
        };
        self.skin_attr_buffer = if !model.gpu_mesh.skin_attrs.is_empty() {
            Some(
                device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("avatar_wgpu_static_skin_attr_buffer"),
                    contents: bytemuck::cast_slice(&model.gpu_mesh.skin_attrs),
                    usage: wgpu::BufferUsages::VERTEX,
                }),
            )
        } else {
            None
        };
        self.index_buffer = if !model.gpu_mesh.indices.is_empty() {
            Some(
                device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("avatar_wgpu_static_index_buffer"),
                    contents: bytemuck::cast_slice(&model.gpu_mesh.indices),
                    usage: wgpu::BufferUsages::INDEX,
                }),
            )
        } else {
            None
        };
        self.uploaded_morph_revision = 0;
        self.uploaded_span_revisions.clear();
        self.last_camera_key = None;
        self.cached_model_id = Some(model.id);
    }
}

fn create_frame_bind_group(
    device: &wgpu::Device,
    frame_bgl: &wgpu::BindGroupLayout,
    frame_uniform_buffer: &wgpu::Buffer,
    skin_matrix_buffer: &wgpu::Buffer,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("avatar_wgpu_frame_bg"),
        layout: frame_bgl,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: frame_uniform_buffer.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: skin_matrix_buffer.as_entire_binding(),
            },
        ],
    })
}

fn create_offscreen_targets(
    device: &wgpu::Device,
    blit_bgl: &wgpu::BindGroupLayout,
    blit_sampler: &wgpu::Sampler,
    blit_uniform_buffer: &wgpu::Buffer,
    width: u32,
    height: u32,
) -> (
    wgpu::TextureView,
    wgpu::TextureView,
    wgpu::TextureView,
    wgpu::BindGroup,
) {
    let w = width.max(1);
    let h = height.max(1);
    let msaa_color_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("avatar_wgpu_offscreen_msaa_color"),
        size: wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: MSAA_SAMPLE_COUNT,
        dimension: wgpu::TextureDimension::D2,
        format: OFFSCREEN_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let msaa_color_view = msaa_color_tex.create_view(&wgpu::TextureViewDescriptor::default());

    let color_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("avatar_wgpu_offscreen_color"),
        size: wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: OFFSCREEN_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let color_view = color_tex.create_view(&wgpu::TextureViewDescriptor::default());

    let depth_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("avatar_wgpu_offscreen_depth"),
        size: wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: MSAA_SAMPLE_COUNT,
        dimension: wgpu::TextureDimension::D2,
        format: DEPTH_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let depth_view = depth_tex.create_view(&wgpu::TextureViewDescriptor::default());

    let blit_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("avatar_wgpu_blit_bg"),
        layout: blit_bgl,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&color_view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(blit_sampler),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: blit_uniform_buffer.as_entire_binding(),
            },
        ],
    });

    (msaa_color_view, color_view, depth_view, blit_bind_group)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compute_offscreen_size_handles_dpi_overrides_clamping_and_edge_cases() {
        // Low-DPI small viewport -> 2x SSAA with 0.5 filter radius
        assert_eq!(
            compute_offscreen_size(260, 320, 1.0, 2048, None),
            (520, 640, 0.5)
        );
        // HiDPI viewport -> 1x with crisp 0.0 filter radius
        assert_eq!(
            compute_offscreen_size(520, 640, 2.0, 2048, None),
            (520, 640, 0.0)
        );
        // Large viewport -> 1x with crisp 0.0 filter radius
        assert_eq!(
            compute_offscreen_size(1000, 1200, 1.0, 2048, None),
            (1000, 1200, 0.0)
        );
        // Explicit override Some(1) / Some(2)
        assert_eq!(
            compute_offscreen_size(260, 320, 1.0, 2048, Some(1)),
            (260, 320, 0.0)
        );
        assert_eq!(
            compute_offscreen_size(520, 640, 2.0, 2048, Some(2)),
            (1040, 1280, 0.5)
        );
        // Clamping to max_tex_dim (including max_tex_dim < base_w)
        assert_eq!(
            compute_offscreen_size(600, 700, 1.0, 1024, Some(2)),
            (1024, 1024, 0.5)
        );
        assert_eq!(
            compute_offscreen_size(1500, 1500, 1.0, 1024, None),
            (1024, 1024, 0.0)
        );
        assert_eq!(
            compute_offscreen_size(400, 300, 1.0, 200, None),
            (200, 200, 0.0)
        );
        // Non-finite ppp & zero dimensions
        assert_eq!(
            compute_offscreen_size(260, 320, f32::NAN, 2048, None),
            (520, 640, 0.5)
        );
        assert_eq!(
            compute_offscreen_size(260, 320, f32::INFINITY, 2048, None),
            (520, 640, 0.5)
        );
        assert_eq!(
            compute_offscreen_size(0, 0, 1.0, 2048, None),
            (2, 2, 0.5)
        );
        assert_eq!(
            compute_offscreen_size(0, 0, 1.0, 0, None),
            (1, 1, 0.0)
        );
    }

    #[test]
    fn uniform_and_vertex_struct_sizes_match_wgsl_layout() {
        assert_eq!(std::mem::size_of::<FrameUniforms>(), 144);
        assert_eq!(std::mem::size_of::<MaterialUniforms>(), 80);
        assert_eq!(std::mem::size_of::<BlitUniforms>(), 16);
        assert_eq!(std::mem::size_of::<GpuVertex>(), 32);
        assert_eq!(std::mem::size_of::<GpuSkinAttr>(), 32);

        assert_eq!(std::mem::size_of::<FrameUniforms>() % 16, 0);
        assert_eq!(std::mem::size_of::<MaterialUniforms>() % 16, 0);
        assert_eq!(std::mem::size_of::<BlitUniforms>() % 16, 0);
        assert_eq!(std::mem::size_of::<GpuVertex>() % 16, 0);
        assert_eq!(std::mem::size_of::<GpuSkinAttr>() % 16, 0);
    }

    #[test]
    fn build_material_uniforms_vrm_default_disables_mmd_and_outline() {
        let mat = AvatarMaterial::default();
        let u = build_material_uniforms(&mat, 4);
        assert_eq!(u.base_color, mat.base_color_factor);
        assert_eq!(u.shade_color, mat.shade_color_factor);
        assert_eq!(u.params, [0.0, 0.5, 0.0, 0.0]);
        assert_eq!(u.outline_color, [0.0, 0.0, 0.0, 0.0]);
        assert_eq!(u.mmd_params, [0.0, 0.0, 0.0, 0.0]);
    }

    #[test]
    fn build_material_uniforms_pmx_sets_toon_sphere_and_clamped_outline() {
        use avatar_core::OutlineSpec;

        let mut mat = AvatarMaterial {
            alpha_mode: AlphaMode::Mask,
            alpha_cutoff: 0.4,
            unlit: true,
            toon_texture_index: Some(1),
            sphere_texture_index: Some(2),
            sphere_mode: SphereMapMode::Multiply,
            outline: Some(OutlineSpec {
                color: [-0.2, 0.5, 1.5, 0.8],
                width: 0.09,
            }),
            ..Default::default()
        };
        let u_mul = build_material_uniforms(&mat, 3);
        assert_eq!(u_mul.params, [1.0, 0.4, 1.0, 0.05]);
        assert_eq!(u_mul.outline_color, [0.0, 0.5, 1.0, 0.8]);
        assert_eq!(u_mul.mmd_params, [1.0, 1.0, 0.0, 0.0]);

        mat.sphere_mode = SphereMapMode::Additive;
        mat.outline = Some(OutlineSpec {
            color: [0.1, 0.2, 0.3, 1.0],
            width: 0.003,
        });
        let u_add = build_material_uniforms(&mat, 3);
        assert_eq!(u_add.params[3], 0.003);
        assert_eq!(u_add.outline_color, [0.1, 0.2, 0.3, 1.0]);
        assert_eq!(u_add.mmd_params, [1.0, 2.0, 0.0, 0.0]);
    }

    #[test]
    fn build_material_uniforms_sanitizes_oob_textures_and_invalid_outline() {
        use avatar_core::OutlineSpec;

        let base = AvatarMaterial {
            toon_texture_index: Some(5),
            sphere_texture_index: Some(5),
            sphere_mode: SphereMapMode::Additive,
            outline: Some(OutlineSpec {
                color: [0.1, 0.2, 0.3, 1.0],
                width: f32::NAN,
            }),
            ..Default::default()
        };
        let u1 = build_material_uniforms(&base, 2);
        assert_eq!(u1.mmd_params, [0.0, 0.0, 0.0, 0.0]);
        assert_eq!(u1.params[3], 0.0);
        assert_eq!(u1.outline_color, [0.0, 0.0, 0.0, 0.0]);

        let neg_width = AvatarMaterial {
            outline: Some(OutlineSpec {
                color: [1.0, 0.0, 0.0, 1.0],
                width: -0.01,
            }),
            ..Default::default()
        };
        let u2 = build_material_uniforms(&neg_width, 0);
        assert_eq!(u2.params[3], 0.0);
        assert_eq!(u2.outline_color, [0.0, 0.0, 0.0, 0.0]);

        let inf_color = AvatarMaterial {
            outline: Some(OutlineSpec {
                color: [f32::INFINITY, 0.0, 0.0, 1.0],
                width: 0.01,
            }),
            ..Default::default()
        };
        let u3 = build_material_uniforms(&inf_color, 0);
        assert_eq!(u3.params[3], 0.0);
        assert_eq!(u3.outline_color, [0.0, 0.0, 0.0, 0.0]);

        let transparent_outline = AvatarMaterial {
            outline: Some(OutlineSpec {
                color: [0.0, 0.0, 0.0, 0.005],
                width: 0.01,
            }),
            ..Default::default()
        };
        let u4 = build_material_uniforms(&transparent_outline, 0);
        assert_eq!(u4.params[3], 0.0);
        assert_eq!(u4.outline_color, [0.0, 0.0, 0.0, 0.0]);
    }

    #[test]
    fn build_frame_uniforms_produces_finite_rh_view_matrix() {
        let eye = glam::Vec3::new(0.0, 1.2, 3.0);
        let target = glam::Vec3::new(0.0, 1.0, 0.0);
        let proj = glam::Mat4::perspective_rh(32.0_f32.to_radians(), 0.8, 0.05, 50.0);
        let view = glam::Mat4::look_at_rh(eye, target, glam::Vec3::Y);
        let cam = CameraMatrices {
            eye,
            target,
            view_proj: proj * view,
        };

        let u = build_frame_uniforms(cam);
        assert_eq!(u.camera_pos, [eye.x, eye.y, eye.z, 1.0]);
        let parsed_view = glam::Mat4::from_cols_array_2d(&u.view);
        assert!(parsed_view.is_finite());
        let target_in_view = parsed_view.transform_point3(target);
        assert!(target_in_view.is_finite());
        assert!(
            target_in_view.z < 0.0,
            "target must sit on -Z in RH view space, got {target_in_view:?}"
        );
    }

    #[test]
    fn embedded_wgsl_shaders_contain_all_expected_entry_points() {
        for entry in ["fn vs_main", "fn fs_main", "fn vs_outline", "fn fs_outline"] {
            assert!(
                MTOON_WGSL.contains(entry),
                "mtoon.wgsl missing expected entry point `{entry}`"
            );
        }
        assert!(
            MTOON_WGSL.contains("out_alpha"),
            "mtoon.wgsl missing out_alpha opaque/mask clamp"
        );
        for entry in ["fn vs_blit", "fn fs_blit"] {
            assert!(
                BLIT_WGSL.contains(entry),
                "blit.wgsl missing expected entry point `{entry}`"
            );
        }
        assert!(
            BLIT_WGSL.contains("unpremultiply"),
            "blit.wgsl missing unpremultiply uniform field"
        );
    }
}
