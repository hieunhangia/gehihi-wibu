package com.gehihiservant.android.vlm

import android.content.Context
import android.os.StatFs
import android.os.SystemClock
import androidx.work.CoroutineWorker
import androidx.work.Data
import androidx.work.WorkerParameters
import androidx.work.workDataOf
import java.io.File
import java.io.FileOutputStream
import java.io.IOException
import java.net.HttpURLConnection
import java.net.URL
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

class VlmModelDownloadWorker(
    appContext: Context,
    params: WorkerParameters
) : CoroutineWorker(appContext, params) {

    override suspend fun doWork(): Result = withContext(Dispatchers.IO) {
        val modelId = inputData.getString(KEY_MODEL_ID)?.trim().orEmpty()
        val downloadUrl = inputData.getString(KEY_DOWNLOAD_URL)?.trim().orEmpty()
        val expectedBytes = inputData.getLong(KEY_EXPECTED_BYTES, -1L)
        val authToken = inputData.getString(KEY_AUTH_TOKEN)?.trim().orEmpty()

        if (modelId.isBlank()) {
            return@withContext failure(modelId, "Thiếu mã model để tải xuống.")
        }
        if (!downloadUrl.startsWith("https://") && !downloadUrl.startsWith("http://")) {
            return@withContext failure(modelId, "URL tải model không hợp lệ.")
        }

        val store = VlmModelStore(applicationContext)
        val targetFile: File
        val partFile: File
        try {
            targetFile = store.modelFileFor(modelId)
            partFile = store.partFileFor(modelId)
        } catch (e: IllegalArgumentException) {
            return@withContext failure(modelId, e.message ?: "Tên file model không hợp lệ.")
        }

        val availableBytes = runCatching {
            StatFs(store.modelsDir().absolutePath).availableBytes
        }.getOrDefault(Long.MAX_VALUE)

        val existingBytes = if (partFile.exists()) partFile.length() else 0L
        if (expectedBytes > 0L && !VlmModelCatalog.hasEnoughFreeSpace(
                availableBytes = availableBytes,
                requiredBytes = expectedBytes,
                alreadyDownloadedBytes = existingBytes
            )
        ) {
            val needText = VlmModelCatalog.formatBytes(
                (expectedBytes - existingBytes).coerceAtLeast(0L) +
                    VlmModelCatalog.MIN_FREE_SPACE_BUFFER_BYTES
            )
            val availText = VlmModelCatalog.formatBytes(availableBytes)
            return@withContext failure(
                modelId,
                "Không đủ dung lượng trống (cần khoảng $needText, còn $availText)."
            )
        }

        try {
            val totalBytes = downloadWithResume(
                modelId = modelId,
                downloadUrl = downloadUrl,
                partFile = partFile,
                expectedBytes = expectedBytes,
                authToken = authToken,
                retried416 = false
            )
            if (!partFile.exists() || partFile.length() <= 0L) {
                partFile.delete()
                return@withContext failure(modelId, "File tải về rỗng (0 byte).")
            }
            replaceFileAtomically(partFile, targetFile)
            if (store.getActiveModelId() == null) {
                store.setActiveModelId(modelId)
            }
            val finalSize = targetFile.length()
            Result.success(
                workDataOf(
                    KEY_MODEL_ID to modelId,
                    KEY_DOWNLOADED_BYTES to finalSize,
                    KEY_TOTAL_BYTES to if (totalBytes > 0L) totalBytes else finalSize
                )
            )
        } catch (e: CancellationException) {
            // Keep .part file intact so future runs can resume.
            throw e
        } catch (e: DownloadHttpException) {
            failure(modelId, e.message ?: "Lỗi HTTP ${e.code} khi tải model.")
        } catch (e: IOException) {
            if (isStopped) {
                Result.retry()
            } else {
                failure(modelId, "Lỗi kết nối khi tải model: ${e.message ?: "không rõ"}")
            }
        }
    }

    private suspend fun downloadWithResume(
        modelId: String,
        downloadUrl: String,
        partFile: File,
        expectedBytes: Long,
        authToken: String,
        retried416: Boolean
    ): Long {
        val existingPartBytes = if (partFile.exists()) partFile.length() else 0L
        val connection = (URL(downloadUrl).openConnection() as HttpURLConnection).apply {
            connectTimeout = CONNECT_TIMEOUT_MS
            readTimeout = READ_TIMEOUT_MS
            instanceFollowRedirects = true
            requestMethod = "GET"
            if (existingPartBytes > 0L) {
                setRequestProperty("Range", "bytes=$existingPartBytes-")
            }
            if (authToken.isNotBlank()) {
                setRequestProperty("Authorization", "Bearer $authToken")
            }
        }

        try {
            val responseCode = connection.responseCode
            if (responseCode == 416 && !retried416) {
                partFile.delete()
                connection.disconnect()
                return downloadWithResume(
                    modelId = modelId,
                    downloadUrl = downloadUrl,
                    partFile = partFile,
                    expectedBytes = expectedBytes,
                    authToken = authToken,
                    retried416 = true
                )
            }
            if (responseCode == HttpURLConnection.HTTP_UNAUTHORIZED ||
                responseCode == HttpURLConnection.HTTP_FORBIDDEN
            ) {
                throw DownloadHttpException(
                    responseCode,
                    "Bị từ chối truy cập ($responseCode). Vui lòng kiểm tra Hugging Face token hoặc quyền truy cập model."
                )
            }

            val startByte = VlmModelCatalog.computeResumeStartByte(existingPartBytes, responseCode)
            if (startByte < 0L) {
                throw DownloadHttpException(
                    responseCode,
                    "Tải model thất bại (HTTP $responseCode)."
                )
            }

            val append = responseCode == HttpURLConnection.HTTP_PARTIAL && startByte > 0L
            val contentLength = connection.contentLengthLong
            val totalBytes = when {
                append && contentLength > 0L -> startByte + contentLength
                !append && contentLength > 0L -> contentLength
                expectedBytes > 0L -> expectedBytes
                else -> -1L
            }

            var downloadedBytes = startByte
            var lastProgressEmitMs = 0L
            setProgress(
                workDataOf(
                    KEY_MODEL_ID to modelId,
                    KEY_DOWNLOADED_BYTES to downloadedBytes,
                    KEY_TOTAL_BYTES to totalBytes
                )
            )

            connection.inputStream.use { input ->
                FileOutputStream(partFile, append).use { output ->
                    val buffer = ByteArray(STREAM_BUFFER_SIZE)
                    while (true) {
                        if (isStopped) {
                            throw CancellationException("Download cancelled")
                        }
                        val read = input.read(buffer)
                        if (read <= 0) break
                        output.write(buffer, 0, read)
                        downloadedBytes += read

                        val now = SystemClock.elapsedRealtime()
                        if (now - lastProgressEmitMs >= PROGRESS_THROTTLE_MS) {
                            lastProgressEmitMs = now
                            setProgress(
                                workDataOf(
                                    KEY_MODEL_ID to modelId,
                                    KEY_DOWNLOADED_BYTES to downloadedBytes,
                                    KEY_TOTAL_BYTES to totalBytes
                                )
                            )
                        }
                    }
                    output.flush()
                }
            }

            setProgress(
                workDataOf(
                    KEY_MODEL_ID to modelId,
                    KEY_DOWNLOADED_BYTES to downloadedBytes,
                    KEY_TOTAL_BYTES to if (totalBytes > 0L) totalBytes else downloadedBytes
                )
            )
            return totalBytes
        } finally {
            connection.disconnect()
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

    private fun failure(modelId: String, message: String): Result =
        Result.failure(
            Data.Builder()
                .putString(KEY_MODEL_ID, modelId)
                .putString(KEY_ERROR, message)
                .build()
        )

    private class DownloadHttpException(val code: Int, message: String) : IOException(message)

    companion object {
        const val KEY_MODEL_ID = "model_id"
        const val KEY_DOWNLOAD_URL = "download_url"
        const val KEY_EXPECTED_BYTES = "expected_bytes"
        const val KEY_AUTH_TOKEN = "auth_token"
        const val KEY_DOWNLOADED_BYTES = "downloaded_bytes"
        const val KEY_TOTAL_BYTES = "total_bytes"
        const val KEY_ERROR = "error"

        private const val CONNECT_TIMEOUT_MS = 20_000
        private const val READ_TIMEOUT_MS = 30_000
        private const val STREAM_BUFFER_SIZE = 64 * 1024
        private const val PROGRESS_THROTTLE_MS = 500L
    }
}
