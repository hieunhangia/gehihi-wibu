package com.gehihiwibu.android.config

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class AgentConfigTest {

    @Test
    fun validate_rejectsBlankGeminiApiKey() {
        val config = AgentConfig(geminiApiKey = "   ")
        val errors = config.validate()
        assertFalse(errors.isEmpty())
    }

    @Test
    fun validate_acceptsMinimalValidConfig() {
        val config = AgentConfig(geminiApiKey = "test-key")
        assertTrue(config.validate().isEmpty())
    }

    @Test
    fun validate_checksVlmFieldsOnlyWhenEnabled() {
        val disabled = AgentConfig(
            geminiApiKey = "test-key",
            vlm = VlmConfig(enabled = false, profile = "invalid", baseUrl = "")
        )
        assertTrue(disabled.validate().isEmpty())

        val missingUrl = AgentConfig(
            geminiApiKey = "test-key",
            vlm = VlmConfig(enabled = true, profile = "holo3.1", baseUrl = "  ")
        )
        assertEquals(1, missingUrl.validate().size)

        val badProfile = AgentConfig(
            geminiApiKey = "test-key",
            vlm = VlmConfig(enabled = true, profile = "other", baseUrl = "http://127.0.0.1:8000/v1")
        )
        assertEquals(1, badProfile.validate().size)

        val validVlm = AgentConfig(
            geminiApiKey = "test-key",
            vlm = VlmConfig(enabled = true, profile = "lfm3-vl", baseUrl = "http://127.0.0.1:8000/v1")
        )
        assertTrue(validVlm.validate().isEmpty())
    }

    @Test
    fun toSessionConfigJson_omitsBlankOptionalFieldsAndDisabledVlm() {
        val config = AgentConfig(
            geminiApiKey = "  my-secret  ",
            geminiModel = "gemini-4-live",
            voice = "Aoede",
            thinkingLevel = "",
            mediaResolution = "medium",
            proactiveVideo = true,
            tavilyApiKey = "   ",
            vlm = VlmConfig(enabled = false, baseUrl = "http://example.com")
        )

        val json = JSONObject(config.toSessionConfigJson())
        assertEquals("my-secret", json.getString("gemini_api_key"))
        assertEquals("gemini-4-live", json.getString("gemini_model"))
        assertEquals("Aoede", json.getString("voice"))
        assertEquals("medium", json.getString("media_resolution"))
        assertTrue(json.getBoolean("proactive_video"))
        assertFalse(json.has("thinking_level"))
        assertFalse(json.has("tavily_api_key"))
        assertFalse(json.has("vlm"))
    }

    @Test
    fun toSessionConfigJson_includesVlmWhenEnabled() {
        val config = AgentConfig(
            geminiApiKey = "k",
            thinkingLevel = "high",
            tavilyApiKey = "tvly-123",
            vlm = VlmConfig(
                enabled = true,
                profile = "holo3.1",
                baseUrl = " http://127.0.0.1:8000/v1 ",
                model = "custom-vlm",
                apiKey = "   "
            )
        )

        val json = JSONObject(config.toSessionConfigJson())
        assertEquals("high", json.getString("thinking_level"))
        assertEquals("tvly-123", json.getString("tavily_api_key"))
        assertTrue(json.has("vlm"))

        val vlm = json.getJSONObject("vlm")
        assertEquals("holo3.1", vlm.getString("profile"))
        assertEquals("http://127.0.0.1:8000/v1", vlm.getString("base_url"))
        assertEquals("custom-vlm", vlm.getString("model"))
        assertFalse(vlm.has("api_key"))
    }
}
