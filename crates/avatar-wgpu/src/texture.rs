use std::borrow::Cow;
use std::sync::LazyLock;

static SRGB_TO_LINEAR_LUT: LazyLock<[f32; 256]> = LazyLock::new(|| {
    std::array::from_fn(|i| {
        let s = i as f32 / 255.0;
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    })
});

static LINEAR_TO_SRGB_LUT: LazyLock<[u8; 4097]> = LazyLock::new(|| {
    std::array::from_fn(|i| {
        let v = (i as f32 / 4096.0).clamp(0.0, 1.0);
        let s = if v <= 0.0031308 {
            v * 12.92
        } else {
            1.055 * v.powf(1.0 / 2.4) - 0.055
        };
        (s * 255.0).round().clamp(0.0, 255.0) as u8
    })
});

/// Compute the full mipmap level count down to 1x1 for the given texture dimensions.
pub fn mip_level_count_for(width: u32, height: u32) -> u32 {
    let max_dim = width.max(height).max(1);
    u32::BITS - max_dim.leading_zeros()
}

#[inline]
fn srgb_u8_to_linear(c: u8) -> f32 {
    SRGB_TO_LINEAR_LUT[c as usize]
}

#[inline]
fn linear_to_srgb_u8(v: f32) -> u8 {
    let idx = if v.is_finite() {
        ((v.clamp(0.0, 1.0) * 4096.0).round() as usize).min(4096)
    } else {
        0
    };
    LINEAR_TO_SRGB_LUT[idx]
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

/// Generate a complete sRGB mipmap chain from `(width, height)` down to `1x1` using
/// alpha-weighted linear-space averaging.
pub fn generate_rgba_srgb_mip_chain(
    width: u32,
    height: u32,
    base_rgba: &[u8],
) -> Vec<(u32, u32, Vec<u8>)> {
    let w = width.max(1);
    let h = height.max(1);
    let expected_len = (w as usize).saturating_mul(h as usize).saturating_mul(4);
    if base_rgba.len() < expected_len {
        return Vec::new();
    }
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

pub(crate) fn downsample_to_max_dim<'a>(
    width: u32,
    height: u32,
    rgba: &'a [u8],
    max_dim: u32,
) -> (u32, u32, Cow<'a, [u8]>) {
    let mut w = width.max(1);
    let mut h = height.max(1);
    let limit = max_dim.max(1);
    let expected_len = (w as usize).saturating_mul(h as usize).saturating_mul(4);
    if rgba.len() < expected_len || (w <= limit && h <= limit) {
        return (w, h, Cow::Borrowed(rgba));
    }

    let (mut cur_w, mut cur_h, mut cur_data) = downsample_rgba_srgb_mip(w, h, &rgba[..expected_len]);
    while cur_w > limit || cur_h > limit {
        let (nw, nh, ndata) = downsample_rgba_srgb_mip(cur_w, cur_h, &cur_data);
        cur_w = nw;
        cur_h = nh;
        cur_data = ndata;
    }
    w = cur_w;
    h = cur_h;
    (w, h, Cow::Owned(cur_data))
}

pub(crate) fn upload_rgba_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    width: u32,
    height: u32,
    rgba: &[u8],
    max_dim: u32,
) -> wgpu::Texture {
    let (w, h, clamped_rgba) = downsample_to_max_dim(width, height, rgba, max_dim);
    let has_valid_data =
        clamped_rgba.len() >= (w as usize).saturating_mul(h as usize).saturating_mul(4);
    let mip_level_count = if has_valid_data {
        mip_level_count_for(w, h)
    } else {
        1
    };
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("avatar_wgpu_texture"),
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
        let chain = generate_rgba_srgb_mip_chain(w, h, clamped_rgba.as_ref());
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mip_level_count_for_handles_1x1_pot_and_npot() {
        assert_eq!(mip_level_count_for(0, 0), 1);
        assert_eq!(mip_level_count_for(1, 1), 1);
        assert_eq!(mip_level_count_for(2, 2), 2);
        assert_eq!(mip_level_count_for(4, 4), 3);
        assert_eq!(mip_level_count_for(256, 256), 9);
        assert_eq!(mip_level_count_for(3, 5), 3);
        assert_eq!(mip_level_count_for(5, 1), 3);
        assert_eq!(mip_level_count_for(9, 4), 4);
    }

    #[test]
    fn generate_rgba_srgb_mip_chain_reaches_1x1_for_pot_and_npot() {
        let base_pot = vec![255u8; 4 * 4 * 4];
        let chain_pot = generate_rgba_srgb_mip_chain(4, 4, &base_pot);
        let dims_pot: Vec<(u32, u32)> = chain_pot.iter().map(|(w, h, _)| (*w, *h)).collect();
        assert_eq!(dims_pot, vec![(4, 4), (2, 2), (1, 1)]);
        for (w, h, data) in &chain_pot {
            assert_eq!(data.len(), (*w * *h * 4) as usize);
        }

        let base_npot = vec![200u8; 3 * 5 * 4];
        let chain_npot = generate_rgba_srgb_mip_chain(3, 5, &base_npot);
        let dims_npot: Vec<(u32, u32)> = chain_npot.iter().map(|(w, h, _)| (*w, *h)).collect();
        assert_eq!(dims_npot, vec![(3, 5), (1, 2), (1, 1)]);
        for (w, h, data) in &chain_npot {
            assert_eq!(data.len(), (*w * *h * 4) as usize);
        }
    }

    #[test]
    fn alpha_weighted_downsampling_prevents_transparent_black_bleed() {
        // 2x2 image: 1 opaque white pixel + 3 transparent black pixels.
        let rgba = [
            255, 255, 255, 255, // (0, 0) opaque white
            0, 0, 0, 0, // (1, 0) transparent black
            0, 0, 0, 0, // (0, 1) transparent black
            0, 0, 0, 0, // (1, 1) transparent black
        ];
        let chain = generate_rgba_srgb_mip_chain(2, 2, &rgba);
        assert_eq!(chain.len(), 2);
        let (w, h, mip1) = &chain[1];
        assert_eq!((*w, *h), (1, 1));
        assert_eq!(mip1[0], 255);
        assert_eq!(mip1[1], 255);
        assert_eq!(mip1[2], 255);
        assert_eq!(mip1[3], 64);
    }

    #[test]
    fn all_zero_alpha_fallback_produces_no_nan_and_zero_alpha() {
        let rgba = [
            255, 0, 0, 0, // transparent red
            0, 255, 0, 0, // transparent green
            0, 0, 255, 0, // transparent blue
            0, 0, 0, 0, // transparent black
        ];
        let chain = generate_rgba_srgb_mip_chain(2, 2, &rgba);
        assert_eq!(chain.len(), 2);
        let (w, h, mip1) = &chain[1];
        assert_eq!((*w, *h), (1, 1));
        assert_eq!(mip1[3], 0);
        // Average of (1,0,0), (0,1,0), (0,0,1), (0,0,0) in linear = 0.25 -> ~137 in sRGB
        assert!(mip1[0] > 120 && mip1[0] < 150);
        assert_eq!(mip1[0], mip1[1]);
        assert_eq!(mip1[1], mip1[2]);
    }

    #[test]
    fn srgb_luts_match_powf_within_1_lsb_and_downsample_to_max_dim_clamps() {
        for c in 0u8..=255 {
            let s = c as f32 / 255.0;
            let expected_lin = if s <= 0.04045 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            };
            assert!((srgb_u8_to_linear(c) - expected_lin).abs() < 1e-6);

            let lut_back = linear_to_srgb_u8(expected_lin);
            assert!(
                lut_back.abs_diff(c) <= 1,
                "LUT round-trip mismatch for {c}: got {lut_back}"
            );
        }

        let big = vec![200u8; 16 * 12 * 4];
        let (w, h, out) = downsample_to_max_dim(16, 12, &big, 4);
        assert!(w <= 4 && h <= 4);
        assert_eq!((w, h), (4, 3));
        assert_eq!(out.len(), (w * h * 4) as usize);

        let (w_ok, h_ok, out_ok) = downsample_to_max_dim(4, 3, &out, 8);
        assert_eq!((w_ok, h_ok), (4, 3));
        assert!(matches!(out_ok, Cow::Borrowed(_)));
    }
}
