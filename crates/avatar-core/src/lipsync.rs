use std::f32::consts::PI;

const NOISE_FLOOR_RMS: f32 = 0.0075;
const MAX_OPENNESS_RMS: f32 = 0.13;
const SILENCE_THRESHOLD: f32 = 0.001;
const LOW_BAND_HZ: f32 = 360.0;
const MID_BAND_HZ: f32 = 950.0;
const HIGH_BAND_HZ: f32 = 2200.0;

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct VowelWeights {
    pub aa: f32,
    pub ih: f32,
    pub ou: f32,
    pub ee: f32,
    pub oh: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct LipSyncSample {
    pub openness: f32,
    pub vowels: VowelWeights,
}

impl LipSyncSample {
    /// Returns a completely silent lip-sync sample with all fields zeroed.
    pub const fn silent() -> Self {
        Self {
            openness: 0.0,
            vowels: VowelWeights {
                aa: 0.0,
                ih: 0.0,
                ou: 0.0,
                ee: 0.0,
                oh: 0.0,
            },
        }
    }

    /// Returns `true` when mouth openness is at or below the silence threshold.
    pub fn is_silent(&self) -> bool {
        self.openness <= SILENCE_THRESHOLD
    }
}

#[derive(Debug, Clone, Copy)]
pub struct LipSyncAnalyzer {
    sample_rate: f32,
}

impl LipSyncAnalyzer {
    /// Creates a new analyzer for mono `f32` PCM frames at `sample_rate` Hz.
    pub fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate: sample_rate.max(1) as f32,
        }
    }

    /// Analyzes a mono `f32` PCM frame (typically 20 ms / 320 samples at 16 kHz)
    /// and returns mouth openness plus normalized 5-vowel weights.
    pub fn analyze(&self, samples: &[f32]) -> LipSyncSample {
        if samples.is_empty() {
            return LipSyncSample::silent();
        }

        let mut sum_sq = 0.0f64;
        let mut crossings = 0usize;
        let mut prev = sanitize_sample(samples[0]);
        sum_sq += (prev as f64) * (prev as f64);

        for &raw in &samples[1..] {
            let cur = sanitize_sample(raw);
            sum_sq += (cur as f64) * (cur as f64);
            if (prev >= 0.0) != (cur >= 0.0) {
                crossings += 1;
            }
            prev = cur;
        }

        let rms = (sum_sq / samples.len() as f64).sqrt() as f32;
        if !rms.is_finite() || rms <= NOISE_FLOOR_RMS {
            return LipSyncSample::silent();
        }

        let norm = ((rms - NOISE_FLOOR_RMS) / (MAX_OPENNESS_RMS - NOISE_FLOOR_RMS)).clamp(0.0, 1.0);
        let openness = norm.powf(0.50).clamp(0.0, 1.0);

        let e_low = self.goertzel_power(samples, LOW_BAND_HZ);
        let e_mid = self.goertzel_power(samples, MID_BAND_HZ);
        let e_high = self.goertzel_power(samples, HIGH_BAND_HZ);
        let band_sum = e_low + e_mid + e_high + 1e-9;

        let l = (e_low / band_sum).clamp(0.0, 1.0);
        let m = (e_mid / band_sum).clamp(0.0, 1.0);
        let h = (e_high / band_sum).clamp(0.0, 1.0);

        let zcr = crossings as f32 / (samples.len().saturating_sub(1).max(1) as f32);
        let zcr_norm = (zcr * 4.0).clamp(0.0, 1.0);

        let mut aa = ((0.45 * l + 0.55 * m) * (1.0 - 0.35 * h)).max(0.0);
        let mut oh = ((0.65 * l + 0.35 * m) * (1.0 - 0.50 * h)).max(0.0);
        let mut ou = (l * (1.0 - 0.40 * m) * (1.0 - 0.60 * h)).max(0.0);
        let mut ee = (0.50 * m + 0.50 * h).max(0.0);
        let mut ih = ((0.25 * l + 0.75 * h) * (0.60 + 0.40 * zcr_norm)).max(0.0);

        aa *= aa;
        oh *= oh;
        ou *= ou;
        ee *= ee;
        ih *= ih;

        let raw_sum = aa + oh + ou + ee + ih;
        if !raw_sum.is_finite() || raw_sum <= 1e-6 {
            aa = 1.0;
            oh = 0.0;
            ou = 0.0;
            ee = 0.0;
            ih = 0.0;
        } else {
            let inv = 1.0 / raw_sum;
            aa *= inv;
            oh *= inv;
            ou *= inv;
            ee *= inv;
            ih *= inv;
        }

        LipSyncSample {
            openness,
            vowels: VowelWeights {
                aa: (aa * openness).clamp(0.0, 1.0),
                ih: (ih * openness).clamp(0.0, 1.0),
                ou: (ou * openness).clamp(0.0, 1.0),
                ee: (ee * openness).clamp(0.0, 1.0),
                oh: (oh * openness).clamp(0.0, 1.0),
            },
        }
    }

    fn goertzel_power(&self, samples: &[f32], target_hz: f32) -> f32 {
        let clamped_hz = target_hz.min(self.sample_rate * 0.45).max(0.0);
        let omega = 2.0 * PI * clamped_hz / self.sample_rate;
        let coeff = 2.0 * omega.cos();
        let mut q1 = 0.0f32;
        let mut q2 = 0.0f32;

        for &raw in samples {
            let s = sanitize_sample(raw);
            let q0 = coeff * q1 - q2 + s;
            q2 = q1;
            q1 = q0;
        }

        let power = q1 * q1 + q2 * q2 - coeff * q1 * q2;
        if power.is_finite() {
            power.max(0.0)
        } else {
            0.0
        }
    }
}

