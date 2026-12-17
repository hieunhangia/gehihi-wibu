use std::f32::consts::PI;

use tracing::warn;

pub const MIN_PITCH_SEMITONES: f32 = -12.0;
pub const MAX_PITCH_SEMITONES: f32 = 12.0;
pub const MIN_FORMANT_BRIGHTNESS: f32 = -1.0;
pub const MAX_FORMANT_BRIGHTNESS: f32 = 1.0;
pub const MIN_CHEST_CUT_DB: f32 = -12.0;
pub const MAX_CHEST_CUT_DB: f32 = 6.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VoiceFxPreset {
    #[default]
    Off,
    AnimeSoft,
    AnimeCute,
    AnimeBright,
    Custom,
}

impl VoiceFxPreset {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::AnimeSoft => "anime_soft",
            Self::AnimeCute => "anime_cute",
            Self::AnimeBright => "anime_bright",
            Self::Custom => "custom",
        }
    }
}

/// Parses a preset name from `.env` (case-insensitive, trimmed).
pub fn parse_preset(raw: &str) -> Option<VoiceFxPreset> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "off" | "none" | "false" | "0" => Some(VoiceFxPreset::Off),
        "anime_soft" | "soft" => Some(VoiceFxPreset::AnimeSoft),
        "anime_cute" | "cute" | "anime" => Some(VoiceFxPreset::AnimeCute),
        "anime_bright" | "bright" => Some(VoiceFxPreset::AnimeBright),
        "custom" => Some(VoiceFxPreset::Custom),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct VoiceFxConfig {
    pub preset: VoiceFxPreset,
    pub enabled: bool,
    pub pitch_semitones: f32,
    pub formant_brightness: f32,
    pub chest_cut_db: f32,
}

impl Default for VoiceFxConfig {
    fn default() -> Self {
        Self::from_preset(VoiceFxPreset::Off)
    }
}

impl VoiceFxConfig {
    pub fn from_preset(preset: VoiceFxPreset) -> Self {
        match preset {
            VoiceFxPreset::Off => Self {
                preset,
                enabled: false,
                pitch_semitones: 0.0,
                formant_brightness: 0.0,
                chest_cut_db: 0.0,
            },
            VoiceFxPreset::AnimeSoft => Self {
                preset,
                enabled: true,
                pitch_semitones: 1.8,
                formant_brightness: 0.25,
                chest_cut_db: -3.0,
            },
            VoiceFxPreset::AnimeCute => Self {
                preset,
                enabled: true,
                pitch_semitones: 2.8,
                formant_brightness: 0.45,
                chest_cut_db: -5.0,
            },
            VoiceFxPreset::AnimeBright => Self {
                preset,
                enabled: true,
                pitch_semitones: 3.6,
                formant_brightness: 0.65,
                chest_cut_db: -6.5,
            },
            VoiceFxPreset::Custom => Self {
                preset,
                enabled: true,
                pitch_semitones: 0.0,
                formant_brightness: 0.0,
                chest_cut_db: 0.0,
            },
        }
    }

    pub fn is_active(&self) -> bool {
        self.enabled
            && (self.pitch_semitones.abs() >= 0.01
                || self.formant_brightness.abs() >= 0.01
                || self.chest_cut_db.abs() >= 0.05)
    }

    pub fn sanitized(mut self) -> Self {
        self.pitch_semitones = sanitize_clamp(
            self.pitch_semitones,
            MIN_PITCH_SEMITONES,
            MAX_PITCH_SEMITONES,
        );
        self.formant_brightness = sanitize_clamp(
            self.formant_brightness,
            MIN_FORMANT_BRIGHTNESS,
            MAX_FORMANT_BRIGHTNESS,
        );
        self.chest_cut_db = sanitize_clamp(self.chest_cut_db, MIN_CHEST_CUT_DB, MAX_CHEST_CUT_DB);
        self
    }

    /// Loads Voice FX configuration from `.env` and process environment variables.
    pub fn from_env() -> Self {
        dotenvy::dotenv().ok();
        Self::from_lookup(|k| std::env::var(k).ok())
    }

