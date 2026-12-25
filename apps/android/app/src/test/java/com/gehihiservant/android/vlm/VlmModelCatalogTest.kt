package com.gehihiservant.android.vlm

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class VlmModelCatalogTest {

    @Test
    fun `parse backend defaults to AUTO and recognizes GPU and CPU`() {
        assertEquals(LocalVlmBackend.AUTO, LocalVlmBackend.parse(null))
        assertEquals(LocalVlmBackend.AUTO, LocalVlmBackend.parse(""))
        assertEquals(LocalVlmBackend.AUTO, LocalVlmBackend.parse("unknown"))
        assertEquals(LocalVlmBackend.AUTO, LocalVlmBackend.parse("auto"))
        assertEquals(LocalVlmBackend.AUTO, LocalVlmBackend.parse(" AUTO "))
        assertEquals(LocalVlmBackend.CPU, LocalVlmBackend.parse("cpu"))
        assertEquals(LocalVlmBackend.GPU, LocalVlmBackend.parse("GPU"))
        assertEquals(LocalVlmBackend.GPU, LocalVlmBackend.parse(" gpu "))
    }

    @Test
    fun `presets contain gemma 4 e2b and e4b`() {
        assertEquals(2, VlmModelCatalog.PRESETS.size)
        val e2b = VlmModelCatalog.findPreset("gemma-4-e2b")
        val e4b = VlmModelCatalog.findPreset("gemma-4-e4b")
        assertNotNull(e2b)
        assertNotNull(e4b)
        assertEquals("gemma-4-E2B-it.litertlm", e2b?.filename)
        assertEquals("gemma-4-E4B-it.litertlm", e4b?.filename)
        assertNull(VlmModelCatalog.findPreset("missing-model"))
    }

    @Test
    fun `sanitizeCustomModelId strips paths extension normalizes and avoids preset collision`() {
        assertEquals(
            "my-vlm-model",
            VlmModelCatalog.sanitizeCustomModelId("/sdcard/Download/My VLM  Model.litertlm")
        )
        assertEquals(
            "win-model-1",
            VlmModelCatalog.sanitizeCustomModelId("C:\\models\\Win@Model#1.LITERTLM")
        )
        assertEquals("custom-model", VlmModelCatalog.sanitizeCustomModelId("   .litertlm"))
        assertEquals("custom-gemma-4-e2b", VlmModelCatalog.sanitizeCustomModelId("gemma-4-e2b.litertlm"))
        assertEquals("custom-gemma-4-e4b", VlmModelCatalog.sanitizeCustomModelId("GEMMA-4-E4B"))
    }

    @Test
    fun `validateModelFileName rejects traversal wrong extension and blank`() {
        assertTrue(VlmModelCatalog.validateModelFileName("model.litertlm"))
        assertTrue(VlmModelCatalog.validateModelFileName("Gemma-4-E2B-it.LITERTLM"))
        assertFalse(VlmModelCatalog.validateModelFileName(""))
        assertFalse(VlmModelCatalog.validateModelFileName(".litertlm"))
        assertFalse(VlmModelCatalog.validateModelFileName("../evil.litertlm"))
        assertFalse(VlmModelCatalog.validateModelFileName("sub/evil.litertlm"))
        assertFalse(VlmModelCatalog.validateModelFileName("sub\\evil.litertlm"))
        assertFalse(VlmModelCatalog.validateModelFileName("model.gguf"))
    }

    @Test
    fun `hasEnoughFreeSpace accounts for already downloaded bytes and buffer`() {
        val buffer = VlmModelCatalog.MIN_FREE_SPACE_BUFFER_BYTES
        val total = 1_000_000_000L

        assertTrue(VlmModelCatalog.hasEnoughFreeSpace(availableBytes = total + buffer, requiredBytes = total))
        assertFalse(VlmModelCatalog.hasEnoughFreeSpace(availableBytes = total + buffer - 1L, requiredBytes = total))

        // Resuming after 700 MB downloaded only needs 300 MB + buffer.
        assertTrue(
            VlmModelCatalog.hasEnoughFreeSpace(
                availableBytes = 300_000_000L + buffer,
                requiredBytes = total,
                alreadyDownloadedBytes = 700_000_000L
            )
        )
        assertFalse(
            VlmModelCatalog.hasEnoughFreeSpace(
                availableBytes = 300_000_000L + buffer - 1L,
                requiredBytes = total,
                alreadyDownloadedBytes = 700_000_000L
            )
        )
    }

    @Test
    fun `formatBytes formats bytes kb mb gb`() {
        assertEquals("0 B", VlmModelCatalog.formatBytes(0L))
        assertEquals("0 B", VlmModelCatalog.formatBytes(-5L))
        assertEquals("512 B", VlmModelCatalog.formatBytes(512L))
        assertEquals("2.0 KB", VlmModelCatalog.formatBytes(2048L))
        assertEquals("12.3 MB", VlmModelCatalog.formatBytes((12.3 * 1024 * 1024).toLong()))
        assertEquals("2.45 GB", VlmModelCatalog.formatBytes((2.45 * 1024 * 1024 * 1024).toLong()))
    }

    @Test
    fun `computeResumeStartByte handles 206 200 and errors`() {
        assertEquals(1234L, VlmModelCatalog.computeResumeStartByte(1234L, 206))
        assertEquals(0L, VlmModelCatalog.computeResumeStartByte(-10L, 206))
        assertEquals(0L, VlmModelCatalog.computeResumeStartByte(1234L, 200))
        assertEquals(-1L, VlmModelCatalog.computeResumeStartByte(1234L, 404))
        assertEquals(-1L, VlmModelCatalog.computeResumeStartByte(1234L, 416))
    }

    @Test
    fun `ModelDownloadProgress computes percent safely`() {
        val unknown = ModelDownloadProgress("m", DownloadState.RUNNING, downloadedBytes = 100L, totalBytes = -1L)
        assertNull(unknown.progressPercent)

        val mid = ModelDownloadProgress("m", DownloadState.RUNNING, downloadedBytes = 50L, totalBytes = 200L)
        assertEquals(25, mid.progressPercent)

        val over = ModelDownloadProgress("m", DownloadState.RUNNING, downloadedBytes = 250L, totalBytes = 200L)
        assertEquals(100, over.progressPercent)
    }
}
