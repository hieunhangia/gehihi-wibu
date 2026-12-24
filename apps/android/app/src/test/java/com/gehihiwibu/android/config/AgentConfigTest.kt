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
    fun toSessionConfigJson_emitsEnableLocalVlmFalseAndOmitsLegacyVlm() {
        val config = AgentConfig(
            geminiApiKey = "  my-secret  ",
            geminiModel = "gemini-4-live",
            voice = "Aoede",
            thinkingLevel = "",
            mediaResolution = "medium",
            proactiveVideo = true,
            tavilyApiKey = "   ",
            enableLocalVlm = false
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
        assertFalse(json.getBoolean("enable_local_vlm"))
    }

    @Test
    fun toSessionConfigJson_emitsEnableLocalVlmTrueAndOmitsLegacyVlm() {
        val config = AgentConfig(
            geminiApiKey = "k",
            thinkingLevel = "high",
            tavilyApiKey = "tvly-123",
            enableLocalVlm = true
        )

        val json = JSONObject(config.toSessionConfigJson())
        assertEquals("high", json.getString("thinking_level"))
        assertEquals("tvly-123", json.getString("tavily_api_key"))
        assertFalse(json.has("vlm"))
        assertTrue(json.getBoolean("enable_local_vlm"))
    }
}
