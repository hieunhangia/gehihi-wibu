struct FrameUniforms {
    view_proj: mat4x4<f32>,
    view: mat4x4<f32>,
    camera_pos: vec4<f32>,
};

struct MaterialUniforms {
    base_color: vec4<f32>,
    shade_color: vec4<f32>,
    params: vec4<f32>,        // x = alpha_mode (0=opaque, 1=mask, 2=blend), y = alpha_cutoff, z = unlit, w = outline_width
    outline_color: vec4<f32>, // rgba
    mmd_params: vec4<f32>,    // x = has_toon_tex (0/1), y = sphere_mode (0=none, 1=multiply, 2=additive), z = 0, w = 0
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
@group(1) @binding(3)
var toon_tex: texture_2d<f32>;
@group(1) @binding(4)
var sphere_tex: texture_2d<f32>;
@group(1) @binding(5)
var clamp_sampler: sampler;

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

struct OutlineVsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

struct SkinnedVertex {
    world_pos: vec3<f32>,
    world_normal: vec3<f32>,
};

fn skin_vertex(in: VsIn) -> SkinnedVertex {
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

    var skinned: SkinnedVertex;
    skinned.world_pos = world_pos;
    skinned.world_normal = final_norm;
    return skinned;
}

@vertex
fn vs_main(in: VsIn) -> VsOut {
    let s = skin_vertex(in);

    var out: VsOut;
    out.clip_pos = frame.view_proj * vec4<f32>(s.world_pos, 1.0);
    out.world_pos = s.world_pos;
    out.world_normal = s.world_normal;
    out.uv = in.uv;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let n = normalize(in.world_normal);
    let l = normalize(vec3<f32>(0.35, 0.65, 0.85));
    let v = normalize(frame.camera_pos.xyz - in.world_pos);
    let ndotl = dot(n, l);

    let texel = textureSample(base_tex, base_sampler, in.uv);

    let alpha = texel.a * mat.base_color.a;
    if (mat.params.x > 0.5 && mat.params.x < 1.5 && alpha < mat.params.y) {
        discard;
    }

    let is_blend = mat.params.x >= 1.5;
    let out_alpha = select(1.0, alpha, is_blend);

    let albedo = texel.rgb * mat.base_color.rgb;
    if (mat.params.z > 0.5) {
        return vec4<f32>(albedo * out_alpha, out_alpha);
    }

    var base_lit: vec3<f32>;
    if (mat.mmd_params.x > 0.5) {
        let toon_v = clamp(0.5 - ndotl * 0.5, 0.02, 0.98);
        let toon_rgb = textureSample(toon_tex, clamp_sampler, vec2<f32>(0.5, toon_v)).rgb;
        base_lit = albedo * toon_rgb;
    } else {
        let toon_t = smoothstep(-0.08, 0.12, ndotl);
        let shade_rgb = texel.rgb * mat.shade_color.rgb;
        base_lit = mix(shade_rgb, albedo, toon_t);
    }

    if (mat.mmd_params.y > 0.5) {
        let view_n_raw = (frame.view * vec4<f32>(n, 0.0)).xyz;
        let view_n_len = length(view_n_raw);
        let view_n = select(vec3<f32>(0.0, 0.0, 1.0), view_n_raw / view_n_len, view_n_len > 1e-6);
        let sphere_uv = clamp(vec2<f32>(view_n.x * 0.5 + 0.5, 0.5 - view_n.y * 0.5), vec2<f32>(0.0), vec2<f32>(1.0));
        let sphere_rgb = textureSample(sphere_tex, clamp_sampler, sphere_uv).rgb;
        if (mat.mmd_params.y < 1.5) {
            base_lit = base_lit * sphere_rgb;
        } else {
            base_lit = base_lit + sphere_rgb;
        }
    }

    let fresnel = pow(clamp(1.0 - max(dot(n, v), 0.0), 0.0, 1.0), 3.0) * 0.16;
    let lit_rgb = clamp(base_lit + vec3<f32>(fresnel), vec3<f32>(0.0), vec3<f32>(1.0));
    return vec4<f32>(lit_rgb * out_alpha, out_alpha);
}

@vertex
fn vs_outline(in: VsIn) -> OutlineVsOut {
    let s = skin_vertex(in);
    let extruded = s.world_pos + s.world_normal * mat.params.w;

    var out: OutlineVsOut;
    out.clip_pos = frame.view_proj * vec4<f32>(extruded, 1.0);
    out.uv = in.uv;
    return out;
}

@fragment
fn fs_outline(in: OutlineVsOut) -> @location(0) vec4<f32> {
    let texel = textureSample(base_tex, base_sampler, in.uv);
    let alpha = texel.a * mat.base_color.a;
    if (mat.params.x > 0.5 && mat.params.x < 1.5 && alpha < mat.params.y) {
        discard;
    }

    let out_alpha = clamp(mat.outline_color.a * mat.base_color.a, 0.0, 1.0);
    return vec4<f32>(mat.outline_color.rgb * out_alpha, out_alpha);
}
