package com.gehihiwibu.android.config

import android.content.Context
import android.content.SharedPreferences

class AgentConfigStore(context: Context) {
    private val prefs: SharedPreferences =
        context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)

    fun load(): AgentConfig {
        return AgentConfig(
            geminiApiKey = prefs.getString(KEY_GEMINI_API_KEY, "") ?: "",
            geminiModel = prefs.getString(KEY_GEMINI_MODEL, AgentConfig.DEFAULT_GEMINI_MODEL)
                ?: AgentConfig.DEFAULT_GEMINI_MODEL,
            voice = prefs.getString(KEY_VOICE, AgentConfig.DEFAULT_VOICE)
                ?: AgentConfig.DEFAULT_VOICE,
            thinkingLevel = prefs.getString(KEY_THINKING_LEVEL, "") ?: "",
            mediaResolution = prefs.getString(
                KEY_MEDIA_RESOLUTION,
                AgentConfig.DEFAULT_MEDIA_RESOLUTION
            ) ?: AgentConfig.DEFAULT_MEDIA_RESOLUTION,
            proactiveVideo = prefs.getBoolean(KEY_PROACTIVE_VIDEO, true),
            tavilyApiKey = prefs.getString(KEY_TAVILY_API_KEY, "") ?: "",
            enableLocalVlm = prefs.getBoolean(KEY_ENABLE_LOCAL_VLM, false)
        )
    }

    fun save(config: AgentConfig) {
        prefs.edit()
            .putString(KEY_GEMINI_API_KEY, config.geminiApiKey.trim())
            .putString(KEY_GEMINI_MODEL, config.geminiModel.trim())
            .putString(KEY_VOICE, config.voice.trim())
            .putString(KEY_THINKING_LEVEL, config.thinkingLevel.trim())
            .putString(KEY_MEDIA_RESOLUTION, config.mediaResolution.trim())
            .putBoolean(KEY_PROACTIVE_VIDEO, config.proactiveVideo)
            .putString(KEY_TAVILY_API_KEY, config.tavilyApiKey.trim())
            .putBoolean(KEY_ENABLE_LOCAL_VLM, config.enableLocalVlm)
            .apply()
    }

    companion object {
        const val PREFS_NAME = "gehihi_wibu_config"

        private const val KEY_GEMINI_API_KEY = "gemini_api_key"
        private const val KEY_GEMINI_MODEL = "gemini_model"
        private const val KEY_VOICE = "voice"
        private const val KEY_THINKING_LEVEL = "thinking_level"
        private const val KEY_MEDIA_RESOLUTION = "media_resolution"
        private const val KEY_PROACTIVE_VIDEO = "proactive_video"
        private const val KEY_TAVILY_API_KEY = "tavily_api_key"
        private const val KEY_ENABLE_LOCAL_VLM = "enable_local_vlm"
    }
}
