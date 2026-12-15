use anyhow::{Context, Result, anyhow};
use bytemuck::{Pod, Zeroable};
use wgpu::util::DeviceExt;

use crate::avatar::pack2d::{Layer2DRole, Layer2DSpec, LoadedAvatarPack2D, layer_visible_for_pose};
use crate::avatar::state::AvatarPose;
use crate::avatar::vrm::{AlphaMode, VrmFrameSnapshot, VrmGpuSkinAttr, VrmGpuVertex, VrmModel};

const OFFSCREEN_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
const MSAA_SAMPLE_COUNT: u32 = 4;
const MAX_OFFSCREEN_DIM: u32 = 2048;
const TEXTURE_ANISOTROPY: u16 = 8;

const MTOON_WGSL: &str = r#"
struct FrameUniforms {
    view_proj: mat4x4<f32>,
    camera_pos: vec4<f32>,
};

struct MaterialUniforms {
    base_color: vec4<f32>,
    shade_color: vec4<f32>,
    params: vec4<f32>, // x = alpha_mode (0=opaque, 1=mask, 2=blend), y = alpha_cutoff, z = unlit
};

@group(0) @binding(0)
var<uniform> frame: FrameUniforms;
@group(0) @binding(1)
var<storage, read> skin_matrices: array<mat4x4<f32>>;

@group(1) @binding(0)
var<uniform> mat: MaterialUniforms;
@group(1) @binding(1)
var base_tex: texture_2d<f32>;
@group(1) @binding(2)
var base_sampler: sampler;

struct VsIn {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) joints: vec4<u32>,
    @location(4) weights: vec4<f32>,
};

struct VsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) world_normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
};

@vertex
fn vs_main(in: VsIn) -> VsOut {
    var world_pos = vec3<f32>(0.0, 0.0, 0.0);
    var world_norm = vec3<f32>(0.0, 0.0, 0.0);

    let pos4 = vec4<f32>(in.position, 1.0);
    let norm4 = vec4<f32>(in.normal, 0.0);

    if (in.weights.x > 0.0) {
        let m = skin_matrices[in.joints.x];
        world_pos += (m * pos4).xyz * in.weights.x;
        world_norm += (m * norm4).xyz * in.weights.x;
    }
    if (in.weights.y > 0.0) {
        let m = skin_matrices[in.joints.y];
        world_pos += (m * pos4).xyz * in.weights.y;
        world_norm += (m * norm4).xyz * in.weights.y;
    }
    if (in.weights.z > 0.0) {
        let m = skin_matrices[in.joints.z];
        world_pos += (m * pos4).xyz * in.weights.z;
        world_norm += (m * norm4).xyz * in.weights.z;
    }
    if (in.weights.w > 0.0) {
        let m = skin_matrices[in.joints.w];
        world_pos += (m * pos4).xyz * in.weights.w;
        world_norm += (m * norm4).xyz * in.weights.w;
    }

    let norm_len = length(world_norm);
    let final_norm = select(vec3<f32>(0.0, 0.0, 1.0), world_norm / norm_len, norm_len > 1e-6);

    var out: VsOut;
    out.clip_pos = frame.view_proj * vec4<f32>(world_pos, 1.0);
    out.world_pos = world_pos;
    out.world_normal = final_norm;
    out.uv = in.uv;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let texel = textureSample(base_tex, base_sampler, in.uv);
    let alpha = texel.a * mat.base_color.a;

    if (mat.params.x > 0.5 && mat.params.x < 1.5 && alpha < mat.params.y) {
        discard;
    }

    let albedo = texel.rgb * mat.base_color.rgb;
    if (mat.params.z > 0.5) {
        return vec4<f32>(albedo * alpha, alpha);
    }

    let n = normalize(in.world_normal);
    let l = normalize(vec3<f32>(0.35, 0.65, 0.85));
    let v = normalize(frame.camera_pos.xyz - in.world_pos);

    let ndotl = dot(n, l);
    let toon_t = smoothstep(-0.08, 0.12, ndotl);
    let shade_rgb = texel.rgb * mat.shade_color.rgb;
    let base_lit = mix(shade_rgb, albedo, toon_t);

    let fresnel = pow(clamp(1.0 - max(dot(n, v), 0.0), 0.0, 1.0), 3.0) * 0.16;
    let lit_rgb = clamp(base_lit + vec3<f32>(fresnel), vec3<f32>(0.0), vec3<f32>(1.0));
    return vec4<f32>(lit_rgb * alpha, alpha);
}
"#;

const BLIT_WGSL: &str = r#"
struct BlitUniforms {
    encode_srgb: f32,
    filter_radius: f32,
    _pad1: f32,
    _pad2: f32,
};

@group(0) @binding(0)
var offscreen_tex: texture_2d<f32>;
@group(0) @binding(1)
var offscreen_sampler: sampler;
@group(0) @binding(2)
var<uniform> blit: BlitUniforms;

struct BlitOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

fn linear_to_srgb_channel(c: f32) -> f32 {
    let clamped = clamp(c, 0.0, 1.0);
    if (clamped <= 0.0031308) {
        return clamped * 12.92;
    }
    return 1.055 * pow(clamped, 1.0 / 2.4) - 0.055;
}

@vertex
fn vs_blit(@builtin(vertex_index) idx: u32) -> BlitOut {
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    var uvs = array<vec2<f32>, 3>(
        vec2<f32>(0.0, 1.0),
        vec2<f32>(2.0, 1.0),
        vec2<f32>(0.0, -1.0),
    );
    var out: BlitOut;
    out.pos = vec4<f32>(positions[idx], 0.0, 1.0);
    out.uv = uvs[idx];
    return out;
}

@fragment
fn fs_blit(in: BlitOut) -> @location(0) vec4<f32> {
    var out: vec4<f32>;
    if (blit.filter_radius > 0.01) {
        let dims = vec2<f32>(textureDimensions(offscreen_tex));
        let half_texel = vec2<f32>(blit.filter_radius, blit.filter_radius) / max(dims, vec2<f32>(1.0, 1.0));
        let c0 = textureSample(offscreen_tex, offscreen_sampler, in.uv + vec2<f32>(-half_texel.x, -half_texel.y));
        let c1 = textureSample(offscreen_tex, offscreen_sampler, in.uv + vec2<f32>( half_texel.x, -half_texel.y));
        let c2 = textureSample(offscreen_tex, offscreen_sampler, in.uv + vec2<f32>(-half_texel.x,  half_texel.y));
        let c3 = textureSample(offscreen_tex, offscreen_sampler, in.uv + vec2<f32>( half_texel.x,  half_texel.y));
        out = (c0 + c1 + c2 + c3) * 0.25;
    } else {
        out = textureSample(offscreen_tex, offscreen_sampler, in.uv);
    }

    if (blit.encode_srgb > 0.5 && out.a > 1e-5) {
        let rgb = out.rgb / out.a;
        let srgb = vec3<f32>(
            linear_to_srgb_channel(rgb.r),
            linear_to_srgb_channel(rgb.g),
            linear_to_srgb_channel(rgb.b),
        );
        return vec4<f32>(srgb * out.a, out.a);
    }
    return out;
}
"#;

