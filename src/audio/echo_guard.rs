/// Configuration for the echo-aware barge-in and playback ducking state machine.
#[derive(Debug, Clone, Copy)]
pub struct EchoGuardConfig {
    /// RMS threshold applied AFTER AEC3 echo cancellation to detect user speech.
    pub barge_in_rms_threshold: f32,
    /// Consecutive 40 ms chunks of sustained speech required to trigger barge-in.
    pub barge_in_trigger_chunks: u8,
    /// Consecutive 40 ms quiet chunks required before releasing barge-in state.
    pub barge_in_release_chunks: u8,
    /// Speaker volume multiplier while barge-in is active during playback.
    pub playback_duck_gain: f32,
}

impl Default for EchoGuardConfig {
    fn default() -> Self {
        Self {
            barge_in_rms_threshold: 0.045,
            barge_in_trigger_chunks: 3,
            barge_in_release_chunks: 12,
            playback_duck_gain: 0.22,
        }
    }
}

/// Output decision from [`EchoGuard::evaluate_chunk`] for a single 40 ms audio chunk.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EchoGuardDecision {
    pub send_to_gemini: bool,
    pub barge_in_active: bool,
    pub barge_in_changed: bool,
    pub trigger_local_interrupt: bool,
    pub playback_gain: f32,
}

/// Deterministic state machine for echo-aware barge-in and speaker ducking.
#[derive(Debug, Clone)]
pub struct EchoGuard {
    config: EchoGuardConfig,
    barge_in_active: bool,
    speech_streak: u8,
    quiet_streak: u8,
}

impl EchoGuard {
    pub fn new(config: EchoGuardConfig) -> Self {
        Self {
            config,
            barge_in_active: false,
            speech_streak: 0,
            quiet_streak: 0,
        }
    }

    pub fn reset(&mut self) {
        self.barge_in_active = false;
        self.speech_streak = 0;
        self.quiet_streak = 0;
    }

    /// Clears active barge-in and streak counters when the server confirms interruption.
    pub fn on_server_interrupted(&mut self) {
        self.reset();
    }

    /// Returns whether barge-in is currently active.
    pub fn is_barge_in_active(&self) -> bool {
        self.barge_in_active
    }

    /// Evaluates one 40 ms AEC3-processed microphone chunk.
    pub fn evaluate_chunk(
        &mut self,
        rms: f32,
        is_playing: bool,
        mic_muted: bool,
    ) -> EchoGuardDecision {
        let was_active = self.barge_in_active;

        if mic_muted {
            self.reset();
            return EchoGuardDecision {
                send_to_gemini: false,
                barge_in_active: false,
                barge_in_changed: was_active,
                trigger_local_interrupt: false,
                playback_gain: 1.0,
            };
        }

        if !is_playing {
            self.reset();
            return EchoGuardDecision {
                send_to_gemini: true,
                barge_in_active: false,
                barge_in_changed: was_active,
                trigger_local_interrupt: false,
                playback_gain: 1.0,
            };
        }

        let mut trigger_local_interrupt = false;
        if !self.barge_in_active {
            if rms >= self.config.barge_in_rms_threshold {
                self.speech_streak = self.speech_streak.saturating_add(1);
                if self.speech_streak >= self.config.barge_in_trigger_chunks.max(1) {
                    self.barge_in_active = true;
                    self.quiet_streak = 0;
                    trigger_local_interrupt = true;
                }
            } else {
                self.speech_streak = 0;
            }
        } else if rms >= self.config.barge_in_rms_threshold * 0.65 {
            self.quiet_streak = 0;
        } else {
            self.quiet_streak = self.quiet_streak.saturating_add(1);
            if self.quiet_streak >= self.config.barge_in_release_chunks.max(1) {
                self.barge_in_active = false;
                self.speech_streak = 0;
                self.quiet_streak = 0;
            }
        }

        let send_to_gemini =
            self.barge_in_active || rms >= self.config.barge_in_rms_threshold * 0.5;
        let playback_gain = if self.barge_in_active {
            self.config.playback_duck_gain
        } else {
            1.0
        };

        EchoGuardDecision {
            send_to_gemini,
            barge_in_active: self.barge_in_active,
            barge_in_changed: self.barge_in_active != was_active,
            trigger_local_interrupt,
            playback_gain,
        }
    }
}

