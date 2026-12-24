package com.gehihiwibu.android.config

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class AgentConfigTest {

    @Test
    fun defaults_matchDesktopEnvExample() {
        val config = AgentConfig.defaults()
        assertEquals("", config.geminiApiKey)
        assertEquals("ja-jp-assistant-7", config.voice)
        assertEquals("minimal", config.thinkingLevel)
        assertEquals("medium", config.mediaResolution)
        assertEquals("anime_cute", config.voiceFxPreset)
        assertEquals("", config.voicePitchSemitones)
        assertEquals("", config.voiceFormantBrightness)
        assertEquals("", config.voiceChestCutDb)
        assertEquals("", config.tavilyApiKey)
        assertEquals("https://api.tavily.com/search", config.tavilyApiUrl)
        assertEquals(50, config.maxToolCallsPerTurn)
        assertFalse(config.enableLocalVlm)
        assertFalse(AgentConfig.THINKING_LEVELS.contains(""))
        assertEquals(listOf("minimal", "low", "medium", "high"), AgentConfig.THINKING_LEVELS)

        val tools = config.enabledTools
        assertTrue(tools.webSearch)
        assertTrue(tools.typeText)
        assertTrue(tools.clipboard)
        assertTrue(tools.wait)
        assertTrue(tools.clickScreen)
        assertTrue(tools.scrollScreen)
        assertTrue(tools.dragScreen)
        assertTrue(tools.systemControl)
        assertTrue(tools.deviceControl)
    }

    @Test
    fun validate_rejectsBlankGeminiApiKey() {
        val config = AgentConfig(geminiApiKey = "   ")
        assertFalse(config.validate().isEmpty())
    }

    @Test
    fun validate_acceptsMinimalValidConfig() {
        val config = AgentConfig(geminiApiKey = "test-key")
        assertTrue(config.validate().isEmpty())
    }

    @Test
    fun validate_rejectsBlankOrInvalidThinkingLevelAndMediaResolution() {
        assertFalse(AgentConfig(geminiApiKey = "k", thinkingLevel = "").validate().isEmpty())
        assertFalse(AgentConfig(geminiApiKey = "k", thinkingLevel = "ultra").validate().isEmpty())
        assertFalse(AgentConfig(geminiApiKey = "k", mediaResolution = "4k").validate().isEmpty())
        assertTrue(AgentConfig(geminiApiKey = "k", mediaResolution = "auto").validate().isEmpty())
    }

    @Test
    fun validate_rejectsInvalidVoiceFxValues() {
        assertFalse(AgentConfig(geminiApiKey = "k", voiceFxPreset = "chipmunk").validate().isEmpty())
        assertFalse(AgentConfig(geminiApiKey = "k", voicePitchSemitones = "20.0").validate().isEmpty())
        assertFalse(AgentConfig(geminiApiKey = "k", voicePitchSemitones = "NaN").validate().isEmpty())
        assertFalse(AgentConfig(geminiApiKey = "k", voiceFormantBrightness = "1.5").validate().isEmpty())
        assertFalse(AgentConfig(geminiApiKey = "k", voiceChestCutDb = "-13.0").validate().isEmpty())
        assertFalse(AgentConfig(geminiApiKey = "k", voiceChestCutDb = "7.0").validate().isEmpty())
    }

    @Test
    fun validate_rejectsInvalidTavilyUrlAndToolBudget() {
        assertFalse(AgentConfig(geminiApiKey = "k", tavilyApiUrl = "ftp://example.com").validate().isEmpty())
        assertFalse(AgentConfig(geminiApiKey = "k", tavilyApiUrl = "not-a-url").validate().isEmpty())
        assertFalse(AgentConfig(geminiApiKey = "k", maxToolCallsPerTurn = 0).validate().isEmpty())
        assertFalse(AgentConfig(geminiApiKey = "k", maxToolCallsPerTurn = 501).validate().isEmpty())
        assertTrue(AgentConfig(geminiApiKey = "k", maxToolCallsPerTurn = 1).validate().isEmpty())
        assertTrue(AgentConfig(geminiApiKey = "k", maxToolCallsPerTurn = 500).validate().isEmpty())
    }

    @Test
    fun toSessionConfigJson_emitsDefaultsAndOmitsLegacyFields() {
        val config = AgentConfig(
            geminiApiKey = "  my-secret  ",
            tavilyApiKey = "   ",
            enableLocalVlm = false
        )

        val json = JSONObject(config.toSessionConfigJson())
        assertEquals("my-secret", json.getString("gemini_api_key"))
        assertEquals("ja-jp-assistant-7", json.getString("voice"))
        assertEquals("minimal", json.getString("thinking_level"))
        assertEquals("medium", json.getString("media_resolution"))
        assertEquals("https://api.tavily.com/search", json.getString("tavily_api_url"))
        assertEquals(50, json.getInt("max_tool_calls_per_turn"))
        assertFalse(json.has("gemini_model"))
        assertFalse(json.has("language_code"))
        assertFalse(json.has("proactive_video"))
        assertFalse(json.has("tavily_api_key"))
        assertFalse(json.has("vlm"))
        assertFalse(json.getBoolean("enable_local_vlm"))

        val fx = json.getJSONObject("voice_fx")
        assertEquals("anime_cute", fx.getString("preset"))
        assertFalse(fx.has("pitch_semitones"))
        assertFalse(fx.has("formant_brightness"))
        assertFalse(fx.has("chest_cut_db"))

        val tools = json.getJSONObject("enabled_tools")
        assertTrue(tools.getBoolean("web_search"))
        assertTrue(tools.getBoolean("type_text"))
        assertTrue(tools.getBoolean("clipboard"))
        assertTrue(tools.getBoolean("wait"))
        assertTrue(tools.getBoolean("click_screen"))
        assertTrue(tools.getBoolean("scroll_screen"))
        assertTrue(tools.getBoolean("drag_screen"))
        assertTrue(tools.getBoolean("system_control"))
        assertTrue(tools.getBoolean("device_control"))
    }

    @Test
    fun toSessionConfigJson_emitsFullOverrides() {
        val config = AgentConfig(
            geminiApiKey = "k",
            voice = "Puck",
            thinkingLevel = "HIGH",
            mediaResolution = "auto",
            voiceFxPreset = "anime_soft",
            voicePitchSemitones = "2.4",
            voiceFormantBrightness = "0.35",
            voiceChestCutDb = "-4.5",
            tavilyApiKey = "tvly-123",
            tavilyApiUrl = "https://tavily.local/search",
            maxToolCallsPerTurn = 120,
            enabledTools = EnabledToolsConfig(
                webSearch = false,
                deviceControl = false
            ),
            enableLocalVlm = true
        )

        val json = JSONObject(config.toSessionConfigJson())
        assertEquals("Puck", json.getString("voice"))
        assertEquals("high", json.getString("thinking_level"))
        assertEquals("auto", json.getString("media_resolution"))
        assertEquals("tvly-123", json.getString("tavily_api_key"))
        assertEquals("https://tavily.local/search", json.getString("tavily_api_url"))
        assertEquals(120, json.getInt("max_tool_calls_per_turn"))
        assertTrue(json.getBoolean("enable_local_vlm"))

        val fx = json.getJSONObject("voice_fx")
        assertEquals("anime_soft", fx.getString("preset"))
        assertEquals(2.4, fx.getDouble("pitch_semitones"), 1e-6)
        assertEquals(0.35, fx.getDouble("formant_brightness"), 1e-6)
        assertEquals(-4.5, fx.getDouble("chest_cut_db"), 1e-6)

        val tools = json.getJSONObject("enabled_tools")
        assertFalse(tools.getBoolean("web_search"))
        assertFalse(tools.getBoolean("device_control"))
        assertTrue(tools.getBoolean("type_text"))
    }
}
