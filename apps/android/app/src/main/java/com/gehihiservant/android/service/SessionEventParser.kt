package com.gehihiservant.android.service

import com.gehihiservant.android.uniffi.AndroidBridgeEvent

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

/**
 * Pure reducer mapping typed UniFFI [AndroidBridgeEvent]s (whose UI status text/priority
 * is computed once inside Rust's `live_session::SessionUiState`) into [AgentSessionUiState].
 */
fun reduceSessionState(
    current: AgentSessionUiState,
    event: AndroidBridgeEvent
): AgentSessionUiState {
    return when (event) {
        is AndroidBridgeEvent.Ready -> current.copy(
            phase = SessionPhase.RUNNING,
            statusText = "Đang lắng nghe...",
            lastError = null,
            model = event.model,
            voice = event.voice
        )

        is AndroidBridgeEvent.UiStateChanged -> {
            val ui = event.ui
            val nextPhase = when (ui.phase) {
                "starting" -> SessionPhase.STARTING
                "running", "stopping" -> SessionPhase.RUNNING
                else -> if (current.lastError != null && current.phase == SessionPhase.ERROR) {
                    SessionPhase.ERROR
                } else {
                    SessionPhase.IDLE
                }
            }
            val nextStatus = if (nextPhase == SessionPhase.ERROR) {
                current.lastError ?: ui.statusText
            } else {
                ui.statusText
            }
            current.copy(
                phase = nextPhase,
                statusText = nextStatus,
                activityState = ui.activityState,
                activeTool = ui.activeTool,
                playing = ui.playing,
                micMuted = ui.micMuted,
                screenActive = ui.screenActive
            )
        }

        is AndroidBridgeEvent.ToolError -> current.copy(
            lastError = event.message
        )

        is AndroidBridgeEvent.Error -> current.copy(
            lastError = event.message,
            statusText = event.message,
            phase = SessionPhase.ERROR
        )

        is AndroidBridgeEvent.Stopped -> {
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

        is AndroidBridgeEvent.GoAway -> current
    }
}
