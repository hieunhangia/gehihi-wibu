package com.gehihiservant.android.vlm

import java.util.Locale

enum class LocalVlmBackend(val wireName: String) {
    AUTO("auto"),
    GPU("gpu"),
    CPU("cpu");

    companion object {
        fun parse(raw: String?): LocalVlmBackend {
            val normalized = raw?.trim()?.lowercase(Locale.ROOT)
            return entries.firstOrNull { it.wireName == normalized } ?: AUTO
        }
    }
}

data class VlmModelSpec(
    val id: String,
    val displayName: String,
    val filename: String,
    val downloadUrl: String,
    val estimatedSizeBytes: Long,
    val minRamGb: Int,
    val description: String
)

data class InstalledVlmModel(
    val id: String,
    val displayName: String,
    val fileName: String,
    val sizeBytes: Long,
    val isCustom: Boolean
)

enum class DownloadState {
    IDLE,
    ENQUEUED,
    RUNNING,
    SUCCEEDED,
    FAILED,
    CANCELLED
}

data class ModelDownloadProgress(
    val modelId: String,
    val state: DownloadState,
    val downloadedBytes: Long = 0L,
    val totalBytes: Long = -1L,
    val error: String? = null
) {
    val progressPercent: Int?
        get() {
            if (totalBytes <= 0L) return null
            val clamped = downloadedBytes.coerceAtLeast(0L)
            return ((clamped * 100L) / totalBytes).toInt().coerceIn(0, 100)
        }
}

object VlmModelCatalog {
    const val MODEL_EXTENSION = ".litertlm"
    const val MIN_FREE_SPACE_BUFFER_BYTES = 256L * 1024L * 1024L

    val PRESETS: List<VlmModelSpec> = listOf(
        VlmModelSpec(
            id = "gemma-4-e2b",
            displayName = "Gemma 4 E2B (Khuyên dùng)",
            filename = "gemma-4-E2B-it.litertlm",
            downloadUrl = "https://huggingface.co/litert-community/gemma-4-E2B-it-litert-lm/resolve/main/gemma-4-E2B-it.litertlm",
            estimatedSizeBytes = 2_770_000_000L,
            minRamGb = 6,
            description = "Nhẹ (~2.6 GB), phù hợp đa số điện thoại RAM >= 6 GB"
        ),
        VlmModelSpec(
            id = "gemma-4-e4b",
            displayName = "Gemma 4 E4B (Chính xác hơn)",
            filename = "gemma-4-E4B-it.litertlm",
            downloadUrl = "https://huggingface.co/litert-community/gemma-4-E4B-it-litert-lm/resolve/main/gemma-4-E4B-it.litertlm",
            estimatedSizeBytes = 3_930_000_000L,
            minRamGb = 8,
            description = "Độ chính xác cao hơn (~3.7 GB), khuyên dùng máy RAM >= 8 GB"
        )
    )

    private val PRESET_IDS: Set<String> = PRESETS.map { it.id }.toSet()

    fun findPreset(id: String): VlmModelSpec? =
        PRESETS.firstOrNull { it.id == id }

    fun findPresetByFilename(fileName: String): VlmModelSpec? =
        PRESETS.firstOrNull { it.filename.equals(fileName, ignoreCase = true) }

    fun sanitizeCustomModelId(rawName: String): String {
        val base = rawName
            .substringAfterLast('/')
            .substringAfterLast('\\')
            .let { name ->
                if (name.endsWith(MODEL_EXTENSION, ignoreCase = true)) {
                    name.dropLast(MODEL_EXTENSION.length)
                } else {
                    name
                }
            }
            .lowercase(Locale.ROOT)
            .replace(Regex("[^a-z0-9._-]"), "-")
            .replace(Regex("-+"), "-")
            .trim('-', '.', '_')

        val candidate = base.ifBlank { "custom-model" }
        return if (candidate in PRESET_IDS) "custom-$candidate" else candidate
    }

    fun validateModelFileName(fileName: String): Boolean {
        if (fileName.isBlank()) return false
        if (fileName.contains('/') || fileName.contains('\\') || fileName.contains("..")) return false
        return fileName.endsWith(MODEL_EXTENSION, ignoreCase = true) &&
            fileName.length > MODEL_EXTENSION.length
    }

    fun hasEnoughFreeSpace(
        availableBytes: Long,
        requiredBytes: Long,
        alreadyDownloadedBytes: Long = 0L
    ): Boolean {
        val remaining = (requiredBytes - alreadyDownloadedBytes).coerceAtLeast(0L)
        return availableBytes >= remaining + MIN_FREE_SPACE_BUFFER_BYTES
    }

    fun formatBytes(bytes: Long): String {
        if (bytes <= 0L) return "0 B"
        val kb = 1024.0
        val mb = kb * 1024.0
        val gb = mb * 1024.0
        return when {
            bytes < 1024L -> "$bytes B"
            bytes < 1024L * 1024L -> String.format(Locale.US, "%.1f KB", bytes / kb)
            bytes < 1024L * 1024L * 1024L -> String.format(Locale.US, "%.1f MB", bytes / mb)
            else -> String.format(Locale.US, "%.2f GB", bytes / gb)
        }
    }

    fun computeResumeStartByte(existingPartBytes: Long, responseCode: Int): Long =
        when (responseCode) {
            206 -> existingPartBytes.coerceAtLeast(0L)
            200 -> 0L
            else -> -1L
        }
}
