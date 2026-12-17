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
