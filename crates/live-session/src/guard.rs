use std::collections::{BTreeMap, VecDeque};

use serde_json::{Value, json};

use crate::tool::ToolObservation;

pub const DEFAULT_MAX_TOOL_CALLS_PER_TURN: usize = 50;
pub const MIN_MAX_TOOL_CALLS_PER_TURN: usize = 1;
pub const MAX_MAX_TOOL_CALLS_PER_TURN: usize = 500;
pub const DEFAULT_MAX_REPEAT_INEFFECTIVE_CALLS: usize = 3;
pub const DEFAULT_MAX_CONSECUTIVE_FAILURES: usize = 4;
pub const DEFAULT_MAX_STAGNANT_DESKTOP_STEPS: usize = 4;
pub const DEFAULT_MAX_BLOCKED_BEFORE_HARD_TRIP: usize = 2;

const HISTORY_CAPACITY: usize = 24;
const STOP_INSTRUCTION: &str = "STOP calling tools for this approach. Report clearly to the user what was attempted, where it got stuck, and ask how to proceed.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionGuardConfig {
    pub max_tool_calls_per_turn: usize,
    pub max_repeat_ineffective_calls: usize,
    pub max_consecutive_failures: usize,
    pub max_stagnant_desktop_steps: usize,
    pub max_blocked_before_hard_trip: usize,
}

impl Default for SessionGuardConfig {
    fn default() -> Self {
        Self {
            max_tool_calls_per_turn: DEFAULT_MAX_TOOL_CALLS_PER_TURN,
            max_repeat_ineffective_calls: DEFAULT_MAX_REPEAT_INEFFECTIVE_CALLS,
            max_consecutive_failures: DEFAULT_MAX_CONSECUTIVE_FAILURES,
            max_stagnant_desktop_steps: DEFAULT_MAX_STAGNANT_DESKTOP_STEPS,
            max_blocked_before_hard_trip: DEFAULT_MAX_BLOCKED_BEFORE_HARD_TRIP,
        }
    }
}

