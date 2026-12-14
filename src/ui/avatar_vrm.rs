use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use bytemuck::{Pod, Zeroable};
use iced::mouse;
use iced::wgpu::{self, util::DeviceExt};
use iced::widget::shader::{Action, Pipeline, Primitive, Program, Shader, Viewport};
use iced::{Event, Point, Rectangle};

use crate::avatar::vrm::{AlphaMode, VrmFrameSnapshot, VrmGpuSkinAttr, VrmGpuVertex, VrmModel};

const OFFSCREEN_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
const MSAA_SAMPLE_COUNT: u32 = 4;
const SSAA_SCALE: u32 = 2;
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
@group(0) @binding(0)
var offscreen_tex: texture_2d<f32>;
@group(0) @binding(1)
var offscreen_sampler: sampler;

struct BlitOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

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
    let dims = vec2<f32>(textureDimensions(offscreen_tex));
    let half_texel = vec2<f32>(0.5, 0.5) / max(dims, vec2<f32>(1.0, 1.0));
    let c0 = textureSample(offscreen_tex, offscreen_sampler, in.uv + vec2<f32>(-half_texel.x, -half_texel.y));
    let c1 = textureSample(offscreen_tex, offscreen_sampler, in.uv + vec2<f32>( half_texel.x, -half_texel.y));
    let c2 = textureSample(offscreen_tex, offscreen_sampler, in.uv + vec2<f32>(-half_texel.x,  half_texel.y));
    let c3 = textureSample(offscreen_tex, offscreen_sampler, in.uv + vec2<f32>( half_texel.x,  half_texel.y));
    return (c0 + c1 + c2 + c3) * 0.25;
}
"#;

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

#[derive(Debug, Clone)]
pub struct DisplayScaleCell(Arc<AtomicU32>);

impl Default for DisplayScaleCell {
    fn default() -> Self {
        Self::new(1.0)
    }
}

impl DisplayScaleCell {
    pub fn new(initial: f32) -> Self {
        let cell = Self(Arc::new(AtomicU32::new(1.0_f32.to_bits())));
        cell.store(initial);
        cell
    }

    pub fn store(&self, scale: f32) {
        if scale.is_finite() && scale > 0.0 {
            self.0.store(scale.clamp(0.5, 4.0).to_bits(), Ordering::Relaxed);
        }
    }

    pub fn load(&self) -> f32 {
        let value = f32::from_bits(self.0.load(Ordering::Relaxed));
        if value.is_finite() && value > 0.0 {
            value.clamp(0.5, 4.0)
        } else {
            1.0
        }
    }
}

pub struct AvatarVrmShader<M> {
    pub model: Arc<VrmModel>,
    pub snapshot: Arc<VrmFrameSnapshot>,
    pub display_scale: DisplayScaleCell,
    pub on_local_cursor: fn(Point) -> M,
    pub on_drag_start: Option<M>,
}

pub fn avatar_vrm_widget<M: Clone + Send + Sync + 'static>(
    model: Arc<VrmModel>,
    snapshot: Arc<VrmFrameSnapshot>,
    display_scale: DisplayScaleCell,
    on_local_cursor: fn(Point) -> M,
    on_drag_start: Option<M>,
) -> Shader<M, AvatarVrmShader<M>> {
    Shader::new(AvatarVrmShader {
        model,
        snapshot,
        display_scale,
        on_local_cursor,
        on_drag_start,
    })
}

impl<M: Clone> Program<M> for AvatarVrmShader<M> {
    type State = ();
    type Primitive = VrmRenderPrimitive;

    fn update(
        &self,
        _state: &mut Self::State,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<Action<M>> {
        match event {
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                if let Some(pos) = cursor.position_in(bounds) {
                    return Some(Action::publish((self.on_local_cursor)(pos)));
                }
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if cursor.is_over(bounds)
                    && let Some(msg) = &self.on_drag_start
                {
                    return Some(Action::publish(msg.clone()));
                }
            }
            _ => {}
        }
        None
    }

    fn draw(
        &self,
        _state: &Self::State,
        _cursor: mouse::Cursor,
        _bounds: Rectangle,
    ) -> Self::Primitive {
        VrmRenderPrimitive {
            model: Arc::clone(&self.model),
            snapshot: Arc::clone(&self.snapshot),
            display_scale: self.display_scale.clone(),
        }
    }