const PACK2D_WGSL: &str = r#"
struct Pack2DUniforms {
    encode_srgb: f32,
    _pad0: f32,
    _pad1: f32,
    _pad2: f32,
};

@group(0) @binding(0)
var<uniform> pack2d: Pack2DUniforms;

@group(1) @binding(0)
var layer_tex: texture_2d<f32>;
@group(1) @binding(1)
var layer_sampler: sampler;

struct VsIn {
    @location(0) pos: vec2<f32>,
    @location(1) uv: vec2<f32>,
};

struct VsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

fn linear_to_srgb_channel(c: f32) -> f32 {
    let clamped = clamp(c, 0.0, 1.0);
    if (clamped <= 0.0031308) {
        return clamped * 12.92;
    }
    return 1.055 * pow(clamped, 1.0 / 2.4) - 0.055;
}

@vertex
fn vs_pack2d(in: VsIn) -> VsOut {
    var out: VsOut;
    out.clip_pos = vec4<f32>(in.pos, 0.0, 1.0);
    out.uv = in.uv;
    return out;
}

@fragment
fn fs_pack2d(in: VsOut) -> @location(0) vec4<f32> {
    let texel = textureSample(layer_tex, layer_sampler, in.uv);
    if (pack2d.encode_srgb > 0.5) {
        let srgb = vec3<f32>(
            linear_to_srgb_channel(texel.r),
            linear_to_srgb_channel(texel.g),
            linear_to_srgb_channel(texel.b),
        );
        return vec4<f32>(srgb * texel.a, texel.a);
    }
    return vec4<f32>(texel.rgb * texel.a, texel.a);
}
"#;

