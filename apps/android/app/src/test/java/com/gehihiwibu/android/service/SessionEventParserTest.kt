package com.gehihiwibu.android.service

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class SessionEventParserTest {

    @Test
    fun parseBridgeEvent_handlesAllKnownTypes() {
        assertEquals(
            AgentBridgeEvent.Ready("gemini-4-live", "Aoede", true),
            parseBridgeEvent(
                """{"type":"ready","model":"gemini-4-live","voice":"Aoede","web_search_enabled":true}"""
            )
        )
        assertEquals(
            AgentBridgeEvent.Activity("tool_running", "Opening app", "device_control"),
            parseBridgeEvent(
                """{"type":"activity","state":"tool_running","label":"Opening app","tool":"device_control"}"""
            )
        )
        assertEquals(
            AgentBridgeEvent.Activity("idle", "", null),
            parseBridgeEvent("""{"type":"activity","state":"idle","label":"","tool":null}""")
        )
        assertEquals(
            AgentBridgeEvent.ToolError("click_screen", "target missing"),
            parseBridgeEvent("""{"type":"tool_error","tool":"click_screen","message":"target missing"}""")
        )
        assertEquals(
            AgentBridgeEvent.PlaybackState(true),
            parseBridgeEvent("""{"type":"playback_state","playing":true}""")
        )
        assertEquals(
            AgentBridgeEvent.BargeIn(false),
            parseBridgeEvent("""{"type":"barge_in","active":false}""")
        )
        assertEquals(AgentBridgeEvent.Interrupted, parseBridgeEvent("""{"type":"interrupted"}"""))
        assertEquals(AgentBridgeEvent.TurnComplete, parseBridgeEvent("""{"type":"turn_complete"}"""))
        assertEquals(
            AgentBridgeEvent.GoAway("10s"),
            parseBridgeEvent("""{"type":"go_away","time_left":"10s"}""")
        )
        assertEquals(
            AgentBridgeEvent.GoAway(null),
            parseBridgeEvent("""{"type":"go_away","time_left":null}""")
        )
        assertEquals(
            AgentBridgeEvent.Error("socket closed"),
            parseBridgeEvent("""{"type":"error","message":"socket closed"}""")
        )
        assertEquals(AgentBridgeEvent.Stopped, parseBridgeEvent("""{"type":"stopped"}"""))
        assertEquals(
            AgentBridgeEvent.Unknown("future_event"),
            parseBridgeEvent("""{"type":"future_event","payload":123}""")
        )
    }

    @Test
    fun parseBridgeEvent_rejectsMalformedOrMissingType() {
        assertNull(parseBridgeEvent(""))
        assertNull(parseBridgeEvent("not json"))
        assertNull(parseBridgeEvent("""{"state":"idle"}"""))
        assertNull(parseBridgeEvent("""{"type":"   "}"""))
    }

    @Test
    fun reduceSessionState_fullLifecycleWithError() {
        var state = AgentSessionUiState(
            phase = SessionPhase.STARTING,
            statusText = "Đang kết nối trợ lý..."
        )

        state = reduceSessionState(state, AgentBridgeEvent.Ready("gemini-4-live", "Aoede", true))
        assertEquals(SessionPhase.RUNNING, state.phase)
        assertEquals("Đang lắng nghe...", state.statusText)
        assertEquals("gemini-4-live", state.model)
        assertEquals("Aoede", state.voice)
        assertNull(state.lastError)

        state = reduceSessionState(state, AgentBridgeEvent.Activity("thinking", "", null))
        assertEquals("thinking", state.activityState)
        assertEquals("Đang suy nghĩ...", state.statusText)

        state = reduceSessionState(
            state,
            AgentBridgeEvent.Activity("tool_running", "Mở Cài đặt", "device_control")
        )
        assertEquals("tool_running", state.activityState)
        assertEquals("device_control", state.activeTool)
        assertEquals("Mở Cài đặt", state.statusText)

        state = reduceSessionState(state, AgentBridgeEvent.Activity("tool_running", "  ", "tap"))
        assertEquals("Đang thực hiện thao tác...", state.statusText)
        assertEquals("tap", state.activeTool)

        state = reduceSessionState(state, AgentBridgeEvent.Activity("reconnecting", "", null))
        assertEquals("Đang kết nối lại...", state.statusText)

        state = reduceSessionState(state, AgentBridgeEvent.Activity("idle", "", null))
        assertEquals("idle", state.activityState)
        assertNull(state.activeTool)
        assertEquals("Đang lắng nghe...", state.statusText)

        state = reduceSessionState(state, AgentBridgeEvent.PlaybackState(true))
        assertTrue(state.playing)
        assertEquals("Đang nói...", state.statusText)

        state = reduceSessionState(state, AgentBridgeEvent.Interrupted)
        assertFalse(state.playing)

        state = reduceSessionState(state, AgentBridgeEvent.PlaybackState(false))
        assertFalse(state.playing)
        assertEquals("Đang lắng nghe...", state.statusText)

        state = reduceSessionState(state, AgentBridgeEvent.BargeIn(true))
        state = reduceSessionState(state, AgentBridgeEvent.TurnComplete)
        state = reduceSessionState(state, AgentBridgeEvent.GoAway("5s"))
        state = reduceSessionState(state, AgentBridgeEvent.Unknown("extra"))
        assertEquals(SessionPhase.RUNNING, state.phase)

        state = reduceSessionState(state, AgentBridgeEvent.ToolError("tap", "Chưa bật trợ năng"))
        assertEquals("Chưa bật trợ năng", state.lastError)
        assertEquals(SessionPhase.RUNNING, state.phase)

        state = reduceSessionState(state, AgentBridgeEvent.Error("Mất kết nối mạng"))
        assertEquals(SessionPhase.ERROR, state.phase)
        assertEquals("Mất kết nối mạng", state.lastError)
        assertEquals("Mất kết nối mạng", state.statusText)

        state = reduceSessionState(state, AgentBridgeEvent.Stopped)
        assertEquals(SessionPhase.ERROR, state.phase)
        assertEquals("idle", state.activityState)
        assertNull(state.activeTool)
        assertFalse(state.playing)
        assertEquals("Mất kết nối mạng", state.statusText)
    }

    @Test
    fun reduceSessionState_cleanStopReturnsIdle() {
        val running = AgentSessionUiState(
            phase = SessionPhase.RUNNING,
            statusText = "Đang nói...",
            activityState = "tool_running",
            activeTool = "device_open_app",
            playing = true,
            lastError = null
        )

        val stopped = reduceSessionState(running, AgentBridgeEvent.Stopped)
        assertEquals(SessionPhase.IDLE, stopped.phase)
        assertEquals("idle", stopped.activityState)
        assertNull(stopped.activeTool)
        assertFalse(stopped.playing)
        assertEquals("Đã dừng.", stopped.statusText)
    }

    @Test
    fun reduceSessionState_toolErrorFollowedByCleanStopResetsToIdle() {
        var state = AgentSessionUiState(
            phase = SessionPhase.RUNNING,
            statusText = "Đang lắng nghe...",
            activityState = "tool_running",
            activeTool = "tap"
        )

        state = reduceSessionState(state, AgentBridgeEvent.ToolError("tap", "Chưa bật trợ năng"))
        assertEquals(SessionPhase.RUNNING, state.phase)
        assertEquals("Chưa bật trợ năng", state.lastError)

        val stopped = reduceSessionState(state, AgentBridgeEvent.Stopped)
        assertEquals(SessionPhase.IDLE, stopped.phase)
        assertEquals("idle", stopped.activityState)
        assertNull(stopped.activeTool)
        assertFalse(stopped.playing)
        assertNull(stopped.lastError)
        assertEquals("Đã dừng.", stopped.statusText)
    }

    @Test
    fun reduceSessionState_playbackDoesNotOverrideNonIdleStatus() {
        val toolRunning = AgentSessionUiState(
            phase = SessionPhase.RUNNING,
            statusText = "Đang thực hiện thao tác...",
            activityState = "tool_running",
            playing = false
        )

        val updated = reduceSessionState(toolRunning, AgentBridgeEvent.PlaybackState(true))
        assertTrue(updated.playing)
        assertEquals("Đang thực hiện thao tác...", updated.statusText)
    }
}