impl Default for EchoGuard {
    fn default() -> Self {
        Self::new(EchoGuardConfig::default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normal_speech_when_not_playing_always_sends_without_barge_in() {
        let mut guard = EchoGuard::default();
        let d = guard.evaluate_chunk(0.01, false, false);
        assert!(d.send_to_gemini);
        assert!(!d.barge_in_active);
        assert!(!d.barge_in_changed);
        assert!(!d.trigger_local_interrupt);
        assert_eq!(d.playback_gain, 1.0);
    }

    #[test]
    fn muted_mic_suppresses_send_and_clears_active_barge_in() {
        let mut guard = EchoGuard::new(EchoGuardConfig {
            barge_in_trigger_chunks: 2,
            ..Default::default()
        });

        let _ = guard.evaluate_chunk(0.1, true, false);
        let active = guard.evaluate_chunk(0.1, true, false);
        assert!(active.barge_in_active);

        let muted = guard.evaluate_chunk(0.2, true, true);
        assert!(!muted.send_to_gemini);
        assert!(!muted.barge_in_active);
        assert!(muted.barge_in_changed);
        assert!(!muted.trigger_local_interrupt);
        assert_eq!(muted.playback_gain, 1.0);
    }

    #[test]
    fn sustained_speech_triggers_and_releases_barge_in_with_hysteresis() {
        let cfg = EchoGuardConfig {
            barge_in_rms_threshold: 0.05,
            barge_in_trigger_chunks: 3,
            barge_in_release_chunks: 4,
            playback_duck_gain: 0.2,
        };
        let mut guard = EchoGuard::new(cfg);

        // Chunks 1 & 2: below trigger count -> not active yet, but sends speech above 0.5*threshold.
        let d1 = guard.evaluate_chunk(0.06, true, false);
        assert!(!d1.barge_in_active);
        assert!(!d1.trigger_local_interrupt);
        assert!(d1.send_to_gemini);
        assert_eq!(d1.playback_gain, 1.0);

        let d2 = guard.evaluate_chunk(0.06, true, false);
        assert!(!d2.barge_in_active);

        // Chunk 3: rising edge triggers barge-in and ducks playback.
        let d3 = guard.evaluate_chunk(0.06, true, false);
        assert!(d3.barge_in_active);
        assert!(d3.barge_in_changed);
        assert!(d3.trigger_local_interrupt);
        assert_eq!(d3.playback_gain, 0.2);

        // Chunk 4: still active, rising-edge flag is false.
        let d4 = guard.evaluate_chunk(0.06, true, false);
        assert!(d4.barge_in_active);
        assert!(!d4.barge_in_changed);
        assert!(!d4.trigger_local_interrupt);

        // Quiet chunks 1..3 keep barge-in active.
        for _ in 0..3 {
            let dq = guard.evaluate_chunk(0.005, true, false);
            assert!(dq.barge_in_active);
            assert!(!dq.barge_in_changed);
            assert_eq!(dq.playback_gain, 0.2);
        }

        // Quiet chunk 4 releases barge-in.
        let dr = guard.evaluate_chunk(0.005, true, false);
        assert!(!dr.barge_in_active);
        assert!(dr.barge_in_changed);
        assert_eq!(dr.playback_gain, 1.0);
    }

    #[test]
    fn server_interrupted_clears_active_barge_in() {
        let mut guard = EchoGuard::new(EchoGuardConfig {
            barge_in_trigger_chunks: 1,
            ..Default::default()
        });
        let d = guard.evaluate_chunk(0.1, true, false);
        assert!(d.barge_in_active);

        guard.on_server_interrupted();
        let next = guard.evaluate_chunk(0.01, true, false);
        assert!(!next.barge_in_active);
        assert!(!next.barge_in_changed);
        assert_eq!(next.playback_gain, 1.0);
    }
}
