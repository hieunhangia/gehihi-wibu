package com.gehihiwibu.android.vlm

import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class VlmDiagnosticsStoreTest {

    @After
    fun tearDown() {
        VlmDiagnosticsStore.clear()
    }

    @Test
    fun isPngBytes_detectsPngSignatureAndRejectsOthers() {
        val validPng = byteArrayOf(
            0x89.toByte(), 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A,
            0x00, 0x00, 0x00, 0x0D
        )
        assertTrue(isPngBytes(validPng))

        val jpeg = byteArrayOf(0xFF.toByte(), 0xD8.toByte(), 0xFF.toByte(), 0xE0.toByte(), 0, 0, 0, 0)
        assertFalse(isPngBytes(jpeg))

        assertFalse(isPngBytes(byteArrayOf()))
        assertFalse(isPngBytes(byteArrayOf(0x89.toByte(), 0x50, 0x4E, 0x47)))
    }

    @Test
    fun store_recordAndClearUpdatesLatestFlow() {
        VlmDiagnosticsStore.clear()
        assertNull(VlmDiagnosticsStore.latest.value)

        val record = sampleRecord(success = true)
        VlmDiagnosticsStore.record(record)
        assertEquals(record, VlmDiagnosticsStore.latest.value)

        VlmDiagnosticsStore.clear()
        assertNull(VlmDiagnosticsStore.latest.value)
    }

    @Test
    fun formatReport_rendersSuccessAndErrorAndTruncatesRawResponse() {
        val okReport = sampleRecord(
            success = true,
            pointX = 0.78,
            pointY = 0.73,
            rawResponse = """[{"box_2d": [610, 625, 860, 938], "label": "SAVE"}]"""
        ).formatReport()
        assertTrue(okReport.contains("Status: OK"))
        assertTrue(okReport.contains("Source: self_test"))
        assertTrue(okReport.contains("Target: SAVE button"))
        assertTrue(okReport.contains("Model: gemma-4-E2B-it.litertlm"))
        assertTrue(okReport.contains("Backend: GPU -> CPU"))
        assertTrue(okReport.contains("640x360"))
        assertTrue(okReport.contains("image/jpeg (12000 B) -> image/png (28000 B)"))
        assertTrue(okReport.contains("Elapsed: 1450 ms"))
        assertTrue(okReport.contains("Point: (0.7800, 0.7300)"))
        assertTrue(okReport.contains("Raw response:"))

        val longRaw = "x".repeat(1200)
        val errReport = sampleRecord(
            success = false,
            actualBackend = null,
            sentMimeType = null,
            sentBytes = null,
            pointX = null,
            pointY = null,
            rawResponse = longRaw,
            error = "IllegalStateException: parse failed"
        ).formatReport()
        assertNotNull(errReport)
        assertTrue(errReport.contains("Status: ERROR"))
        assertTrue(errReport.contains("Error: IllegalStateException: parse failed"))
        assertTrue(errReport.contains("truncated, 1200 chars"))
        assertFalse(errReport.contains("Point:"))
    }

    private fun sampleRecord(
        success: Boolean,
        actualBackend: String? = "CPU",
        sentMimeType: String? = "image/png",
        sentBytes: Int? = 28000,
        pointX: Double? = 0.5,
        pointY: Double? = 0.5,
        rawResponse: String? = null,
        error: String? = null
    ) = VlmDiagnosticRecord(
        timestampMs = 1_700_000_000_000L,
        source = "self_test",
        target = "SAVE button",
        modelFile = "gemma-4-E2B-it.litertlm",
        requestedBackend = "GPU",
        actualBackend = actualBackend,
        inputMimeType = "image/jpeg",
        inputBytes = 12000,
        sentMimeType = sentMimeType,
        sentBytes = sentBytes,
        width = 640,
        height = 360,
        elapsedMs = 1450L,
        success = success,
        pointX = pointX,
        pointY = pointY,
        rawResponse = rawResponse,
        error = error
    )
}
