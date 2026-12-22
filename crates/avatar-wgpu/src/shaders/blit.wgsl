struct BlitUniforms {
    encode_srgb: f32,
    filter_radius: f32,
    unpremultiply: f32,
    _pad: f32,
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

    if (out.a > 1e-5) {
        var rgb = out.rgb / out.a;
        if (blit.encode_srgb > 0.5) {
            rgb = vec3<f32>(
                linear_to_srgb_channel(rgb.r),
                linear_to_srgb_channel(rgb.g),
                linear_to_srgb_channel(rgb.b),
            );
        }
        if (blit.unpremultiply > 0.5) {
            return vec4<f32>(rgb, out.a);
        }
        return vec4<f32>(rgb * out.a, out.a);
    }
    return vec4<f32>(0.0, 0.0, 0.0, 0.0);
}