#[inline]
fn sanitize_sample(s: f32) -> f32 {
    if s.is_finite() { s } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine_wave(freq_hz: f32, amplitude: f32, sample_rate: u32, len: usize) -> Vec<f32> {
        (0..len)
            .map(|i| amplitude * (2.0 * PI * freq_hz * (i as f32) / (sample_rate as f32)).sin())
            .collect()
    }

    #[test]
    fn silent_and_below_noise_floor_return_silent() {
        let analyzer = LipSyncAnalyzer::new(16_000);

        let empty = analyzer.analyze(&[]);
        assert_eq!(empty, LipSyncSample::silent());
        assert!(empty.is_silent());

        let zeros = vec![0.0f32; 320];
        let zero_res = analyzer.analyze(&zeros);
        assert_eq!(zero_res, LipSyncSample::silent());
        assert!(zero_res.is_silent());

        let quiet = sine_wave(440.0, 0.01, 16_000, 320);
        let quiet_res = analyzer.analyze(&quiet);
        assert_eq!(quiet_res, LipSyncSample::silent());
        assert!(quiet_res.is_silent());
    }

    #[test]
    fn low_band_sine_dominates_ou_and_oh_over_ih() {
        let analyzer = LipSyncAnalyzer::new(16_000);
        let samples = sine_wave(360.0, 0.15, 16_000, 320);
        let out = analyzer.analyze(&samples);

        assert!(out.openness > 0.3, "expected openness > 0.3, got {}", out.openness);
        assert!(!out.is_silent());
        assert!(
            out.vowels.ou > out.vowels.ih && out.vowels.oh > out.vowels.ih,
            "expected ou ({}) and oh ({}) > ih ({})",
            out.vowels.ou,
            out.vowels.oh,
            out.vowels.ih
        );

        let sum = out.vowels.aa + out.vowels.ih + out.vowels.ou + out.vowels.ee + out.vowels.oh;
        assert!((sum - out.openness).abs() < 1e-4);
    }

    #[test]
    fn high_band_sine_dominates_ih_and_ee_over_ou() {
        let analyzer = LipSyncAnalyzer::new(16_000);
        let samples = sine_wave(2200.0, 0.15, 16_000, 320);
        let out = analyzer.analyze(&samples);

        assert!(out.openness > 0.3, "expected openness > 0.3, got {}", out.openness);
        assert!(!out.is_silent());
        assert!(
            out.vowels.ih > out.vowels.ou && out.vowels.ee > out.vowels.ou,
            "expected ih ({}) and ee ({}) > ou ({})",
            out.vowels.ih,
            out.vowels.ee,
            out.vowels.ou
        );

        let sum = out.vowels.aa + out.vowels.ih + out.vowels.ou + out.vowels.ee + out.vowels.oh;
        assert!((sum - out.openness).abs() < 1e-4);
    }

    #[test]
    fn non_finite_samples_do_not_poison_output() {
        let analyzer = LipSyncAnalyzer::new(16_000);
        let mut samples = sine_wave(360.0, 0.12, 16_000, 320);
        samples[0] = f32::NAN;
        samples[10] = f32::INFINITY;
        samples[20] = f32::NEG_INFINITY;

        let out = analyzer.analyze(&samples);
        assert!(out.openness.is_finite());
        assert!(out.vowels.aa.is_finite());
        assert!(out.vowels.ih.is_finite());
        assert!(out.vowels.ou.is_finite());
        assert!(out.vowels.ee.is_finite());
        assert!(out.vowels.oh.is_finite());

        let all_nan = vec![f32::NAN; 320];
        assert_eq!(analyzer.analyze(&all_nan), LipSyncSample::silent());
    }

    #[test]
    fn normal_speech_rms_produces_clearly_visible_openness_and_dominant_vowel() {
        let analyzer = LipSyncAnalyzer::new(16_000);
        let samples = sine_wave(950.0, 0.08, 16_000, 320);
        let out = analyzer.analyze(&samples);

        assert!(
            out.openness > 0.55,
            "expected normal speech openness > 0.55, got {}",
            out.openness
        );
        let max_vowel = out
            .vowels
            .aa
            .max(out.vowels.ih)
            .max(out.vowels.ou)
            .max(out.vowels.ee)
            .max(out.vowels.oh);
        assert!(
            max_vowel > 0.25,
            "expected dominant vowel weight > 0.25, got {max_vowel}"
        );
    }
}
