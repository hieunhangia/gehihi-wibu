package com.gehihiservant.android.vlm

import android.content.Context
import android.net.Uri
import androidx.work.Constraints
import androidx.work.ExistingWorkPolicy
import androidx.work.NetworkType
import androidx.work.OneTimeWorkRequestBuilder
import androidx.work.WorkInfo
import androidx.work.WorkManager
import androidx.work.workDataOf
import java.io.File
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.map

class VlmModelManager(context: Context) {
    private val appContext = context.applicationContext
    private val store = VlmModelStore(appContext)
    private val workManager = WorkManager.getInstance(appContext)

    fun listPresets(): List<VlmModelSpec> = VlmModelCatalog.PRESETS

    fun listInstalled(): List<InstalledVlmModel> = store.listInstalled()

    fun getActiveModelId(): String? = store.getActiveModelId()

    fun selectModel(modelId: String): Boolean {
        val exists = store.listInstalled().any { it.id == modelId }
        if (!exists) return false
        store.setActiveModelId(modelId)
        return true
    }

    fun resolveActiveModelFile(): File? = store.resolveActiveModelFile()

    fun getPreferredBackend(): LocalVlmBackend = store.getPreferredBackend()

    fun setPreferredBackend(backend: LocalVlmBackend) {
        store.setPreferredBackend(backend)
    }

    fun enqueueDownload(
        spec: VlmModelSpec,
        overrideUrl: String? = null,
        authToken: String? = null
    ) {
        val url = overrideUrl?.trim()?.takeIf { it.isNotEmpty() } ?: spec.downloadUrl
        val constraints = Constraints.Builder()
            .setRequiredNetworkType(NetworkType.CONNECTED)
            .build()

        val inputData = workDataOf(
            VlmModelDownloadWorker.KEY_MODEL_ID to spec.id,
            VlmModelDownloadWorker.KEY_DOWNLOAD_URL to url,
            VlmModelDownloadWorker.KEY_EXPECTED_BYTES to spec.estimatedSizeBytes,
            VlmModelDownloadWorker.KEY_AUTH_TOKEN to (authToken?.trim() ?: "")
        )

        val request = OneTimeWorkRequestBuilder<VlmModelDownloadWorker>()
            .setConstraints(constraints)
            .setInputData(inputData)
            .addTag(TAG_VLM_DOWNLOAD)
            .addTag(modelTag(spec.id))
            .build()

        workManager.enqueueUniqueWork(
            uniqueWorkName(spec.id),
            ExistingWorkPolicy.KEEP,
            request
        )
    }

    fun cancelDownload(modelId: String) {
        workManager.cancelUniqueWork(uniqueWorkName(modelId))
    }

    fun deleteModel(modelId: String): Boolean {
        cancelDownload(modelId)
        return store.deleteModel(modelId)
    }

    fun importModel(uri: Uri, displayName: String): InstalledVlmModel =
        store.importFromUri(appContext, uri, displayName)

    fun observeDownloads(): Flow<Map<String, ModelDownloadProgress>> =
        workManager.getWorkInfosByTagFlow(TAG_VLM_DOWNLOAD).map { infos ->
            val result = LinkedHashMap<String, ModelDownloadProgress>()
            for (info in infos) {
                val modelId = extractModelId(info) ?: continue
                val data = if (info.state == WorkInfo.State.RUNNING) info.progress else info.outputData
                val state = when (info.state) {
                    WorkInfo.State.ENQUEUED, WorkInfo.State.BLOCKED -> DownloadState.ENQUEUED
                    WorkInfo.State.RUNNING -> DownloadState.RUNNING
                    WorkInfo.State.SUCCEEDED -> DownloadState.SUCCEEDED
                    WorkInfo.State.FAILED -> DownloadState.FAILED
                    WorkInfo.State.CANCELLED -> DownloadState.CANCELLED
                }
                result[modelId] = ModelDownloadProgress(
                    modelId = modelId,
                    state = state,
                    downloadedBytes = data.getLong(VlmModelDownloadWorker.KEY_DOWNLOADED_BYTES, 0L),
                    totalBytes = data.getLong(VlmModelDownloadWorker.KEY_TOTAL_BYTES, -1L),
                    error = info.outputData.getString(VlmModelDownloadWorker.KEY_ERROR)
                )
            }
            result
        }

    private fun extractModelId(info: WorkInfo): String? {
        val fromTag = info.tags
            .firstOrNull { it.startsWith(MODEL_TAG_PREFIX) }
            ?.removePrefix(MODEL_TAG_PREFIX)
        if (!fromTag.isNullOrBlank()) return fromTag
        return info.outputData.getString(VlmModelDownloadWorker.KEY_MODEL_ID)
            ?: info.progress.getString(VlmModelDownloadWorker.KEY_MODEL_ID)
    }

    companion object {
        const val TAG_VLM_DOWNLOAD = "vlm_download"
        private const val MODEL_TAG_PREFIX = "vlm_model:"

        private fun modelTag(modelId: String): String = "$MODEL_TAG_PREFIX$modelId"
        private fun uniqueWorkName(modelId: String): String = "vlm_download_$modelId"
    }
}