    /// Parses Voice FX configuration using a custom key-lookup function (testable without mutating env).
    pub fn from_lookup<F: Fn(&str) -> Option<String>>(lookup: F) -> Self {
        let preset_raw = lookup("GEHIHI_VOICE_FX_PRESET");
        let preset = match preset_raw.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(raw) => match parse_preset(raw) {
                Some(p) => Some(p),
                None => {
                    warn!(
                        preset = %raw,
                        "Invalid GEHIHI_VOICE_FX_PRESET value; falling back to off"
                    );
                    None
                }
            },
            None => None,
        };

        let explicit_off = matches!(preset, Some(VoiceFxPreset::Off));
        let mut cfg = Self::from_preset(preset.unwrap_or(VoiceFxPreset::Off));

        let mut any_numeric_override = false;
        if let Some(v) = parse_optional_f32(&lookup, "GEHIHI_VOICE_PITCH_SEMITONES") {
            cfg.pitch_semitones = v;
            any_numeric_override = true;
        }
        if let Some(v) = parse_optional_f32(&lookup, "GEHIHI_VOICE_FORMANT_BRIGHTNESS") {
            cfg.formant_brightness = v;
            any_numeric_override = true;
        }
        if let Some(v) = parse_optional_f32(&lookup, "GEHIHI_VOICE_CHEST_CUT_DB") {
            cfg.chest_cut_db = v;
            any_numeric_override = true;
        }

        if !explicit_off && any_numeric_override {
            cfg.enabled = true;
            if preset.is_none() {
                cfg.preset = VoiceFxPreset::Custom;
            }
        } else if explicit_off {
            cfg.enabled = false;
        }

        cfg.sanitized()
    }
}

fn sanitize_clamp(v: f32, min: f32, max: f32) -> f32 {
    if v.is_finite() {
        v.clamp(min, max)
    } else {
        0.0
    }
}

fn parse_optional_f32<F: Fn(&str) -> Option<String>>(lookup: &F, key: &str) -> Option<f32> {
    let raw = lookup(key)?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    match trimmed.parse::<f32>() {
        Ok(val) if val.is_finite() => Some(val),
        _ => {
            warn!(key, value = %trimmed, "Invalid numeric voice FX override; ignoring");
            None
        }
    }
}

