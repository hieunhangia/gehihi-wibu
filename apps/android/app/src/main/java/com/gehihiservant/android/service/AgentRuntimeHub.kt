package com.gehihiservant.android.service

import android.content.Context
import com.gehihiservant.android.accessibility.AgentAccessibilityService
import com.gehihiservant.android.bridge.HostRequestDispatcher
import com.gehihiservant.android.bridge.NativeBridge
import com.gehihiservant.android.config.AgentConfig
import com.gehihiservant.android.system.AndroidSystemController
import com.gehihiservant.android.uniffi.AndroidBridgeEvent
import com.gehihiservant.android.uniffi.AndroidRuntime
import com.gehihiservant.android.vlm.LiteRtVlmGrounder
import com.gehihiservant.android.vlm.VlmModelManager
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update

object AgentRuntimeHub {
    private val _state = MutableStateFlow(AgentSessionUiState())
    val state: StateFlow<AgentSessionUiState> = _state.asStateFlow()

    private val lifecycleLock = Any()

    @Volatile
    private var runtime: AndroidRuntime? = null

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
        if (runtime != null) {
            return true
        }
        if (!NativeBridge.ensureLoaded()) {
            return false
        }

        val ctx = appContext.applicationContext
        if (!NativeBridge.nativeInitAndroidContext(ctx)) {
            return false
        }

        return try {
            val grounder = LiteRtVlmGrounder(ctx)
            val bridgeDispatcher = HostRequestDispatcher(
                accessibilityProvider = { AgentAccessibilityService.instance },
                systemActions = AndroidSystemController(ctx),
                onSnapshotOverlayVisibility = { hidden -> overlayVisibilityHook?.invoke(hidden) },
                localVlmGrounder = grounder,
                onBridgeEvent = { onNativeEvent(it) }
            )
            val created = AndroidRuntime(bridgeDispatcher)
            vlmGrounder = grounder
            dispatcher = bridgeDispatcher
            runtime = created
            true
        } catch (_: Throwable) {
            false
        }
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

            val rt = runtime ?: run {
                val message = "Runtime chưa sẵn sàng."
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

            try {
                rt.startSession(config.toBridgeConfig())
                Result.success(Unit)
            } catch (t: Throwable) {
                val msg = t.message?.takeIf { it.isNotBlank() } ?: t.javaClass.simpleName
                reportError(msg)
                Result.failure(t)
            }
        }

    fun stopSession(preserveErrorState: Boolean = false) = synchronized(lifecycleLock) {
        vlmGrounder?.cancelActiveInference()
        runtime?.stopSession()
        vlmGrounder?.unload()
        if (!preserveErrorState) {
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
    }

    fun setMicMuted(muted: Boolean): Result<Unit> {
        val rt = runtime ?: return Result.failure(IllegalStateException("Trợ lý chưa được khởi tạo."))
        return try {
            rt.setMicMuted(muted)
            _state.update { it.copy(micMuted = muted) }
            Result.success(Unit)
        } catch (t: Throwable) {
            Result.failure(t)
        }
    }

    fun setScreenActive(active: Boolean): Result<Unit> {
        val rt = runtime ?: return Result.failure(IllegalStateException("Trợ lý chưa được khởi tạo."))
        return try {
            rt.setScreenActive(active)
            _state.update { it.copy(screenActive = active) }
            Result.success(Unit)
        } catch (t: Throwable) {
            Result.failure(t)
        }
    }

    fun cancelActiveTools(): Result<Unit> {
        val rt = runtime ?: return Result.failure(IllegalStateException("Trợ lý chưa được khởi tạo."))
        return try {
            vlmGrounder?.cancelActiveInference()
            rt.cancelActiveTools()
            Result.success(Unit)
        } catch (t: Throwable) {
            Result.failure(t)
        }
    }

    fun sendVideoFrame(mimeType: String, data: ByteArray): Boolean {
        val rt = runtime ?: return false
        if (_state.value.phase != SessionPhase.RUNNING) {
            return false
        }
        return try {
            rt.sendVideoFrame(mimeType, data)
        } catch (_: Throwable) {
            false
        }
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

    private fun onNativeEvent(event: AndroidBridgeEvent) {
        _state.update { current -> reduceSessionState(current, event) }
    }
}
