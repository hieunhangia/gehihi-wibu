use sonora::config::{
    AdaptiveDigital, EchoCanceller, GainController2, HighPassFilter, NoiseSuppression,
    NoiseSuppressionLevel,
};
use sonora::{AudioProcessing, Config, StreamConfig};
use tracing::debug;

pub const CAPTURE_SAMPLE_RATE: u32 = 16_000;
pub const PLAYBACK_SAMPLE_RATE: u32 = 24_000;
pub const APM_FRAME_MS: usize = 10;
pub const CAPTURE_APM_FRAME_SAMPLES: usize = 160;
pub const CAPTURE_CHUNK_SAMPLES: usize = 640;

/// Converts interleaved multi-channel `f32` audio into mono by averaging channels.
pub fn downmix_to_mono(interleaved: &[f32], channels: usize, out: &mut Vec<f32>) {
    out.clear();
    if channels <= 1 {
        out.extend_from_slice(interleaved);
        return;
    }

    let frames = interleaved.len() / channels;
    out.reserve(frames);
    let inv_channels = 1.0 / channels as f32;
    for frame in interleaved.chunks_exact(channels) {
        let sum: f32 = frame.iter().copied().sum();
        out.push(sum * inv_channels);
    }
}

/// Streaming fractional linear resampler supporting arbitrary sample-rate ratios
/// without boundary clicks across chunks.
#[derive(Debug, Clone)]
pub struct LinearResampler {
    in_rate: u32,
    out_rate: u32,
    ratio: f64,
    pos: f64,
    last_sample: Option<f32>,
}

impl LinearResampler {
    /// Creates a new resampler from `in_rate` to `out_rate`.
    /// Zero rates are clamped to `1` to prevent division by zero.
    pub fn new(in_rate: u32, out_rate: u32) -> Self {
        let safe_in = in_rate.max(1);
        let safe_out = out_rate.max(1);
        Self {
            in_rate: safe_in,
            out_rate: safe_out,
            ratio: safe_in as f64 / safe_out as f64,
            pos: 0.0,
            last_sample: None,
        }
    }

    /// Resamples `input` and appends the resulting samples to `out`.
    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if input.is_empty() {
            return;
        }
        if self.in_rate == self.out_rate {
            out.extend_from_slice(input);
            self.last_sample = input.last().copied();
            return;
        }

        let estimated = ((input.len() as f64) / self.ratio).ceil() as usize + 2;
        out.reserve(estimated);

        // Interpolate across the boundary from the previous chunk's last sample.
        while self.pos < 0.0 {
            let frac = (self.pos + 1.0) as f32;
            let s0 = self.last_sample.unwrap_or(input[0]);
            let s1 = input[0];
            out.push(s0 + (s1 - s0) * frac);
            self.pos += self.ratio;
        }

        let max_idx = (input.len() - 1) as f64;
        while self.pos < max_idx {
            let idx = self.pos as usize;
            let frac = (self.pos - idx as f64) as f32;
            let s0 = input[idx];
            let s1 = input[idx + 1];
            out.push(s0 + (s1 - s0) * frac);
            self.pos += self.ratio;
        }

        self.pos -= input.len() as f64;
        self.last_sample = Some(input[input.len() - 1]);
    }

    /// Clears streaming phase and boundary sample state.
    pub fn reset(&mut self) {
        self.pos = 0.0;
        self.last_sample = None;
    }
}

/// Encodes `f32` samples in `[-1.0, 1.0]` as little-endian signed 16-bit PCM bytes.
/// Non-finite values (`NaN`, `Infinity`) are treated as `0.0`.
pub fn f32_to_pcm16_le(samples: &[f32], out: &mut Vec<u8>) {
    out.reserve(samples.len() * 2);
    for &sample in samples {
        let clamped = if sample.is_finite() {
            sample.clamp(-1.0, 1.0)
        } else {
            0.0
        };
        let pcm = (clamped * i16::MAX as f32).round() as i16;
        out.extend_from_slice(&pcm.to_le_bytes());
    }
}

/// Decodes little-endian signed 16-bit PCM bytes into `f32` samples in `[-1.0, 1.0]`.
/// Safely ignores a trailing odd byte if present.
pub fn pcm16_le_to_f32(bytes: &[u8], out: &mut Vec<f32>) {
    out.reserve(bytes.len() / 2);
    for &[b0, b1] in bytes.as_chunks::<2>().0 {
        let sample = i16::from_le_bytes([b0, b1]);
        out.push((sample as f32 / 32768.0).clamp(-1.0, 1.0));
    }
}

/// Computes the root-mean-square amplitude of `samples`, clamped to `[0.0, 1.0]`.
pub fn compute_rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum_sq: f64 = samples
        .iter()
        .map(|&s| {
            let v = if s.is_finite() { s as f64 } else { 0.0 };
            v * v
        })
        .sum();
    ((sum_sq / samples.len() as f64).sqrt() as f32).clamp(0.0, 1.0)
}