    fn mouse_interaction(
        &self,
        _state: &Self::State,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        if cursor.is_over(bounds) && self.on_drag_start.is_some() {
            mouse::Interaction::Grab
        } else {
            mouse::Interaction::default()
        }
    }
}

#[derive(Debug)]
pub struct VrmRenderPrimitive {
    model: Arc<VrmModel>,
    snapshot: Arc<VrmFrameSnapshot>,
    display_scale: DisplayScaleCell,
}

struct MaterialGpu {
    _uniform_buffer: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    double_sided: bool,
}

pub struct VrmWgpuPipeline {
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
}

impl Pipeline for VrmWgpuPipeline {
    fn new(device: &wgpu::Device, queue: &wgpu::Queue, format: wgpu::TextureFormat) -> Self {
        let mtoon_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("vrm_mtoon_shader"),
            source: wgpu::ShaderSource::Wgsl(MTOON_WGSL.into()),
        });
        let blit_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("vrm_blit_shader"),
            source: wgpu::ShaderSource::Wgsl(BLIT_WGSL.into()),
        });

        let frame_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("vrm_frame_bgl"),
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
            label: Some("vrm_material_bgl"),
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
            label: Some("vrm_blit_bgl"),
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

        let mtoon_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("vrm_mtoon_layout"),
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
            "vrm_opaque_cull_back",
            Some(wgpu::Face::Back),
            true,
            wgpu::BlendState::REPLACE,
        );
        let opaque_double_sided = make_3d_pipeline(
            "vrm_opaque_double_sided",
            None,
            true,
            wgpu::BlendState::REPLACE,
        );
        let blend_double_sided = make_3d_pipeline(
            "vrm_blend_double_sided",
            None,
            false,
            wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING,
        );

        let blit_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("vrm_blit_layout"),
            bind_group_layouts: &[&blit_bgl],
            push_constant_ranges: &[],
        });

        let blit_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("vrm_blit_pipeline"),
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
                    format,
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
            label: Some("vrm_frame_uniforms"),
            contents: bytemuck::bytes_of(&FrameUniforms {
                view_proj: glam::Mat4::IDENTITY.to_cols_array_2d(),
                camera_pos: [0.0, 0.0, 1.0, 1.0],
            }),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });

        let initial_skin_mat = glam::Mat4::IDENTITY.to_cols_array_2d();
        let skin_matrix_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("vrm_skin_matrices"),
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

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("vrm_linear_sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::FilterMode::Linear,
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            anisotropy_clamp: TEXTURE_ANISOTROPY,
            ..Default::default()
        });

        let blit_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("vrm_blit_sampler"),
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
        ) = create_offscreen_targets(device, &blit_bgl, &blit_sampler, 1, 1);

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
        }
    }
}

impl Primitive for VrmRenderPrimitive {
    type Pipeline = VrmWgpuPipeline;

