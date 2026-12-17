use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use bytes::Bytes;
use image::codecs::jpeg::JpegEncoder;
use image::imageops::{FilterType, resize};
use image::{Rgb, RgbImage};

pub const MAX_VIDEO_FRAME_BYTES: usize = 1024 * 1024;

pub const DEFAULT_MAX_DIMENSION: u32 = 1024;
pub const DEFAULT_JPEG_QUALITY: u8 = 78;
pub const FALLBACK_JPEG_QUALITY: u8 = 55;
pub const DEFAULT_CAPTURE_INTERVAL: Duration = Duration::from_millis(1000);
pub const DEFAULT_STATIC_HEARTBEAT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelFormat {
    Rgba,
    Bgra,
    Rgbx,
    Bgrx,
}

#[derive(Debug, Clone)]
pub struct RawFrame {
    pub width: u32,
    pub height: u32,
    pub stride: usize,
    pub format: PixelFormat,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedFrame {
    pub mime_type: &'static str,
    pub data: Bytes,
    pub width: u32,
    pub height: u32,
}

/// Computes target `(width, height)` scaled down so `max(out_w, out_h) == max_dim`
/// while preserving aspect ratio. Never upscales; clamps zero inputs cleanly.
pub fn compute_scaled_dimensions(width: u32, height: u32, max_dim: u32) -> (u32, u32) {
    if width == 0 || height == 0 || max_dim == 0 {
        return (0, 0);
    }
    if width <= max_dim && height <= max_dim {
        return (width, height);
    }

    if width >= height {
        let out_w = max_dim;
        let scaled = (u64::from(height) * u64::from(max_dim) + u64::from(width) / 2) / u64::from(width);
        let out_h = scaled.clamp(1, u64::from(max_dim)) as u32;
        (out_w, out_h)
    } else {
        let out_h = max_dim;
        let scaled = (u64::from(width) * u64::from(max_dim) + u64::from(height) / 2) / u64::from(height);
        let out_w = scaled.clamp(1, u64::from(max_dim)) as u32;
        (out_w, out_h)
    }
}

/// Converts a 4-byte-per-pixel strided `RawFrame` into packed 3-byte RGB.
pub fn convert_to_rgb_buffer(frame: &RawFrame) -> Result<Vec<u8>> {
    if frame.width == 0 || frame.height == 0 {
        bail!("frame dimensions must be non-zero");
    }

    let width = frame.width as usize;
    let height = frame.height as usize;
    let row_bytes = width
        .checked_mul(4)
        .context("frame row byte size overflow")?;

    if frame.stride < row_bytes {
        bail!(
            "invalid frame stride {} for width {} (expected >= {})",
            frame.stride,
            frame.width,
            row_bytes
        );
    }

    let required_len = (height - 1)
        .checked_mul(frame.stride)
        .and_then(|offset| offset.checked_add(row_bytes))
        .context("frame buffer size calculation overflow")?;

    if frame.data.len() < required_len {
        bail!(
            "frame buffer too short: got {} bytes, need at least {} bytes",
            frame.data.len(),
            required_len
        );
    }

    let rgb_len = width
        .checked_mul(height)
        .and_then(|pixels| pixels.checked_mul(3))
        .context("RGB output buffer size overflow")?;
    let mut out = Vec::with_capacity(rgb_len);

    let swap_rb = matches!(frame.format, PixelFormat::Bgra | PixelFormat::Bgrx);
    for y in 0..height {
        let row_start = y * frame.stride;
        let row = &frame.data[row_start..row_start + row_bytes];
        let (chunks, _) = row.as_chunks::<4>();
        for px in chunks {
            if swap_rb {
                out.push(px[2]);
                out.push(px[1]);
                out.push(px[0]);
            } else {
                out.push(px[0]);
                out.push(px[1]);
                out.push(px[2]);
            }
        }
    }

    Ok(out)
}

fn encode_rgb_image_jpeg(img: &RgbImage, quality: u8) -> Result<Vec<u8>> {
    let mut buf = Vec::new();
    let mut encoder = JpegEncoder::new_with_quality(&mut buf, quality.clamp(10, 95));
    encoder
        .encode_image(img)
        .context("failed to encode RGB image as JPEG")?;
    Ok(buf)
}

/// Scales (if needed) and encodes a `RawFrame` into a JPEG bounded by `MAX_VIDEO_FRAME_BYTES`.
pub fn encode_frame_jpeg(frame: &RawFrame, max_dim: u32, quality: u8) -> Result<EncodedFrame> {
    let (tw, th) = compute_scaled_dimensions(frame.width, frame.height, max_dim);
    if tw == 0 || th == 0 {
        bail!("cannot encode frame with zero target dimensions");
    }

    let rgb = convert_to_rgb_buffer(frame)?;
    let img = RgbImage::from_raw(frame.width, frame.height, rgb)
        .context("failed to construct RgbImage from converted buffer")?;

    let resized_storage;
    let target_img = if (tw, th) != (frame.width, frame.height) {
        resized_storage = resize(&img, tw, th, FilterType::Triangle);
        &resized_storage
    } else {
        &img
    };

    let mut buf = encode_rgb_image_jpeg(target_img, quality)?;
    if buf.len() > MAX_VIDEO_FRAME_BYTES {
        buf = encode_rgb_image_jpeg(target_img, FALLBACK_JPEG_QUALITY)?;
        if buf.len() > MAX_VIDEO_FRAME_BYTES {
            bail!(
                "encoded JPEG ({} bytes) exceeds MAX_VIDEO_FRAME_BYTES ({} bytes) even at fallback quality",
                buf.len(),
                MAX_VIDEO_FRAME_BYTES
            );
        }
    }

    Ok(EncodedFrame {
        mime_type: "image/jpeg",
        data: Bytes::from(buf),
        width: tw,
        height: th,
    })
}

/// Skips redundant encoding/uploads when the desktop screen is static, while still
/// allowing periodic heartbeats and forced immediate frames.
#[derive(Debug, Clone)]
pub struct FrameDeduplicator {
    last_hash: Option<u64>,
    last_sent_at: Option<Instant>,
    heartbeat_interval: Duration,
}

impl FrameDeduplicator {
    pub fn new(heartbeat_interval: Duration) -> Self {
        Self {
            last_hash: None,
            last_sent_at: None,
            heartbeat_interval,
        }
    }