/// Build a `wgpu::InstanceDescriptor` configured for transparent swapchains on the target OS.
pub fn build_transparent_instance_descriptor_for_os<F>(
    target_os: &str,
    lookup_env: F,
) -> wgpu::InstanceDescriptor
where
    F: Fn(&str) -> Option<String>,
{
    let backends = lookup_env("WGPU_BACKEND")
        .map(|raw| raw.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(|s| wgpu::Backends::from_comma_list(&s))
        .filter(|b| !b.is_empty())
        .unwrap_or(wgpu::Backends::PRIMARY);

    let mut backend_options = wgpu::BackendOptions::from_env_or_default();
    let dx12_pres_unset = lookup_env("WGPU_DX12_PRESENTATION_SYSTEM")
        .map(|v| v.trim().is_empty())
        .unwrap_or(true);
    if target_os == "windows" && dx12_pres_unset {
        backend_options.dx12.presentation_system = wgpu::wgt::Dx12SwapchainKind::DxgiFromVisual;
    }

    wgpu::InstanceDescriptor {
        backends,
        flags: wgpu::InstanceFlags::empty(),
        backend_options,
        ..Default::default()
    }
}

/// Create a `wgpu::Instance` configured for transparent window surfaces.
pub fn create_transparent_wgpu_instance() -> wgpu::Instance {
    let desc =
        build_transparent_instance_descriptor_for_os(std::env::consts::OS, |k| std::env::var(k).ok());
    wgpu::Instance::new(&desc)
}

/// Select the best available composite alpha mode for transparent window presentation.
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
/// for `egui-wgpu` and DXGI DirectComposition compatibility.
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

/// Avatar state passed to [`NativeRenderer::render_frame`] for the current frame.
pub enum AvatarRenderInput<'a> {
    TwoD {
        pack: &'a LoadedAvatarPack2D,
        pose: AvatarPose,
    },
    ThreeDVrm {
        model: &'a VrmModel,
        snapshot: &'a VrmFrameSnapshot,
    },
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct FrameUniforms {
    view_proj: [[f32; 4]; 4],
    camera_pos: [f32; 4],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct MaterialUniforms {
    base_color: [f32; 4],
    shade_color: [f32; 4],
    params: [f32; 4],
}

/// Compute the adaptive offscreen render target dimensions and blit filter radius.
pub fn compute_vrm_offscreen_size(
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

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct BlitUniforms {
    encode_srgb: f32,
    filter_radius: f32,
    _pad: [f32; 2],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct EncodeSrgbUniform {
    encode_srgb: f32,
    _pad: [f32; 3],
}

struct MaterialGpu {
    _uniform_buffer: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    double_sided: bool,
}

struct NativeVrmPipeline {
    opaque_cull_back: wgpu::RenderPipeline,
    opaque_double_sided: wgpu::RenderPipeline,
    blend_double_sided: wgpu::RenderPipeline,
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

    vertex_buffer: Option<wgpu::Buffer>,
    skin_attr_buffer: Option<wgpu::Buffer>,
    index_buffer: Option<wgpu::Buffer>,
    uploaded_morph_revision: u64,
    uploaded_span_revisions: Vec<u64>,
    last_camera_key: Option<(u64, u32, u32)>,
    ssaa_override: Option<u32>,
    encode_srgb: f32,
    last_blit_filter_radius: f32,
}

impl NativeVrmPipeline {
    fn new(device: &wgpu::Device, queue: &wgpu::Queue, surface_format: wgpu::TextureFormat) -> Self {
        let mtoon_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("native_vrm_mtoon_shader"),
            source: wgpu::ShaderSource::Wgsl(MTOON_WGSL.into()),
        });
        let blit_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("native_vrm_blit_shader"),
            source: wgpu::ShaderSource::Wgsl(BLIT_WGSL.into()),
        });

        let frame_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("native_vrm_frame_bgl"),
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
            label: Some("native_vrm_material_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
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
            ],
        });

        let blit_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("native_vrm_blit_bgl"),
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
            label: Some("native_vrm_mtoon_layout"),
            bind_group_layouts: &[&frame_bgl, &material_bgl],
            push_constant_ranges: &[],
        });

        let vertex_layout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<VrmGpuVertex>() as u64,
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
            array_stride: std::mem::size_of::<VrmGpuSkinAttr>() as u64,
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
                                cull_mode: Option<wgpu::Face>,
                                depth_write_enabled: bool,
                                blend: wgpu::BlendState| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&mtoon_layout),
                vertex: wgpu::VertexState {
                    module: &mtoon_shader,
                    entry_point: Some("vs_main"),
                    buffers: &vertex_layouts,
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &mtoon_shader,
                    entry_point: Some("fs_main"),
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
            "native_vrm_opaque_cull_back",
            Some(wgpu::Face::Back),
            true,
            wgpu::BlendState::REPLACE,
        );
        let opaque_double_sided = make_3d_pipeline(
            "native_vrm_opaque_double_sided",
            None,
            true,
            wgpu::BlendState::REPLACE,
        );
        let blend_double_sided = make_3d_pipeline(
            "native_vrm_blend_double_sided",
            None,
            false,
            wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING,
        );

        let blit_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("native_vrm_blit_layout"),
            bind_group_layouts: &[&blit_bgl],
            push_constant_ranges: &[],
        });

        let blit_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("native_vrm_blit_pipeline"),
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
                    format: surface_format,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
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
            label: Some("native_vrm_frame_uniforms"),
            contents: bytemuck::bytes_of(&FrameUniforms {
                view_proj: glam::Mat4::IDENTITY.to_cols_array_2d(),
                camera_pos: [0.0, 0.0, 1.0, 1.0],
            }),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });

        let initial_skin_mat = glam::Mat4::IDENTITY.to_cols_array_2d();
        let skin_matrix_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("native_vrm_skin_matrices"),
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

        let encode_srgb = if surface_format.is_srgb() { 0.0 } else { 1.0 };
        let initial_filter_radius = 0.5_f32;
        let blit_uniform_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("native_vrm_blit_uniforms"),
            contents: bytemuck::bytes_of(&BlitUniforms {
                encode_srgb,
                filter_radius: initial_filter_radius,
                _pad: [0.0; 2],
            }),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let ssaa_override = match std::env::var("GEHIHI_VRM_SSAA").ok().as_deref().map(str::trim) {
            Some("1") => Some(1),
            Some("2") => Some(2),
            _ => None,
        };

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("native_vrm_linear_sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::FilterMode::Linear,
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            anisotropy_clamp: TEXTURE_ANISOTROPY,
            ..Default::default()
        });

        let blit_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("native_vrm_blit_sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::FilterMode::Nearest,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            anisotropy_clamp: 1,
            ..Default::default()
        });

        let fallback_tex = upload_rgba_texture(device, queue, 1, 1, &[255, 255, 255, 255]);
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
            blend_double_sided,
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
            vertex_buffer: None,
            skin_attr_buffer: None,
            index_buffer: None,
            uploaded_morph_revision: 0,
            uploaded_span_revisions: Vec::new(),
            last_camera_key: None,
            ssaa_override,
            encode_srgb,
            last_blit_filter_radius: initial_filter_radius,
        }
    }

    fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        model: &VrmModel,
        snapshot: &VrmFrameSnapshot,
        size_px: [u32; 2],
        pixels_per_point: f32,
    ) {
        let base_w = size_px[0].max(1);
        let base_h = size_px[1].max(1);
        let max_dim = device.limits().max_texture_dimension_2d;
        let (w, h, filter_radius) = compute_vrm_offscreen_size(
            base_w,
            base_h,
            pixels_per_point,
            max_dim,
            self.ssaa_override,
        );
        if (filter_radius - self.last_blit_filter_radius).abs() > 1e-4 {
            queue.write_buffer(
                &self.blit_uniform_buffer,
                0,
                bytemuck::bytes_of(&BlitUniforms {
                    encode_srgb: self.encode_srgb,
                    filter_radius,
                    _pad: [0.0; 2],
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
                bytemuck::bytes_of(&FrameUniforms {
                    view_proj: cam.view_proj.to_cols_array_2d(),
                    camera_pos: [cam.eye.x, cam.eye.y, cam.eye.z, 1.0],
                }),
            );
            self.last_camera_key = Some(camera_key);
        }

        let mat_bytes = bytemuck::cast_slice(&snapshot.skin_matrices);
        if !mat_bytes.is_empty() {
            if mat_bytes.len() > self.skin_matrix_capacity {
                let new_cap = mat_bytes.len().next_power_of_two().max(64);
                self.skin_matrix_buffer = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("native_vrm_skin_matrices"),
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
                        (patch.vertex_offset as u64) * (std::mem::size_of::<VrmGpuVertex>() as u64);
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

    fn render_offscreen(&self, encoder: &mut wgpu::CommandEncoder, model: &VrmModel) {
        let mut offscreen_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("native_vrm_offscreen_pass"),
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

            offscreen_pass.set_pipeline(&self.blend_double_sided);
            let mut active_blend_mat_idx: Option<usize> = None;
            for chunk in &model.gpu_mesh.blend_chunks {
                if chunk.index_count == 0 {
                    continue;
                }
                if let Some(mat_gpu) = self.model_materials.get(chunk.material_index) {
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

    fn render_blit(&self, pass: &mut wgpu::RenderPass<'_>) {
        pass.set_pipeline(&self.blit_pipeline);
        pass.set_bind_group(0, &self.blit_bind_group, &[]);
        pass.draw(0..3, 0..1);
    }

    fn rebuild_model_resources(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        model: &VrmModel,
    ) {
        self._model_textures.clear();
        self.model_materials.clear();

        let mut tex_views = Vec::with_capacity(model.textures.len());
        for tex in &model.textures {
            let gpu_tex = upload_rgba_texture(device, queue, tex.width, tex.height, &tex.rgba);
            tex_views.push(gpu_tex.create_view(&wgpu::TextureViewDescriptor::default()));
            self._model_textures.push(gpu_tex);
        }

        for mat in &model.materials {
            let alpha_mode_val = match mat.alpha_mode {
                AlphaMode::Opaque => 0.0,
                AlphaMode::Mask => 1.0,
                AlphaMode::Blend => 2.0,
            };
            let uniform_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("native_vrm_material_uniform"),
                contents: bytemuck::bytes_of(&MaterialUniforms {
                    base_color: mat.base_color_factor,
                    shade_color: mat.shade_color_factor,
                    params: [
                        alpha_mode_val,
                        mat.alpha_cutoff,
                        if mat.unlit { 1.0 } else { 0.0 },
                        0.0,
                    ],
                }),
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            });

            let view = mat
                .texture_index
                .and_then(|idx| tex_views.get(idx))
                .unwrap_or(&self.fallback_white_view);

            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("native_vrm_material_bg"),
                layout: &self.material_bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: uniform_buffer.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Sampler(&self.sampler),
                    },
                ],
            });

            self.model_materials.push(MaterialGpu {
                _uniform_buffer: uniform_buffer,
                bind_group,
                double_sided: mat.double_sided,
            });
        }

        self.vertex_buffer = if !model.gpu_mesh.base_vertices.is_empty() {
            Some(
                device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("native_vrm_static_vertex_buffer"),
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
                    label: Some("native_vrm_static_skin_attr_buffer"),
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
                    label: Some("native_vrm_static_index_buffer"),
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
        label: Some("native_vrm_frame_bg"),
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

fn mip_level_count_for(width: u32, height: u32) -> u32 {
    let max_dim = width.max(height).max(1);
    u32::BITS - max_dim.leading_zeros()
}

fn srgb_u8_to_linear(c: u8) -> f32 {
    let s = c as f32 / 255.0;
    if s <= 0.04045 {
        s / 12.92
    } else {
        ((s + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb_u8(v: f32) -> u8 {
    let v = v.clamp(0.0, 1.0);
    let s = if v <= 0.0031308 {
        v * 12.92
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0).round().clamp(0.0, 255.0) as u8
}

fn downsample_rgba_srgb_mip(src_w: u32, src_h: u32, src: &[u8]) -> (u32, u32, Vec<u8>) {
    let src_w = src_w.max(1);
    let src_h = src_h.max(1);
    let dst_w = (src_w / 2).max(1);
    let dst_h = (src_h / 2).max(1);
    let mut dst = Vec::with_capacity((dst_w * dst_h * 4) as usize);

    for dy in 0..dst_h {
        let sy0 = (dy * 2).min(src_h - 1);
        let sy1 = (sy0 + 1).min(src_h - 1);
        for dx in 0..dst_w {
            let sx0 = (dx * 2).min(src_w - 1);
            let sx1 = (sx0 + 1).min(src_w - 1);

            let coords = [(sx0, sy0), (sx1, sy0), (sx0, sy1), (sx1, sy1)];
            let mut sum_r = 0.0_f32;
            let mut sum_g = 0.0_f32;
            let mut sum_b = 0.0_f32;
            let mut sum_a = 0.0_f32;
            let mut raw_r = 0.0_f32;
            let mut raw_g = 0.0_f32;
            let mut raw_b = 0.0_f32;

            for (sx, sy) in coords {
                let idx = ((sy * src_w + sx) * 4) as usize;
                let r = srgb_u8_to_linear(src[idx]);
                let g = srgb_u8_to_linear(src[idx + 1]);
                let b = srgb_u8_to_linear(src[idx + 2]);
                let a = src[idx + 3] as f32 / 255.0;
                sum_r += r * a;
                sum_g += g * a;
                sum_b += b * a;
                sum_a += a;
                raw_r += r;
                raw_g += g;
                raw_b += b;
            }

            let out_a = (sum_a * 0.25).clamp(0.0, 1.0);
            let (out_r, out_g, out_b) = if sum_a > 1e-5 {
                (sum_r / sum_a, sum_g / sum_a, sum_b / sum_a)
            } else {
                (raw_r * 0.25, raw_g * 0.25, raw_b * 0.25)
            };

            dst.push(linear_to_srgb_u8(out_r));
            dst.push(linear_to_srgb_u8(out_g));
            dst.push(linear_to_srgb_u8(out_b));
            dst.push((out_a * 255.0).round().clamp(0.0, 255.0) as u8);
        }
    }

    (dst_w, dst_h, dst)
}

fn generate_rgba_srgb_mip_chain(
    width: u32,
    height: u32,
    base_rgba: &[u8],
) -> Vec<(u32, u32, Vec<u8>)> {
    let w = width.max(1);
    let h = height.max(1);
    let expected_len = (w * h * 4) as usize;
    let mip_count = mip_level_count_for(w, h) as usize;
    let mut chain = Vec::with_capacity(mip_count);
    chain.push((w, h, base_rgba[..expected_len].to_vec()));

    while let Some(&(cur_w, cur_h, _)) = chain.last()
        && (cur_w > 1 || cur_h > 1)
    {
        let next = {
            let (_, _, cur_data) = chain.last().unwrap();
            downsample_rgba_srgb_mip(cur_w, cur_h, cur_data)
        };
        chain.push(next);
    }

    chain
}

fn upload_rgba_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    width: u32,
    height: u32,
    rgba: &[u8],
) -> wgpu::Texture {
    let w = width.max(1);
    let h = height.max(1);
    let has_valid_data = rgba.len() >= (w * h * 4) as usize;
    let mip_level_count = if has_valid_data {
        mip_level_count_for(w, h)
    } else {
        1
    };
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("native_vrm_texture"),
        size: wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        mip_level_count,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    if has_valid_data {
        let chain = generate_rgba_srgb_mip_chain(w, h, rgba);
        for (level, (mip_w, mip_h, mip_data)) in chain.iter().enumerate() {
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &tex,
                    mip_level: level as u32,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                mip_data,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(4 * *mip_w),
                    rows_per_image: Some(*mip_h),
                },
                wgpu::Extent3d {
                    width: *mip_w,
                    height: *mip_h,
                    depth_or_array_layers: 1,
                },
            );
        }
    }
    tex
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
        label: Some("native_vrm_offscreen_msaa_color"),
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
        label: Some("native_vrm_offscreen_color"),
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
        label: Some("native_vrm_offscreen_depth"),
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
        label: Some("native_vrm_blit_bg"),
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

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct Vertex2D {
    pos: [f32; 2],
    uv: [f32; 2],
}

#[derive(Debug, Clone, Copy)]
struct Rect2D {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
}

fn compute_pack_content_bounds(pack: &LoadedAvatarPack2D) -> Rect2D {
    let canvas_w = if pack.canvas_width.is_finite() {
        pack.canvas_width.max(1.0)
    } else {
        1.0
    };
    let canvas_h = if pack.canvas_height.is_finite() {
        pack.canvas_height.max(1.0)
    } else {
        1.0
    };

    let mut min_x = 0.0_f32;
    let mut min_y = 0.0_f32;
    let mut max_x = canvas_w;
    let mut max_y = canvas_h;

    for layer in &pack.layers {
        let spec = &layer.spec;
        let cx = canvas_w * spec.anchor[0] + spec.offset[0];
        let cy = canvas_h * spec.anchor[1] + spec.offset[1];
        let w = (layer.width as f32) * spec.scale;
        let h = (layer.height as f32) * spec.scale;
        let left = cx - w * spec.anchor[0];
        let right = left + w;
        let top = cy - h * spec.anchor[1];
        let bottom = top + h;

        if left.is_finite()
            && right.is_finite()
            && top.is_finite()
            && bottom.is_finite()
            && w.is_finite()
            && h.is_finite()
        {
            min_x = min_x.min(left);
            min_y = min_y.min(top);
            max_x = max_x.max(right);
            max_y = max_y.max(bottom);
        }
    }

    Rect2D {
        x: min_x,
        y: min_y,
        width: (max_x - min_x).max(1.0),
        height: (max_y - min_y).max(1.0),
    }
}

fn compute_custom_layer_placement_in_content(
    bounds: [f32; 2],
    canvas: [f32; 2],
    content_bounds: Rect2D,
    layer_size: [u32; 2],
    spec: &Layer2DSpec,
) -> (f32, [f32; 2], Rect2D) {
    let [bounds_w, bounds_h] = bounds;
    let [canvas_width, canvas_height] = canvas;
    let [layer_width, layer_height] = layer_size;
    let safe_bounds_w = if bounds_w.is_finite() {
        bounds_w.max(0.0)
    } else {
        0.0
    };
    let safe_bounds_h = if bounds_h.is_finite() {
        bounds_h.max(0.0)
    } else {
        0.0
    };
    let content_w = if content_bounds.width.is_finite() {
        content_bounds.width.max(1.0)
    } else {
        1.0
    };
    let content_h = if content_bounds.height.is_finite() {
        content_bounds.height.max(1.0)
    } else {
        1.0
    };
    let content_x = if content_bounds.x.is_finite() {
        content_bounds.x
    } else {
        0.0
    };
    let content_y = if content_bounds.y.is_finite() {
        content_bounds.y
    } else {
        0.0
    };

    let scale = (safe_bounds_w / content_w)
        .min(safe_bounds_h / content_h)
        .max(0.01);
    let ox = (safe_bounds_w - content_w * scale) * 0.5 - content_x * scale;
    let oy = (safe_bounds_h - content_h * scale) * 0.5 - content_y * scale;
    let pivot = [
        ox + (canvas_width * spec.anchor[0] + spec.offset[0]) * scale,
        oy + (canvas_height * spec.anchor[1] + spec.offset[1]) * scale,
    ];
    let safe_layer_scale = if spec.scale.is_finite() && spec.scale > 0.0 {
        spec.scale
    } else {
        1.0
    };
    let draw_w = (layer_width as f32) * safe_layer_scale * scale;
    let draw_h = (layer_height as f32) * safe_layer_scale * scale;
    let local_rect = Rect2D {
        x: -draw_w * spec.anchor[0],
        y: -draw_h * spec.anchor[1],
        width: draw_w,
        height: draw_h,
    };
    (scale, pivot, local_rect)
}

fn layer_role_transform(spec: &Layer2DSpec, pose: &AvatarPose, scale: f32) -> ([f32; 2], f32) {
    match spec.role {
        Layer2DRole::Background | Layer2DRole::Effect => ([0.0, 0.0], 0.0),
        Layer2DRole::Body => (
            [
                pose.body_sway * 3.0 * scale,
                (-pose.breath * 3.5 - pose.gesture_shrug * 6.0) * scale,
            ],
            0.0,
        ),
        Layer2DRole::Head
        | Layer2DRole::EyeWhite
        | Layer2DRole::Eyelid
        | Layer2DRole::Eyebrow
        | Layer2DRole::Mouth
        | Layer2DRole::Accessory => {
            let hx = (pose.head_yaw * 18.0 + pose.body_sway * 4.0) * scale;
            let hy = (-pose.head_pitch * 14.0 - pose.breath * 3.0) * scale;
            ([hx, hy], pose.head_roll)
        }
        Layer2DRole::Pupil => {
            let hx = (pose.head_yaw * 18.0 + pose.body_sway * 4.0) * scale;
            let hy = (-pose.head_pitch * 14.0 - pose.breath * 3.0) * scale;
            let [rx, ry] = spec.eye_range.unwrap_or([6.0, 4.0]);
            (
                [hx + pose.eye_x * rx * scale, hy - pose.eye_y * ry * scale],
                pose.head_roll,
            )
        }
        Layer2DRole::BackHair | Layer2DRole::FrontHair => {
            let hx = (pose.head_yaw * 18.0 + pose.body_sway * 4.0) * scale;
            let hy = (-pose.head_pitch * 14.0 - pose.breath * 3.0) * scale;
            let factor = if spec.sway_factor > 0.0 {
                spec.sway_factor
            } else {
                0.5
            };
            (
                [hx, hy],
                pose.head_roll + (-pose.head_roll * 0.35 + pose.body_sway * 0.05) * factor,
            )
        }
        Layer2DRole::HandWave => (
            [0.0, (1.0 - pose.gesture_wave) * 30.0 * scale],
            pose.gesture_wave_phase.sin() * 0.35 * pose.gesture_wave,
        ),
    }
}

struct CachedLayer2D {
    _texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
}

struct DrawSlice2D {
    layer_index: usize,
    first_vertex: u32,
}

struct NativePack2DPipeline {
    pipeline: wgpu::RenderPipeline,
    uniform_bind_group: wgpu::BindGroup,
    layer_bgl: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,

    cached_pack_id: Option<u64>,
    cached_layers: Vec<CachedLayer2D>,

    vertex_buffer: Option<wgpu::Buffer>,
    vertex_capacity_bytes: usize,
    draw_slices: Vec<DrawSlice2D>,
    scratch_vertices: Vec<Vertex2D>,
}

impl NativePack2DPipeline {
    fn new(device: &wgpu::Device, surface_format: wgpu::TextureFormat) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("native_pack2d_shader"),
            source: wgpu::ShaderSource::Wgsl(PACK2D_WGSL.into()),
        });

        let uniform_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("native_pack2d_uniform_bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });

        let layer_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("native_pack2d_layer_bgl"),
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
            ],
        });

        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("native_pack2d_layout"),
            bind_group_layouts: &[&uniform_bgl, &layer_bgl],
            push_constant_ranges: &[],
        });

        let vertex_layout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<Vertex2D>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &[
                wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32x2,
                    offset: 0,
                    shader_location: 0,
                },
                wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32x2,
                    offset: 8,
                    shader_location: 1,
                },
            ],
        };

        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("native_pack2d_pipeline"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_pack2d"),
                buffers: &[vertex_layout],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_pack2d"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: surface_format,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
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

        let uniform_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("native_pack2d_uniforms"),
            contents: bytemuck::bytes_of(&EncodeSrgbUniform {
                encode_srgb: if surface_format.is_srgb() { 0.0 } else { 1.0 },
                _pad: [0.0; 3],
            }),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });

        let uniform_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("native_pack2d_uniform_bg"),
            layout: &uniform_bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform_buffer.as_entire_binding(),
            }],
        });

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("native_pack2d_sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::FilterMode::Nearest,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });

        Self {
            pipeline,
            uniform_bind_group,
            layer_bgl,
            sampler,
            cached_pack_id: None,
            cached_layers: Vec::new(),
            vertex_buffer: None,
            vertex_capacity_bytes: 0,
            draw_slices: Vec::new(),
            scratch_vertices: Vec::new(),
        }
    }

    fn rebuild_pack_textures(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pack: &LoadedAvatarPack2D,
    ) {
        self.cached_layers.clear();
        self.cached_layers.reserve(pack.layers.len());

        for layer in &pack.layers {
            let w = layer.width.max(1);
            let h = layer.height.max(1);
            let tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("native_pack2d_layer_tex"),
                size: wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8UnormSrgb,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });

            if layer.width > 0
                && layer.height > 0
                && layer.rgba.len() >= (layer.width * layer.height * 4) as usize
            {
                queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &tex,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    &layer.rgba[..(layer.width * layer.height * 4) as usize],
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(4 * layer.width),
                        rows_per_image: Some(layer.height),
                    },
                    wgpu::Extent3d {
                        width: layer.width,
                        height: layer.height,
                        depth_or_array_layers: 1,
                    },
                );
            }

            let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("native_pack2d_layer_bg"),
                layout: &self.layer_bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&self.sampler),
                    },
                ],
            });
            self.cached_layers.push(CachedLayer2D {
                _texture: tex,
                bind_group,
            });
        }

        self.cached_pack_id = Some(pack.id);
    }

    fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pack: &LoadedAvatarPack2D,
        pose: &AvatarPose,
        width_logical: f32,
        height_logical: f32,
    ) {
        self.draw_slices.clear();

        if !width_logical.is_finite()
            || !height_logical.is_finite()
            || width_logical <= 0.0
            || height_logical <= 0.0
        {
            return;
        }

        if self.cached_pack_id != Some(pack.id) {
            self.rebuild_pack_textures(device, queue, pack);
        }

        let content_bounds = compute_pack_content_bounds(pack);
        self.scratch_vertices.clear();
        let needed_verts = pack.layers.len() * 6;
        if self.scratch_vertices.capacity() < needed_verts {
            self.scratch_vertices
                .reserve(needed_verts - self.scratch_vertices.capacity());
        }

        for (layer_index, layer) in pack.layers.iter().enumerate() {
            if layer.width == 0 || layer.height == 0 || !layer_visible_for_pose(&layer.spec, pose) {
                continue;
            }

            let (scale, pivot, local_rect) = compute_custom_layer_placement_in_content(
                [width_logical, height_logical],
                [pack.canvas_width, pack.canvas_height],
                content_bounds,
                [layer.width, layer.height],
                &layer.spec,
            );

            if local_rect.width <= 0.0 || local_rect.height <= 0.0 {
                continue;
            }

            let (role_offset, angle) = layer_role_transform(&layer.spec, pose, scale);
            let origin_x = pivot[0] + role_offset[0];
            let origin_y = pivot[1] + role_offset[1];
            let (sin_a, cos_a) = angle.sin_cos();

            let to_ndc = |lx: f32, ly: f32| -> [f32; 2] {
                let rx = lx * cos_a - ly * sin_a + origin_x;
                let ry = lx * sin_a + ly * cos_a + origin_y;
                [
                    (rx / width_logical) * 2.0 - 1.0,
                    1.0 - (ry / height_logical) * 2.0,
                ]
            };

            let x0 = local_rect.x;
            let y0 = local_rect.y;
            let x1 = local_rect.x + local_rect.width;
            let y1 = local_rect.y + local_rect.height;

            let tl = Vertex2D {
                pos: to_ndc(x0, y0),
                uv: [0.0, 0.0],
            };
            let tr = Vertex2D {
                pos: to_ndc(x1, y0),
                uv: [1.0, 0.0],
            };
            let br = Vertex2D {
                pos: to_ndc(x1, y1),
                uv: [1.0, 1.0],
            };
            let bl = Vertex2D {
                pos: to_ndc(x0, y1),
                uv: [0.0, 1.0],
            };

            let first_vertex = self.scratch_vertices.len() as u32;
            self.scratch_vertices
                .extend_from_slice(&[tl, bl, br, tl, br, tr]);
            self.draw_slices.push(DrawSlice2D {
                layer_index,
                first_vertex,
            });
        }

        if self.scratch_vertices.is_empty() {
            return;
        }

        let bytes = bytemuck::cast_slice(&self.scratch_vertices);
        if bytes.len() > self.vertex_capacity_bytes || self.vertex_buffer.is_none() {
            let new_cap = bytes.len().next_power_of_two().max(1024);
            self.vertex_buffer = Some(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("native_pack2d_vertices"),
                size: new_cap as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
            self.vertex_capacity_bytes = new_cap;
        }

        if let Some(vb) = &self.vertex_buffer {
            queue.write_buffer(vb, 0, bytes);
        }
    }

    fn render(&self, pass: &mut wgpu::RenderPass<'_>) {
        if self.draw_slices.is_empty() {
            return;
        }
        let Some(vb) = &self.vertex_buffer else {
            return;
        };

        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.uniform_bind_group, &[]);
        pass.set_vertex_buffer(0, vb.slice(..));

        for slice in &self.draw_slices {
            if let Some(cached) = self.cached_layers.get(slice.layer_index) {
                pass.set_bind_group(1, &cached.bind_group, &[]);
                pass.draw(slice.first_vertex..(slice.first_vertex + 6), 0..1);
            }
        }
    }
}

