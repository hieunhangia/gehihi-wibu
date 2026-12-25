package com.gehihiwibu.android.vlm

import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.util.Log
import com.google.ai.edge.litertlm.Backend
import com.google.ai.edge.litertlm.Content
import com.google.ai.edge.litertlm.Contents
import com.google.ai.edge.litertlm.ConversationConfig
import com.google.ai.edge.litertlm.Engine
import com.google.ai.edge.litertlm.EngineConfig
import com.google.ai.edge.litertlm.SamplerConfig
import java.io.ByteArrayOutputStream
import java.io.File
import java.util.concurrent.Executors
import java.util.concurrent.ScheduledFuture
import java.util.concurrent.TimeUnit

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

    private var engine: Engine? = null
    private var loadedModelPath: String? = null
    private var loadedRequestedBackend: LocalVlmBackend? = null
    private var loadedActualBackend: LocalVlmBackend? = null
    private var idleUnloadFuture: ScheduledFuture<*>? = null

    override fun groundScreen(
        target: String,
        context: String?,
        imageBytes: ByteArray,
        mimeType: String,
        width: Int,
        height: Int
    ): GroundedPoint = groundScreenInternal(
        target = target,
        context = context,
        imageBytes = imageBytes,
        mimeType = mimeType,
        width = width,
        height = height,
        source = SOURCE_AGENT
    )

    fun runSelfTest(
        target: String,
        imageBytes: ByteArray,
        mimeType: String,
        width: Int,
        height: Int
    ): GroundedPoint = groundScreenInternal(
        target = target,
        context = null,
        imageBytes = imageBytes,
        mimeType = mimeType,
        width = width,
        height = height,
        source = SOURCE_SELF_TEST
    )

    private fun groundScreenInternal(
        target: String,
        context: String?,
        imageBytes: ByteArray,
        mimeType: String,
        width: Int,
        height: Int,
        source: String
    ): GroundedPoint {
        val preferredBackend = modelManager.getPreferredBackend()
        val startMs = System.currentTimeMillis()
        var modelFileName: String? = null
        var actualBackendLabel: String? = null
        var sentMimeType: String? = null
        var sentBytesCount: Int? = null
        var rawResponse: String? = null
        var recorded = false

        try {
            val modelFile = modelManager.resolveActiveModelFile()
                ?: throw IllegalStateException(
                    "Chưa có model VLM on-device (.litertlm). Hãy tải hoặc nhập model trước."
                )
            modelFileName = modelFile.name

            val (pngBytes, pngMime) = ensurePngBytes(imageBytes, mimeType)
            sentMimeType = pngMime
            sentBytesCount = pngBytes.size

            val prompt = GemmaGroundingParser.buildGroundingPrompt(target, context)
            val (responseText, activeBackend) = synchronized(engineLock) {
                cancelIdleTimerLocked()
                try {
                    val activeEngine = ensureEngineLocked(modelFile, preferredBackend)
                    val backendLabel = loadedActualBackend ?: preferredBackend
                    actualBackendLabel = backendLabel.name
                    val conversationConfig = ConversationConfig(
                        samplerConfig = SamplerConfig(
                            topK = 1,
                            topP = 1.0,
                            temperature = 0.0
                        ),
                        extraContext = mapOf("enable_thinking" to false)
                    )
                    val message = activeEngine.createConversation(conversationConfig).use { conversation ->
                        conversation.sendMessage(
                            Contents.of(
                                Content.ImageBytes(pngBytes),
                                Content.Text(prompt)
                            )
                        )
                    }
                    extractText(message) to backendLabel
                } finally {
                    scheduleIdleUnloadLocked()
                }
            }
            rawResponse = responseText
            actualBackendLabel = activeBackend.name

            val elapsedMs = System.currentTimeMillis() - startMs
            val logPreview = formatPreview(responseText, LOG_PREVIEW_MAX_CHARS)
            Log.d(
                TAG,
                "groundScreen source=$source backend=$activeBackend input=${mimeType}:${imageBytes.size} " +
                    "sent=${pngMime}:${pngBytes.size} size=${width}x${height} " +
                    "elapsedMs=$elapsedMs target='$target' raw='$logPreview'"
            )

            val parsed = GemmaGroundingParser.parseGroundingResponse(responseText, target)
            if (parsed != null) {
                VlmDiagnosticsStore.record(
                    VlmDiagnosticRecord(
                        timestampMs = System.currentTimeMillis(),
                        source = source,
                        target = target,
                        modelFile = modelFileName,
                        requestedBackend = preferredBackend.name,
                        actualBackend = actualBackendLabel,
                        inputMimeType = mimeType,
                        inputBytes = imageBytes.size,
                        sentMimeType = sentMimeType,
                        sentBytes = sentBytesCount,
                        width = width,
                        height = height,
                        elapsedMs = elapsedMs,
                        success = true,
                        pointX = parsed.x,
                        pointY = parsed.y,
                        rawResponse = responseText,
                        error = null
                    )
                )
                recorded = true
                return parsed
            }

            Log.w(
                TAG,
                "groundScreen parse failed source=$source backend=$activeBackend target='$target' " +
                    "elapsedMs=$elapsedMs raw='$logPreview'"
            )
            val errorMsg = if (responseText.isBlank()) {
                "VLM trả về phản hồi rỗng khi tìm '$target'."
            } else {
                val preview = formatPreview(responseText, ERROR_PREVIEW_MAX_CHARS)
                "VLM không tìm thấy '$target' trên màn hình (raw: $preview)."
            }
            VlmDiagnosticsStore.record(
                VlmDiagnosticRecord(
                    timestampMs = System.currentTimeMillis(),
                    source = source,
                    target = target,
                    modelFile = modelFileName,
                    requestedBackend = preferredBackend.name,
                    actualBackend = actualBackendLabel,
                    inputMimeType = mimeType,
                    inputBytes = imageBytes.size,
                    sentMimeType = sentMimeType,
                    sentBytes = sentBytesCount,
                    width = width,
                    height = height,
                    elapsedMs = elapsedMs,
                    success = false,
                    pointX = null,
                    pointY = null,
                    rawResponse = responseText,
                    error = errorMsg
                )
            )
            recorded = true
            throw IllegalStateException(errorMsg)
        } catch (t: Throwable) {
            if (!recorded) {
                val elapsedMs = System.currentTimeMillis() - startMs
                VlmDiagnosticsStore.record(
                    VlmDiagnosticRecord(
                        timestampMs = System.currentTimeMillis(),
                        source = source,
                        target = target,
                        modelFile = modelFileName,
                        requestedBackend = preferredBackend.name,
                        actualBackend = actualBackendLabel,
                        inputMimeType = mimeType,
                        inputBytes = imageBytes.size,
                        sentMimeType = sentMimeType,
                        sentBytes = sentBytesCount,
                        width = width,
                        height = height,
                        elapsedMs = elapsedMs,
                        success = false,
                        pointX = null,
                        pointY = null,
                        rawResponse = rawResponse,
                        error = formatError(t)
                    )
                )
            }
            throw t
        }
    }

    private fun ensurePngBytes(imageBytes: ByteArray, mimeType: String): Pair<ByteArray, String> {
        if (isPngBytes(imageBytes)) {
            return imageBytes to "image/png"
        }
        val bitmap = BitmapFactory.decodeByteArray(imageBytes, 0, imageBytes.size)
            ?: throw IllegalArgumentException(
                "Không thể giải mã ảnh đầu vào ($mimeType, ${imageBytes.size} bytes) để chuyển sang PNG."
            )
        try {
            val out = ByteArrayOutputStream()
            val ok = bitmap.compress(Bitmap.CompressFormat.PNG, 100, out)
            if (!ok) {
                throw IllegalStateException("Không thể nén ảnh sang định dạng PNG.")
            }
            return out.toByteArray() to "image/png"
        } finally {
            bitmap.recycle()
        }
    }

    private fun formatError(t: Throwable): String {
        val base = buildThrowableLabel(t)
        var root: Throwable = t
        while (root.cause != null && root.cause !== root) {
            root = root.cause!!
        }
        return if (root !== t) {
            val rootLabel = buildThrowableLabel(root)
            if (rootLabel != base) "$base | cause: $rootLabel" else base
        } else {
            base
        }
    }

    private fun buildThrowableLabel(t: Throwable): String {
        val cls = t.javaClass.simpleName.ifEmpty { t.javaClass.name }
        val msg = t.message?.trim()
        return if (!msg.isNullOrEmpty()) "$cls: $msg" else cls
    }

    override fun unload() {
        synchronized(engineLock) {
            cancelIdleTimerLocked()
            closeEngineLocked()
        }
    }

    private fun ensureEngineLocked(modelFile: File, preferredBackend: LocalVlmBackend): Engine {
        val path = modelFile.absolutePath
        val existing = engine
        if (existing != null && loadedModelPath == path && loadedRequestedBackend == preferredBackend) {
            return existing
        }

        closeEngineLocked()

        val cacheDir = appContext.cacheDir.absolutePath
        var actualBackend = preferredBackend
        val created = try {
            createAndInitEngine(path, cacheDir, preferredBackend)
        } catch (t: Throwable) {
            if (preferredBackend == LocalVlmBackend.GPU) {
                Log.w(
                    TAG,
                    "GPU backend initialization failed for LiteRT-LM; falling back to CPU.",
                    t
                )
                actualBackend = LocalVlmBackend.CPU
                createAndInitEngine(path, cacheDir, LocalVlmBackend.CPU)
            } else {
                throw t
            }
        }

        engine = created
        loadedModelPath = path
        loadedRequestedBackend = preferredBackend
        loadedActualBackend = actualBackend
        return created
    }

    private fun createAndInitEngine(
        modelPath: String,
        cacheDir: String,
        backendChoice: LocalVlmBackend
    ): Engine {
        val backend = when (backendChoice) {
            LocalVlmBackend.CPU -> Backend.CPU()
            LocalVlmBackend.GPU -> Backend.GPU()
        }
        val config = EngineConfig(
            modelPath = modelPath,
            backend = backend,
            visionBackend = backend,
            cacheDir = cacheDir,
            maxNumTokens = DEFAULT_MAX_NUM_TOKENS,
            maxNumImages = 1
        )
        val instance = Engine(config)
        try {
            instance.initialize()
            return instance
        } catch (t: Throwable) {
            runCatching { instance.close() }
            throw t
        }
    }

    private fun closeEngineLocked() {
        val current = engine
        engine = null
        loadedModelPath = null
        loadedRequestedBackend = null
        loadedActualBackend = null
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

    private fun extractText(message: com.google.ai.edge.litertlm.Message): String {
        val textParts = message.contents.contents
            .filterIsInstance<Content.Text>()
            .joinToString("") { it.text }
            .trim()
        return textParts.ifEmpty { message.toString() }
    }

    private fun formatPreview(text: String, maxChars: Int): String {
        val collapsed = text.replace(Regex("\\s+"), " ").trim()
        return if (collapsed.length <= maxChars) {
            collapsed
        } else {
            collapsed.take(maxChars) + "..."
        }
    }

    companion object {
        private const val TAG = "LiteRtVlmGrounder"
        private const val SOURCE_AGENT = "agent"
        private const val SOURCE_SELF_TEST = "self_test"
        const val DEFAULT_MAX_NUM_TOKENS = 4096
        const val IDLE_UNLOAD_MS = 90_000L
        private const val LOG_PREVIEW_MAX_CHARS = 240
        private const val ERROR_PREVIEW_MAX_CHARS = 120
    }
}
