use std::fmt;

use serde::{Deserialize, Serialize};

use gemini_live::protocol::InteractionStatus;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ToolRunId(u64);

impl ToolRunId {
    /// Return the underlying numeric identifier.
    pub fn raw(self) -> u64 {
        self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServerActivityState {
    Idle,
    Reconnecting,
    ToolRunning,
    Thinking,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerActivity {
    pub state: ServerActivityState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

impl ServerActivity {
    pub fn idle() -> Self {
        Self {
            state: ServerActivityState::Idle,
            tool: None,
            label: None,
        }
    }

    pub fn reconnecting() -> Self {
        Self {
            state: ServerActivityState::Reconnecting,
            tool: None,
            label: None,
        }
    }

    pub fn tool_running(tool: impl Into<String>, label: impl Into<String>) -> Self {
        let label_raw = label.into();
        let label = if label_raw.trim().is_empty() {
            None
        } else {
            Some(label_raw)
        };
        Self {
            state: ServerActivityState::ToolRunning,
            tool: Some(tool.into()),
            label,
        }
    }

    pub fn thinking() -> Self {
        Self {
            state: ServerActivityState::Thinking,
            tool: None,
            label: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoAwayDecision {
    DeferReconnect,
    ForwardToClient,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolStartResult {
    pub run_id: ToolRunId,
    pub replaced_run_id: Option<ToolRunId>,
}

#[derive(Debug, Clone)]
struct ActiveTool {
    run_id: ToolRunId,
    call_id: Option<String>,
    tool_name: String,
    label: String,
}

pub struct SessionState {
    session_gen: u64,
    next_tool_run_id: u64,
    enable_session_resumption: bool,
    resumption_handle: Option<String>,
    resumption_resumable: bool,
    reconnecting: bool,
    awaiting_greeting: bool,
    turn_in_progress: bool,
    interaction_in_progress: bool,
    pending_go_away_reconnect: bool,
    pending_tool_followup: bool,
    screen_active: bool,
    active_tools: Vec<ActiveTool>,
    last_emitted_activity: ServerActivity,
}

impl fmt::Debug for SessionState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionState")
            .field("session_gen", &self.session_gen)
            .field("next_tool_run_id", &self.next_tool_run_id)
            .field("enable_session_resumption", &self.enable_session_resumption)
            .field(
                "resumption_handle",
                &self.resumption_handle.as_deref().map(|_| "[REDACTED]"),
            )
            .field("resumption_resumable", &self.resumption_resumable)
            .field("reconnecting", &self.reconnecting)
            .field("awaiting_greeting", &self.awaiting_greeting)
            .field("turn_in_progress", &self.turn_in_progress)
            .field("interaction_in_progress", &self.interaction_in_progress)
            .field("pending_go_away_reconnect", &self.pending_go_away_reconnect)
            .field("pending_tool_followup", &self.pending_tool_followup)
            .field("screen_active", &self.screen_active)
            .field("active_tools_len", &self.active_tools.len())
            .field("last_emitted_activity", &self.last_emitted_activity)
            .finish()
    }
}

impl SessionState {
    /// Initialize a deterministic session state for desktop screen sharing.
    pub fn new(enable_session_resumption: bool, screen_active: bool) -> Self {
        Self {
            session_gen: 1,
            next_tool_run_id: 1,
            enable_session_resumption,
            resumption_handle: None,
            resumption_resumable: false,
            reconnecting: false,
            awaiting_greeting: false,
            turn_in_progress: false,
            interaction_in_progress: false,
            pending_go_away_reconnect: false,
            pending_tool_followup: false,
            screen_active,
            active_tools: Vec::new(),
            last_emitted_activity: ServerActivity::idle(),
        }
    }

    pub fn session_gen(&self) -> u64 {
        self.session_gen
    }

    pub fn screen_active(&self) -> bool {
        self.screen_active
    }

    /// Update `screen_active` and return `true` only if the value changed.
    pub fn set_screen_active(&mut self, active: bool) -> bool {
        if self.screen_active == active {
            return false;
        }
        self.screen_active = active;
        true
    }

    pub fn is_reconnecting(&self) -> bool {
        self.reconnecting
    }

    pub fn on_greeting_sent(&mut self) {
        self.awaiting_greeting = true;
    }

    pub fn clear_awaiting_greeting(&mut self) {
        self.awaiting_greeting = false;
    }

    pub fn is_busy_for_periodic_video(&self) -> bool {
        self.reconnecting
            || self.awaiting_greeting
            || self.turn_in_progress
            || self.interaction_in_progress
            || !self.active_tools.is_empty()
            || self.pending_tool_followup
    }

    pub fn active_tool_count(&self) -> usize {
        self.active_tools.len()
    }

    pub fn clear_all_tools(&mut self) {
        self.active_tools.clear();
    }

    pub fn has_pending_tool_followup(&self) -> bool {
        self.pending_tool_followup
    }

    pub fn on_tool_response_sent(&mut self, expects_model_followup: bool) {
        if expects_model_followup {
            self.pending_tool_followup = true;
        }
    }

    pub fn clear_pending_tool_followup(&mut self) {
        self.pending_tool_followup = false;
    }

    pub fn on_model_output(&mut self) {
        self.awaiting_greeting = false;
        if !self.turn_in_progress {
            self.pending_tool_followup = false;
        }
        self.turn_in_progress = true;
    }

    /// Mark the current model turn complete while preserving non-blocking tools and interaction state.
    pub fn on_turn_complete(&mut self) {
        self.awaiting_greeting = false;
        self.turn_in_progress = false;
    }

    /// Clear turn and interaction progress on interruption while preserving active tools.
    pub fn on_interrupted(&mut self) {
        self.awaiting_greeting = false;
        self.turn_in_progress = false;
        self.interaction_in_progress = false;
        self.pending_tool_followup = false;
    }

    pub fn on_interaction_status(&mut self, status: InteractionStatus) {
        self.interaction_in_progress = matches!(status, InteractionStatus::InProgress);
    }

    /// Record a session resumption update, ignoring blank handles while updating `resumable`.
    pub fn on_resumption_update(&mut self, new_handle: Option<String>, resumable: bool) {
        self.resumption_resumable = resumable;
        if let Some(handle) = new_handle
            && !handle.trim().is_empty()
        {
            self.resumption_handle = Some(handle);
        }
    }

    /// Decide whether a server `GoAway` can be handled via deferred reconnect or must be forwarded.
    pub fn on_go_away(&mut self) -> GoAwayDecision {
        if self.enable_session_resumption && self.resumption_handle.is_some() {
            self.pending_go_away_reconnect = true;
            GoAwayDecision::DeferReconnect
        } else {
            GoAwayDecision::ForwardToClient
        }
    }

    pub fn can_reconnect(&self) -> bool {
        self.enable_session_resumption && self.resumption_handle.is_some()
    }

    pub fn should_reconnect_for_go_away(&self) -> bool {
        self.pending_go_away_reconnect
            && !self.reconnecting
            && !self.awaiting_greeting
            && !self.turn_in_progress
            && !self.interaction_in_progress
            && self.active_tools.is_empty()
            && !self.pending_tool_followup
            && self.resumption_resumable
            && self.resumption_handle.is_some()
    }

    /// Track a newly started tool execution, replacing any duplicate non-blank `call_id`.
    pub fn start_tool(
        &mut self,
        call_id: Option<String>,
        tool_name: impl Into<String>,
        label: impl Into<String>,
    ) -> ToolStartResult {
        let normalized_call_id = call_id.and_then(|id| {
            let trimmed = id.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        });

        let replaced_run_id = normalized_call_id.as_deref().and_then(|cid| {
            self.active_tools
                .iter()
                .position(|t| t.call_id.as_deref() == Some(cid))
                .map(|pos| self.active_tools.remove(pos).run_id)
        });

        self.pending_tool_followup = false;
        let run_id = self.alloc_tool_run_id();
        self.active_tools.push(ActiveTool {
            run_id,
            call_id: normalized_call_id,
            tool_name: tool_name.into(),
            label: label.into(),
        });

        ToolStartResult {
            run_id,
            replaced_run_id,
        }
    }

    /// Complete an active tool run if it belongs to the current `session_gen`.
    pub fn finish_tool(&mut self, session_gen: u64, run_id: ToolRunId) -> bool {
        if session_gen != self.session_gen {
            return false;
        }
        let Some(pos) = self.active_tools.iter().position(|t| t.run_id == run_id) else {
            return false;
        };
        self.active_tools.remove(pos);
        true
    }

    /// Cancel active tools matching non-blank `call_ids`, preserving input order.
    pub fn cancel_tools(&mut self, call_ids: &[String]) -> Vec<ToolRunId> {
        let mut cancelled = Vec::new();
        for raw_id in call_ids {
            let trimmed = raw_id.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some(pos) = self
                .active_tools
                .iter()
                .position(|t| t.call_id.as_deref() == Some(trimmed))
            {
                cancelled.push(self.active_tools.remove(pos).run_id);
            }
        }
        cancelled
    }

    /// Begin reconnecting by consuming the resumption handle and resetting transient session state.
    pub fn begin_reconnect(&mut self) -> Option<String> {
        if !self.enable_session_resumption {
            return None;
        }
        let handle = self.resumption_handle.take()?;
        self.session_gen = self.session_gen.wrapping_add(1);
        self.active_tools.clear();
        self.awaiting_greeting = false;
        self.turn_in_progress = false;
        self.interaction_in_progress = false;
        self.resumption_resumable = false;
        self.pending_go_away_reconnect = false;
        self.pending_tool_followup = false;
        self.reconnecting = true;
        Some(handle)
    }

    pub fn finish_reconnect(&mut self) {
        self.reconnecting = false;
    }

    /// Compute the current activity according to priority:
    /// `Reconnecting > ToolRunning (LIFO) > Thinking > Idle`.
    pub fn current_activity(&self) -> ServerActivity {
        if self.reconnecting {
            return ServerActivity::reconnecting();
        }
        if let Some(last_tool) = self.active_tools.last() {
            return ServerActivity::tool_running(&last_tool.tool_name, &last_tool.label);
        }
        if self.interaction_in_progress {
            return ServerActivity::thinking();
        }
        ServerActivity::idle()
    }

    /// Return the current activity only if it changed since the last emitted update.
    pub fn take_activity_update(&mut self) -> Option<ServerActivity> {
        let next = self.current_activity();
        if next == self.last_emitted_activity {
            return None;
        }
        self.last_emitted_activity = next.clone();
        Some(next)
    }

    fn alloc_tool_run_id(&mut self) -> ToolRunId {
        let id = if self.next_tool_run_id == 0 {
            1
        } else {
            self.next_tool_run_id
        };
        let next = id.wrapping_add(1);
        self.next_tool_run_id = if next == 0 { 1 } else { next };
        ToolRunId(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initial_state_and_deduplication() {
        let mut state = SessionState::new(true, true);
        assert_eq!(state.session_gen(), 1);
        assert!(state.screen_active());
        assert!(!state.is_reconnecting());
        assert_eq!(state.active_tool_count(), 0);
        assert_eq!(state.current_activity(), ServerActivity::idle());
        assert_eq!(state.take_activity_update(), None);
    }

    #[test]
    fn set_screen_active_deduplicates() {
        let mut state = SessionState::new(true, false);
        assert!(!state.screen_active());
        assert!(!state.set_screen_active(false));
        assert!(state.set_screen_active(true));
        assert!(state.screen_active());
        assert!(!state.set_screen_active(true));
        assert!(state.set_screen_active(false));
    }

    #[test]
    fn activity_priority_hierarchy() {
        let mut state = SessionState::new(true, true);
        state.on_resumption_update(Some("handle-1".to_string()), true);

        state.on_interaction_status(InteractionStatus::InProgress);
        assert_eq!(state.current_activity(), ServerActivity::thinking());
        assert_eq!(state.take_activity_update(), Some(ServerActivity::thinking()));

        let sgen = state.session_gen();
        let t1 = state.start_tool(Some("c1".to_string()), "web_search", "Đang tra cứu...");
        assert_eq!(
            state.current_activity(),
            ServerActivity::tool_running("web_search", "Đang tra cứu...")
        );
        assert_eq!(
            state.take_activity_update(),
            Some(ServerActivity::tool_running("web_search", "Đang tra cứu..."))
        );

        assert!(state.begin_reconnect().is_some());
        assert_eq!(state.current_activity(), ServerActivity::reconnecting());
        assert_eq!(
            state.take_activity_update(),
            Some(ServerActivity::reconnecting())
        );

        state.finish_reconnect();
        assert_eq!(state.current_activity(), ServerActivity::idle());
        assert!(!state.finish_tool(sgen, t1.run_id));
    }

    #[test]
    fn non_blocking_tool_survives_turn_complete_and_interrupted() {
        let mut state = SessionState::new(true, true);
        let sgen = state.session_gen();

        state.on_interaction_status(InteractionStatus::InProgress);
        state.on_model_output();
        let t = state.start_tool(Some("c1".to_string()), "web_search", "Busy");

        state.on_turn_complete();
        assert_eq!(state.active_tool_count(), 1);
        assert_eq!(
            state.current_activity(),
            ServerActivity::tool_running("web_search", "Busy")
        );

        state.on_interrupted();
        assert_eq!(state.active_tool_count(), 1);
        assert_eq!(
            state.current_activity(),
            ServerActivity::tool_running("web_search", "Busy")
        );

        assert!(state.finish_tool(sgen, t.run_id));
        assert_eq!(state.current_activity(), ServerActivity::idle());
    }

    #[test]
    fn parallel_tools_lifo_duplicate_replacement_and_untracked() {
        let mut state = SessionState::new(true, true);
        let sgen = state.session_gen();

        let t1 = state.start_tool(Some("c1".to_string()), "tool_a", "A1");
        assert_eq!(t1.replaced_run_id, None);
        assert_eq!(t1.run_id.raw(), 1);

        let t2 = state.start_tool(None, "tool_b", "   ");
        assert_eq!(t2.replaced_run_id, None);
        assert_eq!(
            state.current_activity(),
            ServerActivity::tool_running("tool_b", "")
        );
        assert_eq!(state.current_activity().label, None);

        let t1_rep = state.start_tool(Some(" c1 ".to_string()), "tool_a", "A2");
        assert_eq!(t1_rep.replaced_run_id, Some(t1.run_id));
        assert_eq!(state.active_tool_count(), 2);
        assert_eq!(
            state.current_activity(),
            ServerActivity::tool_running("tool_a", "A2")
        );

        assert!(!state.finish_tool(sgen, t1.run_id));
        assert!(state.finish_tool(sgen, t1_rep.run_id));
        assert_eq!(
            state.current_activity(),
            ServerActivity::tool_running("tool_b", "")
        );
        assert!(state.finish_tool(sgen, t2.run_id));
        assert_eq!(state.current_activity(), ServerActivity::idle());
    }

    #[test]
    fn cancel_tools_ignores_blanks_preserves_order_and_keeps_untracked() {
        let mut state = SessionState::new(true, true);
        let t1 = state.start_tool(Some("c1".to_string()), "a", "A");
        let _untracked = state.start_tool(None, "b", "B");
        let t3 = state.start_tool(Some("c3".to_string()), "c", "C");

        let cancelled = state.cancel_tools(&[
            "".to_string(),
            "c3".to_string(),
            "missing".to_string(),
            "  ".to_string(),
            "c1".to_string(),
        ]);
        assert_eq!(cancelled, vec![t3.run_id, t1.run_id]);
        assert_eq!(state.active_tool_count(), 1);
    }

    #[test]
    fn go_away_deferral_preconditions_and_reconnect_lifecycle() {
        let mut disabled = SessionState::new(false, true);
        let disabled_gen = disabled.session_gen();
        disabled.on_resumption_update(Some("h1".to_string()), true);
        assert_eq!(disabled.on_go_away(), GoAwayDecision::ForwardToClient);
        assert!(!disabled.can_reconnect());
        assert_eq!(disabled.begin_reconnect(), None);
        assert!(!disabled.is_reconnecting());
        assert_eq!(disabled.session_gen(), disabled_gen);

        let mut mid_turn = SessionState::new(true, true);
        mid_turn.on_resumption_update(Some("valid-handle".to_string()), false);
        assert!(mid_turn.can_reconnect());
        assert_eq!(mid_turn.on_go_away(), GoAwayDecision::DeferReconnect);
        assert!(!mid_turn.should_reconnect_for_go_away());
        mid_turn.on_resumption_update(None, true);
        assert!(mid_turn.should_reconnect_for_go_away());

        let mut state = SessionState::new(true, true);
        assert_eq!(state.on_go_away(), GoAwayDecision::ForwardToClient);

        state.on_resumption_update(Some("   ".to_string()), true);
        assert!(!state.can_reconnect());

        state.on_resumption_update(Some("secret-handle-1".to_string()), true);
        assert!(state.can_reconnect());
        assert_eq!(state.on_go_away(), GoAwayDecision::DeferReconnect);
        assert!(state.should_reconnect_for_go_away());

        state.on_model_output();
        assert!(!state.should_reconnect_for_go_away());
        state.on_turn_complete();
        assert!(state.should_reconnect_for_go_away());

        state.on_interaction_status(InteractionStatus::InProgress);
        assert!(!state.should_reconnect_for_go_away());
        state.on_interaction_status(InteractionStatus::Idle);
        assert!(state.should_reconnect_for_go_away());

        let gen1 = state.session_gen();
        let t = state.start_tool(Some("c1".to_string()), "web_search", "Busy");
        assert!(!state.should_reconnect_for_go_away());
        assert!(state.finish_tool(gen1, t.run_id));
        assert!(state.should_reconnect_for_go_away());

        let t_stale = state.start_tool(Some("c2".to_string()), "web_search", "Busy2");
        let handle = state.begin_reconnect().unwrap();
        assert_eq!(handle, "secret-handle-1");
        assert_eq!(state.session_gen(), gen1 + 1);
        assert!(state.is_reconnecting());
        assert_eq!(state.active_tool_count(), 0);
        assert!(!state.can_reconnect());
        assert!(!state.should_reconnect_for_go_away());
        assert!(state.begin_reconnect().is_none());

        assert!(!state.finish_tool(gen1, t_stale.run_id));
        state.finish_reconnect();
        assert!(!state.is_reconnecting());
    }

    #[test]
    fn debug_redacts_handle_and_server_activity_serializes_cleanly() {
        let mut state = SessionState::new(true, true);
        state.on_resumption_update(Some("super-secret-resumption-token".to_string()), true);
        let dbg = format!("{state:?}");
        assert!(!dbg.contains("super-secret-resumption-token"));
        assert!(dbg.contains("[REDACTED]"));

        let idle_json = serde_json::to_value(ServerActivity::idle()).unwrap();
        assert_eq!(idle_json, serde_json::json!({ "state": "idle" }));

        let tool_json =
            serde_json::to_value(ServerActivity::tool_running("web_search", "Đang tra cứu..."))
                .unwrap();
        assert_eq!(
            tool_json,
            serde_json::json!({
                "state": "tool_running",
                "tool": "web_search",
                "label": "Đang tra cứu..."
            })
        );
    }

    #[test]
    fn pending_tool_followup_tracks_filler_turn_completion_and_go_away() {
        let mut state = SessionState::new(true, true);
        state.on_resumption_update(Some("handle-followup".to_string()), true);
        assert_eq!(state.on_go_away(), GoAwayDecision::DeferReconnect);
        assert!(!state.has_pending_tool_followup());

        // Filler speech starts while tool runs
        state.on_model_output();
        let sgen = state.session_gen();
        let t = state.start_tool(Some("c1".to_string()), "type_text", "Typing");
        assert!(state.finish_tool(sgen, t.run_id));
        state.on_tool_response_sent(true);
        assert!(state.has_pending_tool_followup());

        // Continuation audio chunks of the SAME filler turn must NOT clear pending_tool_followup
        state.on_model_output();
        assert!(state.has_pending_tool_followup());

        // Filler TurnComplete ends turn_in_progress, but follow-up is still pending
        state.on_turn_complete();
        assert!(state.has_pending_tool_followup());
        assert!(!state.should_reconnect_for_go_away());

        // New follow-up model output (false -> true transition) clears pending_tool_followup
        state.on_model_output();
        assert!(!state.has_pending_tool_followup());
        state.on_turn_complete();
        assert!(state.should_reconnect_for_go_away());

        // Silent tool response does NOT set pending_tool_followup
        state.on_model_output();
        state.on_tool_response_sent(false);
        assert!(!state.has_pending_tool_followup());
        state.on_turn_complete();
        assert!(state.should_reconnect_for_go_away());
    }

    #[test]
    fn blocking_tool_response_without_turn_in_progress_defers_go_away() {
        let mut state = SessionState::new(true, true);
        state.on_resumption_update(Some("handle-blocking".to_string()), true);
        assert_eq!(state.on_go_away(), GoAwayDecision::DeferReconnect);

        // turn_in_progress is false while a BLOCKING tool executes
        let sgen = state.session_gen();
        let t = state.start_tool(Some("b1".to_string()), "click_screen", "Clicking");
        assert!(state.finish_tool(sgen, t.run_id));
        state.on_tool_response_sent(true);
        assert!(state.has_pending_tool_followup());
        assert!(!state.should_reconnect_for_go_away());

        // Reconnect waits until model emits its follow-up output and completes the turn
        state.on_model_output();
        assert!(!state.has_pending_tool_followup());
        assert!(!state.should_reconnect_for_go_away());

        state.on_turn_complete();
        assert!(state.should_reconnect_for_go_away());
    }

    #[test]
    fn awaiting_greeting_and_periodic_video_busy_states() {
        let mut state = SessionState::new(true, true);
        state.on_resumption_update(Some("handle-greeting".to_string()), true);
        assert_eq!(state.on_go_away(), GoAwayDecision::DeferReconnect);
        assert!(!state.is_busy_for_periodic_video());
        assert!(state.should_reconnect_for_go_away());

        // awaiting_greeting blocks periodic video and defers go_away reconnect
        state.on_greeting_sent();
        assert!(state.is_busy_for_periodic_video());
        assert!(!state.should_reconnect_for_go_away());
        assert!(format!("{state:?}").contains("awaiting_greeting: true"));

        // clear_awaiting_greeting clears it directly
        state.clear_awaiting_greeting();
        assert!(!state.is_busy_for_periodic_video());
        assert!(state.should_reconnect_for_go_away());

        // on_model_output clears awaiting_greeting and sets turn_in_progress
        state.on_greeting_sent();
        state.on_model_output();
        assert!(state.is_busy_for_periodic_video());
        state.on_turn_complete();
        assert!(!state.is_busy_for_periodic_video());
        assert!(state.should_reconnect_for_go_away());

        // on_turn_complete clears awaiting_greeting
        state.on_greeting_sent();
        state.on_turn_complete();
        assert!(!state.is_busy_for_periodic_video());

        // on_interrupted clears awaiting_greeting
        state.on_greeting_sent();
        state.on_interrupted();
        assert!(!state.is_busy_for_periodic_video());

        // interaction_in_progress blocks periodic video
        state.on_interaction_status(InteractionStatus::InProgress);
        assert!(state.is_busy_for_periodic_video());
        state.on_interaction_status(InteractionStatus::Idle);
        assert!(!state.is_busy_for_periodic_video());

        // active_tools and pending_tool_followup block periodic video
        let sgen = state.session_gen();
        let t = state.start_tool(Some("c1".to_string()), "click_screen", "Clicking");
        assert!(state.is_busy_for_periodic_video());
        assert!(state.finish_tool(sgen, t.run_id));
        state.on_tool_response_sent(true);
        assert!(state.is_busy_for_periodic_video());
        state.on_interrupted();
        assert!(!state.is_busy_for_periodic_video());

        // begin_reconnect clears awaiting_greeting and sets reconnecting
        state.on_greeting_sent();
        assert!(state.begin_reconnect().is_some());
        assert!(state.is_busy_for_periodic_video());
        state.finish_reconnect();
        assert!(!state.is_busy_for_periodic_video());
    }
}