/// Native `wgpu` + `egui-wgpu` rendering engine for transparent desktop windows.
pub struct NativeRenderer {
    _instance: wgpu::Instance,
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    surface_config: wgpu::SurfaceConfiguration,
    vrm_pipeline: NativeVrmPipeline,
    pack2d_pipeline: NativePack2DPipeline,
    egui_renderer: egui_wgpu::Renderer,
}

impl NativeRenderer {
    /// Initialize a native transparent `wgpu` surface, 2D/3D avatar pipelines, and `egui` renderer.
    pub fn new(
        target: impl Into<wgpu::SurfaceTarget<'static>>,
        width_px: u32,
        height_px: u32,
    ) -> Result<Self> {
        let instance = create_transparent_wgpu_instance();
        let surface = instance
            .create_surface(target)
            .context("failed to create wgpu surface")?;
        Self::from_surface(instance, surface, width_px, height_px)
    }

    /// Initialize a native transparent renderer from an unsafe raw window/display surface target
    /// (e.g., a Wayland `wlr-layer-shell` surface via `raw-window-handle`).
    ///
    /// # Safety
    /// The display and window handles inside `target` MUST remain valid for the entire lifetime
    /// of the returned `NativeRenderer` (drop `NativeRenderer` before destroying the Wayland surface
    /// or connection).
    pub unsafe fn new_unsafe(
        target: wgpu::SurfaceTargetUnsafe,
        width_px: u32,
        height_px: u32,
    ) -> Result<Self> {
        let instance = create_transparent_wgpu_instance();
        // SAFETY: Caller guarantees raw handles outlive `NativeRenderer`.
        let surface = unsafe { instance.create_surface_unsafe(target) }
            .context("failed to create unsafe wgpu surface")?;
        Self::from_surface(instance, surface, width_px, height_px)
    }

