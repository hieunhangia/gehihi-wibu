use std::f32::consts::PI;

use serde::{Deserialize, Serialize};

use crate::avatar::lipsync::{LipSyncSample, VowelWeights};

pub const DEFAULT_EMOTION_INTENSITY: f32 = 0.6;
pub const DEFAULT_EMOTION_DURATION_SEC: f32 = 5.0;
pub const MIN_EMOTION_DURATION_SEC: f32 = 1.0;
pub const MAX_EMOTION_DURATION_SEC: f32 = 15.0;

const BLINK_DURATION_SEC: f32 = 0.22;
const GESTURE_CROSSFADE_SEC: f32 = 0.22;
const DEFAULT_SEED: u64 = 0x5EED_CAFE_1234_5678;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AvatarEmotion {
    #[default]
    Neutral,
    Happy,
    Excited,
    Thinking,
    Confused,
    Surprised,
    Concerned,
    Sad,
    Playful,
    Focused,
}

impl AvatarEmotion {
    pub const ALL: [AvatarEmotion; 10] = [
        Self::Neutral,
        Self::Happy,
        Self::Excited,
        Self::Thinking,
        Self::Confused,
        Self::Surprised,
        Self::Concerned,
        Self::Sad,
        Self::Playful,
        Self::Focused,
    ];