/// Direct Form II Transposed Biquad filter (RBJ Audio EQ Cookbook).
#[derive(Debug, Clone)]
struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl Biquad {
    fn identity() -> Self {
        Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    fn normalize(b0: f32, b1: f32, b2: f32, a0: f32, a1: f32, a2: f32) -> Self {
        let inv_a0 = 1.0 / a0;
        Self {
            b0: b0 * inv_a0,
            b1: b1 * inv_a0,
            b2: b2 * inv_a0,
            a1: a1 * inv_a0,
            a2: a2 * inv_a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    fn low_shelf(sample_rate: f32, freq_hz: f32, q: f32, gain_db: f32) -> Self {
        if gain_db.abs() < 0.05 {
            return Self::identity();
        }
        let freq = freq_hz.clamp(20.0, sample_rate * 0.45);
        let w0 = 2.0 * PI * freq / sample_rate;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let a = 10.0_f32.powf(gain_db / 40.0);
        let alpha = sin_w0 / (2.0 * q.max(0.1));
        let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;

        let b0 = a * ((a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha);
        let b1 = 2.0 * a * ((a - 1.0) - (a + 1.0) * cos_w0);
        let b2 = a * ((a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha);
        let a0 = (a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha;
        let a1 = -2.0 * ((a - 1.0) + (a + 1.0) * cos_w0);
        let a2 = (a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha;

        Self::normalize(b0, b1, b2, a0, a1, a2)
    }

    fn peaking(sample_rate: f32, freq_hz: f32, q: f32, gain_db: f32) -> Self {
        if gain_db.abs() < 0.05 {
            return Self::identity();
        }
        let freq = freq_hz.clamp(20.0, sample_rate * 0.45);
        let w0 = 2.0 * PI * freq / sample_rate;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let a = 10.0_f32.powf(gain_db / 40.0);
        let alpha = sin_w0 / (2.0 * q.max(0.1));

        let b0 = 1.0 + alpha * a;
        let b1 = -2.0 * cos_w0;
        let b2 = 1.0 - alpha * a;
        let a0 = 1.0 + alpha / a;
        let a1 = -2.0 * cos_w0;
        let a2 = 1.0 - alpha / a;

        Self::normalize(b0, b1, b2, a0, a1, a2)
    }

    fn high_shelf(sample_rate: f32, freq_hz: f32, q: f32, gain_db: f32) -> Self {
        if gain_db.abs() < 0.05 {
            return Self::identity();
        }
        let freq = freq_hz.clamp(20.0, sample_rate * 0.45);
        let w0 = 2.0 * PI * freq / sample_rate;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let a = 10.0_f32.powf(gain_db / 40.0);
        let alpha = sin_w0 / (2.0 * q.max(0.1));
        let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;

        let b0 = a * ((a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha);
        let b1 = -2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w0);
        let b2 = a * ((a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha);
        let a0 = (a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha;
        let a1 = 2.0 * ((a - 1.0) - (a + 1.0) * cos_w0);
        let a2 = (a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha;

        Self::normalize(b0, b1, b2, a0, a1, a2)
    }

    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }

    fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }
}

#[inline]
fn soft_limit(x: f32) -> f32 {
    if !x.is_finite() {
        return 0.0;
    }
    let abs = x.abs();
    if abs <= 0.85 {
        x
    } else {
        x.signum() * (0.85 + 0.13 * ((abs - 0.85) / 0.13).tanh())
    }
}

#[inline]
fn sanitize_sample(x: f32) -> f32 {
    if x.is_finite() {
        x.clamp(-1.0, 1.0)
    } else {
        0.0
    }
}

/// Streaming real-time voice modifier using WSOLA pitch-preserving time-stretch,
/// 4-point Catmull-Rom cubic resampling, 3-stage RBJ Biquad timbre EQ, and soft limiter.
pub struct VoiceFxProcessor {
    config: VoiceFxConfig,
    window_size: usize,
    syn_hop: usize,
    delta: usize,
    hann: Vec<f32>,
    pitch_ratio: f32,
    analysis_hop: f64,
    in_buf: Vec<f32>,
    ola_buf: Vec<f32>,
    stretch_buf: Vec<f32>,
    input_pos: f64,
    prev_grain_end: usize,
    has_prev_grain: bool,
    resample_pos: f64,
    eq_low: Biquad,
    eq_mid: Biquad,
    eq_high: Biquad,
}

impl VoiceFxProcessor {
    pub fn new(sample_rate: u32, config: VoiceFxConfig) -> Self {
        let config = config.sanitized();
        let safe_sr = sample_rate.max(8_000) as f32;

        let mut window_size = ((safe_sr * 0.020).round() as usize).max(64);
        if !window_size.is_multiple_of(2) {
            window_size += 1;
        }
        let syn_hop = window_size / 2;
        let delta = ((safe_sr * 0.006).round() as usize).clamp(16, syn_hop);

        let hann: Vec<f32> = (0..window_size)
            .map(|i| 0.5 * (1.0 - (2.0 * PI * i as f32 / window_size as f32).cos()))
            .collect();

        let pitch_ratio = 2.0_f32
            .powf(config.pitch_semitones / 12.0)
            .clamp(0.5, 2.0);
        let analysis_hop = (syn_hop as f64) / (pitch_ratio as f64);

        let eq_low = Biquad::low_shelf(safe_sr, 180.0, 0.707, config.chest_cut_db);
        let eq_mid = Biquad::peaking(safe_sr, 3200.0, 1.1, config.formant_brightness * 5.0);
        let eq_high = Biquad::high_shelf(safe_sr, 6800.0, 0.707, config.formant_brightness * 4.5);

        Self {
            config,
            window_size,
            syn_hop,
            delta,
            hann,
            pitch_ratio,
            analysis_hop,
            in_buf: Vec::with_capacity(window_size * 4),
            ola_buf: vec![0.0; window_size],
            stretch_buf: vec![0.0],
            input_pos: 0.0,
            prev_grain_end: 0,
            has_prev_grain: false,
            resample_pos: 1.0,
            eq_low,
            eq_mid,
            eq_high,
        }
    }

    pub fn is_active(&self) -> bool {
        self.config.is_active()
    }

    pub fn config(&self) -> &VoiceFxConfig {
        &self.config
    }

    #[inline]
    fn apply_eq_and_limit(&mut self, x: f32) -> f32 {
        let s1 = self.eq_low.process(x);
        let s2 = self.eq_mid.process(s1);
        let s3 = self.eq_high.process(s2);
        soft_limit(s3)
    }

    /// Processes `input` samples and appends processed samples to `out`.
    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if input.is_empty() {
            return;
        }

        if !self.config.is_active() {
            out.reserve(input.len());
            for &s in input {
                out.push(sanitize_sample(s));
            }
            return;
        }

        // Fast path: EQ-only mode (0 ms latency).
        if self.config.pitch_semitones.abs() < 0.01 {
            out.reserve(input.len());
            for &s in input {
                let clean = sanitize_sample(s);
                out.push(self.apply_eq_and_limit(clean));
            }
            return;
        }

        // Step 1: WSOLA time-stretch by `pitch_ratio`.
        self.in_buf.reserve(input.len());
        for &s in input {
            self.in_buf.push(sanitize_sample(s));
        }

        let w = self.window_size;
        let h_s = self.syn_hop;
        let delta = self.delta;

        loop {
            let nominal = self.input_pos.round() as usize;
            if nominal + delta + w > self.in_buf.len() {
                break;
            }

            let best_pos = if !self.has_prev_grain {
                nominal
            } else {
                let nat = self.prev_grain_end;
                if nat + h_s > self.in_buf.len() {
                    nominal
                } else {
                    find_best_wsola_pos(&self.in_buf, nat, nominal, delta, h_s)
                }
            };

            for i in 0..w {
                self.ola_buf[i] += self.in_buf[best_pos + i] * self.hann[i];
            }

            self.stretch_buf.extend_from_slice(&self.ola_buf[..h_s]);
            self.ola_buf.copy_within(h_s..w, 0);
            self.ola_buf[h_s..w].fill(0.0);

            self.prev_grain_end = best_pos + h_s;
            self.has_prev_grain = true;
            self.input_pos += self.analysis_hop;

            let keep_from = self
                .prev_grain_end
                .min((self.input_pos.floor() as usize).saturating_sub(delta));
            if keep_from >= 1024 {
                self.in_buf.drain(..keep_from);
                self.prev_grain_end -= keep_from;
                self.input_pos -= keep_from as f64;
            }
        }

        // Step 2: 4-point Catmull-Rom cubic resampler at rate `pitch_ratio` + 3-stage EQ + soft limiter.
        while (self.resample_pos.floor() as usize) + 2 < self.stretch_buf.len() {
            let idx = self.resample_pos.floor() as usize;
            let t = (self.resample_pos - idx as f64) as f32;
            let y0 = self.stretch_buf[idx - 1];
            let y1 = self.stretch_buf[idx];
            let y2 = self.stretch_buf[idx + 1];
            let y3 = self.stretch_buf[idx + 2];

            let t2 = t * t;
            let t3 = t2 * t;
            let c0 = -0.5 * t + t2 - 0.5 * t3;
            let c1 = 1.0 - 2.5 * t2 + 1.5 * t3;
            let c2 = 0.5 * t + 2.0 * t2 - 1.5 * t3;
            let c3 = -0.5 * t2 + 0.5 * t3;
            let interpolated = y0 * c0 + y1 * c1 + y2 * c2 + y3 * c3;

            let processed = self.apply_eq_and_limit(interpolated);
            out.push(processed);

            self.resample_pos += self.pitch_ratio as f64;
        }

        let drop_n = (self.resample_pos.floor() as usize).saturating_sub(1);
        if drop_n >= 1024 {
            self.stretch_buf.drain(..drop_n);
            self.resample_pos -= drop_n as f64;
        }
    }

    /// Flushes trailing buffered audio at the end of a turn, then resets internal state.
    pub fn flush(&mut self, out: &mut Vec<f32>) {
        if self.config.is_active()
            && self.config.pitch_semitones.abs() >= 0.01
            && self.has_prev_grain
        {
            let pad = vec![0.0f32; self.window_size + self.delta];
            self.process(&pad, out);
        }
        self.reset();
    }

    /// Clears internal buffers, WSOLA/resampler cursors, and all Biquad filter states.
    pub fn reset(&mut self) {
        self.in_buf.clear();
        self.ola_buf.fill(0.0);
        self.stretch_buf.clear();
        self.stretch_buf.push(0.0);
        self.input_pos = 0.0;
        self.prev_grain_end = 0;
        self.has_prev_grain = false;
        self.resample_pos = 1.0;
        self.eq_low.reset();
        self.eq_mid.reset();
        self.eq_high.reset();
    }
}

fn find_best_wsola_pos(
    buf: &[f32],
    nat: usize,
    nominal: usize,
    delta: usize,
    h_s: usize,
) -> usize {
    let start = nominal.saturating_sub(delta);
    let end = nominal + delta;

    let mut nat_energy = 0.0_f32;
    for i in (0..h_s).step_by(2) {
        let s = buf[nat + i];
        nat_energy += s * s;
    }
    if nat_energy < 1e-8 {
        return nominal;
    }

    let mut best_pos = nominal;
    let mut best_score = f32::NEG_INFINITY;

    for cand in start..=end {
        let mut dot = 0.0_f32;
        let mut cand_energy = 0.0_f32;
        for i in (0..h_s).step_by(2) {
            let a = buf[cand + i];
            let b = buf[nat + i];
            dot += a * b;
            cand_energy += a * a;
        }
        let denom = (cand_energy * nat_energy).sqrt();
        let score = if denom > 1e-8 { dot / denom } else { 0.0 };
        if score > best_score {
            best_score = score;
            best_pos = cand;
        }
    }

    best_pos
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn lookup_from(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        move |k| map.get(k).cloned()
    }

    fn estimate_freq_zcr(samples: &[f32], sample_rate: u32) -> f32 {
        let mut crossings = 0usize;
        for pair in samples.windows(2) {
            if (pair[0] <= 0.0 && pair[1] > 0.0) || (pair[0] >= 0.0 && pair[1] < 0.0) {
                crossings += 1;
            }
        }
        let duration = samples.len() as f32 / sample_rate as f32;
        (crossings as f32) / (2.0 * duration)
    }

    fn rms(samples: &[f32]) -> f32 {
        let sum: f64 = samples.iter().map(|&s| (s as f64) * (s as f64)).sum();
        (sum / samples.len().max(1) as f64).sqrt() as f32
    }

    #[test]
    fn config_from_lookup_defaults_presets_overrides_and_clamping() {
        let empty = VoiceFxConfig::from_lookup(lookup_from(&[]));
        assert_eq!(empty.preset, VoiceFxPreset::Off);
        assert!(!empty.is_active());

        let soft = VoiceFxConfig::from_lookup(lookup_from(&[
            ("GEHIHI_VOICE_FX_PRESET", "anime_soft"),
        ]));
        assert_eq!(soft.preset, VoiceFxPreset::AnimeSoft);
        assert!(soft.is_active());
        assert!((soft.pitch_semitones - 1.8).abs() < 1e-5);

        let cute = VoiceFxConfig::from_lookup(lookup_from(&[
            ("GEHIHI_VOICE_FX_PRESET", "  Anime "),
        ]));
        assert_eq!(cute.preset, VoiceFxPreset::AnimeCute);
        assert!(cute.is_active());
        assert!((cute.pitch_semitones - 2.8).abs() < 1e-5);

        let bright = VoiceFxConfig::from_lookup(lookup_from(&[
            ("GEHIHI_VOICE_FX_PRESET", "bright"),
        ]));
        assert_eq!(bright.preset, VoiceFxPreset::AnimeBright);
        assert!(bright.is_active());
        assert!((bright.pitch_semitones - 3.6).abs() < 1e-5);

        // Numeric override without preset activates Custom
        let custom = VoiceFxConfig::from_lookup(lookup_from(&[
            ("GEHIHI_VOICE_PITCH_SEMITONES", "2.4"),
        ]));
        assert_eq!(custom.preset, VoiceFxPreset::Custom);
        assert!(custom.enabled);
        assert!(custom.is_active());
        assert!((custom.pitch_semitones - 2.4).abs() < 1e-5);

        // Explicit off overrides stale numeric values
        let explicit_off = VoiceFxConfig::from_lookup(lookup_from(&[
            ("GEHIHI_VOICE_FX_PRESET", "off"),
            ("GEHIHI_VOICE_PITCH_SEMITONES", "3.0"),
            ("GEHIHI_VOICE_FORMANT_BRIGHTNESS", "0.5"),
        ]));
        assert_eq!(explicit_off.preset, VoiceFxPreset::Off);
        assert!(!explicit_off.enabled);
        assert!(!explicit_off.is_active());

        // Out-of-range and invalid values clamp/fallback safely
        let invalid = VoiceFxConfig::from_lookup(lookup_from(&[
            ("GEHIHI_VOICE_FX_PRESET", "unknown_preset"),
            ("GEHIHI_VOICE_PITCH_SEMITONES", "99.0"),
            ("GEHIHI_VOICE_FORMANT_BRIGHTNESS", "NaN"),
            ("GEHIHI_VOICE_CHEST_CUT_DB", "-50.0"),
        ]));
        assert_eq!(invalid.preset, VoiceFxPreset::Custom);
        assert!((invalid.pitch_semitones - MAX_PITCH_SEMITONES).abs() < 1e-5);
        assert!((invalid.formant_brightness - 0.0).abs() < 1e-5);
        assert!((invalid.chest_cut_db - MIN_CHEST_CUT_DB).abs() < 1e-5);
    }

    #[test]
    fn bypass_mode_returns_exact_input_with_zero_delay() {
        let mut proc = VoiceFxProcessor::new(24_000, VoiceFxConfig::default());
        assert!(!proc.is_active());
        let input: Vec<f32> = (0..480).map(|i| ((i as f32) * 0.03).sin() * 0.5).collect();
        let mut out = Vec::new();
        proc.process(&input, &mut out);
        assert_eq!(out, input);
    }

    #[test]
    fn pitch_shift_up_and_down_preserve_duration_and_shift_frequency() {
        let sr = 24_000u32;
        let total_samples = (sr as f32 * 0.6) as usize;

        // Upward shift: +3.0 semitones (220 Hz -> ~261.63 Hz)
        let input_up: Vec<f32> = (0..total_samples)
            .map(|i| 0.5 * (2.0 * PI * 220.0 * (i as f32) / sr as f32).sin())
            .collect();
        let cfg_up = VoiceFxConfig {
            preset: VoiceFxPreset::Custom,
            enabled: true,
            pitch_semitones: 3.0,
            formant_brightness: 0.0,
            chest_cut_db: 0.0,
        };
        let mut proc_up = VoiceFxProcessor::new(sr, cfg_up);
        let mut out_up = Vec::new();
        for chunk in input_up.chunks(480) {
            proc_up.process(chunk, &mut out_up);
        }
        proc_up.flush(&mut out_up);

        let len_ratio_up = out_up.len() as f32 / input_up.len() as f32;
        assert!(
            (len_ratio_up - 1.0).abs() <= 0.05,
            "expected 1:1 duration within ±5%, got ratio {len_ratio_up}"
        );
        let mid_start = (sr as f32 * 0.15) as usize;
        let mid_end = (sr as f32 * 0.45) as usize;
        let freq_up = estimate_freq_zcr(&out_up[mid_start..mid_end], sr);
        let target_up = 220.0 * 2.0_f32.powf(3.0 / 12.0);
        assert!(
            ((freq_up - target_up) / target_up).abs() <= 0.06,
            "expected ~{target_up} Hz, got {freq_up} Hz"
        );

        // Downward shift: -3.0 semitones (440 Hz -> ~369.99 Hz)
        let input_down: Vec<f32> = (0..total_samples)
            .map(|i| 0.5 * (2.0 * PI * 440.0 * (i as f32) / sr as f32).sin())
            .collect();
        let cfg_down = VoiceFxConfig {
            preset: VoiceFxPreset::Custom,
            enabled: true,
            pitch_semitones: -3.0,
            formant_brightness: 0.0,
            chest_cut_db: 0.0,
        };
        let mut proc_down = VoiceFxProcessor::new(sr, cfg_down);
        let mut out_down = Vec::new();
        for chunk in input_down.chunks(480) {
            proc_down.process(chunk, &mut out_down);
        }
        proc_down.flush(&mut out_down);

        let len_ratio_down = out_down.len() as f32 / input_down.len() as f32;
        assert!(
            (len_ratio_down - 1.0).abs() <= 0.05,
            "expected 1:1 duration within ±5%, got ratio {len_ratio_down}"
        );
        let freq_down = estimate_freq_zcr(&out_down[mid_start..mid_end], sr);
        let target_down = 440.0 * 2.0_f32.powf(-3.0 / 12.0);
        assert!(
            ((freq_down - target_down) / target_down).abs() <= 0.06,
            "expected ~{target_down} Hz, got {freq_down} Hz"
        );
    }

    #[test]
    fn eq_only_mode_attenuates_lows_and_boosts_formant_band() {
        let sr = 24_000u32;
        let cfg = VoiceFxConfig {
            preset: VoiceFxPreset::Custom,
            enabled: true,
            pitch_semitones: 0.0,
            formant_brightness: 0.6,
            chest_cut_db: -6.0,
        };

        let low_in: Vec<f32> = (0..4800)
            .map(|i| 0.4 * (2.0 * PI * 120.0 * (i as f32) / sr as f32).sin())
            .collect();
        let mut proc_low = VoiceFxProcessor::new(sr, cfg.clone());
        let mut low_out = Vec::new();
        proc_low.process(&low_in, &mut low_out);
        assert_eq!(low_out.len(), low_in.len());
        assert!(rms(&low_out[1200..]) < rms(&low_in[1200..]) * 0.85);

        let high_in: Vec<f32> = (0..4800)
            .map(|i| 0.3 * (2.0 * PI * 3200.0 * (i as f32) / sr as f32).sin())
            .collect();
        let mut proc_high = VoiceFxProcessor::new(sr, cfg);
        let mut high_out = Vec::new();
        proc_high.process(&high_in, &mut high_out);
        assert_eq!(high_out.len(), high_in.len());
        assert!(rms(&high_out[1200..]) > rms(&high_in[1200..]) * 1.15);
    }

    #[test]
    fn stability_handles_non_finite_and_reset_clears_state() {
        let cfg = VoiceFxConfig::from_preset(VoiceFxPreset::AnimeCute);
        let mut proc = VoiceFxProcessor::new(24_000, cfg);

        let mut dirty = vec![0.4f32; 960];
        dirty[100] = f32::NAN;
        dirty[200] = f32::INFINITY;
        dirty[300] = f32::NEG_INFINITY;
        let mut out = Vec::new();
        proc.process(&dirty, &mut out);
        assert!(out.iter().all(|s| s.is_finite() && (-1.0..=1.0).contains(s)));

        proc.reset();
        out.clear();
        let silence = vec![0.0f32; 2400];
        proc.process(&silence, &mut out);
        assert!(out.iter().all(|&s| s.abs() < 1e-6));
    }
}