    fn from_surface(
        instance: wgpu::Instance,
        surface: wgpu::Surface<'static>,
        width_px: u32,
        height_px: u32,
    ) -> Result<Self> {

        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .context("failed to build temporary runtime for wgpu initialization")?;

        let (adapter, device, queue) = rt.block_on(async {
            let adapter = match wgpu::util::initialize_adapter_from_env_or_default(
                &instance,
                Some(&surface),
            )
            .await
            {
                Ok(adapter) => adapter,
                Err(env_err) => {
                    tracing::warn!(
                        error = %env_err,
                        "initialize_adapter_from_env_or_default failed; falling back to HighPerformance adapter request"
                    );
                    instance
                        .request_adapter(&wgpu::RequestAdapterOptions {
                            power_preference: wgpu::PowerPreference::from_env()
                                .unwrap_or(wgpu::PowerPreference::HighPerformance),
                            compatible_surface: Some(&surface),
                            force_fallback_adapter: false,
                        })
                        .await
                        .context("failed to request compatible wgpu adapter")?
                }
            };

            let (device, queue) = adapter
                .request_device(&wgpu::DeviceDescriptor::default())
                .await
                .context("failed to request wgpu device")?;

            Ok::<_, anyhow::Error>((adapter, device, queue))
        })?;
        drop(rt);

        let caps = surface.get_capabilities(&adapter);
        let format = select_surface_format(&caps.formats)
            .ok_or_else(|| anyhow!("surface has no supported formats"))?;
        let alpha_mode = select_transparent_alpha_mode(&caps.alpha_modes);
        let present_mode = if caps.present_modes.contains(&wgpu::PresentMode::Fifo) {
            wgpu::PresentMode::Fifo
        } else {
            caps.present_modes
                .first()
                .copied()
                .unwrap_or(wgpu::PresentMode::Fifo)
        };

        let surface_config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: width_px.max(1),
            height: height_px.max(1),
            present_mode,
            alpha_mode,
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
        };
        surface.configure(&device, &surface_config);