    /// Returns the canonical snake_case string representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Neutral => "neutral",
            Self::Happy => "happy",
            Self::Excited => "excited",
            Self::Thinking => "thinking",
            Self::Confused => "confused",
            Self::Surprised => "surprised",
            Self::Concerned => "concerned",
            Self::Sad => "sad",
            Self::Playful => "playful",
            Self::Focused => "focused",
        }
    }

    /// Parses an emotion name after trimming ASCII whitespace and ignoring ASCII case.
    pub fn from_str_loose(input: &str) -> Option<Self> {
        let trimmed = input.trim();
        Self::ALL
            .into_iter()
            .find(|emotion| emotion.as_str().eq_ignore_ascii_case(trimmed))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AvatarGesture {
    #[default]
    None,
    Nod,
    ShakeHead,
    TiltHead,
    Wave,
    Shrug,
    Bow,
    Cheer,
    Think,
    Point,
    Clap,
    Stretch,
    Shy,
    Peace,
    Salute,
    ThumbsUp,
}

impl AvatarGesture {
    pub const ALL: [AvatarGesture; 16] = [
        Self::None,
        Self::Nod,
        Self::ShakeHead,
        Self::TiltHead,
        Self::Wave,
        Self::Shrug,
        Self::Bow,
        Self::Cheer,
        Self::Think,
        Self::Point,
        Self::Clap,
        Self::Stretch,
        Self::Shy,
        Self::Peace,
        Self::Salute,
        Self::ThumbsUp,
    ];

    /// Returns the canonical snake_case string representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Nod => "nod",
            Self::ShakeHead => "shake_head",
            Self::TiltHead => "tilt_head",
            Self::Wave => "wave",
            Self::Shrug => "shrug",
            Self::Bow => "bow",
            Self::Cheer => "cheer",
            Self::Think => "think",
            Self::Point => "point",
            Self::Clap => "clap",
            Self::Stretch => "stretch",
            Self::Shy => "shy",
            Self::Peace => "peace",
            Self::Salute => "salute",
            Self::ThumbsUp => "thumbs_up",
        }
    }

    /// Parses a gesture name after trimming ASCII whitespace and ignoring ASCII case.
    pub fn from_str_loose(input: &str) -> Option<Self> {
        let trimmed = input.trim();
        Self::ALL
            .into_iter()
            .find(|gesture| gesture.as_str().eq_ignore_ascii_case(trimmed))
    }

    pub fn duration_sec(self) -> f32 {
        match self {
            Self::None => 0.0,
            Self::Nod => 0.80,
            Self::ShakeHead => 0.85,
            Self::TiltHead => 1.40,
            Self::Wave => 1.20,
            Self::Shrug => 1.00,
            Self::Bow => 1.60,
            Self::Cheer => 1.50,
            Self::Think => 2.00,
            Self::Point => 1.30,
            Self::Clap => 1.40,
            Self::Stretch => 2.10,
            Self::Shy => 1.60,
            Self::Peace => 1.50,
            Self::Salute => 1.40,
            Self::ThumbsUp => 1.35,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AvatarStateCommand {
    pub emotion: AvatarEmotion,
    pub intensity: f32,
    pub gesture: AvatarGesture,
    pub duration_sec: f32,
    pub animation_clip: Option<String>,
}

impl Default for AvatarStateCommand {
    fn default() -> Self {
        Self {
            emotion: AvatarEmotion::Neutral,
            intensity: DEFAULT_EMOTION_INTENSITY,
            gesture: AvatarGesture::None,
            duration_sec: DEFAULT_EMOTION_DURATION_SEC,
            animation_clip: None,
        }
    }
}

impl AvatarStateCommand {
    /// Clamps numeric fields to valid ranges and replaces non-finite values with defaults.
    pub fn sanitized(self) -> Self {
        let intensity = if self.intensity.is_finite() {
            self.intensity.clamp(0.0, 1.0)
        } else {
            DEFAULT_EMOTION_INTENSITY
        };
        let duration_sec = if self.duration_sec.is_finite() {
            self.duration_sec
                .clamp(MIN_EMOTION_DURATION_SEC, MAX_EMOTION_DURATION_SEC)
        } else {
            DEFAULT_EMOTION_DURATION_SEC
        };
        let animation_clip = self
            .animation_clip
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        Self {
            emotion: self.emotion,
            intensity,
            gesture: self.gesture,
            duration_sec,
            animation_clip,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct EmotionWeights {
    pub neutral: f32,
    pub happy: f32,
    pub excited: f32,
    pub thinking: f32,
    pub confused: f32,
    pub surprised: f32,
    pub concerned: f32,
    pub sad: f32,
    pub playful: f32,
    pub focused: f32,
}

impl EmotionWeights {
    pub fn get(&self, emotion: AvatarEmotion) -> f32 {
        match emotion {
            AvatarEmotion::Neutral => self.neutral,
            AvatarEmotion::Happy => self.happy,
            AvatarEmotion::Excited => self.excited,
            AvatarEmotion::Thinking => self.thinking,
            AvatarEmotion::Confused => self.confused,
            AvatarEmotion::Surprised => self.surprised,
            AvatarEmotion::Concerned => self.concerned,
            AvatarEmotion::Sad => self.sad,
            AvatarEmotion::Playful => self.playful,
            AvatarEmotion::Focused => self.focused,
        }
    }

    pub fn set(&mut self, emotion: AvatarEmotion, value: f32) {
        let slot = match emotion {
            AvatarEmotion::Neutral => &mut self.neutral,
            AvatarEmotion::Happy => &mut self.happy,
            AvatarEmotion::Excited => &mut self.excited,
            AvatarEmotion::Thinking => &mut self.thinking,
            AvatarEmotion::Confused => &mut self.confused,
            AvatarEmotion::Surprised => &mut self.surprised,
            AvatarEmotion::Concerned => &mut self.concerned,
            AvatarEmotion::Sad => &mut self.sad,
            AvatarEmotion::Playful => &mut self.playful,
            AvatarEmotion::Focused => &mut self.focused,
        };
        *slot = value;
    }

    /// Returns the emotion with the highest current blend weight.
    pub fn dominant(&self) -> AvatarEmotion {
        let mut best = AvatarEmotion::Neutral;
        let mut best_val = self.get(best);
        for emotion in AvatarEmotion::ALL {
            let val = self.get(emotion);
            if val > best_val {
                best = emotion;
                best_val = val;
            }
        }
        best
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct GazeTarget {
    pub x: f32,
    pub y: f32,
    pub active: bool,
}

impl GazeTarget {
    /// Replaces non-finite coordinates with `0.0` and clamps to `[-1.0, 1.0]`.
    pub fn sanitized(self) -> Self {
        let x = if self.x.is_finite() {
            self.x.clamp(-1.0, 1.0)
        } else {
            0.0
        };
        let y = if self.y.is_finite() {
            self.y.clamp(-1.0, 1.0)
        } else {
            0.0
        };
        Self {
            x,
            y,
            active: self.active,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct AvatarPose {
    pub emotion: AvatarEmotion,
    pub emotion_weights: EmotionWeights,
    pub mouth_open: f32,
    pub vowels: VowelWeights,
    pub blink: f32,
    pub eye_x: f32,
    pub eye_y: f32,
    pub head_yaw: f32,
    pub head_pitch: f32,
    pub head_roll: f32,
    pub breath: f32,
    pub body_sway: f32,
    pub gesture: AvatarGesture,
    pub gesture_progress: f32,
    pub gesture_weight: f32,
    pub prev_gesture: AvatarGesture,
    pub prev_gesture_progress: f32,
    pub prev_gesture_weight: f32,
    pub gesture_wave: f32,
    pub gesture_wave_phase: f32,
    pub gesture_shrug: f32,
    pub is_speaking: bool,
    pub is_listening: bool,
    pub is_thinking: bool,
}

#[derive(Debug, Clone, Copy, Default)]
struct Spring1D {
    value: f32,
    velocity: f32,
}

impl Spring1D {
    fn step(&mut self, target: f32, omega: f32, dt: f32) -> f32 {
        if dt <= 0.0 {
            return self.value;
        }
        let x = self.value - target;
        let exp = (-omega * dt).exp();
        let tmp = self.velocity + omega * x;
        self.value = target + (x + tmp * dt) * exp;
        self.velocity = (self.velocity - tmp * omega * dt) * exp;
        self.value
    }
}

#[derive(Debug, Clone, Copy)]
struct SimpleRng {
    state: u64,
}

impl SimpleRng {
    fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    fn next_u32(&mut self) -> u32 {
        self.state = self
            .state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.state >> 32) as u32
    }

    fn next_f32(&mut self) -> f32 {
        (self.next_u32() as f32) / (u32::MAX as f32)
    }

    fn range(&mut self, min: f32, max: f32) -> f32 {
        min + (max - min) * self.next_f32()
    }
}

pub struct AvatarAnimator {
    rng: SimpleRng,
    elapsed: f32,

    active_emotion: AvatarEmotion,
    target_intensity: f32,
    emotion_hold_remaining: f32,
    emotion_weights: EmotionWeights,

    active_gesture: AvatarGesture,
    gesture_elapsed: f32,
    gesture_fade_in: f32,
    prev_gesture: AvatarGesture,
    prev_gesture_elapsed: f32,
    prev_gesture_fade: f32,

    target_lip_sync: LipSyncSample,
    smoothed_mouth_open: f32,
    smoothed_vowels: VowelWeights,

    gaze: GazeTarget,
    idle_eye_x: f32,
    idle_eye_y: f32,
    saccade_cooldown: f32,

    eye_x_spring: Spring1D,
    eye_y_spring: Spring1D,
    head_yaw_spring: Spring1D,
    head_pitch_spring: Spring1D,
    head_roll_spring: Spring1D,

    blink_cooldown: f32,
    blink_elapsed: f32,
    is_blinking: bool,
    last_was_double_blink: bool,

    is_speaking: bool,
    is_listening: bool,
    is_thinking: bool,

    last_pose: AvatarPose,
}

impl Default for AvatarAnimator {
    fn default() -> Self {
        Self::new()
    }
}

impl AvatarAnimator {
    /// Creates an `AvatarAnimator` with a deterministic default PRNG seed.
    pub fn new() -> Self {
        Self::with_seed(DEFAULT_SEED)
    }

    /// Creates an `AvatarAnimator` with an explicit PRNG seed for reproducible tests.
    pub fn with_seed(seed: u64) -> Self {
        let mut rng = SimpleRng::new(seed);
        let blink_cooldown = rng.range(2.4, 5.6);
        let saccade_cooldown = rng.range(1.8, 4.0);
        let emotion_weights = EmotionWeights {
            neutral: 1.0,
            ..Default::default()
        };
        let last_pose = AvatarPose {
            emotion: AvatarEmotion::Neutral,
            emotion_weights,
            ..Default::default()
        };
        Self {
            rng,
            elapsed: 0.0,
            active_emotion: AvatarEmotion::Neutral,
            target_intensity: DEFAULT_EMOTION_INTENSITY,
            emotion_hold_remaining: 0.0,
            emotion_weights,
            active_gesture: AvatarGesture::None,
            gesture_elapsed: 0.0,
            gesture_fade_in: 0.0,
            prev_gesture: AvatarGesture::None,
            prev_gesture_elapsed: 0.0,
            prev_gesture_fade: 0.0,
            target_lip_sync: LipSyncSample::silent(),
            smoothed_mouth_open: 0.0,
            smoothed_vowels: VowelWeights::default(),
            gaze: GazeTarget::default(),
            idle_eye_x: 0.0,
            idle_eye_y: 0.0,
            saccade_cooldown,
            eye_x_spring: Spring1D::default(),
            eye_y_spring: Spring1D::default(),
            head_yaw_spring: Spring1D::default(),
            head_pitch_spring: Spring1D::default(),
            head_roll_spring: Spring1D::default(),
            blink_cooldown,
            blink_elapsed: 0.0,
            is_blinking: false,
            last_was_double_blink: false,
            is_speaking: false,
            is_listening: false,
            is_thinking: false,
            last_pose,
        }
    }

    /// Applies an AI-triggered emotion and optional one-shot gesture command.
    pub fn apply_command(&mut self, cmd: AvatarStateCommand) {
        let cmd = cmd.sanitized();
        self.active_emotion = cmd.emotion;
        self.target_intensity = cmd.intensity;
        self.emotion_hold_remaining = if cmd.emotion == AvatarEmotion::Neutral {
            0.0
        } else {
            cmd.duration_sec
        };

        if cmd.gesture != AvatarGesture::None {
            if self.active_gesture != AvatarGesture::None {
                self.prev_gesture = self.active_gesture;
                self.prev_gesture_elapsed = self.gesture_elapsed;
                self.prev_gesture_fade = self.gesture_fade_in.clamp(0.0, 1.0);
                self.gesture_fade_in = 0.0;
            } else {
                self.gesture_fade_in = 1.0;
            }
            self.active_gesture = cmd.gesture;
            self.gesture_elapsed = 0.0;
        }
    }

    /// Updates the target lip-sync sample, sanitizing any non-finite or out-of-range values.
    pub fn set_lip_sync(&mut self, sample: LipSyncSample) {
        self.target_lip_sync = LipSyncSample {
            openness: sanitize_unit(sample.openness),
            vowels: VowelWeights {
                aa: sanitize_unit(sample.vowels.aa),
                ih: sanitize_unit(sample.vowels.ih),
                ou: sanitize_unit(sample.vowels.ou),
                ee: sanitize_unit(sample.vowels.ee),
                oh: sanitize_unit(sample.vowels.oh),
            },
        };
    }

    /// Sets the target normalized gaze coordinates.
    pub fn set_gaze_target(&mut self, target: GazeTarget) {
        self.gaze = target.sanitized();
    }

    /// Marks whether the avatar is currently speaking; clears target lip-sync when stopped.
    pub fn set_speaking(&mut self, speaking: bool) {
        self.is_speaking = speaking;
        if !speaking {
            self.target_lip_sync = LipSyncSample::silent();
        }
    }

    pub fn set_listening(&mut self, listening: bool) {
        self.is_listening = listening;
    }

    pub fn set_thinking(&mut self, thinking: bool) {
        self.is_thinking = thinking;
    }

    /// Returns the most recently computed `AvatarPose`.
    pub fn pose(&self) -> AvatarPose {
        self.last_pose
    }

    /// Advances the deterministic 60fps rig simulation by `dt_sec` seconds.
    pub fn step(&mut self, dt_sec: f32) -> AvatarPose {
        let dt = if dt_sec.is_finite() && dt_sec > 0.0 {
            dt_sec.min(0.1)
        } else {
            0.0
        };

        self.elapsed += dt;
        let breath = (0.5 - 0.5 * (self.elapsed * (2.0 * PI / 3.8)).cos()).clamp(0.0, 1.0);
        let body_sway = ((self.elapsed * 0.65).sin() * 0.6
            + (self.elapsed * 0.29 + 1.1).sin() * 0.4)
            .clamp(-1.0, 1.0);

        let blink = self.step_blink(dt);
        let (eye_target_x, eye_target_y) = self.step_gaze_target(dt);

        let eye_x = self
            .eye_x_spring
            .step(eye_target_x, 18.0, dt)
            .clamp(-1.0, 1.0);
        let eye_y = self
            .eye_y_spring
            .step(eye_target_y, 18.0, dt)
            .clamp(-1.0, 1.0);

        let gesture_out = self.step_gesture(dt);

        let target_yaw = eye_target_x * 0.28 + body_sway * 0.035 + gesture_out.head_yaw;
        let target_pitch =
            eye_target_y * 0.18 + (breath - 0.5) * 0.03 + gesture_out.head_pitch;
        let target_roll = -eye_target_x * 0.06 + body_sway * 0.025 + gesture_out.head_roll;

        let head_yaw = self.head_yaw_spring.step(target_yaw, 6.5, dt);
        let head_pitch = self.head_pitch_spring.step(target_pitch, 6.5, dt);
        let head_roll = self.head_roll_spring.step(target_roll, 6.5, dt);

        self.step_emotions(dt);
        self.step_lip_sync(dt);

        let pose = AvatarPose {
            emotion: self.emotion_weights.dominant(),
            emotion_weights: self.emotion_weights,
            mouth_open: self.smoothed_mouth_open,
            vowels: self.smoothed_vowels,
            blink,
            eye_x,
            eye_y,
            head_yaw,
            head_pitch,
            head_roll,
            breath,
            body_sway,
            gesture: gesture_out.gesture,
            gesture_progress: gesture_out.gesture_progress,
            gesture_weight: gesture_out.gesture_weight,
            prev_gesture: gesture_out.prev_gesture,
            prev_gesture_progress: gesture_out.prev_gesture_progress,
            prev_gesture_weight: gesture_out.prev_gesture_weight,
            gesture_wave: gesture_out.gesture_wave,
            gesture_wave_phase: gesture_out.gesture_wave_phase,
            gesture_shrug: gesture_out.gesture_shrug,
            is_speaking: self.is_speaking,
            is_listening: self.is_listening,
            is_thinking: self.is_thinking,
        };
        self.last_pose = pose;
        pose
    }

    fn step_blink(&mut self, dt: f32) -> f32 {
        if self.is_blinking {
            self.blink_elapsed += dt;
            if self.blink_elapsed >= BLINK_DURATION_SEC {
                self.is_blinking = false;
                self.blink_elapsed = 0.0;
                let trigger_double = !self.last_was_double_blink && self.rng.next_f32() < 0.18;
                if trigger_double {
                    self.last_was_double_blink = true;
                    self.blink_cooldown = 0.16;
                } else {
                    self.last_was_double_blink = false;
                    self.blink_cooldown = self.rng.range(2.4, 5.6);
                }
                return 0.0;
            }
        } else {
            self.blink_cooldown -= dt;
            if self.blink_cooldown <= 0.0 {
                self.is_blinking = true;
                self.blink_elapsed = 0.0;
            }
        }

        let raw_blink = if self.is_blinking {
            let t = self.blink_elapsed;
            if t < 0.07 {
                t / 0.07
            } else if t <= 0.10 {
                1.0
            } else {
                ((BLINK_DURATION_SEC - t) / 0.12).clamp(0.0, 1.0)
            }
        } else {
            0.0
        };

        let surprise_scale = if self.emotion_weights.surprised > 0.4 {
            (1.0 - self.emotion_weights.surprised).clamp(0.0, 1.0)
        } else {
            1.0
        };
        (raw_blink * surprise_scale).clamp(0.0, 1.0)
    }

    fn step_gaze_target(&mut self, dt: f32) -> (f32, f32) {
        if self.gaze.active {
            return (self.gaze.x, self.gaze.y);
        }
        self.saccade_cooldown -= dt;
        if self.saccade_cooldown <= 0.0 {
            self.idle_eye_x = self.rng.range(-0.22, 0.22);
            self.idle_eye_y = self.rng.range(-0.12, 0.12);
            self.saccade_cooldown = self.rng.range(1.8, 4.0);
        }
        (self.idle_eye_x, self.idle_eye_y)
    }

    fn step_gesture(&mut self, dt: f32) -> GestureStepOutput {
        let mut active_p = 0.0f32;
        if self.active_gesture != AvatarGesture::None {
            let duration = self.active_gesture.duration_sec();
            self.gesture_elapsed += dt;
            if self.gesture_elapsed >= duration || duration <= 0.0 {
                self.active_gesture = AvatarGesture::None;
                self.gesture_elapsed = 0.0;
                self.gesture_fade_in = 0.0;
            } else {
                self.gesture_fade_in =
                    (self.gesture_fade_in + dt / GESTURE_CROSSFADE_SEC).clamp(0.0, 1.0);
                active_p = (self.gesture_elapsed / duration).clamp(0.0, 1.0);
            }
        }

        let mut prev_p = 0.0f32;
        if self.prev_gesture != AvatarGesture::None {
            let duration = self.prev_gesture.duration_sec();
            self.prev_gesture_elapsed += dt;
            self.prev_gesture_fade =
                (self.prev_gesture_fade - dt / GESTURE_CROSSFADE_SEC).max(0.0);
            if self.prev_gesture_fade <= 0.0
                || self.prev_gesture_elapsed >= duration
                || duration <= 0.0
            {
                self.prev_gesture = AvatarGesture::None;
                self.prev_gesture_elapsed = 0.0;
                self.prev_gesture_fade = 0.0;
            } else {
                prev_p = (self.prev_gesture_elapsed / duration).clamp(0.0, 1.0);
            }
        }

        let (a_yaw, a_pitch, a_roll, a_wave, a_wave_phase, a_shrug) =
            eval_gesture_slot(self.active_gesture, active_p);
        let (p_yaw, p_pitch, p_roll, p_wave, p_wave_phase, p_shrug) =
            eval_gesture_slot(self.prev_gesture, prev_p);

        let a_w = if self.active_gesture != AvatarGesture::None {
            self.gesture_fade_in.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let p_w = if self.prev_gesture != AvatarGesture::None {
            self.prev_gesture_fade.clamp(0.0, 1.0)
        } else {
            0.0
        };

        let gesture_wave = (a_wave * a_w + p_wave * p_w).clamp(0.0, 1.0);
        let gesture_shrug = (a_shrug * a_w + p_shrug * p_w).clamp(0.0, 1.0);
        let gesture_wave_phase = if self.active_gesture == AvatarGesture::Wave {
            a_wave_phase
        } else if self.prev_gesture == AvatarGesture::Wave {
            p_wave_phase
        } else {
            0.0
        };

        GestureStepOutput {
            head_yaw: a_yaw * a_w + p_yaw * p_w,
            head_pitch: a_pitch * a_w + p_pitch * p_w,
            head_roll: a_roll * a_w + p_roll * p_w,
            gesture: self.active_gesture,
            gesture_progress: active_p,
            gesture_weight: a_w,
            prev_gesture: self.prev_gesture,
            prev_gesture_progress: prev_p,
            prev_gesture_weight: p_w,
            gesture_wave,
            gesture_wave_phase,
            gesture_shrug,
        }
    }

    fn step_emotions(&mut self, dt: f32) {
        self.emotion_hold_remaining = (self.emotion_hold_remaining - dt).max(0.0);
        let hold_active =
            self.emotion_hold_remaining > 0.0 && self.active_emotion != AvatarEmotion::Neutral;

        for emotion in AvatarEmotion::ALL {
            let target = if hold_active {
                if emotion == self.active_emotion {
                    self.target_intensity
                } else if emotion == AvatarEmotion::Neutral {
                    (1.0 - self.target_intensity).max(0.0)
                } else {
                    0.0
                }
            } else if self.is_thinking {
                match emotion {
                    AvatarEmotion::Thinking => 0.45,
                    AvatarEmotion::Neutral => 0.55,
                    _ => 0.0,
                }
            } else if emotion == AvatarEmotion::Neutral {
                1.0
            } else {
                0.0
            };

            let current = self.emotion_weights.get(emotion);
            let next = exp_smooth(current, target, 6.5, 2.5, dt).clamp(0.0, 1.0);
            self.emotion_weights.set(emotion, next);
        }
    }

    fn step_lip_sync(&mut self, dt: f32) {
        let target = if self.is_speaking {
            self.target_lip_sync
        } else {
            LipSyncSample::silent()
        };

        self.smoothed_mouth_open =
            exp_smooth(self.smoothed_mouth_open, target.openness, 28.0, 14.0, dt).clamp(0.0, 1.0);
        self.smoothed_vowels.aa =
            exp_smooth(self.smoothed_vowels.aa, target.vowels.aa, 28.0, 14.0, dt).clamp(0.0, 1.0);
        self.smoothed_vowels.ih =
            exp_smooth(self.smoothed_vowels.ih, target.vowels.ih, 28.0, 14.0, dt).clamp(0.0, 1.0);
        self.smoothed_vowels.ou =
            exp_smooth(self.smoothed_vowels.ou, target.vowels.ou, 28.0, 14.0, dt).clamp(0.0, 1.0);
        self.smoothed_vowels.ee =
            exp_smooth(self.smoothed_vowels.ee, target.vowels.ee, 28.0, 14.0, dt).clamp(0.0, 1.0);
        self.smoothed_vowels.oh =
            exp_smooth(self.smoothed_vowels.oh, target.vowels.oh, 28.0, 14.0, dt).clamp(0.0, 1.0);
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct GestureStepOutput {
    head_yaw: f32,
    head_pitch: f32,
    head_roll: f32,
    gesture: AvatarGesture,
    gesture_progress: f32,
    gesture_weight: f32,
    prev_gesture: AvatarGesture,
    prev_gesture_progress: f32,
    prev_gesture_weight: f32,
    gesture_wave: f32,
    gesture_wave_phase: f32,
    gesture_shrug: f32,
}

fn eval_gesture_slot(gesture: AvatarGesture, p: f32) -> (f32, f32, f32, f32, f32, f32) {
    if gesture == AvatarGesture::None {
        return (0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
    }
    let p = p.clamp(0.0, 1.0);
    let env = (p * PI).sin();
    match gesture {
        AvatarGesture::None => (0.0, 0.0, 0.0, 0.0, 0.0, 0.0),
        AvatarGesture::Nod => (0.0, -0.22 * (p * 2.0 * PI).sin() * env, 0.0, 0.0, 0.0, 0.0),
        AvatarGesture::ShakeHead => {
            (0.26 * (p * 2.5 * PI).sin() * env, 0.0, 0.0, 0.0, 0.0, 0.0)
        }
        AvatarGesture::TiltHead => (0.0, 0.0, 0.22 * env, 0.0, 0.0, 0.0),
        AvatarGesture::Wave => {
            let rise = smoothstep(0.0, 0.22, p);
            let fall = 1.0 - smoothstep(0.75, 1.0, p);
            let wave_env = (rise * fall).clamp(0.0, 1.0);
            let wave_phase = p * 4.0 * PI;
            (0.0, 0.0, 0.06 * wave_env, wave_env, wave_phase, 0.0)
        }
        AvatarGesture::Shrug => (0.0, 0.06 * env, -0.10 * env, 0.0, 0.0, env.clamp(0.0, 1.0)),
        AvatarGesture::Bow => (0.0, 0.10 * env, 0.0, 0.0, 0.0, 0.0),
        AvatarGesture::Cheer => (0.0, -0.08 * env, 0.0, 0.0, 0.0, 0.0),
        AvatarGesture::Think => (0.0, -0.04 * env, -0.10 * env, 0.0, 0.0, 0.0),
        AvatarGesture::Point => (0.08 * env, 0.0, 0.0, 0.0, 0.0, 0.0),
        AvatarGesture::Clap => (0.0, 0.03 * (p * 3.0 * PI).sin().abs() * env, 0.0, 0.0, 0.0, 0.0),
        AvatarGesture::Stretch => (0.0, -0.10 * env, 0.0, 0.0, 0.0, 0.0),
        AvatarGesture::Shy => (0.06 * env, 0.12 * env, 0.12 * env, 0.0, 0.0, 0.0),
        AvatarGesture::Peace => (0.0, 0.0, 0.10 * env, 0.0, 0.0, 0.0),
        AvatarGesture::Salute => (0.0, -0.03 * env, 0.0, 0.0, 0.0, 0.0),
        AvatarGesture::ThumbsUp => (
            0.0,
            -0.08 * (p * 2.0 * PI).sin().max(0.0) * env,
            0.04 * env,
            0.0,
            0.0,
            0.0,
        ),
    }
}

#[inline]
fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
fn sanitize_unit(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

#[inline]
fn exp_smooth(current: f32, target: f32, attack_rate: f32, release_rate: f32, dt: f32) -> f32 {
    if dt <= 0.0 {
        return current;
    }
    let rate = if target > current {
        attack_rate
    } else {
        release_rate
    };
    let alpha = 1.0 - (-rate * dt).exp();
    current + (target - current) * alpha
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_pose_finite_and_bounded(pose: &AvatarPose) {
        assert!(pose.mouth_open.is_finite() && (0.0..=1.0).contains(&pose.mouth_open));
        assert!(pose.vowels.aa.is_finite() && (0.0..=1.0).contains(&pose.vowels.aa));
        assert!(pose.vowels.ih.is_finite() && (0.0..=1.0).contains(&pose.vowels.ih));
        assert!(pose.vowels.ou.is_finite() && (0.0..=1.0).contains(&pose.vowels.ou));
        assert!(pose.vowels.ee.is_finite() && (0.0..=1.0).contains(&pose.vowels.ee));
        assert!(pose.vowels.oh.is_finite() && (0.0..=1.0).contains(&pose.vowels.oh));
        assert!(pose.blink.is_finite() && (0.0..=1.0).contains(&pose.blink));
        assert!(pose.eye_x.is_finite() && (-1.0..=1.0).contains(&pose.eye_x));
        assert!(pose.eye_y.is_finite() && (-1.0..=1.0).contains(&pose.eye_y));
        assert!(pose.head_yaw.is_finite());
        assert!(pose.head_pitch.is_finite());
        assert!(pose.head_roll.is_finite());
        assert!(pose.breath.is_finite() && (0.0..=1.0).contains(&pose.breath));
        assert!(pose.body_sway.is_finite() && (-1.0..=1.0).contains(&pose.body_sway));
        assert!(pose.gesture_wave.is_finite() && (0.0..=1.0).contains(&pose.gesture_wave));
        assert!(pose.gesture_wave_phase.is_finite() && pose.gesture_wave_phase >= 0.0);
        assert!(pose.gesture_shrug.is_finite() && (0.0..=1.0).contains(&pose.gesture_shrug));
        for emotion in AvatarEmotion::ALL {
            let w = pose.emotion_weights.get(emotion);
            assert!(w.is_finite() && (0.0..=1.0).contains(&w));
        }
    }

    #[test]
    fn loose_parsing_handles_trimming_case_and_invalid() {
        assert_eq!(
            AvatarEmotion::from_str_loose("  HaPpY "),
            Some(AvatarEmotion::Happy)
        );
        assert_eq!(
            AvatarEmotion::from_str_loose("CONCERNED"),
            Some(AvatarEmotion::Concerned)
        );
        assert_eq!(AvatarEmotion::from_str_loose("unknown"), None);

        assert_eq!(
            AvatarGesture::from_str_loose("  Shake_Head\t"),
            Some(AvatarGesture::ShakeHead)
        );
        assert_eq!(
            AvatarGesture::from_str_loose("NONE"),
            Some(AvatarGesture::None)
        );
        assert_eq!(AvatarGesture::from_str_loose("backflip"), None);
    }

    #[test]
    fn bad_dt_and_non_finite_inputs_keep_pose_finite_and_bounded() {
        let mut anim = AvatarAnimator::new();
        anim.apply_command(AvatarStateCommand {
            emotion: AvatarEmotion::Excited,
            intensity: f32::NAN,
            gesture: AvatarGesture::Nod,
            duration_sec: f32::INFINITY,
            ..Default::default()
        });
        anim.set_gaze_target(GazeTarget {
            x: f32::NAN,
            y: f32::NEG_INFINITY,
            active: true,
        });
        anim.set_speaking(true);
        anim.set_lip_sync(LipSyncSample {
            openness: f32::NAN,
            vowels: VowelWeights {
                aa: f32::INFINITY,
                ih: -2.0,
                ou: 5.0,
                ee: f32::NEG_INFINITY,
                oh: 0.5,
            },
        });

        for dt in [f32::NAN, f32::INFINITY, -1.0, 0.0, 10.0, 1.0 / 60.0] {
            let pose = anim.step(dt);
            assert_pose_finite_and_bounded(&pose);
        }
    }

    #[test]
    fn eye_leads_head_tracking_and_settles_without_overshoot() {
        let mut anim = AvatarAnimator::with_seed(42);
        anim.set_gaze_target(GazeTarget {
            x: 1.0,
            y: 0.5,
            active: true,
        });

        let dt = 1.0 / 60.0;
        let mut pose = anim.pose();
        for _ in 0..7 {
            // ~0.117s
            pose = anim.step(dt);
        }

        let norm_head_yaw = (pose.head_yaw / 0.28).clamp(-1.5, 1.5);
        assert!(
            pose.eye_x > norm_head_yaw,
            "expected eye_x ({}) to lead normalized head_yaw ({})",
            pose.eye_x,
            norm_head_yaw
        );

        let mut max_eye_x = pose.eye_x;
        for _ in 0..90 {
            pose = anim.step(dt);
            max_eye_x = max_eye_x.max(pose.eye_x);
        }
        assert!(
            max_eye_x <= 1.001,
            "expected no significant overshoot on eye_x, max was {max_eye_x}"
        );
        assert!((pose.eye_x - 1.0).abs() < 0.02);
        assert!((pose.eye_y - 0.5).abs() < 0.02);
        assert!((pose.head_yaw - 0.28).abs() < 0.06);
    }

    #[test]
    fn emotion_holds_then_decays_to_neutral() {
        let mut anim = AvatarAnimator::with_seed(7);
        anim.apply_command(AvatarStateCommand {
            emotion: AvatarEmotion::Happy,
            intensity: 0.9,
            gesture: AvatarGesture::None,
            duration_sec: 1.5,
            ..Default::default()
        });

        let dt = 1.0 / 60.0;
        for _ in 0..60 {
            anim.step(dt);
        }
        let during_hold = anim.pose();
        assert!(
            during_hold.emotion_weights.happy > 0.8,
            "expected high happy weight during hold, got {}",
            during_hold.emotion_weights.happy
        );
        assert_eq!(during_hold.emotion, AvatarEmotion::Happy);

        for _ in 0..180 {
            anim.step(dt);
        }
        let after_decay = anim.pose();
        assert!(
            after_decay.emotion_weights.happy < 0.05,
            "expected happy to decay, got {}",
            after_decay.emotion_weights.happy
        );
        assert!(after_decay.emotion_weights.neutral > 0.9);
        assert_eq!(after_decay.emotion, AvatarEmotion::Neutral);
    }

    #[test]
    fn auto_blink_triggers_and_returns_to_zero() {
        let mut anim = AvatarAnimator::with_seed(123);
        let dt = 1.0 / 60.0;
        let mut peak_blink = 0.0f32;
        let mut saw_return_to_zero = false;

        for _ in 0..(7 * 60) {
            let pose = anim.step(dt);
            if pose.blink > peak_blink {
                peak_blink = pose.blink;
            }
            if peak_blink > 0.8 && pose.blink == 0.0 {
                saw_return_to_zero = true;
            }
        }

        assert!(
            peak_blink > 0.8,
            "expected blink within 7s, peak was {peak_blink}"
        );
        assert!(saw_return_to_zero, "expected blink to return to 0.0");
    }

    #[test]
    fn gestures_activate_and_return_to_zero() {
        let mut anim = AvatarAnimator::with_seed(99);
        let dt = 1.0 / 60.0;

        anim.apply_command(AvatarStateCommand {
            emotion: AvatarEmotion::Neutral,
            intensity: 0.5,
            gesture: AvatarGesture::Nod,
            duration_sec: 1.0,
            ..Default::default()
        });
        let mut max_pitch_abs = 0.0f32;
        for _ in 0..48 {
            let pose = anim.step(dt);
            max_pitch_abs = max_pitch_abs.max(pose.head_pitch.abs());
        }
        assert!(max_pitch_abs > 0.05, "expected nod to move head_pitch");

        anim.apply_command(AvatarStateCommand {
            emotion: AvatarEmotion::Neutral,
            intensity: 0.5,
            gesture: AvatarGesture::Wave,
            duration_sec: 1.0,
            ..Default::default()
        });
        let mut peak_wave = 0.0f32;
        for _ in 0..80 {
            let pose = anim.step(dt);
            peak_wave = peak_wave.max(pose.gesture_wave);
        }
        assert!(peak_wave > 0.8, "expected wave to peak, got {peak_wave}");
        assert_eq!(anim.pose().gesture_wave, 0.0);
        assert_eq!(anim.pose().gesture_wave_phase, 0.0);
    }

    #[test]
    fn wave_phase_is_monotonic_during_wave_and_resets_at_end() {
        let mut anim = AvatarAnimator::with_seed(17);
        let dt = 1.0 / 60.0;

        anim.apply_command(AvatarStateCommand {
            emotion: AvatarEmotion::Neutral,
            intensity: 0.5,
            gesture: AvatarGesture::Wave,
            duration_sec: 1.0,
            ..Default::default()
        });

        let mut prev_phase = 0.0f32;
        let mut max_phase = 0.0f32;
        let mut saw_active_wave = false;

        for _ in 0..80 {
            let pose = anim.step(dt);
            assert_pose_finite_and_bounded(&pose);
            if pose.gesture_wave > 0.0 {
                saw_active_wave = true;
                assert!(
                    pose.gesture_wave_phase > prev_phase,
                    "expected wave phase to increase monotonically, prev={prev_phase}, cur={}",
                    pose.gesture_wave_phase
                );
                prev_phase = pose.gesture_wave_phase;
                max_phase = max_phase.max(pose.gesture_wave_phase);
            }
        }

        assert!(saw_active_wave, "expected active wave frames");
        assert!(
            max_phase >= 2.0 * PI,
            "expected wave phase to reach >= 2*PI, got {max_phase}"
        );
        assert_eq!(anim.pose().gesture_wave, 0.0);
        assert_eq!(anim.pose().gesture_wave_phase, 0.0);
    }

    #[test]
    fn lip_sync_opens_while_speaking_and_closes_when_stopped() {
        let mut anim = AvatarAnimator::new();
        let dt = 1.0 / 60.0;

        anim.set_speaking(true);
        anim.set_lip_sync(LipSyncSample {
            openness: 0.8,
            vowels: VowelWeights {
                aa: 0.5,
                ih: 0.1,
                ou: 0.1,
                ee: 0.05,
                oh: 0.05,
            },
        });

        for _ in 0..15 {
            anim.step(dt);
        }
        assert!(anim.pose().mouth_open > 0.6);
        assert!(anim.pose().vowels.aa > 0.35);

        anim.set_speaking(false);
        for _ in 0..30 {
            anim.step(dt);
        }
        assert!(anim.pose().mouth_open < 0.01);
        assert!(anim.pose().vowels.aa < 0.01);
    }

    #[test]
    fn all_16_gestures_parse_and_have_valid_durations() {
        assert_eq!(AvatarGesture::ALL.len(), 16);
        assert_eq!(AvatarGesture::None.duration_sec(), 0.0);
        for g in AvatarGesture::ALL {
            let name = g.as_str();
            assert_eq!(AvatarGesture::from_str_loose(name), Some(g));
            assert_eq!(
                AvatarGesture::from_str_loose(&format!("  {}  ", name.to_ascii_uppercase())),
                Some(g)
            );
            if g != AvatarGesture::None {
                assert!(g.duration_sec() > 0.5, "gesture {name} duration too short");
            }
        }
    }

    #[test]
    fn mid_gesture_interruption_crossfades_smoothly() {
        let mut anim = AvatarAnimator::with_seed(55);
        let dt = 1.0 / 60.0;

        anim.apply_command(AvatarStateCommand {
            gesture: AvatarGesture::Wave,
            ..Default::default()
        });
        for _ in 0..30 {
            anim.step(dt);
        }
        let before = anim.pose();
        assert_eq!(before.gesture, AvatarGesture::Wave);
        assert!((before.gesture_weight - 1.0).abs() < 1e-4);

        // Interrupt mid-way with Bow
        anim.apply_command(AvatarStateCommand {
            gesture: AvatarGesture::Bow,
            ..Default::default()
        });

        let first = anim.step(dt);
        assert_eq!(first.gesture, AvatarGesture::Bow);
        assert_eq!(first.prev_gesture, AvatarGesture::Wave);
        assert!(first.gesture_weight > 0.0 && first.gesture_weight < 0.2);
        assert!(first.prev_gesture_weight > 0.8 && first.prev_gesture_weight < 1.0);

        let mut prev_new_w = first.gesture_weight;
        let mut prev_old_w = first.prev_gesture_weight;
        for _ in 0..20 {
            let p = anim.step(dt);
            assert!(p.gesture_weight >= prev_new_w);
            assert!(p.prev_gesture_weight <= prev_old_w);
            prev_new_w = p.gesture_weight;
            prev_old_w = p.prev_gesture_weight;
        }
        assert!((prev_new_w - 1.0).abs() < 1e-4);
        assert_eq!(anim.pose().prev_gesture, AvatarGesture::None);
        assert_eq!(anim.pose().prev_gesture_weight, 0.0);
    }
}
