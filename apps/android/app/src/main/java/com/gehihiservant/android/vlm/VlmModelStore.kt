package com.gehihiservant.android.vlm

import android.content.Context
import android.content.SharedPreferences
import android.net.Uri
import androidx.core.content.edit
import java.io.File
import java.io.FileOutputStream
import java.io.IOException
import java.io.InputStream

interface VlmModelPrefs {
    fun getString(key: String): String?
    fun putString(key: String, value: String?)
}

private class SharedPrefsAdapter(
    private val prefs: SharedPreferences
) : VlmModelPrefs {
    override fun getString(key: String): String? = prefs.getString(key, null)

    override fun putString(key: String, value: String?) {
        prefs.edit {
            if (value == null) remove(key) else putString(key, value)
        }
    }
}

class VlmModelStore(
    private val modelsDir: File,
    private val prefs: VlmModelPrefs
) {
    constructor(context: Context) : this(
        modelsDir = File(context.applicationContext.filesDir, MODELS_DIR_NAME),
        prefs = SharedPrefsAdapter(
            context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        )
    )

    fun modelsDir(): File {
        if (!modelsDir.exists()) {
            modelsDir.mkdirs()
        }
        return modelsDir
    }

    fun modelFileFor(modelId: String): File {
        val preset = VlmModelCatalog.findPreset(modelId)
        val fileName = preset?.filename ?: "$modelId${VlmModelCatalog.MODEL_EXTENSION}"
        require(VlmModelCatalog.validateModelFileName(fileName)) {
            "Invalid model filename: $fileName"
        }
        val dir = modelsDir()
        val file = File(dir, fileName)
        val dirCanonical = dir.canonicalPath
        val fileCanonical = file.canonicalPath
        require(fileCanonical.startsWith("$dirCanonical${File.separator}")) {
            "Model path escapes storage directory: $fileName"
        }
        return file
    }

    fun partFileFor(modelId: String): File {
        val target = modelFileFor(modelId)
        return File(modelsDir(), "${target.name}.part")
    }

    fun listInstalled(): List<InstalledVlmModel> {
        val dir = modelsDir()
        val files = dir.listFiles().orEmpty()
        return files
            .filter { it.isFile && it.length() > 0L }
            .filter { it.name.endsWith(VlmModelCatalog.MODEL_EXTENSION, ignoreCase = true) }
            .map { file ->
                val preset = VlmModelCatalog.findPresetByFilename(file.name)
                if (preset != null) {
                    InstalledVlmModel(
                        id = preset.id,
                        displayName = preset.displayName,
                        fileName = file.name,
                        sizeBytes = file.length(),
                        isCustom = false
                    )
                } else {
                    val customId = VlmModelCatalog.sanitizeCustomModelId(file.name)
                    InstalledVlmModel(
                        id = customId,
                        displayName = customId,
                        fileName = file.name,
                        sizeBytes = file.length(),
                        isCustom = true
                    )
                }
            }
            .sortedWith(compareBy<InstalledVlmModel> { it.isCustom }.thenBy { it.displayName.lowercase() })
    }

    fun getActiveModelId(): String? = prefs.getString(KEY_ACTIVE_MODEL_ID)?.takeIf { it.isNotBlank() }

    fun setActiveModelId(modelId: String?) {
        prefs.putString(KEY_ACTIVE_MODEL_ID, modelId?.trim()?.takeIf { it.isNotBlank() })
    }

    fun resolveActiveModelFile(): File? {
        val activeId = getActiveModelId()
        if (activeId != null) {
            val activeFile = runCatching { modelFileFor(activeId) }.getOrNull()
            if (activeFile != null && activeFile.isFile && activeFile.length() > 0L) {
                return activeFile
            }
        }
        val fallback = listInstalled().firstOrNull() ?: return null
        val fallbackFile = File(modelsDir(), fallback.fileName)
        return fallbackFile.takeIf { it.isFile && it.length() > 0L }
    }

    fun getPreferredBackend(): LocalVlmBackend =
        LocalVlmBackend.parse(prefs.getString(KEY_PREFERRED_BACKEND))

    fun setPreferredBackend(backend: LocalVlmBackend) {
        prefs.putString(KEY_PREFERRED_BACKEND, backend.wireName)
    }

    fun importFromStream(sourceName: String, input: InputStream): InstalledVlmModel {
        require(VlmModelCatalog.validateModelFileName(sourceName)) {
            "Tên file model không hợp lệ: $sourceName"
        }
        val preset = VlmModelCatalog.findPresetByFilename(sourceName)
        val modelId = preset?.id ?: VlmModelCatalog.sanitizeCustomModelId(sourceName)
        val targetFile = modelFileFor(modelId)
        val partFile = partFileFor(modelId)

        try {
            FileOutputStream(partFile, false).use { output ->
                val buffer = ByteArray(COPY_BUFFER_SIZE)
                while (true) {
                    val read = input.read(buffer)
                    if (read <= 0) break
                    output.write(buffer, 0, read)
                }
                output.flush()
            }
            if (!partFile.exists() || partFile.length() <= 0L) {
                partFile.delete()
                throw IllegalArgumentException("File model rỗng (0 byte): $sourceName")
            }
            replaceFileAtomically(partFile, targetFile)
        } catch (t: Throwable) {
            if (partFile.exists()) {
                partFile.delete()
            }
            throw t
        }

        val currentActiveFile = resolveActiveModelFile()
        if (currentActiveFile == null || getActiveModelId() == null) {
            setActiveModelId(modelId)
        }

        return InstalledVlmModel(
            id = modelId,
            displayName = preset?.displayName ?: modelId,
            fileName = targetFile.name,
            sizeBytes = targetFile.length(),
            isCustom = preset == null
        )
    }

    fun importFromUri(context: Context, uri: Uri, displayName: String): InstalledVlmModel {
        val stream = context.contentResolver.openInputStream(uri)
            ?: throw IOException("Không thể mở file đã chọn: $displayName")
        return stream.use { importFromStream(displayName, it) }
    }

    fun deleteModel(modelId: String): Boolean {
        val target = modelFileFor(modelId)
        val part = partFileFor(modelId)
        val deletedTarget = if (target.exists()) target.delete() else false
        val deletedPart = if (part.exists()) part.delete() else false
        if (getActiveModelId() == modelId) {
            setActiveModelId(null)
        }
        return deletedTarget || deletedPart
    }

    fun cleanupPartFile(modelId: String) {
        val part = partFileFor(modelId)
        if (part.exists()) {
            part.delete()
        }
    }

    private fun replaceFileAtomically(source: File, target: File) {
        if (target.exists() && !target.delete()) {
            throw IOException("Không thể ghi đè file model cũ: ${target.name}")
        }
        if (!source.renameTo(target)) {
            source.copyTo(target, overwrite = true)
            source.delete()
        }
    }

    companion object {
        const val MODELS_DIR_NAME = "vlm_models"
        const val PREFS_NAME = "gehihi_servant_vlm_models"

        private const val KEY_ACTIVE_MODEL_ID = "active_model_id"
        private const val KEY_PREFERRED_BACKEND = "preferred_backend"
        private const val COPY_BUFFER_SIZE = 64 * 1024
    }
}
