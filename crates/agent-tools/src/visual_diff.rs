//! Model-agnostic local visual verification primitives for screen snapshots.

use anyhow::{Context, Result, bail};
use image::RgbImage;
use image::imageops::{FilterType, resize};

use platform_ports::{NormalizedPoint, ScreenSnapshot};

pub const DEFAULT_PIXEL_CHANNEL_DELTA: u8 = 20;
pub const DEFAULT_GLOBAL_CHANGE_THRESHOLD: f64 = 0.005;
pub const DEFAULT_LOCAL_CHANGE_THRESHOLD: f64 = 0.015;
pub const DEFAULT_ROI_HALF_EXTENT: f64 = 0.08;

const FINGERPRINT_SIDE: u32 = 16;
const WORKING_MAX_DIM: u32 = 320;
const FNV_OFFSET_BASIS: u64 = 0xcbf29ce484222325;
const FNV_PRIME: u64 = 0x100000001b3;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VisualDiff {
    pub screen_changed: bool,
    pub global_diff_ratio: f64,
    pub local_diff_ratio: Option<f64>,
    pub after_fingerprint: u64,
}

/// Computes target `(width, height)` scaled down so `max(out_w, out_h) == max_dim`
/// while preserving aspect ratio. Never upscales; clamps zero inputs cleanly.
fn compute_scaled_dimensions(width: u32, height: u32, max_dim: u32) -> (u32, u32) {
    if width == 0 || height == 0 || max_dim == 0 {
        return (0, 0);
    }
    if width <= max_dim && height <= max_dim {
        return (width, height);
    }

    if width >= height {
        let out_w = max_dim;
        let scaled =
            (u64::from(height) * u64::from(max_dim) + u64::from(width) / 2) / u64::from(width);
        let out_h = scaled.clamp(1, u64::from(max_dim)) as u32;
        (out_w, out_h)
    } else {
        let out_h = max_dim;
        let scaled =
            (u64::from(width) * u64::from(max_dim) + u64::from(height) / 2) / u64::from(height);
        let out_w = scaled.clamp(1, u64::from(max_dim)) as u32;
        (out_w, out_h)
    }
}

fn decode_snapshot_rgb(snapshot: &ScreenSnapshot) -> Result<RgbImage> {
    if snapshot.data.is_empty() {
        bail!("snapshot image data is empty");
    }

    let img = image::load_from_memory(snapshot.data.as_ref())
        .context("failed to decode snapshot image")?
        .to_rgb8();

    if img.width() == 0 || img.height() == 0 {
        bail!(
            "decoded snapshot dimensions must be non-zero (got {}x{})",
            img.width(),
            img.height()
        );
    }

    Ok(img)
}

fn compute_rgb_fingerprint(img: &RgbImage) -> u64 {
    let thumb = resize(
        img,
        FINGERPRINT_SIDE,
        FINGERPRINT_SIDE,
        FilterType::Triangle,
    );
    let mut hash = FNV_OFFSET_BASIS;

    for px in thumb.pixels() {
        let [r, g, b] = px.0;
        let luma = ((u32::from(r) * 77 + u32::from(g) * 150 + u32::from(b) * 29) >> 8) as u8;
        let bucket = luma >> 4;
        hash ^= u64::from(bucket);
        hash = hash.wrapping_mul(FNV_PRIME);
    }

    hash
}

fn resize_if_needed(
    img: &RgbImage,
    target_w: u32,
    target_h: u32,
) -> std::borrow::Cow<'_, RgbImage> {
    if img.width() == target_w && img.height() == target_h {
        std::borrow::Cow::Borrowed(img)
    } else {
        std::borrow::Cow::Owned(resize(img, target_w, target_h, FilterType::Triangle))
    }
}

/// Computes a noise-resilient 64-bit FNV-1a perceptual fingerprint for a snapshot.
pub fn compute_snapshot_fingerprint(snapshot: &ScreenSnapshot) -> Result<u64> {
    let img = decode_snapshot_rgb(snapshot)?;
    Ok(compute_rgb_fingerprint(&img))
}