impl SessionGuardConfig {
    pub fn sanitized(self) -> Self {
        Self {
            max_tool_calls_per_turn: self
                .max_tool_calls_per_turn
                .clamp(MIN_MAX_TOOL_CALLS_PER_TURN, MAX_MAX_TOOL_CALLS_PER_TURN),
            max_repeat_ineffective_calls: self.max_repeat_ineffective_calls.max(1),
            max_consecutive_failures: self.max_consecutive_failures.max(1),
            max_stagnant_desktop_steps: self.max_stagnant_desktop_steps.max(1),
            max_blocked_before_hard_trip: self.max_blocked_before_hard_trip.max(1),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuardBlockReason {
    BudgetExhausted,
    RepeatedIneffectiveCall,
    ConsecutiveFailures,
    ScreenStagnant,
    CycleDetected,
    TaskHardStopped,
}

impl GuardBlockReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BudgetExhausted => "budget_exhausted",
            Self::RepeatedIneffectiveCall => "repeated_ineffective_call",
            Self::ConsecutiveFailures => "consecutive_failures",
            Self::ScreenStagnant => "screen_stagnant",
            Self::CycleDetected => "cycle_detected",
            Self::TaskHardStopped => "task_hard_stopped",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardBlock {
    pub reason: GuardBlockReason,
    pub message: String,
    pub tool_calls_used: usize,
    pub max_tool_calls: usize,
    pub hard_stop: bool,
}

impl GuardBlock {
    pub fn to_response_value(&self) -> Value {
        json!({
            "error": self.message,
            "guardrail": {
                "action": "stop",
                "reason": self.reason.as_str(),
                "hard_stop": self.hard_stop,
                "tool_calls_used": self.tool_calls_used,
                "max_tool_calls": self.max_tool_calls,
                "instruction": STOP_INSTRUCTION,
            }
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CallSignature {
    pub tool_name: String,
    pub canonical_args: String,
}

impl CallSignature {
    pub fn new(tool_name: &str, args: &Value) -> Self {
        let canonical = canonicalize_json(args);
        let canonical_args = serde_json::to_string(&canonical).unwrap_or_else(|_| "{}".to_string());
        Self {
            tool_name: tool_name.to_string(),
            canonical_args,
        }
    }
}

fn canonicalize_json(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let sorted: BTreeMap<&str, Value> = map
                .iter()
                .map(|(k, v)| (k.as_str(), canonicalize_json(v)))
                .collect();
            let mut out = serde_json::Map::with_capacity(sorted.len());
            for (k, v) in sorted {
                out.insert(k.to_string(), v);
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(canonicalize_json).collect()),
        Value::String(s) => Value::String(s.trim().to_string()),
        other => other.clone(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreCallDecision {
    Allow { signature: CallSignature },
    Block(GuardBlock),
}

#[derive(Debug, Clone)]
struct CompletedStep {
    signature: CallSignature,
    ineffective: bool,
    screen_fingerprint: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct SessionGuard {
    cfg: SessionGuardConfig,
    tool_calls_used: usize,
    consecutive_failures: usize,
    stagnant_desktop_steps: usize,
    last_desktop_fingerprint: Option<u64>,
    blocked_count: usize,
    hard_stopped: bool,
    hard_stop_reason: Option<GuardBlockReason>,
    history: VecDeque<CompletedStep>,
}

impl SessionGuard {
    pub fn new(cfg: SessionGuardConfig) -> Self {
        Self {
            cfg: cfg.sanitized(),
            tool_calls_used: 0,
            consecutive_failures: 0,
            stagnant_desktop_steps: 0,
            last_desktop_fingerprint: None,
            blocked_count: 0,
            hard_stopped: false,
            hard_stop_reason: None,
            history: VecDeque::with_capacity(HISTORY_CAPACITY),
        }
    }

    pub fn config(&self) -> SessionGuardConfig {
        self.cfg
    }

    pub fn tool_calls_used(&self) -> usize {
        self.tool_calls_used
    }

    pub fn is_hard_stopped(&self) -> bool {
        self.hard_stopped
    }

    pub fn before_call(&mut self, tool: &str, args: &Value) -> PreCallDecision {
        if self.hard_stopped {
            let reason = self
                .hard_stop_reason
                .unwrap_or(GuardBlockReason::TaskHardStopped);
            return PreCallDecision::Block(GuardBlock {
                reason,
                message: format!(
                    "Tool execution is hard-stopped ({}) until the user responds.",
                    reason.as_str()
                ),
                tool_calls_used: self.tool_calls_used,
                max_tool_calls: self.cfg.max_tool_calls_per_turn,
                hard_stop: true,
            });
        }

        if self.tool_calls_used >= self.cfg.max_tool_calls_per_turn {
            self.hard_stopped = true;
            self.hard_stop_reason = Some(GuardBlockReason::BudgetExhausted);
            return PreCallDecision::Block(GuardBlock {
                reason: GuardBlockReason::BudgetExhausted,
                message: format!(
                    "Tool call budget exhausted ({}/{} calls used).",
                    self.tool_calls_used, self.cfg.max_tool_calls_per_turn
                ),
                tool_calls_used: self.tool_calls_used,
                max_tool_calls: self.cfg.max_tool_calls_per_turn,
                hard_stop: true,
            });
        }

        let signature = CallSignature::new(tool, args);

        let repeat_threshold = self.cfg.max_repeat_ineffective_calls.saturating_sub(1).max(1);
        let trailing_repeat = self.trailing_ineffective_count(&signature);
        if trailing_repeat >= repeat_threshold {
            return PreCallDecision::Block(self.register_block(
                GuardBlockReason::RepeatedIneffectiveCall,
                format!(
                    "Blocked repeated ineffective call to '{tool}' ({trailing_repeat} consecutive ineffective attempts)."
                ),
            ));
        }

        if self.consecutive_failures >= self.cfg.max_consecutive_failures {
            return PreCallDecision::Block(self.register_block(
                GuardBlockReason::ConsecutiveFailures,
                format!(
                    "Blocked '{tool}' after {} consecutive tool failures.",
                    self.consecutive_failures
                ),
            ));
        }

        if self.stagnant_desktop_steps >= self.cfg.max_stagnant_desktop_steps {
            return PreCallDecision::Block(self.register_block(
                GuardBlockReason::ScreenStagnant,
                format!(
                    "Blocked '{tool}' because the screen remained unchanged for {} desktop steps.",
                    self.stagnant_desktop_steps
                ),
            ));
        }

        if self.history.len() >= 3 {
            let len = self.history.len();
            let h0 = &self.history[len - 3];
            let h1 = &self.history[len - 2];
            let h2 = &self.history[len - 1];
            let ping_pong = h0.signature == h2.signature
                && h1.signature == signature
                && h0.signature != h1.signature;
            let no_progress = (h0.ineffective && h1.ineffective && h2.ineffective)
                || (h0.screen_fingerprint.is_some()
                    && h0.screen_fingerprint == h2.screen_fingerprint);
            if ping_pong && no_progress {
                return PreCallDecision::Block(self.register_block(
                    GuardBlockReason::CycleDetected,
                    format!("Blocked '{tool}' due to a repeating A-B-A-B cycle with no progress."),
                ));
            }
        }

        self.tool_calls_used += 1;
        PreCallDecision::Allow { signature }
    }

    pub fn after_call(
        &mut self,
        signature: CallSignature,
        failed: bool,
        observation: Option<ToolObservation>,
    ) -> Option<Value> {
        self.consecutive_failures = if failed {
            self.consecutive_failures + 1
        } else {
            0
        };

        let mutates_desktop = observation.is_some_and(|o| o.mutates_desktop);
        if let Some(obs) = observation
            && obs.mutates_desktop
        {
            let same_fp = obs.screen_fingerprint.is_some()
                && obs.screen_fingerprint == self.last_desktop_fingerprint;
            if obs.screen_fingerprint.is_some() {
                self.last_desktop_fingerprint = obs.screen_fingerprint;
            }
            match obs.screen_changed {
                Some(true) => self.stagnant_desktop_steps = 0,
                Some(false) => self.stagnant_desktop_steps += 1,
                None => {
                    if same_fp {
                        self.stagnant_desktop_steps += 1;
                    } else {
                        self.stagnant_desktop_steps = 0;
                    }
                }
            }
        }

        let ineffective =
            failed || observation.is_some_and(|o| o.mutates_desktop && o.screen_changed == Some(false));

        if self.history.len() >= HISTORY_CAPACITY {
            self.history.pop_front();
        }
        self.history.push_back(CompletedStep {
            signature: signature.clone(),
            ineffective,
            screen_fingerprint: observation.and_then(|o| o.screen_fingerprint),
        });

        let mut warnings = Vec::new();
        if self.tool_calls_used * 5 >= self.cfg.max_tool_calls_per_turn * 4
            && self.tool_calls_used < self.cfg.max_tool_calls_per_turn
        {
            warnings.push(format!(
                "Approaching tool call budget ({}/{} used). Wrap up or summarize soon.",
                self.tool_calls_used, self.cfg.max_tool_calls_per_turn
            ));
        }

        let repeat_threshold = self.cfg.max_repeat_ineffective_calls.saturating_sub(1).max(1);
        if ineffective && self.trailing_ineffective_count(&signature) >= repeat_threshold {
            warnings.push(format!(
                "Repeating ineffective call '{}' will be blocked next time; change strategy.",
                signature.tool_name
            ));
        }

        if self.consecutive_failures + 1 == self.cfg.max_consecutive_failures {
            warnings.push(format!(
                "One more consecutive failure will pause tool execution ({}/{}).",
                self.consecutive_failures, self.cfg.max_consecutive_failures
            ));
        }

        if mutates_desktop && self.stagnant_desktop_steps + 1 == self.cfg.max_stagnant_desktop_steps
        {
            warnings.push(format!(
                "Screen has shown no change for {} desktop steps; one more will pause tool execution.",
                self.stagnant_desktop_steps
            ));
        }

        if warnings.is_empty() {
            None
        } else {
            Some(json!({
                "warnings": warnings,
                "tool_calls_used": self.tool_calls_used,
                "max_tool_calls": self.cfg.max_tool_calls_per_turn,
            }))
        }
    }

    pub fn on_user_input(&mut self) {
        self.tool_calls_used = 0;
        self.consecutive_failures = 0;
        self.stagnant_desktop_steps = 0;
        self.last_desktop_fingerprint = None;
        self.blocked_count = 0;
        self.hard_stopped = false;
        self.hard_stop_reason = None;
        self.history.clear();
    }

    pub fn on_turn_complete(&mut self, active_tool_count: usize) {
        if active_tool_count == 0 && !self.hard_stopped {
            self.on_user_input();
        }
    }

    fn register_block(&mut self, reason: GuardBlockReason, message: String) -> GuardBlock {
        self.blocked_count += 1;
        let hard_stop = self.blocked_count >= self.cfg.max_blocked_before_hard_trip;
        if hard_stop {
            self.hard_stopped = true;
            self.hard_stop_reason = Some(reason);
        }
        GuardBlock {
            reason,
            message,
            tool_calls_used: self.tool_calls_used,
            max_tool_calls: self.cfg.max_tool_calls_per_turn,
            hard_stop,
        }
    }

    fn trailing_ineffective_count(&self, signature: &CallSignature) -> usize {
        self.history
            .iter()
            .rev()
            .take_while(|step| step.signature == *signature && step.ineffective)
            .count()
    }
}

pub fn inject_guardrail_warning(response: &mut Value, warning: Value) {
    if let Some(obj) = response.as_object_mut() {
        obj.insert("guardrail_warning".to_string(), warning);
    } else {
        let prev = std::mem::replace(response, Value::Null);
        *response = json!({
            "result": prev,
            "guardrail_warning": warning,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn allow(guard: &mut SessionGuard, tool: &str, args: Value) -> CallSignature {
        match guard.before_call(tool, &args) {
            PreCallDecision::Allow { signature } => signature,
            PreCallDecision::Block(block) => {
                panic!("expected Allow for '{tool}', got Block({block:?})")
            }
        }
    }

    fn block(guard: &mut SessionGuard, tool: &str, args: Value) -> GuardBlock {
        match guard.before_call(tool, &args) {
            PreCallDecision::Block(block) => block,
            PreCallDecision::Allow { .. } => {
                panic!("expected Block for '{tool}', got Allow")
            }
        }
    }

    #[test]
    fn canonical_signature_sorts_keys_and_trims_strings() {
        let s1 = CallSignature::new(
            "click",
            &json!({ "b": 1, "a": "  hello  ", "nested": { "z": " x ", "y": 2 } }),
        );
        let s2 = CallSignature::new(
            "click",
            &json!({ "nested": { "y": 2, "z": "x" }, "a": "hello", "b": 1 }),
        );
        assert_eq!(s1, s2);
    }

    #[test]
    fn sanitized_bounds_clamp_config() {
        let low = SessionGuardConfig {
            max_tool_calls_per_turn: 0,
            max_repeat_ineffective_calls: 0,
            max_consecutive_failures: 0,
            max_stagnant_desktop_steps: 0,
            max_blocked_before_hard_trip: 0,
        }
        .sanitized();
        assert_eq!(low.max_tool_calls_per_turn, MIN_MAX_TOOL_CALLS_PER_TURN);
        assert_eq!(low.max_repeat_ineffective_calls, 1);
        assert_eq!(low.max_consecutive_failures, 1);
        assert_eq!(low.max_stagnant_desktop_steps, 1);
        assert_eq!(low.max_blocked_before_hard_trip, 1);

        let high = SessionGuardConfig {
            max_tool_calls_per_turn: 9999,
            ..Default::default()
        }
        .sanitized();
        assert_eq!(high.max_tool_calls_per_turn, MAX_MAX_TOOL_CALLS_PER_TURN);
    }

    #[test]
    fn budget_exhaustion_and_80_percent_warning() {
        let mut guard = SessionGuard::new(SessionGuardConfig {
            max_tool_calls_per_turn: 5,
            ..Default::default()
        });

        for i in 0..3 {
            let sig = allow(&mut guard, "step", json!({ "i": i }));
            assert!(guard.after_call(sig, false, None).is_none());
        }

        // 4/5 = 80% -> soft warning
        let sig4 = allow(&mut guard, "step", json!({ "i": 3 }));
        let warn = guard
            .after_call(sig4, false, None)
            .expect("expected 80% budget warning");
        assert_eq!(warn["tool_calls_used"], 4);
        assert_eq!(warn["max_tool_calls"], 5);

        // 5/5 -> allowed without 80% warning (since tool_calls_used == max)
        let sig5 = allow(&mut guard, "step", json!({ "i": 4 }));
        assert!(guard.after_call(sig5, false, None).is_none());

        // 6th call -> hard-stopped BudgetExhausted
        let blk = block(&mut guard, "step", json!({ "i": 5 }));
        assert_eq!(blk.reason, GuardBlockReason::BudgetExhausted);
        assert!(blk.hard_stop);
        assert!(guard.is_hard_stopped());
        let val = blk.to_response_value();
        assert_eq!(val["guardrail"]["action"], "stop");
        assert_eq!(val["guardrail"]["reason"], "budget_exhausted");
    }

    #[test]
    fn repeated_ineffective_blocked_while_effective_scroll_allowed() {
        let mut guard = SessionGuard::new(SessionGuardConfig {
            max_repeat_ineffective_calls: 3,
            ..Default::default()
        });

        // 5 identical scroll calls that change the screen are all allowed
        for _ in 0..5 {
            let sig = allow(&mut guard, "scroll_screen", json!({ "dir": "down" }));
            let warn = guard.after_call(
                sig,
                false,
                Some(ToolObservation {
                    mutates_desktop: true,
                    screen_changed: Some(true),
                    screen_fingerprint: Some(42),
                }),
            );
            assert!(warn.is_none());
        }

        // Repeated ineffective calls: 1st ok (no warn), 2nd warn, 3rd blocked
        let obs_unchanged = Some(ToolObservation {
            mutates_desktop: true,
            screen_changed: Some(false),
            screen_fingerprint: Some(100),
        });
        let s1 = allow(&mut guard, "click", json!({ "x": 10, "y": 20 }));
        assert!(guard.after_call(s1, false, obs_unchanged).is_none());

        let s2 = allow(&mut guard, "click", json!({ "y": 20, "x": 10 }));
        assert!(guard.after_call(s2, false, obs_unchanged).is_some());

        let blk = block(&mut guard, "click", json!({ "x": 10, "y": 20 }));
        assert_eq!(blk.reason, GuardBlockReason::RepeatedIneffectiveCall);
        assert!(!blk.hard_stop);
    }

    #[test]
    fn consecutive_failures_warns_then_blocks() {
        let mut guard = SessionGuard::new(SessionGuardConfig {
            max_consecutive_failures: 3,
            max_repeat_ineffective_calls: 10,
            ..Default::default()
        });

        let s1 = allow(&mut guard, "t1", json!({}));
        assert!(guard.after_call(s1, true, None).is_none());

        let s2 = allow(&mut guard, "t2", json!({}));
        assert!(guard.after_call(s2, true, None).is_some());

        let s3 = allow(&mut guard, "t3", json!({}));
        let _ = guard.after_call(s3, true, None);

        let blk = block(&mut guard, "t4", json!({}));
        assert_eq!(blk.reason, GuardBlockReason::ConsecutiveFailures);
    }

    #[test]
    fn stagnation_ignores_non_desktop_tools_and_resets_on_small_change() {
        let mut guard = SessionGuard::new(SessionGuardConfig {
            max_stagnant_desktop_steps: 3,
            max_repeat_ineffective_calls: 10,
            ..Default::default()
        });

        let stagnant = Some(ToolObservation {
            mutates_desktop: true,
            screen_changed: Some(false),
            screen_fingerprint: Some(777),
        });

        let s1 = allow(&mut guard, "click", json!({ "i": 1 }));
        assert!(guard.after_call(s1, false, stagnant).is_none());

        // Interleaved non-desktop tool does NOT reset or increment stagnation
        let w = allow(&mut guard, "web_search", json!({ "q": "rust" }));
        assert!(guard.after_call(w, false, None).is_none());

        let s2 = allow(&mut guard, "click", json!({ "i": 2 }));
        assert!(guard.after_call(s2, false, stagnant).is_some());

        // Small UI checkbox toggle: same coarse fingerprint, but screen_changed == Some(true)
        let s3 = allow(&mut guard, "click", json!({ "i": 3 }));
        let warn = guard.after_call(
            s3,
            false,
            Some(ToolObservation {
                mutates_desktop: true,
                screen_changed: Some(true),
                screen_fingerprint: Some(777),
            }),
        );
        assert!(warn.is_none());

        // Next call is allowed because stagnation was reset
        let _ = allow(&mut guard, "click", json!({ "i": 4 }));
    }

    #[test]
    fn ping_pong_cycle_detected_and_escalates_to_hard_stop() {
        let mut guard = SessionGuard::new(SessionGuardConfig {
            max_blocked_before_hard_trip: 2,
            max_repeat_ineffective_calls: 10,
            max_stagnant_desktop_steps: 10,
            ..Default::default()
        });

        let obs = Some(ToolObservation {
            mutates_desktop: true,
            screen_changed: Some(false),
            screen_fingerprint: Some(555),
        });

        let a1 = allow(&mut guard, "a", json!({}));
        let _ = guard.after_call(a1, false, obs);
        let b1 = allow(&mut guard, "b", json!({}));
        let _ = guard.after_call(b1, false, obs);
        let a2 = allow(&mut guard, "a", json!({}));
        let _ = guard.after_call(a2, false, obs);

        let blk1 = block(&mut guard, "b", json!({}));
        assert_eq!(blk1.reason, GuardBlockReason::CycleDetected);
        assert!(!blk1.hard_stop);
        assert!(!guard.is_hard_stopped());

        let blk2 = block(&mut guard, "b", json!({}));
        assert_eq!(blk2.reason, GuardBlockReason::CycleDetected);
        assert!(blk2.hard_stop);
        assert!(guard.is_hard_stopped());
    }

    #[test]
    fn turn_complete_resets_only_when_idle_and_not_hard_stopped() {
        let mut guard = SessionGuard::new(SessionGuardConfig {
            max_tool_calls_per_turn: 1,
            ..Default::default()
        });

        let sig = allow(&mut guard, "work", json!({}));
        assert!(guard.after_call(sig, false, None).is_none());

        // Active tool prevents reset
        guard.on_turn_complete(1);
        assert_eq!(guard.tool_calls_used(), 1);

        // Idle resets normally
        guard.on_turn_complete(0);
        assert_eq!(guard.tool_calls_used(), 0);

        // Exhaust budget -> hard stop
        let sig2 = allow(&mut guard, "work", json!({}));
        let _ = guard.after_call(sig2, false, None);
        let blk = block(&mut guard, "work", json!({}));
        assert!(blk.hard_stop);

        // TurnComplete does NOT unlock hard stop
        guard.on_turn_complete(0);
        assert!(guard.is_hard_stopped());
        let blk_still = block(&mut guard, "work", json!({}));
        assert!(blk_still.hard_stop);

        // User input DOES unlock hard stop
        guard.on_user_input();
        assert!(!guard.is_hard_stopped());
        assert_eq!(guard.tool_calls_used(), 0);
        let _ = allow(&mut guard, "work", json!({}));
    }

    #[test]
    fn inject_guardrail_warning_preserves_object_and_non_object_values() {
        let mut obj = json!({ "ok": true });
        inject_guardrail_warning(&mut obj, json!({ "warnings": ["careful"] }));
        assert_eq!(obj["ok"], true);
        assert_eq!(obj["guardrail_warning"]["warnings"][0], "careful");

        let mut arr = json!([1, 2, 3]);
        inject_guardrail_warning(&mut arr, json!({ "warnings": ["wrap up"] }));
        assert_eq!(arr["result"], json!([1, 2, 3]));
        assert_eq!(arr["guardrail_warning"]["warnings"][0], "wrap up");
    }
}