/// Formats an RMS value into a normalized UI audio level in `[0.0, 1.0]`,
/// snapping near-silence (`<= 0.005`) to `0.0`.
pub fn format_audio_level(rms: f32) -> f32 {
    if !rms.is_finite() {
        return 0.0;
    }
    let scaled = (rms * 6.0).clamp(0.0, 1.0);
    if scaled <= 0.005 { 0.0 } else { scaled }
}

/// Pure-Rust WebRTC Audio Processing wrapper (AEC3, NS, HPF, AGC2) at 16 kHz mono.
pub struct VoiceProcessor {
    apm: AudioProcessing,
    scratch: [f32; CAPTURE_APM_FRAME_SAMPLES],
}

impl VoiceProcessor {
    /// Initializes `sonora::AudioProcessing` at 16 kHz mono for both capture and render.
    pub fn new() -> Self {
        let config = Config {
            high_pass_filter: Some(HighPassFilter::default()),
            echo_canceller: Some(EchoCanceller::default()),
            noise_suppression: Some(NoiseSuppression {
                level: NoiseSuppressionLevel::High,
                ..Default::default()
            }),
            gain_controller2: Some(GainController2 {
                adaptive_digital: Some(AdaptiveDigital::default()),
                ..Default::default()
            }),
            ..Default::default()
        };

        let stream_cfg = StreamConfig::new(CAPTURE_SAMPLE_RATE, 1);
        let apm = AudioProcessing::builder()
            .config(config)
            .capture_config(stream_cfg)
            .render_config(stream_cfg)
            .build();

        Self {
            apm,
            scratch: [0.0; CAPTURE_APM_FRAME_SAMPLES],
        }
    }

    /// Feeds a 10 ms (160-sample) 16 kHz mono far-end playback reference frame to AEC3.
    pub fn feed_render_10ms(&mut self, render_16k: &[f32; CAPTURE_APM_FRAME_SAMPLES]) {
        let src = [render_16k.as_slice()];
        let mut dest = [self.scratch.as_mut_slice()];
        if let Err(err) = self.apm.process_render_f32(&src, &mut dest) {
            debug!("sonora process_render_f32 error: {err}");
        }
    }

    /// Processes a 10 ms (160-sample) 16 kHz mono microphone capture frame.
    /// Falls back cleanly to copying `capture_16k` into `out` if `sonora` returns an error.
    pub fn process_capture_10ms(
        &mut self,
        capture_16k: &[f32; CAPTURE_APM_FRAME_SAMPLES],
        out: &mut [f32; CAPTURE_APM_FRAME_SAMPLES],
    ) {
        let src = [capture_16k.as_slice()];
        let mut dest = [out.as_mut_slice()];
        if let Err(err) = self.apm.process_capture_f32(&src, &mut dest) {
            debug!("sonora process_capture_f32 error: {err}");
            out.copy_from_slice(capture_16k);
        }
    }
}

impl Default for VoiceProcessor {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downmix_to_mono_handles_1_2_and_4_channels() {
        let mut out = Vec::new();

        downmix_to_mono(&[0.25, -0.5, 0.75], 1, &mut out);
        assert_eq!(out, vec![0.25, -0.5, 0.75]);

        downmix_to_mono(&[0.2, 0.6, -0.4, 0.4], 2, &mut out);
        assert_eq!(out.len(), 2);
        assert!((out[0] - 0.4).abs() < 1e-6);
        assert!((out[1] - 0.0).abs() < 1e-6);

        downmix_to_mono(&[0.1, 0.2, 0.3, 0.4, 1.0, 0.0, -1.0, 0.0], 4, &mut out);
        assert_eq!(out.len(), 2);
        assert!((out[0] - 0.25).abs() < 1e-6);
        assert!((out[1] - 0.0).abs() < 1e-6);
    }

    #[test]
    fn linear_resampler_preserves_ratios_and_passthrough() {
        let mut out = Vec::new();

        // 16 kHz -> 16 kHz passthrough
        let mut passthrough = LinearResampler::new(16_000, 16_000);
        let input_16k: Vec<f32> = (0..160).map(|i| (i as f32) / 160.0).collect();
        passthrough.process(&input_16k, &mut out);
        assert_eq!(out, input_16k);

        // 48 kHz -> 16 kHz (3:1 downsampling)
        out.clear();
        let mut down_48_16 = LinearResampler::new(48_000, 16_000);
        let input_48k = vec![0.5f32; 4800];
        for chunk in input_48k.chunks(480) {
            down_48_16.process(chunk, &mut out);
        }
        assert!((out.len() as isize - 1600).abs() <= 1);

        // 44.1 kHz -> 16 kHz
        out.clear();
        let mut down_44_16 = LinearResampler::new(44_100, 16_000);
        let input_44k = vec![0.25f32; 44_100];
        for chunk in input_44k.chunks(441) {
            down_44_16.process(chunk, &mut out);
        }
        assert!((out.len() as isize - 16_000).abs() <= 2);

        // 24 kHz -> 48 kHz (1:2 upsampling)
        out.clear();
        let mut up_24_48 = LinearResampler::new(24_000, 48_000);
        let input_24k = vec![0.1f32; 2400];
        for chunk in input_24k.chunks(240) {
            up_24_48.process(chunk, &mut out);
        }
        assert!((out.len() as isize - 4800).abs() <= 2);
    }