    pub fn reset(&mut self) {
        self.last_hash = None;
        self.last_sent_at = None;
    }

    /// Fast FNV-1a 64-bit fingerprint sampling strided pixels along valid row spans.
    pub fn compute_fingerprint(frame: &RawFrame) -> u64 {
        const FNV_OFFSET_BASIS: u64 = 0xcbf29ce484222325;
        const FNV_PRIME: u64 = 0x100000001b3;

        let mut hash = FNV_OFFSET_BASIS;
        let mut mix = |bytes: &[u8]| {
            for &b in bytes {
                hash ^= u64::from(b);
                hash = hash.wrapping_mul(FNV_PRIME);
            }
        };

        mix(&frame.width.to_le_bytes());
        mix(&frame.height.to_le_bytes());
        let fmt_tag: u8 = match frame.format {
            PixelFormat::Rgba => 1,
            PixelFormat::Bgra => 2,
            PixelFormat::Rgbx => 3,
            PixelFormat::Bgrx => 4,
        };
        mix(&[fmt_tag]);

        let row_bytes = (frame.width as usize).saturating_mul(4);
        if frame.width == 0 || frame.height == 0 || frame.stride < row_bytes {
            return hash;
        }

        let height = frame.height as usize;
        for y in (0..height).step_by(4) {
            let Some(row_start) = y.checked_mul(frame.stride) else {
                break;
            };
            let Some(row_end) = row_start.checked_add(row_bytes) else {
                break;
            };
            if row_end > frame.data.len() {
                break;
            }
            let row = &frame.data[row_start..row_end];
            for offset in (0..row_bytes).step_by(16) {
                let end = (offset + 3).min(row_bytes);
                mix(&row[offset..end]);
            }
        }

        hash
    }