    fn prepare(
        &self,
        pipeline: &mut Self::Pipeline,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        bounds: &Rectangle,
        viewport: &Viewport,
    ) {
        let scale = viewport.scale_factor();
        self.display_scale.store(scale);
        let base_w = ((bounds.width * scale).round() as u32).max(1);
        let base_h = ((bounds.height * scale).round() as u32).max(1);
        let max_dim = device
            .limits()
            .max_texture_dimension_2d
            .clamp(1, MAX_OFFSCREEN_DIM);
        let w = base_w.saturating_mul(SSAA_SCALE).min(max_dim).max(1);
        let h = base_h.saturating_mul(SSAA_SCALE).min(max_dim).max(1);
        if pipeline.offscreen_size != (w, h) {
            let (mcv, cv, dv, bg) =
                create_offscreen_targets(device, &pipeline.blit_bgl, &pipeline.blit_sampler, w, h);
            pipeline.offscreen_msaa_color_view = mcv;
            pipeline.offscreen_color_view = cv;
            pipeline.offscreen_depth_view = dv;
            pipeline.blit_bind_group = bg;
            pipeline.offscreen_size = (w, h);
        }

        if pipeline.cached_model_id != Some(self.model.id) {
            pipeline.rebuild_model_resources(device, queue, &self.model);
        }

        let actual_aspect = if bounds.width.is_finite()
            && bounds.height.is_finite()
            && bounds.width > 1.0
            && bounds.height > 1.0
        {
            bounds.width / bounds.height
        } else {
            (w as f32) / (h as f32).max(1.0)
        };
        let cam = self.model.framing.camera_for_aspect(actual_aspect);

        queue.write_buffer(
            &pipeline.frame_uniform_buffer,
            0,
            bytemuck::bytes_of(&FrameUniforms {
                view_proj: cam.view_proj.to_cols_array_2d(),
                camera_pos: [cam.eye.x, cam.eye.y, cam.eye.z, 1.0],
            }),
        );

        let mat_bytes = bytemuck::cast_slice(&self.snapshot.skin_matrices);
        if !mat_bytes.is_empty() {
            if mat_bytes.len() > pipeline.skin_matrix_capacity {
                let new_cap = mat_bytes.len().next_power_of_two().max(64);
                pipeline.skin_matrix_buffer = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("vrm_skin_matrices"),
                    size: new_cap as u64,
                    usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                pipeline.skin_matrix_capacity = new_cap;
                pipeline.frame_bind_group = create_frame_bind_group(
                    device,
                    &pipeline.frame_bgl,
                    &pipeline.frame_uniform_buffer,
                    &pipeline.skin_matrix_buffer,
                );
            }
            queue.write_buffer(&pipeline.skin_matrix_buffer, 0, mat_bytes);
        }

        if pipeline.uploaded_morph_revision != self.snapshot.morph_revision {
            if let Some(vb) = &pipeline.vertex_buffer {
                for patch in self.snapshot.morph_patches.iter() {
                    let byte_offset =
                        (patch.vertex_offset as u64) * (std::mem::size_of::<VrmGpuVertex>() as u64);
                    let patch_bytes = bytemuck::cast_slice(&patch.vertices);
                    if !patch_bytes.is_empty() {
                        queue.write_buffer(vb, byte_offset, patch_bytes);
                    }
                }
            }
            pipeline.uploaded_morph_revision = self.snapshot.morph_revision;
        }
    }

    fn render(
        &self,
        pipeline: &Self::Pipeline,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        clip_bounds: &Rectangle<u32>,
    ) {
        if clip_bounds.width == 0 || clip_bounds.height == 0 {
            return;
        }
        {
            let mut offscreen_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("vrm_offscreen_pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &pipeline.offscreen_msaa_color_view,
                    resolve_target: Some(&pipeline.offscreen_color_view),
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Discard,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &pipeline.offscreen_depth_view,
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
                &pipeline.vertex_buffer,
                &pipeline.skin_attr_buffer,
                &pipeline.index_buffer,
            ) && !self.model.gpu_mesh.indices.is_empty()
            {
                offscreen_pass.set_vertex_buffer(0, vb.slice(..));
                offscreen_pass.set_vertex_buffer(1, sb.slice(..));
                offscreen_pass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                offscreen_pass.set_bind_group(0, &pipeline.frame_bind_group, &[]);

                for chunk in &self.model.gpu_mesh.opaque_chunks {
                    if chunk.index_count == 0 {
                        continue;
                    }
                    if let Some(mat_gpu) = pipeline.model_materials.get(chunk.material_index) {
                        let pipe = if mat_gpu.double_sided {
                            &pipeline.opaque_double_sided
                        } else {
                            &pipeline.opaque_cull_back
                        };
                        offscreen_pass.set_pipeline(pipe);
                        offscreen_pass.set_bind_group(1, &mat_gpu.bind_group, &[]);
                        offscreen_pass.draw_indexed(
                            chunk.index_offset..(chunk.index_offset + chunk.index_count),
                            chunk.vertex_offset as i32,
                            0..1,
                        );
                    }
                }

                offscreen_pass.set_pipeline(&pipeline.blend_double_sided);
                for chunk in &self.model.gpu_mesh.blend_chunks {
                    if chunk.index_count == 0 {
                        continue;
                    }
                    if let Some(mat_gpu) = pipeline.model_materials.get(chunk.material_index) {
                        offscreen_pass.set_bind_group(1, &mat_gpu.bind_group, &[]);
                        offscreen_pass.draw_indexed(
                            chunk.index_offset..(chunk.index_offset + chunk.index_count),
                            chunk.vertex_offset as i32,
                            0..1,
                        );
                    }
                }
            }
        }

        let mut blit_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("vrm_blit_pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
        });

