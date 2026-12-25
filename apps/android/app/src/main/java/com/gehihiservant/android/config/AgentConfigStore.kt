package com.gehihiservant.android.config

import android.content.Context
import android.content.SharedPreferences
import androidx.core.content.edit

class AgentConfigStore(context: Context) {
    private val prefs: SharedPreferences =
        context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)

    fun load(): AgentConfig {
        val rawThinking = prefs.getString(KEY_THINKING_LEVEL, AgentConfig.DEFAULT_THINKING_LEVEL)
            ?.trim()
            ?.lowercase()
            .orEmpty()
        val thinkingLevel = if (rawThinking in AgentConfig.THINKING_LEVELS) {
            rawThinking
        } else {
            AgentConfig.DEFAULT_THINKING_LEVEL
        }

        val rawMediaRes = prefs.getString(KEY_MEDIA_RESOLUTION, AgentConfig.DEFAULT_MEDIA_RESOLUTION)
            ?.trim()
            ?.lowercase()
            .orEmpty()
        val mediaResolution = if (rawMediaRes in AgentConfig.MEDIA_RESOLUTIONS) {
            rawMediaRes
        } else {
            AgentConfig.DEFAULT_MEDIA_RESOLUTION
        }

        val rawFxPreset = prefs.getString(KEY_VOICE_FX_PRESET, AgentConfig.DEFAULT_VOICE_FX_PRESET)
            ?.trim()
            ?.lowercase()
            .orEmpty()
        val voiceFxPreset = if (rawFxPreset in AgentConfig.VOICE_FX_PRESETS) {
            rawFxPreset
        } else {
            AgentConfig.DEFAULT_VOICE_FX_PRESET
        }

        return AgentConfig(
            geminiApiKey = prefs.getString(KEY_GEMINI_API_KEY, "") ?: "",
            voice = prefs.getString(KEY_VOICE, AgentConfig.DEFAULT_VOICE)
                ?.takeIf { it.isNotBlank() }
                ?: AgentConfig.DEFAULT_VOICE,
            thinkingLevel = thinkingLevel,
            mediaResolution = mediaResolution,
            voiceFxPreset = voiceFxPreset,
            voicePitchSemitones = prefs.getString(KEY_VOICE_PITCH_SEMITONES, "") ?: "",
            voiceFormantBrightness = prefs.getString(KEY_VOICE_FORMANT_BRIGHTNESS, "") ?: "",
            voiceChestCutDb = prefs.getString(KEY_VOICE_CHEST_CUT_DB, "") ?: "",
            tavilyApiKey = prefs.getString(KEY_TAVILY_API_KEY, "") ?: "",
            tavilyApiUrl = prefs.getString(KEY_TAVILY_API_URL, AgentConfig.DEFAULT_TAVILY_API_URL)
                ?.takeIf { it.isNotBlank() }
                ?: AgentConfig.DEFAULT_TAVILY_API_URL,
            maxToolCallsPerTurn = prefs.getInt(
                KEY_MAX_TOOL_CALLS_PER_TURN,
                AgentConfig.DEFAULT_MAX_TOOL_CALLS_PER_TURN
            ).coerceIn(
                AgentConfig.MIN_MAX_TOOL_CALLS_PER_TURN,
                AgentConfig.MAX_MAX_TOOL_CALLS_PER_TURN
            ),
            enabledTools = EnabledToolsConfig(
                webSearch = prefs.getBoolean(KEY_TOOL_WEB_SEARCH, true),
                typeText = prefs.getBoolean(KEY_TOOL_TYPE_TEXT, true),
                clipboard = prefs.getBoolean(KEY_TOOL_CLIPBOARD, true),
                wait = prefs.getBoolean(KEY_TOOL_WAIT, true),
                clickScreen = prefs.getBoolean(KEY_TOOL_CLICK_SCREEN, true),
                scrollScreen = prefs.getBoolean(KEY_TOOL_SCROLL_SCREEN, true),
                dragScreen = prefs.getBoolean(KEY_TOOL_DRAG_SCREEN, true),
                systemControl = prefs.getBoolean(KEY_TOOL_SYSTEM_CONTROL, true),
                deviceControl = prefs.getBoolean(KEY_TOOL_DEVICE_CONTROL, true)
            ),
            enableLocalVlm = prefs.getBoolean(KEY_ENABLE_LOCAL_VLM, false)
        )
    }

    fun save(config: AgentConfig) {
        prefs.edit {
            putString(KEY_GEMINI_API_KEY, config.geminiApiKey.trim())
            putString(KEY_VOICE, config.voice.trim())
            putString(KEY_THINKING_LEVEL, config.thinkingLevel.trim().lowercase())
            putString(KEY_MEDIA_RESOLUTION, config.mediaResolution.trim().lowercase())
            putString(KEY_VOICE_FX_PRESET, config.voiceFxPreset.trim().lowercase())
            putString(KEY_VOICE_PITCH_SEMITONES, config.voicePitchSemitones.trim())
            putString(KEY_VOICE_FORMANT_BRIGHTNESS, config.voiceFormantBrightness.trim())
            putString(KEY_VOICE_CHEST_CUT_DB, config.voiceChestCutDb.trim())
            putString(KEY_TAVILY_API_KEY, config.tavilyApiKey.trim())
            putString(KEY_TAVILY_API_URL, config.tavilyApiUrl.trim())
            putInt(KEY_MAX_TOOL_CALLS_PER_TURN, config.maxToolCallsPerTurn)
            putBoolean(KEY_TOOL_WEB_SEARCH, config.enabledTools.webSearch)
            putBoolean(KEY_TOOL_TYPE_TEXT, config.enabledTools.typeText)
            putBoolean(KEY_TOOL_CLIPBOARD, config.enabledTools.clipboard)
            putBoolean(KEY_TOOL_WAIT, config.enabledTools.wait)
            putBoolean(KEY_TOOL_CLICK_SCREEN, config.enabledTools.clickScreen)
            putBoolean(KEY_TOOL_SCROLL_SCREEN, config.enabledTools.scrollScreen)
            putBoolean(KEY_TOOL_DRAG_SCREEN, config.enabledTools.dragScreen)
            putBoolean(KEY_TOOL_SYSTEM_CONTROL, config.enabledTools.systemControl)
            putBoolean(KEY_TOOL_DEVICE_CONTROL, config.enabledTools.deviceControl)
            putBoolean(KEY_ENABLE_LOCAL_VLM, config.enableLocalVlm)
        }
    }

    fun resetToDefaults(preserveApiKeys: Boolean = false): AgentConfig {
        val current = if (preserveApiKeys) load() else null
        val defaults = if (current != null) {
            AgentConfig.defaults().copy(
                geminiApiKey = current.geminiApiKey,
                tavilyApiKey = current.tavilyApiKey
            )
        } else {
            AgentConfig.defaults()
        }
        save(defaults)
        return defaults
    }

    companion object {
        const val PREFS_NAME = "gehihi_servant_config"

        private const val KEY_GEMINI_API_KEY = "gemini_api_key"
        private const val KEY_VOICE = "voice"
        private const val KEY_THINKING_LEVEL = "thinking_level"
        private const val KEY_MEDIA_RESOLUTION = "media_resolution"
        private const val KEY_VOICE_FX_PRESET = "voice_fx_preset"
        private const val KEY_VOICE_PITCH_SEMITONES = "voice_pitch_semitones"
        private const val KEY_VOICE_FORMANT_BRIGHTNESS = "voice_formant_brightness"
        private const val KEY_VOICE_CHEST_CUT_DB = "voice_chest_cut_db"
        private const val KEY_TAVILY_API_KEY = "tavily_api_key"
        private const val KEY_TAVILY_API_URL = "tavily_api_url"
        private const val KEY_MAX_TOOL_CALLS_PER_TURN = "max_tool_calls_per_turn"
        private const val KEY_TOOL_WEB_SEARCH = "tool_web_search_enabled"
        private const val KEY_TOOL_TYPE_TEXT = "tool_type_text_enabled"
        private const val KEY_TOOL_CLIPBOARD = "tool_clipboard_enabled"
        private const val KEY_TOOL_WAIT = "tool_wait_enabled"
        private const val KEY_TOOL_CLICK_SCREEN = "tool_click_screen_enabled"
        private const val KEY_TOOL_SCROLL_SCREEN = "tool_scroll_screen_enabled"
        private const val KEY_TOOL_DRAG_SCREEN = "tool_drag_screen_enabled"
        private const val KEY_TOOL_SYSTEM_CONTROL = "tool_system_control_enabled"
        private const val KEY_TOOL_DEVICE_CONTROL = "tool_device_control_enabled"
        private const val KEY_ENABLE_LOCAL_VLM = "enable_local_vlm"
    }
}
