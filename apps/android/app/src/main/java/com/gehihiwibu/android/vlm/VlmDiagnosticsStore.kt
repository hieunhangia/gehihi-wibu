package com.gehihiwibu.android.vlm

import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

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

private const val MAX_RAW_RESPONSE_CHARS = 600

data class VlmDiagnosticRecord(
    val timestampMs: Long,
    val source: String,
    val target: String,
    val modelFile: String?,
    val requestedBackend: String,
    val actualBackend: String?,
    val inputMimeType: String,
    val inputBytes: Int,
    val sentMimeType: String?,
    val sentBytes: Int?,
    val width: Int,
    val height: Int,
    val elapsedMs: Long,
    val success: Boolean,
    val pointX: Double?,
    val pointY: Double?,
    val rawResponse: String?,
    val error: String?
)

fun isPngBytes(bytes: ByteArray): Boolean {
    if (bytes.size < PNG_SIGNATURE.size) return false
    for (i in PNG_SIGNATURE.indices) {
        if (bytes[i] != PNG_SIGNATURE[i]) return false
    }
    return true
}

fun VlmDiagnosticRecord.formatReport(): String {
    val status = if (success) "OK" else "ERROR"
    val timeStr = SimpleDateFormat("yyyy-MM-dd HH:mm:ss", Locale.US).format(Date(timestampMs))
    val backendStr = if (actualBackend != null) {
        "$requestedBackend -> $actualBackend"
    } else {
        "$requestedBackend -> (not initialized)"
    }
    val mimeBytesStr = if (sentMimeType != null && sentBytes != null) {
        "$inputMimeType ($inputBytes B) -> $sentMimeType ($sentBytes B)"
    } else {
        "$inputMimeType ($inputBytes B) -> (not sent)"
    }

    return buildString {
        appendLine("Status: $status")
        appendLine("Time: $timeStr ($timestampMs)")
        appendLine("Source: $source")
        appendLine("Target: $target")
        appendLine("Model: ${modelFile ?: "(none)"}")
        appendLine("Backend: $backendStr")
        appendLine("Image: ${width}x${height} | $mimeBytesStr")
        appendLine("Elapsed: ${elapsedMs} ms")
        if (success && pointX != null && pointY != null) {
            appendLine(String.format(Locale.US, "Point: (%.4f, %.4f)", pointX, pointY))
        }
        if (!rawResponse.isNullOrEmpty()) {
            val truncated = if (rawResponse.length > MAX_RAW_RESPONSE_CHARS) {
                rawResponse.take(MAX_RAW_RESPONSE_CHARS) + "... (truncated, ${rawResponse.length} chars)"
            } else {
                rawResponse
            }
            appendLine("Raw response:")
            appendLine(truncated)
        }
        if (!error.isNullOrBlank()) {
            append("Error: $error")
        }
    }.trimEnd()
}

object VlmDiagnosticsStore {
    private val _latest = MutableStateFlow<VlmDiagnosticRecord?>(null)
    val latest: StateFlow<VlmDiagnosticRecord?> = _latest.asStateFlow()

    fun record(entry: VlmDiagnosticRecord) {
        _latest.value = entry
    }

    fun clear() {
        _latest.value = null
    }
}
