package com.gehihiwibu.android.config

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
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
    fun toBridgeConfig_emitsTypedDefaults() {
        val config = AgentConfig(
            geminiApiKey = "  my-secret  ",
            tavilyApiKey = "   ",
            enableLocalVlm = false
        )

        val bridge = config.toBridgeConfig()
        assertEquals("my-secret", bridge.geminiApiKey)
        assertEquals("ja-jp-assistant-7", bridge.voice)
        assertEquals("minimal", bridge.thinkingLevel)
        assertEquals("medium", bridge.mediaResolution)
        assertEquals("https://api.tavily.com/search", bridge.tavilyApiUrl)
        assertEquals(50u, bridge.maxToolCallsPerTurn)
        assertNull(bridge.tavilyApiKey)
        assertFalse(bridge.enableLocalVlm)
        assertEquals("anime_cute", bridge.voiceFx.preset)
        assertNull(bridge.voiceFx.pitchSemitones)
        assertNull(bridge.voiceFx.formantBrightness)
        assertNull(bridge.voiceFx.chestCutDb)
        assertTrue(bridge.enabledTools.webSearch)
        assertTrue(bridge.enabledTools.deviceControl)
    }

    @Test
    fun toBridgeConfig_emitsFullOverrides() {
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

        val bridge = config.toBridgeConfig()
        assertEquals("Puck", bridge.voice)
        assertEquals("high", bridge.thinkingLevel)
        assertEquals("auto", bridge.mediaResolution)
        assertEquals("tvly-123", bridge.tavilyApiKey)
        assertEquals("https://tavily.local/search", bridge.tavilyApiUrl)
        assertEquals(120u, bridge.maxToolCallsPerTurn)
        assertTrue(bridge.enableLocalVlm)
        assertEquals("anime_soft", bridge.voiceFx.preset)
        assertEquals(2.4f, bridge.voiceFx.pitchSemitones!!, 1e-5f)
        assertEquals(0.35f, bridge.voiceFx.formantBrightness!!, 1e-5f)
        assertEquals(-4.5f, bridge.voiceFx.chestCutDb!!, 1e-5f)
        assertFalse(bridge.enabledTools.webSearch)
        assertFalse(bridge.enabledTools.deviceControl)
        assertTrue(bridge.enabledTools.typeText)
    }
}
