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
    private var idleUnloadFuture: ScheduledFuture<*>? = null

    override fun groundScreen(
        target: String,
        context: String?,
        imageBytes: ByteArray,
        mimeType: String,
        width: Int,
        height: Int
    ): GroundedPoint {
        val preferredBackend = modelManager.getPreferredBackend()
        val modelFile = modelManager.resolveActiveModelFile()
            ?: throw IllegalStateException(
                "Chưa có model VLM on-device (.litertlm). Hãy tải hoặc nhập model trước."
            )

        val pngBytes = ensurePngBytes(imageBytes)
        val prompt = GemmaGroundingParser.buildGroundingPrompt(target, context)
        val rawResponse = synchronized(engineLock) {
            cancelIdleTimerLocked()
            try {
                val activeEngine = ensureEngineLocked(modelFile, preferredBackend)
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
                extractText(message)
            } finally {
                scheduleIdleUnloadLocked()
            }
        }

        return GemmaGroundingParser.parseGroundingResponse(rawResponse, target)
            ?: throw IllegalStateException("VLM không tìm thấy '$target' trên màn hình.")
    }

    private fun isPngBytes(bytes: ByteArray): Boolean {
        if (bytes.size < PNG_SIGNATURE.size) return false
        for (i in PNG_SIGNATURE.indices) {
            if (bytes[i] != PNG_SIGNATURE[i]) return false
        }
        return true
    }

    private fun ensurePngBytes(imageBytes: ByteArray): ByteArray {
        if (isPngBytes(imageBytes)) {
            return imageBytes
        }
        val bitmap = BitmapFactory.decodeByteArray(imageBytes, 0, imageBytes.size)
            ?: throw IllegalArgumentException(
                "Không thể giải mã ảnh đầu vào (${imageBytes.size} bytes) để chuyển sang PNG."
            )
        try {
            val out = ByteArrayOutputStream()
            val ok = bitmap.compress(Bitmap.CompressFormat.PNG, 100, out)
            if (!ok) {
                throw IllegalStateException("Không thể nén ảnh sang định dạng PNG.")
            }
            return out.toByteArray()
        } finally {
            bitmap.recycle()
        }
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
        val created = try {
            createAndInitEngine(path, cacheDir, preferredBackend)
        } catch (t: Throwable) {
            if (preferredBackend == LocalVlmBackend.GPU) {
                Log.w(
                    TAG,
                    "GPU backend initialization failed for LiteRT-LM; falling back to CPU.",
                    t
                )
                createAndInitEngine(path, cacheDir, LocalVlmBackend.CPU)
            } else {
                throw t
            }
        }

        engine = created
        loadedModelPath = path
        loadedRequestedBackend = preferredBackend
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

    companion object {
        private const val TAG = "LiteRtVlmGrounder"
        const val DEFAULT_MAX_NUM_TOKENS = 4096
        const val IDLE_UNLOAD_MS = 90_000L
        private val PNG_SIGNATURE = byteArrayOf(
            0x89.toByte(),
            0x50.toByte(),
            0x4E.toByte(),
            0x47.toByte(),
            0x0D.toByte(),
            0x0A.toByte(),
            0x1A.toByte(),
            0x0A.toByte()
        )
    }
}