    #[test]
    fn linear_resampler_is_continuous_across_chunk_boundaries() {
        let mut streaming = LinearResampler::new(44_100, 16_000);
        let mut single_shot = LinearResampler::new(44_100, 16_000);

        let full_signal: Vec<f32> = (0..4410)
            .map(|i| (2.0 * std::f32::consts::PI * 220.0 * (i as f32) / 44_100.0).sin())
            .collect();

        let mut out_stream = Vec::new();
        for chunk in full_signal.chunks(313) {
            streaming.process(chunk, &mut out_stream);
        }

        let mut out_single = Vec::new();
        single_shot.process(&full_signal, &mut out_single);

        assert_eq!(out_stream.len(), out_single.len());
        for (a, b) in out_stream.iter().zip(out_single.iter()) {
            assert!((a - b).abs() < 1e-6, "boundary mismatch: {a} vs {b}");
        }
    }

    #[test]
    fn pcm16_round_trip_clamping_non_finite_and_odd_bytes() {
        let samples = [0.0f32, 0.5, -0.5, 2.5, -3.0, f32::NAN, f32::INFINITY];
        let mut bytes = Vec::new();
        f32_to_pcm16_le(&samples, &mut bytes);
        assert_eq!(bytes.len(), samples.len() * 2);

        // Append a stray trailing byte to test odd-length safety.
        bytes.push(0xAA);

        let mut decoded = Vec::new();
        pcm16_le_to_f32(&bytes, &mut decoded);
        assert_eq!(decoded.len(), samples.len());
        assert!((decoded[0] - 0.0).abs() < 1e-4);
        assert!((decoded[1] - 0.5).abs() < 1e-4);
        assert!((decoded[2] + 0.5).abs() < 1e-4);
        assert!((decoded[3] - 1.0).abs() < 1e-4);
        assert!((decoded[4] + 1.0).abs() < 1e-4);
        assert_eq!(decoded[5], 0.0);
        assert_eq!(decoded[6], 0.0);
    }

    #[test]
    fn rms_and_audio_level_formatting() {
        assert_eq!(compute_rms(&[]), 0.0);
        assert_eq!(compute_rms(&[0.0, 0.0]), 0.0);
        assert!((compute_rms(&[0.5, -0.5]) - 0.5).abs() < 1e-6);
        assert_eq!(compute_rms(&[2.0, 2.0]), 1.0);

        assert_eq!(format_audio_level(0.0), 0.0);
        assert_eq!(format_audio_level(0.0005), 0.0); // 0.003 <= 0.005 -> snaps to 0.0
        assert!((format_audio_level(0.1) - 0.6).abs() < 1e-6);
        assert_eq!(format_audio_level(0.5), 1.0);
    }

    #[test]
    fn voice_processor_suppresses_echo_cleanly_over_multiple_frames() {
        let mut processor = VoiceProcessor::new();
        let mut render = [0.0f32; CAPTURE_APM_FRAME_SAMPLES];
        let mut capture = [0.0f32; CAPTURE_APM_FRAME_SAMPLES];
        let mut out = [0.0f32; CAPTURE_APM_FRAME_SAMPLES];

        for frame_idx in 0..80 {
            for (i, sample) in render.iter_mut().enumerate() {
                let t = ((frame_idx * CAPTURE_APM_FRAME_SAMPLES + i) as f32) / 16_000.0;
                *sample = 0.4 * (2.0 * std::f32::consts::PI * 300.0 * t).sin();
            }
            // Simulate attenuated speaker echo picked up by mic.
            for (c, &r) in capture.iter_mut().zip(render.iter()) {
                *c = r * 0.35;
            }
            processor.feed_render_10ms(&render);
            processor.process_capture_10ms(&capture, &mut out);
        }

        let in_rms = compute_rms(&capture);
        let out_rms = compute_rms(&out);
        assert!(out.iter().all(|s| s.is_finite()));
        assert!(
            out_rms < in_rms,
            "expected AEC3/NS to attenuate steady echo: in={in_rms}, out={out_rms}"
        );
    }
}