    pub fn should_send(&mut self, fingerprint: u64, now: Instant, force: bool) -> bool {
        let changed = self.last_hash != Some(fingerprint);
        let heartbeat_due = match self.last_sent_at {
            None => true,
            Some(prev) => now.saturating_duration_since(prev) >= self.heartbeat_interval,
        };

        if force || changed || heartbeat_due {
            self.last_hash = Some(fingerprint);
            self.last_sent_at = Some(now);
            true
        } else {
            false
        }
    }
}

/// Draws a high-contrast cursor marker centered at `(cx, cy)` directly into `frame.data`.
///
/// Safely no-ops if `(cx, cy)` is out of bounds or `frame` dimensions/buffer are invalid.
pub fn draw_cursor_marker(frame: &mut RawFrame, cx: i32, cy: i32) {
    if frame.width == 0 || frame.height == 0 {
        return;
    }
    let row_bytes = (frame.width as usize).saturating_mul(4);
    if frame.stride < row_bytes {
        return;
    }

    const OUTER_R: i32 = 7;
    const INNER_R: i32 = 5;

    let w = frame.width as i32;
    let h = frame.height as i32;
    if cx.saturating_add(OUTER_R) < 0
        || cx.saturating_sub(OUTER_R) >= w
        || cy.saturating_add(OUTER_R) < 0
        || cy.saturating_sub(OUTER_R) >= h
    {
        return;
    }

    let swap_rb = matches!(frame.format, PixelFormat::Bgra | PixelFormat::Bgrx);
    for dy in -OUTER_R..=OUTER_R {
        let py = cy + dy;
        if py < 0 || py >= h {
            continue;
        }
        let Some(row_start) = (py as usize).checked_mul(frame.stride) else {
            continue;
        };

        for dx in -OUTER_R..=OUTER_R {
            let px = cx + dx;
            if px < 0 || px >= w {
                continue;
            }
            let dist2 = dx * dx + dy * dy;
            if dist2 > OUTER_R * OUTER_R {
                continue;
            }

            let Some(offset) = row_start.checked_add((px as usize) * 4) else {
                continue;
            };
            let Some(end) = offset.checked_add(4) else {
                continue;
            };
            if end > frame.data.len() {
                continue;
            }

            let is_inner = dist2 <= INNER_R * INNER_R;
            let (r, g, b) = if is_inner {
                (255u8, 255u8, 255u8)
            } else {
                (18u8, 20u8, 24u8)
            };

            if swap_rb {
                frame.data[offset] = b;
                frame.data[offset + 1] = g;
                frame.data[offset + 2] = r;
                frame.data[offset + 3] = 255;
            } else {
                frame.data[offset] = r;
                frame.data[offset + 1] = g;
                frame.data[offset + 2] = b;
                frame.data[offset + 3] = 255;
            }
        }
    }
}

/// Builds a compact dark sentinel JPEG for signaling paused/stopped screen sharing.
pub fn create_screen_off_sentinel_jpeg() -> Result<Bytes> {
    const WIDTH: u32 = 320;
    const HEIGHT: u32 = 180;
    let bg = Rgb([0x18, 0x1A, 0x1F]);
    let bar = Rgb([0x4B, 0x55, 0x63]);

    let mut img = RgbImage::from_pixel(WIDTH, HEIGHT, bg);
    let bar_w = 120;
    let bar_h = 8;
    let start_x = (WIDTH - bar_w) / 2;
    let start_y = (HEIGHT - bar_h) / 2;
    for y in start_y..start_y + bar_h {
        for x in start_x..start_x + bar_w {
            img.put_pixel(x, y, bar);
        }
    }

    let buf = encode_rgb_image_jpeg(&img, DEFAULT_JPEG_QUALITY)?;
    Ok(Bytes::from(buf))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_solid_frame(width: u32, height: u32, format: PixelFormat, px: [u8; 4]) -> RawFrame {
        let stride = width as usize * 4;
        let mut data = Vec::with_capacity(stride * height as usize);
        for _ in 0..(width * height) {
            data.extend_from_slice(&px);
        }
        RawFrame {
            width,
            height,
            stride,
            format,
            data,
        }
    }

    #[test]
    fn scaled_dimensions_preserve_aspect_and_never_upscale() {
        assert_eq!(compute_scaled_dimensions(1920, 1080, 1024), (1024, 576));
        assert_eq!(compute_scaled_dimensions(1080, 1920, 1024), (576, 1024));
        assert_eq!(compute_scaled_dimensions(800, 600, 1024), (800, 600));
        assert_eq!(compute_scaled_dimensions(10000, 1, 1024), (1024, 1));
        assert_eq!(compute_scaled_dimensions(1, 10000, 1024), (1, 1024));
        assert_eq!(compute_scaled_dimensions(0, 1080, 1024), (0, 0));
        assert_eq!(compute_scaled_dimensions(1920, 0, 1024), (0, 0));
    }

    #[test]
    fn convert_to_rgb_handles_formats_and_padded_stride() {
        // 2x2 with 4-byte padding at end of each row (stride = 12 instead of 8)
        let padded_rgba = RawFrame {
            width: 2,
            height: 2,
            stride: 12,
            format: PixelFormat::Rgba,
            data: vec![
                10, 20, 30, 255, 40, 50, 60, 255, 99, 99, 99, 99, // row 0 + pad
                70, 80, 90, 255, 100, 110, 120, 255, 88, 88, 88, 88, // row 1 + pad
            ],
        };
        assert_eq!(
            convert_to_rgb_buffer(&padded_rgba).unwrap(),
            vec![10, 20, 30, 40, 50, 60, 70, 80, 90, 100, 110, 120]
        );

        let bgra = make_solid_frame(2, 1, PixelFormat::Bgra, [30, 20, 10, 255]);
        assert_eq!(convert_to_rgb_buffer(&bgra).unwrap(), vec![10, 20, 30, 10, 20, 30]);

        let rgbx = make_solid_frame(1, 2, PixelFormat::Rgbx, [1, 2, 3, 0]);
        assert_eq!(convert_to_rgb_buffer(&rgbx).unwrap(), vec![1, 2, 3, 1, 2, 3]);

        let bgrx = make_solid_frame(1, 1, PixelFormat::Bgrx, [3, 2, 1, 0]);
        assert_eq!(convert_to_rgb_buffer(&bgrx).unwrap(), vec![1, 2, 3]);
    }

    #[test]
    fn convert_to_rgb_rejects_invalid_buffers() {
        let bad_stride = RawFrame {
            width: 4,
            height: 2,
            stride: 8,
            format: PixelFormat::Rgba,
            data: vec![0; 32],
        };
        assert!(convert_to_rgb_buffer(&bad_stride).is_err());

        let truncated = RawFrame {
            width: 4,
            height: 2,
            stride: 16,
            format: PixelFormat::Rgba,
            data: vec![0; 31],
        };
        assert!(convert_to_rgb_buffer(&truncated).is_err());

        let zero = RawFrame {
            width: 0,
            height: 2,
            stride: 0,
            format: PixelFormat::Rgba,
            data: vec![],
        };
        assert!(convert_to_rgb_buffer(&zero).is_err());
    }

    #[test]
    fn encode_frame_jpeg_produces_valid_bounded_jpeg() {
        let frame = make_solid_frame(1920, 1080, PixelFormat::Bgrx, [40, 80, 120, 255]);
        let encoded = encode_frame_jpeg(&frame, DEFAULT_MAX_DIMENSION, DEFAULT_JPEG_QUALITY)
            .expect("JPEG encoding should succeed");

        assert_eq!(encoded.mime_type, "image/jpeg");
        assert_eq!((encoded.width, encoded.height), (1024, 576));
        assert!(encoded.data.len() <= MAX_VIDEO_FRAME_BYTES);
        assert!(encoded.data.starts_with(&[0xFF, 0xD8]));
    }

    #[test]
    fn frame_deduplicator_handles_static_force_changed_and_heartbeat() {
        let mut dedup = FrameDeduplicator::new(Duration::from_secs(10));
        let frame_a = make_solid_frame(64, 64, PixelFormat::Rgba, [10, 20, 30, 255]);
        let frame_b = make_solid_frame(64, 64, PixelFormat::Rgba, [200, 100, 50, 255]);
        let hash_a = FrameDeduplicator::compute_fingerprint(&frame_a);
        let hash_b = FrameDeduplicator::compute_fingerprint(&frame_b);
        assert_ne!(hash_a, hash_b);

        let t0 = Instant::now();
        assert!(dedup.should_send(hash_a, t0, false));
        assert!(!dedup.should_send(hash_a, t0 + Duration::from_secs(1), false));
        assert!(dedup.should_send(hash_a, t0 + Duration::from_secs(2), true));
        assert!(dedup.should_send(hash_b, t0 + Duration::from_secs(3), false));
        assert!(!dedup.should_send(hash_b, t0 + Duration::from_secs(8), false));
        assert!(dedup.should_send(hash_b, t0 + Duration::from_secs(13), false));
    }

    #[test]
    fn screen_off_sentinel_jpeg_is_valid() {
        let bytes = create_screen_off_sentinel_jpeg().expect("sentinel JPEG should encode");
        assert!(!bytes.is_empty());
        assert!(bytes.starts_with(&[0xFF, 0xD8]));
    }

    #[test]
    fn draw_cursor_marker_draws_for_bgrx_and_rgba_and_handles_oob() {
        for format in [PixelFormat::Bgrx, PixelFormat::Rgba] {
            let mut frame = make_solid_frame(32, 32, format, [40, 80, 120, 255]);
            draw_cursor_marker(&mut frame, 16, 16);

            // Center pixel (16, 16) should be white [255, 255, 255, 255]
            let center_off = (16 * 32 + 16) * 4;
            assert_eq!(&frame.data[center_off..center_off + 4], &[255, 255, 255, 255]);

            // Outline pixel at (16 + 6, 16) -> dist2 = 36 (between 25 and 49)
            let outline_off = (16 * 32 + 22) * 4;
            let expected_outline = match format {
                PixelFormat::Bgrx | PixelFormat::Bgra => [24, 20, 18, 255],
                PixelFormat::Rgba | PixelFormat::Rgbx => [18, 20, 24, 255],
            };
            assert_eq!(
                &frame.data[outline_off..outline_off + 4],
                &expected_outline
            );

            // Corner pixel (0, 0) remains untouched
            assert_eq!(&frame.data[0..4], &[40, 80, 120, 255]);

            // Edge & out-of-bounds coordinates must not panic
            draw_cursor_marker(&mut frame, 0, 0);
            draw_cursor_marker(&mut frame, 31, 31);
            draw_cursor_marker(&mut frame, -5, -5);
            draw_cursor_marker(&mut frame, -100, -100);
            draw_cursor_marker(&mut frame, 100, 100);
        }

        // Truncated data buffer must not panic
        let mut truncated = RawFrame {
            width: 16,
            height: 16,
            stride: 64,
            format: PixelFormat::Rgba,
            data: vec![0; 10],
        };
        draw_cursor_marker(&mut truncated, 8, 8);
    }
}
