package com.gehihiwibu.android.service

import android.content.Context
import com.gehihiwibu.android.accessibility.AgentAccessibilityService
import com.gehihiwibu.android.bridge.HostRequestDispatcher
import com.gehihiwibu.android.bridge.NativeBridge
import com.gehihiwibu.android.config.AgentConfig
import com.gehihiwibu.android.system.AndroidSystemController
import com.gehihiwibu.android.vlm.LiteRtVlmGrounder
import com.gehihiwibu.android.vlm.VlmModelManager
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update

object AgentRuntimeHub {
    private val _state = MutableStateFlow(AgentSessionUiState())
    val state: StateFlow<AgentSessionUiState> = _state.asStateFlow()

    private val lifecycleLock = Any()

    @Volatile
    private var initialized: Boolean = false

    @Volatile
    private var dispatcher: HostRequestDispatcher? = null

    @Volatile
    private var vlmGrounder: LiteRtVlmGrounder? = null

    @Volatile
    private var overlayVisibilityHook: ((Boolean) -> Unit)? = null

    fun attachOverlayVisibilityHook(hook: ((Boolean) -> Unit)?) {
        overlayVisibilityHook = hook
    }

    @Synchronized
    fun ensureInitialized(appContext: Context): Boolean {
        if (initialized) {
            return true
        }
        if (!NativeBridge.ensureLoaded()) {
            return false
        }

        val ctx = appContext.applicationContext
        val grounder = LiteRtVlmGrounder(ctx)
        val bridgeDispatcher = HostRequestDispatcher(
            accessibilityProvider = { AgentAccessibilityService.instance },
            systemActions = AndroidSystemController(ctx),
            onSnapshotOverlayVisibility = { hidden -> overlayVisibilityHook?.invoke(hidden) },
            localVlmGrounder = grounder,
            onEvent = { onNativeEvent(it) }
        )

        val ok = NativeBridge.nativeInit(ctx, bridgeDispatcher)
        if (ok) {
            vlmGrounder = grounder
            dispatcher = bridgeDispatcher
            initialized = true
        }
        return ok
    }

    fun startSession(appContext: Context, config: AgentConfig): Result<Unit> =
        synchronized(lifecycleLock) {
            val validationErrors = config.validate()
            if (validationErrors.isNotEmpty()) {
                val message = validationErrors.joinToString("\n")
                reportError(message)
                return Result.failure(IllegalArgumentException(message))
            }

            if (config.enableLocalVlm && VlmModelManager(appContext).resolveActiveModelFile() == null) {
                val message = "Đã bật VLM On-device nhưng chưa tải hoặc nhập model .litertlm."
                reportError(message)
                return Result.failure(IllegalStateException(message))
            }

            if (!ensureInitialized(appContext.applicationContext)) {
                val message = "Không thể khởi tạo cầu nối native (libandroid_bridge.so)."
                reportError(message)
                return Result.failure(IllegalStateException(message))
            }

            _state.update {
                it.copy(
                    phase = SessionPhase.STARTING,
                    statusText = "Đang kết nối trợ lý...",
                    activityState = "idle",
                    activeTool = null,
                    playing = false,
                    micMuted = false,
                    screenActive = true,
                    lastError = null
                )
            }

            val error = NativeBridge.nativeStartSession(config.toSessionConfigJson())
            if (error.isNotEmpty()) {
                reportError(error)
                return Result.failure(IllegalStateException(error))
            }
            Result.success(Unit)
        }

    fun stopSession() = synchronized(lifecycleLock) {
        vlmGrounder?.cancelActiveInference()
        if (initialized) {
            NativeBridge.nativeStopSession()
        }
        vlmGrounder?.unload()
        _state.update {
            it.copy(
                phase = SessionPhase.IDLE,
                statusText = "Đã dừng.",
                activityState = "idle",
                activeTool = null,
                playing = false,
                lastError = null
            )
        }
    }

    fun setMicMuted(muted: Boolean): Result<Unit> {
        if (!initialized) {
            return Result.failure(IllegalStateException("Trợ lý chưa được khởi tạo."))
        }
        val error = NativeBridge.nativeSetMicMuted(muted)
        if (error.isNotEmpty()) {
            return Result.failure(IllegalStateException(error))
        }
        _state.update { it.copy(micMuted = muted) }
        return Result.success(Unit)
    }

    fun setScreenActive(active: Boolean): Result<Unit> {
        if (!initialized) {
            return Result.failure(IllegalStateException("Trợ lý chưa được khởi tạo."))
        }
        val error = NativeBridge.nativeSetScreenActive(active)
        if (error.isNotEmpty()) {
            return Result.failure(IllegalStateException(error))
        }
        _state.update { it.copy(screenActive = active) }
        return Result.success(Unit)
    }

    fun cancelActiveTools(): Result<Unit> {
        if (!initialized) {
            return Result.failure(IllegalStateException("Trợ lý chưa được khởi tạo."))
        }
        vlmGrounder?.cancelActiveInference()
        val error = NativeBridge.nativeCancelActiveTools()
        if (error.isNotEmpty()) {
            return Result.failure(IllegalStateException(error))
        }
        return Result.success(Unit)
    }

    fun sendVideoFrame(mimeType: String, data: ByteArray): Boolean {
        if (!initialized || _state.value.phase != SessionPhase.RUNNING) {
            return false
        }
        return NativeBridge.nativeSendVideoFrame(mimeType, data)
    }

    fun resetErrorIfIdle() {
        _state.update { current ->
            if (current.phase == SessionPhase.ERROR) {
                current.copy(
                    phase = SessionPhase.IDLE,
                    statusText = "Chưa hoạt động",
                    lastError = null
                )
            } else {
                current
            }
        }
    }

    fun reportError(message: String) {
        _state.update {
            it.copy(
                phase = SessionPhase.ERROR,
                statusText = message,
                lastError = message,
                activityState = "idle",
                activeTool = null,
                playing = false
            )
        }
    }

    private fun onNativeEvent(eventJson: String) {
        val event = parseBridgeEvent(eventJson) ?: return
        _state.update { current -> reduceSessionState(current, event) }
    }
}
