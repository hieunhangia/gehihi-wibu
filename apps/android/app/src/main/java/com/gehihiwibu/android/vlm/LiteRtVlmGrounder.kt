package com.gehihiwibu.android.vlm

import android.content.Context
import android.util.Log
import com.google.ai.edge.litertlm.Backend
import com.google.ai.edge.litertlm.Content
import com.google.ai.edge.litertlm.Contents
import com.google.ai.edge.litertlm.ConversationConfig
import com.google.ai.edge.litertlm.Engine
import com.google.ai.edge.litertlm.EngineConfig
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
        val modelFile = modelManager.resolveActiveModelFile()
            ?: throw IllegalStateException(
                "Chưa có model VLM on-device (.litertlm). Hãy tải hoặc nhập model trước."
            )
        val preferredBackend = modelManager.getPreferredBackend()
        val prompt = GemmaGroundingParser.buildGroundingPrompt(target, context)

        val rawResponse = synchronized(engineLock) {
            cancelIdleTimerLocked()
            try {
                val activeEngine = ensureEngineLocked(modelFile, preferredBackend)
                val message = activeEngine.createConversation(ConversationConfig()).use { conversation ->
                    conversation.sendMessage(
                        Contents.of(
                            Content.ImageBytes(imageBytes),
                            Content.Text(prompt)
                        )
                    )
                }
                extractText(message)
            } finally {
                scheduleIdleUnloadLocked()
            }
        }

        return GemmaGroundingParser.parseGroundingResponse(rawResponse)
            ?: throw IllegalStateException("VLM không tìm thấy '$target' trên màn hình.")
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
            cacheDir = cacheDir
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
        const val IDLE_UNLOAD_MS = 90_000L
    }
}
