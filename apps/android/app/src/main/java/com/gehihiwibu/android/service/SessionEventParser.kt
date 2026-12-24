package com.gehihiwibu.android.service

import org.json.JSONObject

enum class SessionPhase {
    IDLE,
    STARTING,
    RUNNING,
    ERROR
}

data class AgentSessionUiState(
    val phase: SessionPhase = SessionPhase.IDLE,
    val statusText: String = "Chưa hoạt động",
    val activityState: String = "idle",
    val activeTool: String? = null,
    val model: String? = null,
    val voice: String? = null,
    val playing: Boolean = false,
    val micMuted: Boolean = false,
    val screenActive: Boolean = true,
    val lastError: String? = null
)

sealed class AgentBridgeEvent {
    data class Ready(
        val model: String,
        val voice: String,
        val webSearchEnabled: Boolean
    ) : AgentBridgeEvent()

    data class Activity(
        val state: String,
        val label: String,
        val tool: String?
    ) : AgentBridgeEvent()

    data class ToolError(
        val tool: String,
        val message: String
    ) : AgentBridgeEvent()

    data class PlaybackState(val playing: Boolean) : AgentBridgeEvent()

    data class BargeIn(val active: Boolean) : AgentBridgeEvent()

    data object Interrupted : AgentBridgeEvent()

    data object TurnComplete : AgentBridgeEvent()

    data class GoAway(val timeLeft: String?) : AgentBridgeEvent()

    data class Error(val message: String) : AgentBridgeEvent()

    data object Stopped : AgentBridgeEvent()

    data class Unknown(val rawType: String) : AgentBridgeEvent()
}

fun parseBridgeEvent(eventJson: String): AgentBridgeEvent? {
    return try {
        val obj = JSONObject(eventJson)
        val type = obj.optString("type", "").trim()
        if (type.isEmpty()) {
            return null
        }

        when (type) {
            "ready" -> AgentBridgeEvent.Ready(
                model = obj.optString("model", ""),
                voice = obj.optString("voice", ""),
                webSearchEnabled = obj.optBoolean("web_search_enabled", false)
            )

            "activity" -> AgentBridgeEvent.Activity(
                state = obj.optString("state", "idle"),
                label = obj.optString("label", ""),
                tool = obj.optNullableString("tool")
            )

            "tool_error" -> AgentBridgeEvent.ToolError(
                tool = obj.optString("tool", ""),
                message = obj.optString("message", "")
            )

            "playback_state" -> AgentBridgeEvent.PlaybackState(
                playing = obj.optBoolean("playing", false)
            )

            "barge_in" -> AgentBridgeEvent.BargeIn(
                active = obj.optBoolean("active", false)
            )

            "interrupted" -> AgentBridgeEvent.Interrupted

            "turn_complete" -> AgentBridgeEvent.TurnComplete

            "go_away" -> AgentBridgeEvent.GoAway(
                timeLeft = obj.optNullableString("time_left")
            )

            "error" -> AgentBridgeEvent.Error(
                message = obj.optString("message", "")
            )

            "stopped" -> AgentBridgeEvent.Stopped

            else -> AgentBridgeEvent.Unknown(type)
        }
    } catch (_: Throwable) {
        null
    }
}

fun reduceSessionState(
    current: AgentSessionUiState,
    event: AgentBridgeEvent
): AgentSessionUiState {
    return when (event) {
        is AgentBridgeEvent.Ready -> current.copy(
            phase = SessionPhase.RUNNING,
            statusText = "Đang lắng nghe...",
            lastError = null,
            model = event.model,
            voice = event.voice
        )

        is AgentBridgeEvent.Activity -> {
            val nextStatus = event.label.trim().ifEmpty {
                when (event.state) {
                    "reconnecting" -> "Đang kết nối lại..."
                    "thinking" -> "Đang suy nghĩ..."
                    "tool_running" -> "Đang thực hiện thao tác..."
                    "idle" -> "Đang lắng nghe..."
                    else -> current.statusText
                }
            }
            current.copy(
                activityState = event.state,
                activeTool = event.tool,
                statusText = nextStatus
            )
        }

        is AgentBridgeEvent.PlaybackState -> current.copy(
            playing = event.playing,
            statusText = if (current.activityState == "idle") {
                if (event.playing) "Đang nói..." else "Đang lắng nghe..."
            } else {
                current.statusText
            }
        )

        is AgentBridgeEvent.ToolError -> current.copy(
            lastError = event.message
        )

        is AgentBridgeEvent.Error -> current.copy(
            lastError = event.message,
            statusText = event.message,
            phase = SessionPhase.ERROR
        )

        AgentBridgeEvent.Stopped -> {
            val nextPhase = if (current.lastError != null && current.phase == SessionPhase.ERROR) {
                SessionPhase.ERROR
            } else {
                SessionPhase.IDLE
            }
            current.copy(
                phase = nextPhase,
                activityState = "idle",
                activeTool = null,
                playing = false,
                lastError = if (nextPhase == SessionPhase.ERROR) current.lastError else null,
                statusText = if (nextPhase == SessionPhase.ERROR) {
                    current.lastError ?: "Đã dừng."
                } else {
                    "Đã dừng."
                }
            )
        }

        AgentBridgeEvent.Interrupted -> current.copy(playing = false)

        is AgentBridgeEvent.BargeIn,
        AgentBridgeEvent.TurnComplete,
        is AgentBridgeEvent.GoAway,
        is AgentBridgeEvent.Unknown -> current
    }
}

private fun JSONObject.optNullableString(key: String): String? =
    if (!has(key) || isNull(key)) null else optString(key)
