package com.gehihiwibu.android.config

import android.content.Context
import android.content.SharedPreferences

class AgentConfigStore(context: Context) {
    private val prefs: SharedPreferences =
        context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)

    fun load(): AgentConfig {
        val vlm = VlmConfig(
            enabled = prefs.getBoolean(KEY_VLM_ENABLED, false),
            profile = prefs.getString(KEY_VLM_PROFILE, VlmConfig.DEFAULT_VLM_PROFILE)
                ?: VlmConfig.DEFAULT_VLM_PROFILE,
            baseUrl = prefs.getString(KEY_VLM_BASE_URL, "") ?: "",
            model = prefs.getString(KEY_VLM_MODEL, "") ?: "",
            apiKey = prefs.getString(KEY_VLM_API_KEY, "") ?: ""
        )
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
            vlm = vlm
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
            .putBoolean(KEY_VLM_ENABLED, config.vlm.enabled)
            .putString(KEY_VLM_PROFILE, config.vlm.profile.trim())
            .putString(KEY_VLM_BASE_URL, config.vlm.baseUrl.trim())
            .putString(KEY_VLM_MODEL, config.vlm.model.trim())
            .putString(KEY_VLM_API_KEY, config.vlm.apiKey.trim())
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
        private const val KEY_VLM_ENABLED = "vlm_enabled"
        private const val KEY_VLM_PROFILE = "vlm_profile"
        private const val KEY_VLM_BASE_URL = "vlm_base_url"
        private const val KEY_VLM_MODEL = "vlm_model"
        private const val KEY_VLM_API_KEY = "vlm_api_key"
    }
}
