package com.gehihiservant.android.vlm

import android.content.Context
import android.os.SystemClock
import android.util.Log
import com.google.ai.edge.litertlm.Backend
import com.google.ai.edge.litertlm.Content
import com.google.ai.edge.litertlm.Contents
import com.google.ai.edge.litertlm.Conversation
import com.google.ai.edge.litertlm.ConversationConfig
import com.google.ai.edge.litertlm.Engine
import com.google.ai.edge.litertlm.EngineConfig
import com.google.ai.edge.litertlm.LiteRtLmJniException
import com.google.ai.edge.litertlm.Message
import com.google.ai.edge.litertlm.ModelInfo
import com.google.ai.edge.litertlm.ResponseFormat
import com.google.ai.edge.litertlm.SamplerConfig
import com.google.ai.edge.litertlm.SpeculativeDecodingConfig
import com.google.ai.edge.litertlm.SpeculativeDecodingMode
import com.google.ai.edge.litertlm.ThinkingConfig
import java.io.File
import java.util.concurrent.Executors
import java.util.concurrent.ScheduledFuture
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicReference

class LiteRtVlmGrounder(
    context: Context,
    private val modelManager: VlmModelManager = VlmModelManager(context.applicationContext)
) : LocalVlmGrounder {

    private val appContext = context.applicationContext
    private val engineLock = Any()

    private val idleScheduler = Executors.newSingleThreadScheduledExecutor { runnable ->
        Thread(runnable, "LiteRtVlmIdleUnload").apply {
            isDaemon = true
        }
    }

    private val activeConversation = AtomicReference<Conversation?>(null)
    private val inferenceCancelled = AtomicBoolean(false)

    private var engine: Engine? = null
    private var loadedModelPath: String? = null
    private var loadedRequestedBackend: LocalVlmBackend? = null
    private var idleUnloadFuture: ScheduledFuture<*>? = null

    override fun groundScreen(
        target: String,
        context: String?,
        imageBytes: ByteArray,
        mimeType: String,
        width: Int,
        height: Int
    ): VlmGroundingResult {
        val preferredBackend = modelManager.getPreferredBackend()
        val modelFile = modelManager.resolveActiveModelFile()
            ?: throw IllegalStateException(
                "Chưa có model VLM on-device (.litertlm). Hãy tải hoặc nhập model trước."
            )

        validateImageHeader(imageBytes)
        val prompt = GemmaGroundingParser.buildGroundingPrompt(target, context)
        val startMs = SystemClock.elapsedRealtime()

        val message = synchronized(engineLock) {
            inferenceCancelled.set(false)
            cancelIdleTimerLocked()
            try {
                val activeEngine = ensureEngineLocked(modelFile, preferredBackend)
                if (inferenceCancelled.get()) {
                    throw IllegalStateException(ERR_CANCELLED)
                }
                val result = try {
                    runSingleInference(activeEngine, imageBytes, prompt, constrained = true)
                } catch (t: LiteRtLmJniException) {
                    if (inferenceCancelled.get()) throw IllegalStateException(ERR_CANCELLED, t)
                    Log.w(TAG, "Constrained JSON decoding failed; retrying unconstrained.", t)
                    runSingleInference(activeEngine, imageBytes, prompt, constrained = false)
                } catch (t: IllegalArgumentException) {
                    if (inferenceCancelled.get()) throw IllegalStateException(ERR_CANCELLED, t)
                    Log.w(TAG, "Constrained JSON config rejected; retrying unconstrained.", t)
                    runSingleInference(activeEngine, imageBytes, prompt, constrained = false)
                }
                if (inferenceCancelled.get()) {
                    throw IllegalStateException(ERR_CANCELLED)
                }
                result
            } finally {
                scheduleIdleUnloadLocked()
            }
        }

        val elapsedMs = SystemClock.elapsedRealtime() - startMs
        val rawResponse = extractText(message)
        Log.d(
            TAG,
            "groundScreen target='$target' size=${width}x${height} imgBytes=${imageBytes.size} " +
                "latencyMs=$elapsedMs finishReason=${message.finishReason} " +
                "channels=${message.channels.keys} textLen=${rawResponse.length}"
        )

        return when (
            val outcome = GemmaGroundingParser.parseGroundingResponse(
                raw = rawResponse,
                target = target,
                imageWidth = width,
                imageHeight = height
            )
        ) {
            is GroundingParseOutcome.Found -> VlmGroundingResult.Found(outcome.x, outcome.y, rawResponse)
            is GroundingParseOutcome.NotFound -> VlmGroundingResult.NotFound(rawResponse)
            GroundingParseOutcome.Unparseable -> {
                val preview = rawResponse.replace('\n', ' ').take(PREVIEW_MAX_CHARS)
                Log.w(
                    TAG,
                    "Unparseable VLM response for '$target' " +
                        "(finishReason=${message.finishReason}, channels=${message.channels.keys}): '$preview'"
                )
                throw IllegalStateException(
                    "VLM trả về phản hồi không hợp lệ cho '$target' " +
                        "(finishReason=${message.finishReason ?: "unknown"}): '$preview'"
                )
            }
        }
    }

    override fun cancelActiveInference() {
        inferenceCancelled.set(true)
        activeConversation.get()?.let { conversation ->
            runCatching { conversation.cancelProcess() }.onFailure { t ->
                Log.w(TAG, "Failed to cancel active LiteRT-LM conversation.", t)
            }
        }
    }

    override fun unload() {
        cancelActiveInference()
        synchronized(engineLock) {
            cancelIdleTimerLocked()
            closeEngineLocked()
        }
    }

    private fun runSingleInference(
        activeEngine: Engine,
        imageBytes: ByteArray,
        prompt: String,
        constrained: Boolean
    ): Message {
        val conversationConfig = ConversationConfig(
            samplerConfig = SamplerConfig(
                topK = 1,
                topP = 1.0,
                temperature = 0.0
            ),
            extraContext = NO_THINKING_CONTEXT,
            maxOutputToken = DEFAULT_MAX_OUTPUT_TOKENS,
            thinkingConfig = NO_THINKING_CONFIG,
            enableResponseFormat = constrained
        )
        return activeEngine.createConversation(conversationConfig).use { conversation ->
            activeConversation.set(conversation)
            try {
                conversation.sendMessage(
                    contents = Contents.of(
                        Content.ImageBytes(imageBytes),
                        Content.Text(prompt)
                    ),
                    extraContext = NO_THINKING_CONTEXT,
                    maxOutputToken = DEFAULT_MAX_OUTPUT_TOKENS,
                    thinkingConfig = NO_THINKING_CONFIG,
                    responseFormat = if (constrained) GROUNDING_RESPONSE_FORMAT else null
                )
            } finally {
                activeConversation.compareAndSet(conversation, null)
            }
        }
    }

    private fun validateImageHeader(imageBytes: ByteArray) {
        if (imageBytes.size < 4) {
            throw IllegalArgumentException(
                "Dữ liệu ảnh đầu vào quá nhỏ hoặc rỗng (${imageBytes.size} bytes)."
            )
        }
        val isJpeg = imageBytes[0] == 0xFF.toByte() &&
            imageBytes[1] == 0xD8.toByte() &&
            imageBytes[2] == 0xFF.toByte()
        val isPng = imageBytes[0] == 0x89.toByte() &&
            imageBytes[1] == 0x50.toByte() &&
            imageBytes[2] == 0x4E.toByte() &&
            imageBytes[3] == 0x47.toByte()
        if (!isJpeg && !isPng) {
            throw IllegalArgumentException(
                "Định dạng ảnh không được hỗ trợ (${imageBytes.size} bytes); cần JPEG hoặc PNG."
            )
        }
    }

    private fun ensureEngineLocked(modelFile: File, preferredBackend: LocalVlmBackend): Engine {
        val path = modelFile.absolutePath
        val existing = engine
        if (existing != null && loadedModelPath == path && loadedRequestedBackend == preferredBackend) {
            return existing
        }

        closeEngineLocked()

        val supportsVision = ModelInfo.from(path).use { info ->
            info.inputModalities().vision
        }
        if (!supportsVision) {
            throw IllegalStateException(
                "Model '${modelFile.name}' không hỗ trợ đầu vào hình ảnh (vision). Hãy chọn model Gemma 4 hỗ trợ vision."
            )
        }

        val cacheDir = appContext.cacheDir.absolutePath
        val plans = backendFallbackChain(preferredBackend)
        var lastError: Throwable? = null
        var created: Engine? = null
        for ((index, plan) in plans.withIndex()) {
            try {
                created = createAndInitEngine(path, cacheDir, plan)
                Log.i(TAG, "Initialized LiteRT-LM engine with backend plan '${plan.label}' (requested=${preferredBackend.wireName}).")
                break
            } catch (t: Throwable) {
                lastError = t
                if (index < plans.lastIndex) {
                    Log.w(
                        TAG,
                        "LiteRT-LM backend plan '${plan.label}' failed; falling back to '${plans[index + 1].label}'.",
                        t
                    )
                }
            }
        }
        val initialized = created ?: throw (lastError ?: IllegalStateException("Không thể khởi tạo LiteRT-LM engine."))

        engine = initialized
        loadedModelPath = path
        loadedRequestedBackend = preferredBackend
        return initialized
    }

    private data class BackendPlan(
        val label: String,
        val textBackend: () -> Backend,
        val visionBackend: () -> Backend
    )

    private fun backendFallbackChain(preferredBackend: LocalVlmBackend): List<BackendPlan> =
        when (preferredBackend) {
            LocalVlmBackend.AUTO -> listOf(
                BackendPlan("CPU+GPU-vision", { Backend.CPU() }, { Backend.GPU() }),
                BackendPlan("CPU+CPU", { Backend.CPU() }, { Backend.CPU() })
            )
            LocalVlmBackend.GPU -> listOf(
                BackendPlan("GPU+GPU", { Backend.GPU() }, { Backend.GPU() }),
                BackendPlan("CPU+GPU-vision", { Backend.CPU() }, { Backend.GPU() }),
                BackendPlan("CPU+CPU", { Backend.CPU() }, { Backend.CPU() })
            )
            LocalVlmBackend.CPU -> listOf(
                BackendPlan("CPU+CPU", { Backend.CPU() }, { Backend.CPU() })
            )
        }

    private fun createAndInitEngine(
        modelPath: String,
        cacheDir: String,
        plan: BackendPlan
    ): Engine {
        val config = EngineConfig(
            modelPath = modelPath,
            backend = plan.textBackend(),
            visionBackend = plan.visionBackend(),
            audioBackend = null,
            maxNumTokens = DEFAULT_MAX_NUM_TOKENS,
            maxNumImages = 1,
            cacheDir = cacheDir,
            speculativeDecodingConfig = SpeculativeDecodingConfig(mode = SpeculativeDecodingMode.OFF)
        )
        val instance = Engine(config)
        try {
            instance.initialize()
            return instance
        } catch (t: Throwable) {
            runCatching { instance.close() }.onFailure { closeErr ->
                Log.w(TAG, "Error closing failed LiteRT-LM engine.", closeErr)
            }
            throw t
        }
    }

    private fun closeEngineLocked() {
        val current = engine
        engine = null
        loadedModelPath = null
        loadedRequestedBackend = null
        if (current != null) {
            runCatching { current.close() }.onFailure { t ->
                Log.w(TAG, "Error closing LiteRT-LM engine.", t)
            }
        }
    }

    private fun cancelIdleTimerLocked() {
        idleUnloadFuture?.cancel(false)
        idleUnloadFuture = null
    }

    private fun scheduleIdleUnloadLocked() {
        if (engine == null) return
        cancelIdleTimerLocked()
        idleUnloadFuture = idleScheduler.schedule(
            {
                synchronized(engineLock) {
                    idleUnloadFuture = null
                    closeEngineLocked()
                }
            },
            IDLE_UNLOAD_MS,
            TimeUnit.MILLISECONDS
        )
    }

    private fun extractText(message: Message): String =
        message.contents.contents
            .filterIsInstance<Content.Text>()
            .joinToString("") { it.text }
            .trim()

    companion object {
        private const val TAG = "LiteRtVlmGrounder"
        private const val ERR_CANCELLED = "Yêu cầu định vị VLM đã bị hủy."
        private const val PREVIEW_MAX_CHARS = 160
        const val DEFAULT_MAX_NUM_TOKENS = 4096
        const val DEFAULT_MAX_OUTPUT_TOKENS = 256
        const val IDLE_UNLOAD_MS = 90_000L

        private val NO_THINKING_CONTEXT: Map<String, Any> = mapOf("enable_thinking" to false)
        private val NO_THINKING_CONFIG = ThinkingConfig(
            enableThinking = false,
            thinkingTokenBudget = 0
        )
        private val GROUNDING_RESPONSE_FORMAT = ResponseFormat.json(
            GemmaGroundingParser.GROUNDING_JSON_SCHEMA
        )
    }
}