        let adapter_info = adapter.get_info();
        tracing::info!(
            adapter = %adapter_info.name,
            backend = ?adapter_info.backend,
            device_type = ?adapter_info.device_type,
            format = ?format,
            alpha_mode = ?alpha_mode,
            available_alpha_modes = ?caps.alpha_modes,
            "Initialized native wgpu renderer"
        );

        let vrm_pipeline = NativeVrmPipeline::new(&device, &queue, format);
        let pack2d_pipeline = NativePack2DPipeline::new(&device, format);
        let egui_renderer =
            egui_wgpu::Renderer::new(&device, format, egui_wgpu::RendererOptions::default());

        Ok(Self {
            _instance: instance,
            surface,
            device,
            queue,
            surface_config,
            vrm_pipeline,
            pack2d_pipeline,
            egui_renderer,
        })
    }

    pub fn surface_format(&self) -> wgpu::TextureFormat {
        self.surface_config.format
    }

    pub fn alpha_mode(&self) -> wgpu::CompositeAlphaMode {
        self.surface_config.alpha_mode
    }

    pub fn size_px(&self) -> (u32, u32) {
        (self.surface_config.width, self.surface_config.height)
    }

    /// Resize the swapchain surface. Zero-dimension resizes (e.g. minimized window) are ignored.
    pub fn resize(&mut self, width_px: u32, height_px: u32) {
        if width_px == 0 || height_px == 0 {
            return;
        }
        if self.surface_config.width != width_px || self.surface_config.height != height_px {
            self.surface_config.width = width_px;
            self.surface_config.height = height_px;
            self.surface.configure(&self.device, &self.surface_config);
        }
    }

    /// Reconfigure the swapchain surface with the current configuration.
    pub fn reconfigure(&mut self) {
        self.surface.configure(&self.device, &self.surface_config);
    }

    /// Render a single frame containing the optional 2D/3D avatar and the `egui` HUD overlay.
    pub fn render_frame(
        &mut self,
        avatar: Option<AvatarRenderInput<'_>>,
        egui_ctx: &egui::Context,
        full_output: egui::FullOutput,
        pixels_per_point: f32,
    ) -> std::result::Result<(), wgpu::SurfaceError> {
        if self.surface_config.width == 0 || self.surface_config.height == 0 {
            return Ok(());
        }

        let safe_ppp = if pixels_per_point.is_finite() && pixels_per_point > 0.0 {
            pixels_per_point
        } else {
            1.0
        };

        let frame = self.surface.get_current_texture()?;
        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("native_frame_encoder"),
            });

        let draw_vrm = match avatar {
            Some(AvatarRenderInput::ThreeDVrm { model, snapshot }) => {
                self.vrm_pipeline.prepare(
                    &self.device,
                    &self.queue,
                    model,
                    snapshot,
                    [self.surface_config.width, self.surface_config.height],
                    safe_ppp,
                );
                self.vrm_pipeline.render_offscreen(&mut encoder, model);
                true
            }
            Some(AvatarRenderInput::TwoD { pack, pose }) => {
                let logical_w = self.surface_config.width as f32 / safe_ppp;
                let logical_h = self.surface_config.height as f32 / safe_ppp;
                self.pack2d_pipeline.prepare(
                    &self.device,
                    &self.queue,
                    pack,
                    &pose,
                    logical_w,
                    logical_h,
                );
                false
            }
            None => false,
        };
        let draw_pack2d = matches!(avatar, Some(AvatarRenderInput::TwoD { .. }));

        for (id, image_delta) in &full_output.textures_delta.set {
            self.egui_renderer
                .update_texture(&self.device, &self.queue, *id, image_delta);
        }

        let paint_jobs = egui_ctx.tessellate(full_output.shapes, safe_ppp);
        let screen_descriptor = egui_wgpu::ScreenDescriptor {
            size_in_pixels: [self.surface_config.width, self.surface_config.height],
            pixels_per_point: safe_ppp,
        };
        let egui_cmd_buffers = self.egui_renderer.update_buffers(
            &self.device,
            &self.queue,
            &mut encoder,
            &paint_jobs,
            &screen_descriptor,
        );

        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("native_main_surface_pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });

            if draw_vrm {
                self.vrm_pipeline.render_blit(&mut pass);
            } else if draw_pack2d {
                self.pack2d_pipeline.render(&mut pass);
            }

            let mut pass_static = pass.forget_lifetime();
            self.egui_renderer
                .render(&mut pass_static, &paint_jobs, &screen_descriptor);
        }

        self.queue
            .submit(egui_cmd_buffers.into_iter().chain(std::iter::once(encoder.finish())));
        frame.present();

        for id in &full_output.textures_delta.free {
            self.egui_renderer.free_texture(id);
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Arc;

    use super::*;
    use crate::avatar::pack2d::LoadedLayer2D;

    fn map_lookup(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        move |k| map.get(k).cloned()
    }

    #[test]
    fn build_transparent_instance_descriptor_sets_dxgi_from_visual_on_windows() {
        let desc = build_transparent_instance_descriptor_for_os("windows", |_| None);
        assert_eq!(
            desc.backend_options.dx12.presentation_system,
            wgpu::wgt::Dx12SwapchainKind::DxgiFromVisual
        );
    }

    #[test]
    fn build_transparent_instance_descriptor_respects_user_dx12_presentation_system() {
        let desc = build_transparent_instance_descriptor_for_os(
            "windows",
            map_lookup(&[("WGPU_DX12_PRESENTATION_SYSTEM", "hwnd")]),
        );
        assert_ne!(
            desc.backend_options.dx12.presentation_system,
            wgpu::wgt::Dx12SwapchainKind::DxgiFromVisual
        );
    }

    #[test]
    fn build_transparent_instance_descriptor_leaves_linux_dx12_default() {
        let desc = build_transparent_instance_descriptor_for_os("linux", |_| None);
        assert_eq!(
            desc.backend_options.dx12.presentation_system,
            wgpu::wgt::Dx12SwapchainKind::DxgiFromHwnd
        );
    }

    #[test]
    fn select_transparent_alpha_mode_prefers_premultiplied_then_postmultiplied() {
        assert_eq!(
            select_transparent_alpha_mode(&[
                wgpu::CompositeAlphaMode::PostMultiplied,
                wgpu::CompositeAlphaMode::PreMultiplied,
                wgpu::CompositeAlphaMode::Opaque,
            ]),
            wgpu::CompositeAlphaMode::PreMultiplied
        );

        assert_eq!(
            select_transparent_alpha_mode(&[
                wgpu::CompositeAlphaMode::Opaque,
                wgpu::CompositeAlphaMode::PostMultiplied,
            ]),
            wgpu::CompositeAlphaMode::PostMultiplied
        );

        assert_eq!(
            select_transparent_alpha_mode(&[wgpu::CompositeAlphaMode::Opaque]),
            wgpu::CompositeAlphaMode::Auto
        );
    }

    #[test]
    fn select_surface_format_prefers_non_srgb_then_srgb() {
        assert_eq!(
            select_surface_format(&[
                wgpu::TextureFormat::Bgra8UnormSrgb,
                wgpu::TextureFormat::Rgba8Unorm,
                wgpu::TextureFormat::Bgra8Unorm,
            ]),
            Some(wgpu::TextureFormat::Bgra8Unorm)
        );
        assert_eq!(
            select_surface_format(&[
                wgpu::TextureFormat::Rgba8UnormSrgb,
                wgpu::TextureFormat::Rgba8Unorm,
            ]),
            Some(wgpu::TextureFormat::Rgba8Unorm)
        );
        assert_eq!(
            select_surface_format(&[
                wgpu::TextureFormat::Rgba8UnormSrgb,
                wgpu::TextureFormat::Bgra8UnormSrgb,
            ]),
            Some(wgpu::TextureFormat::Bgra8UnormSrgb)
        );
        assert_eq!(select_surface_format(&[]), None);
    }

    #[test]
    fn pack2d_contain_fit_matches_avatar_canvas_for_portrait_wide_and_narrow() {
        let pack = LoadedAvatarPack2D {
            id: 1,
            name: "FullBody2D".to_string(),
            canvas_width: 512.0,
            canvas_height: 512.0,
            layers: vec![LoadedLayer2D {
                spec: Layer2DSpec {
                    id: "layer".to_string(),
                    file: "layer.png".to_string(),
                    z_index: 0,
                    role: Layer2DRole::Head,
                    anchor: [0.5, 0.5],
                    offset: [0.0, 0.0],
                    scale: 1.0,
                    eye_range: None,
                    sway_factor: 0.0,
                    emotion_filter: None,
                    mouth_shape: None,
                    blink_state: None,
                },
                width: 512,
                height: 1024,
                rgba: Arc::from([255_u8, 255, 255, 255]),
            }],
        };

        let content_bounds = compute_pack_content_bounds(&pack);
        let layer = &pack.layers[0];

        // 1. Portrait 260x320: fits vertically (height 1024 is constraining)
        let (scale_p, pivot_p, rect_p) = compute_custom_layer_placement_in_content(
            [260.0, 320.0],
            [pack.canvas_width, pack.canvas_height],
            content_bounds,
            [layer.width, layer.height],
            &layer.spec,
        );
        assert!((scale_p - 320.0 / 1024.0).abs() < 1e-5);
        assert!((pivot_p[1] + rect_p.y - 0.0).abs() < 1e-4);
        assert!((pivot_p[1] + rect_p.y + rect_p.height - 320.0).abs() < 1e-4);

        // 2. Wide landscape 800x320: fits vertically
        let (scale_w, pivot_w, rect_w) = compute_custom_layer_placement_in_content(
            [800.0, 320.0],
            [pack.canvas_width, pack.canvas_height],
            content_bounds,
            [layer.width, layer.height],
            &layer.spec,
        );
        assert!((scale_w - 320.0 / 1024.0).abs() < 1e-5);
        assert!((pivot_w[1] + rect_w.y - 0.0).abs() < 1e-4);
        assert!((pivot_w[1] + rect_w.y + rect_w.height - 320.0).abs() < 1e-4);

        // 3. Narrow 100x500: fits horizontally
        let (scale_n, pivot_n, rect_n) = compute_custom_layer_placement_in_content(
            [100.0, 500.0],
            [pack.canvas_width, pack.canvas_height],
            content_bounds,
            [layer.width, layer.height],
            &layer.spec,
        );
        assert!((scale_n - 100.0 / 512.0).abs() < 1e-5);
        assert!((pivot_n[0] + rect_n.x - 0.0).abs() < 1e-4);
        assert!((pivot_n[0] + rect_n.x + rect_n.width - 100.0).abs() < 1e-4);
    }

    #[test]
    fn compute_vrm_offscreen_size_cases() {
        // Low-DPI small viewport -> 2x SSAA with 0.5 filter radius
        assert_eq!(
            compute_vrm_offscreen_size(260, 320, 1.0, 2048, None),
            (520, 640, 0.5)
        );
        // HiDPI viewport -> 1x with crisp 0.0 filter radius
        assert_eq!(
            compute_vrm_offscreen_size(520, 640, 2.0, 2048, None),
            (520, 640, 0.0)
        );
        // Large viewport -> 1x with crisp 0.0 filter radius
        assert_eq!(
            compute_vrm_offscreen_size(1000, 1200, 1.0, 2048, None),
            (1000, 1200, 0.0)
        );
        // Explicit override Some(1) / Some(2)
        assert_eq!(
            compute_vrm_offscreen_size(260, 320, 1.0, 2048, Some(1)),
            (260, 320, 0.0)
        );
        assert_eq!(
            compute_vrm_offscreen_size(520, 640, 2.0, 2048, Some(2)),
            (1040, 1280, 0.5)
        );
        // Clamping to max_tex_dim
        assert_eq!(
            compute_vrm_offscreen_size(600, 700, 1.0, 1024, Some(2)),
            (1024, 1024, 0.5)
        );
        assert_eq!(
            compute_vrm_offscreen_size(1500, 1500, 1.0, 1024, None),
            (1024, 1024, 0.0)
        );
        // Non-finite ppp & zero dimensions
        assert_eq!(
            compute_vrm_offscreen_size(260, 320, f32::NAN, 2048, None),
            (520, 640, 0.5)
        );
        assert_eq!(
            compute_vrm_offscreen_size(0, 0, 1.0, 2048, None),
            (2, 2, 0.5)
        );
    }
}