        let cw = clip_bounds.width.max(1);
        let ch = clip_bounds.height.max(1);
        blit_pass.set_viewport(
            clip_bounds.x as f32,
            clip_bounds.y as f32,
            cw as f32,
            ch as f32,
            0.0,
            1.0,
        );
        blit_pass.set_scissor_rect(clip_bounds.x, clip_bounds.y, cw, ch);
        blit_pass.set_pipeline(&pipeline.blit_pipeline);
        blit_pass.set_bind_group(0, &pipeline.blit_bind_group, &[]);
        blit_pass.draw(0..3, 0..1);
    }
}

impl VrmWgpuPipeline {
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
                label: Some("vrm_material_uniform"),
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
                label: Some("vrm_material_bg"),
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
                    label: Some("vrm_static_vertex_buffer"),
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
                    label: Some("vrm_static_skin_attr_buffer"),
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
                    label: Some("vrm_static_index_buffer"),
                    contents: bytemuck::cast_slice(&model.gpu_mesh.indices),
                    usage: wgpu::BufferUsages::INDEX,
                }),
            )
        } else {
            None
        };
        self.uploaded_morph_revision = 0;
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
        label: Some("vrm_frame_bg"),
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
        label: Some("vrm_texture"),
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
        label: Some("vrm_offscreen_msaa_color"),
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
        label: Some("vrm_offscreen_color"),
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
        label: Some("vrm_offscreen_depth"),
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
        label: Some("vrm_blit_bg"),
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
        ],
    });

    (msaa_color_view, color_view, depth_view, blit_bind_group)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mip_level_count_matches_dimensions() {
        assert_eq!(mip_level_count_for(1, 1), 1);
        assert_eq!(mip_level_count_for(2, 2), 2);
        assert_eq!(mip_level_count_for(4, 4), 3);
        assert_eq!(mip_level_count_for(512, 512), 10);
        assert_eq!(mip_level_count_for(300, 500), 9);
    }

    #[test]
    fn mip_chain_handles_npot_dimensions() {
        let base = vec![128_u8; 5 * 3 * 4];
        let chain = generate_rgba_srgb_mip_chain(5, 3, &base);
        let dims: Vec<(u32, u32, usize)> = chain
            .iter()
            .map(|(w, h, data)| (*w, *h, data.len()))
            .collect();
        assert_eq!(dims, vec![(5, 3, 60), (2, 1, 8), (1, 1, 4)]);
    }

    #[test]
    fn alpha_weighted_mipmap_prevents_dark_halos() {
        let base = [
            255, 160, 200, 255, // opaque bright pink
            0, 0, 0, 0, // transparent black
            0, 0, 0, 0, // transparent black
            0, 0, 0, 0, // transparent black
        ];
        let (w, h, down) = downsample_rgba_srgb_mip(2, 2, &base);
        assert_eq!((w, h), (1, 1));
        assert!((63..=64).contains(&down[3]), "alpha was {}", down[3]);
        assert!(down[0] >= 250, "r was {}", down[0]);
        assert!(down[1] >= 155, "g was {}", down[1]);
        assert!(down[2] >= 195, "b was {}", down[2]);
    }

    #[test]
    fn srgb_u8_linear_round_trip_is_exact() {
        for b in 0..=255_u8 {
            assert_eq!(linear_to_srgb_u8(srgb_u8_to_linear(b)), b);
        }
    }

    #[test]
    fn gpu_vertex_and_skin_attr_layouts_match_wgsl_strides() {
        assert_eq!(std::mem::size_of::<VrmGpuVertex>(), 32);
        assert_eq!(std::mem::size_of::<VrmGpuSkinAttr>(), 32);
    }

    #[test]
    fn display_scale_cell_validates_clamps_and_ignores_invalid() {
        let cell = DisplayScaleCell::default();
        assert_eq!(cell.load(), 1.0);

        for valid in [1.25_f32, 1.5, 2.0] {
            cell.store(valid);
            assert!((cell.load() - valid).abs() < 1e-6);
        }

        cell.store(0.2);
        assert_eq!(cell.load(), 0.5);

        cell.store(8.0);
        assert_eq!(cell.load(), 4.0);

        cell.store(1.5);
        for invalid in [f32::NAN, 0.0, -1.0, f32::INFINITY, f32::NEG_INFINITY] {
            cell.store(invalid);
            assert_eq!(cell.load(), 1.5);
        }

        let bad_init = DisplayScaleCell::new(f32::NAN);
        assert_eq!(bad_init.load(), 1.0);
    }
}