/// Compares two snapshots globally and optionally within a region of interest around `focus_point`.
pub fn compare_snapshots(
    before: &ScreenSnapshot,
    after: &ScreenSnapshot,
    focus_point: Option<NormalizedPoint>,
) -> Result<VisualDiff> {
    let before_img = decode_snapshot_rgb(before)?;
    let after_img = decode_snapshot_rgb(after)?;
    let after_fingerprint = compute_rgb_fingerprint(&after_img);

    let (w, h) =
        compute_scaled_dimensions(before_img.width(), before_img.height(), WORKING_MAX_DIM);
    if w == 0 || h == 0 {
        bail!("working comparison dimensions must be non-zero (got {w}x{h})");
    }

    let before_work = resize_if_needed(&before_img, w, h);
    let after_work = resize_if_needed(&after_img, w, h);

    let roi = match focus_point {
        Some(pt) => {
            if !pt.x.is_finite() || !pt.y.is_finite() {
                bail!(
                    "focus_point coordinates must be finite (got x={}, y={})",
                    pt.x,
                    pt.y
                );
            }
            let x = pt.x.clamp(0.0, 1.0);
            let y = pt.y.clamp(0.0, 1.0);
            let max_x = (w - 1) as f64;
            let max_y = (h - 1) as f64;

            let x_min = ((x - DEFAULT_ROI_HALF_EXTENT).max(0.0) * max_x).floor() as u32;
            let x_max = (((x + DEFAULT_ROI_HALF_EXTENT).min(1.0) * max_x).ceil() as u32)
                .min(w - 1)
                .max(x_min);
            let y_min = ((y - DEFAULT_ROI_HALF_EXTENT).max(0.0) * max_y).floor() as u32;
            let y_max = (((y + DEFAULT_ROI_HALF_EXTENT).min(1.0) * max_y).ceil() as u32)
                .min(h - 1)
                .max(y_min);

            Some((x_min, x_max, y_min, y_max))
        }
        None => None,
    };

    let mut changed_global = 0u64;
    let mut changed_local = 0u64;
    let mut total_local = 0u64;

    for y in 0..h {
        for x in 0..w {
            let [r1, g1, b1] = before_work.get_pixel(x, y).0;
            let [r2, g2, b2] = after_work.get_pixel(x, y).0;
            let changed = r1.abs_diff(r2) > DEFAULT_PIXEL_CHANNEL_DELTA
                || g1.abs_diff(g2) > DEFAULT_PIXEL_CHANNEL_DELTA
                || b1.abs_diff(b2) > DEFAULT_PIXEL_CHANNEL_DELTA;

            if changed {
                changed_global += 1;
            }
            if let Some((x_min, x_max, y_min, y_max)) = roi
                && x >= x_min
                && x <= x_max
                && y >= y_min
                && y <= y_max
            {
                total_local += 1;
                if changed {
                    changed_local += 1;
                }
            }
        }
    }

    let total_global = u64::from(w) * u64::from(h);
    let global_diff_ratio = changed_global as f64 / total_global as f64;
    let local_diff_ratio = roi.map(|_| changed_local as f64 / total_local as f64);

    let screen_changed = global_diff_ratio >= DEFAULT_GLOBAL_CHANGE_THRESHOLD
        || local_diff_ratio.is_some_and(|r| r >= DEFAULT_LOCAL_CHANGE_THRESHOLD);

    Ok(VisualDiff {
        screen_changed,
        global_diff_ratio,
        local_diff_ratio,
        after_fingerprint,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::codecs::jpeg::JpegEncoder;
    use image::codecs::png::PngEncoder;
    use image::{ColorType, ImageEncoder, Rgb};

    fn make_pattern_image(w: u32, h: u32) -> RgbImage {
        RgbImage::from_fn(w, h, |x, y| {
            let r = ((x.wrapping_mul(3) + y) % 256) as u8;
            let g = ((x + y.wrapping_mul(5)) % 256) as u8;
            let b = ((x.wrapping_mul(7) ^ y.wrapping_mul(11)) % 256) as u8;
            Rgb([r, g, b])
        })
    }

    fn snapshot_png(img: &RgbImage) -> ScreenSnapshot {
        let mut buf = Vec::new();
        PngEncoder::new(&mut buf)
            .write_image(
                img.as_raw(),
                img.width(),
                img.height(),
                ColorType::Rgb8.into(),
            )
            .expect("encode PNG");
        ScreenSnapshot {
            mime_type: "image/png",
            data: buf.into(),
            width: img.width(),
            height: img.height(),
            source_width: img.width(),
            source_height: img.height(),
        }
    }

    fn snapshot_jpeg(img: &RgbImage, quality: u8) -> ScreenSnapshot {
        let mut buf = Vec::new();
        let mut enc = JpegEncoder::new_with_quality(&mut buf, quality);
        enc.encode_image(img).expect("encode JPEG");
        ScreenSnapshot {
            mime_type: "image/jpeg",
            data: buf.into(),
            width: img.width(),
            height: img.height(),
            source_width: img.width(),
            source_height: img.height(),
        }
    }

    #[test]
    fn identical_snapshots_report_no_change_and_matching_fingerprint() {
        let img = make_pattern_image(320, 180);
        let snap = snapshot_png(&img);

        let fp = compute_snapshot_fingerprint(&snap).unwrap();
        let diff = compare_snapshots(&snap, &snap, None).unwrap();

        assert!(!diff.screen_changed);
        assert_eq!(diff.global_diff_ratio, 0.0);
        assert_eq!(diff.local_diff_ratio, None);
        assert_eq!(diff.after_fingerprint, fp);
    }

    #[test]
    fn jpeg_reencode_noise_resilience_reports_no_change_and_same_fingerprint() {
        let img = RgbImage::from_fn(320, 180, |x, y| {
            if y < 60 {
                Rgb([40, 40, 40])
            } else if x < 160 {
                Rgb([120, 120, 120])
            } else {
                Rgb([200, 200, 200])
            }
        });
        let q85 = snapshot_jpeg(&img, 85);
        let q70 = snapshot_jpeg(&img, 70);

        let fp85 = compute_snapshot_fingerprint(&q85).unwrap();
        let diff = compare_snapshots(&q85, &q70, Some(NormalizedPoint { x: 0.5, y: 0.5 })).unwrap();

        assert!(!diff.screen_changed);
        assert_eq!(diff.after_fingerprint, fp85);
    }

    #[test]
    fn localized_small_change_detected_only_with_matching_focus_point() {
        let before_img = RgbImage::from_pixel(320, 180, Rgb([30, 40, 50]));
        let mut after_img = before_img.clone();
        // 6x6 = 36 pixels -> 36 / 57600 = 0.000625 (~0.06%), below global threshold (0.005).
        for y in 87..93 {
            for x in 157..163 {
                after_img.put_pixel(x, y, Rgb([240, 240, 240]));
            }
        }

        let before = snapshot_png(&before_img);
        let after = snapshot_png(&after_img);
        let center = NormalizedPoint {
            x: 160.0 / 319.0,
            y: 90.0 / 179.0,
        };

        let global_only = compare_snapshots(&before, &after, None).unwrap();
        assert!(!global_only.screen_changed);
        assert!(global_only.global_diff_ratio < DEFAULT_GLOBAL_CHANGE_THRESHOLD);
        assert_eq!(global_only.local_diff_ratio, None);

        let focused = compare_snapshots(&before, &after, Some(center)).unwrap();
        assert!(focused.screen_changed);
        let local = focused.local_diff_ratio.unwrap();
        assert!(local >= DEFAULT_LOCAL_CHANGE_THRESHOLD);

        let distant =
            compare_snapshots(&before, &after, Some(NormalizedPoint { x: 0.05, y: 0.05 })).unwrap();
        assert!(!distant.screen_changed);
        assert_eq!(distant.local_diff_ratio, Some(0.0));
    }

    #[test]
    fn large_global_change_sets_screen_changed_and_diverges_fingerprint() {
        let before_img = RgbImage::from_pixel(320, 180, Rgb([20, 20, 20]));
        let after_img = RgbImage::from_pixel(320, 180, Rgb([220, 200, 180]));
        let before = snapshot_png(&before_img);
        let after = snapshot_png(&after_img);

        let fp_before = compute_snapshot_fingerprint(&before).unwrap();
        let diff = compare_snapshots(&before, &after, None).unwrap();

        assert!(diff.screen_changed);
        assert_eq!(diff.global_diff_ratio, 1.0);
        assert_ne!(diff.after_fingerprint, fp_before);
    }

    #[test]
    fn corner_edge_focus_points_and_1x1_image_do_not_panic() {
        let normal = snapshot_png(&RgbImage::from_pixel(64, 64, Rgb([100, 100, 100])));
        for pt in [
            NormalizedPoint { x: 0.0, y: 0.0 },
            NormalizedPoint { x: 1.0, y: 1.0 },
            NormalizedPoint { x: 0.0, y: 1.0 },
            NormalizedPoint { x: 1.0, y: 0.0 },
        ] {
            let diff = compare_snapshots(&normal, &normal, Some(pt)).unwrap();
            assert!(!diff.screen_changed);
            assert_eq!(diff.local_diff_ratio, Some(0.0));
        }

        let one_by_one_a = snapshot_png(&RgbImage::from_pixel(1, 1, Rgb([0, 0, 0])));
        let one_by_one_b = snapshot_png(&RgbImage::from_pixel(1, 1, Rgb([255, 255, 255])));
        for pt in [
            NormalizedPoint { x: 0.0, y: 0.0 },
            NormalizedPoint { x: 1.0, y: 1.0 },
        ] {
            let diff = compare_snapshots(&one_by_one_a, &one_by_one_b, Some(pt)).unwrap();
            assert!(diff.screen_changed);
            assert_eq!(diff.global_diff_ratio, 1.0);
            assert_eq!(diff.local_diff_ratio, Some(1.0));
        }
    }

    #[test]
    fn mismatched_before_and_after_dimensions_succeed() {
        let before = snapshot_png(&RgbImage::from_pixel(640, 360, Rgb([50, 100, 150])));
        let after_same = snapshot_png(&RgbImage::from_pixel(320, 180, Rgb([50, 100, 150])));
        let after_diff = snapshot_png(&RgbImage::from_pixel(200, 100, Rgb([200, 50, 50])));

        let diff_same = compare_snapshots(&before, &after_same, None).unwrap();
        assert!(!diff_same.screen_changed);
        assert_eq!(diff_same.global_diff_ratio, 0.0);

        let diff_other = compare_snapshots(&before, &after_diff, None).unwrap();
        assert!(diff_other.screen_changed);
        assert_eq!(diff_other.global_diff_ratio, 1.0);
    }

    #[test]
    fn invalid_inputs_return_errors() {
        let valid = snapshot_png(&RgbImage::from_pixel(16, 16, Rgb([10, 20, 30])));
        let empty = ScreenSnapshot {
            mime_type: "image/png",
            data: Vec::new().into(),
            width: 0,
            height: 0,
            source_width: 0,
            source_height: 0,
        };
        let corrupted = ScreenSnapshot {
            mime_type: "image/png",
            data: b"not an image".as_slice().into(),
            width: 16,
            height: 16,
            source_width: 16,
            source_height: 16,
        };

        assert!(compute_snapshot_fingerprint(&empty).is_err());
        assert!(compute_snapshot_fingerprint(&corrupted).is_err());
        assert!(compare_snapshots(&empty, &valid, None).is_err());
        assert!(compare_snapshots(&valid, &corrupted, None).is_err());

        for bad in [
            NormalizedPoint {
                x: f64::NAN,
                y: 0.5,
            },
            NormalizedPoint {
                x: 0.5,
                y: f64::INFINITY,
            },
            NormalizedPoint {
                x: f64::NEG_INFINITY,
                y: 0.5,
            },
        ] {
            assert!(compare_snapshots(&valid, &valid, Some(bad)).is_err());
        }
    }
}
