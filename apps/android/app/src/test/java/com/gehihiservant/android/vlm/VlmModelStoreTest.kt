package com.gehihiservant.android.vlm

import java.io.ByteArrayInputStream
import java.io.File
import java.nio.file.Files
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Before
import org.junit.Test

class VlmModelStoreTest {

    private lateinit var tempDir: File
    private lateinit var prefs: InMemoryPrefs
    private lateinit var store: VlmModelStore

    @Before
    fun setUp() {
        tempDir = Files.createTempDirectory("vlm_model_store_test").toFile()
        prefs = InMemoryPrefs()
        store = VlmModelStore(tempDir, prefs)
    }

    @After
    fun tearDown() {
        tempDir.deleteRecursively()
    }

    @Test
    fun `importFromStream stores model auto-selects active and leaves no part file`() {
        val payload = "fake-litertlm-weights".toByteArray()
        val imported = store.importFromStream("gemma-4-E2B-it.litertlm", ByteArrayInputStream(payload))

        assertEquals("gemma-4-e2b", imported.id)
        assertFalse(imported.isCustom)
        assertEquals(payload.size.toLong(), imported.sizeBytes)
        assertEquals("gemma-4-e2b", store.getActiveModelId())
        assertEquals("gemma-4-E2B-it.litertlm", store.resolveActiveModelFile()?.name)
        assertFalse(store.partFileFor("gemma-4-e2b").exists())
    }

    @Test
    fun `importFromStream rejects invalid filename traversal and empty stream`() {
        val badNames = listOf("evil.gguf", "../evil.litertlm", "dir/evil.litertlm", "")
        for (name in badNames) {
            try {
                store.importFromStream(name, ByteArrayInputStream("abc".toByteArray()))
                fail("Expected IllegalArgumentException for $name")
            } catch (_: IllegalArgumentException) {
                // expected
            }
        }

        try {
            store.importFromStream("empty.litertlm", ByteArrayInputStream(ByteArray(0)))
            fail("Expected IllegalArgumentException for empty stream")
        } catch (_: IllegalArgumentException) {
            // expected
        }

        assertTrue(store.modelsDir().listFiles().orEmpty().isEmpty())
    }

    @Test
    fun `listInstalled sorts presets first then custom by displayName`() {
        store.importFromStream("zeta.litertlm", ByteArrayInputStream("1".toByteArray()))
        store.importFromStream("alpha.litertlm", ByteArrayInputStream("12".toByteArray()))
        store.importFromStream("gemma-4-E4B-it.litertlm", ByteArrayInputStream("123".toByteArray()))
        store.importFromStream("gemma-4-E2B-it.litertlm", ByteArrayInputStream("1234".toByteArray()))

        // Ignore empty files and .part files
        File(store.modelsDir(), "zero.litertlm").writeBytes(ByteArray(0))
        File(store.modelsDir(), "partial.litertlm.part").writeBytes("part".toByteArray())

        val installed = store.listInstalled()
        assertEquals(listOf("gemma-4-e2b", "gemma-4-e4b", "alpha", "zeta"), installed.map { it.id })
        assertEquals(listOf(false, false, true, true), installed.map { it.isCustom })
    }

    @Test
    fun `deleteModel deletes model and part file and clears active with fallback`() {
        store.importFromStream("gemma-4-E2B-it.litertlm", ByteArrayInputStream("e2b".toByteArray()))
        store.importFromStream("custom-a.litertlm", ByteArrayInputStream("cust".toByteArray()))
        store.partFileFor("gemma-4-e2b").writeBytes("stale-part".toByteArray())

        assertEquals("gemma-4-e2b", store.getActiveModelId())
        assertTrue(store.deleteModel("gemma-4-e2b"))
        assertFalse(store.modelFileFor("gemma-4-e2b").exists())
        assertFalse(store.partFileFor("gemma-4-e2b").exists())
        assertNull(store.getActiveModelId())

        // resolveActiveModelFile falls back to remaining valid model
        val fallback = store.resolveActiveModelFile()
        assertNotNull(fallback)
        assertEquals("custom-a.litertlm", fallback?.name)

        // deleting last model returns null on resolveActiveModelFile
        assertTrue(store.deleteModel("custom-a"))
        assertNull(store.resolveActiveModelFile())
    }

    @Test
    fun `preferred backend persists and defaults to AUTO`() {
        assertEquals(LocalVlmBackend.AUTO, store.getPreferredBackend())
        store.setPreferredBackend(LocalVlmBackend.GPU)
        assertEquals(LocalVlmBackend.GPU, store.getPreferredBackend())
        store.setPreferredBackend(LocalVlmBackend.CPU)
        assertEquals(LocalVlmBackend.CPU, store.getPreferredBackend())
    }

    private class InMemoryPrefs : VlmModelPrefs {
        private val map = mutableMapOf<String, String>()
        override fun getString(key: String): String? = map[key]
        override fun putString(key: String, value: String?) {
            if (value == null) map.remove(key) else map[key] = value
        }
    }
}
