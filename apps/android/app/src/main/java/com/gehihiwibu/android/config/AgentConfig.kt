package com.gehihiwibu.android.config

import org.json.JSONObject

data class VlmConfig(
    val enabled: Boolean = false,
    val profile: String = DEFAULT_VLM_PROFILE,
    val baseUrl: String = "",
    val model: String = "",
    val apiKey: String = ""
) {
    companion object {
        const val DEFAULT_VLM_PROFILE = "holo3.1"
        val SUPPORTED_PROFILES = setOf("lfm3-vl", "holo3.1")
    }
}

data class AgentConfig(
    val geminiApiKey: String = "",
    val geminiModel: String = DEFAULT_GEMINI_MODEL,
    val voice: String = DEFAULT_VOICE,
    val thinkingLevel: String = "",
    val mediaResolution: String = DEFAULT_MEDIA_RESOLUTION,
    val proactiveVideo: Boolean = true,
    val tavilyApiKey: String = "",
    val vlm: VlmConfig = VlmConfig()
) {
    fun validate(): List<String> {
        val errors = mutableListOf<String>()
        if (geminiApiKey.isBlank()) {
            errors.add("Gemini API Key không được để trống.")
        }
        if (vlm.enabled) {
            if (vlm.baseUrl.isBlank()) {
                errors.add("VLM Base URL không được để trống khi bật VLM Grounding.")
            }
            if (vlm.profile.trim() !in VlmConfig.SUPPORTED_PROFILES) {
                errors.add("VLM profile phải là 'lfm3-vl' hoặc 'holo3.1'.")
            }
        }
        return errors
    }

    fun toSessionConfigJson(): String {
        val root = JSONObject()
        root.put("gemini_api_key", geminiApiKey.trim())

        geminiModel.trim().takeIf { it.isNotEmpty() }?.let {
            root.put("gemini_model", it)
        }
        voice.trim().takeIf { it.isNotEmpty() }?.let {
            root.put("voice", it)
        }
        thinkingLevel.trim().takeIf { it.isNotEmpty() }?.let {
            root.put("thinking_level", it)
        }
        mediaResolution.trim().takeIf { it.isNotEmpty() }?.let {
            root.put("media_resolution", it)
        }
        root.put("proactive_video", proactiveVideo)

        tavilyApiKey.trim().takeIf { it.isNotEmpty() }?.let {
            root.put("tavily_api_key", it)
        }

        if (vlm.enabled) {
            val vlmJson = JSONObject()
            vlmJson.put("profile", vlm.profile.trim())
            vlmJson.put("base_url", vlm.baseUrl.trim())
            vlm.model.trim().takeIf { it.isNotEmpty() }?.let {
                vlmJson.put("model", it)
            }
            vlm.apiKey.trim().takeIf { it.isNotEmpty() }?.let {
                vlmJson.put("api_key", it)
            }
            root.put("vlm", vlmJson)
        }

        return root.toString()
    }

    companion object {
        const val DEFAULT_GEMINI_MODEL = "gemini-4-live"
        const val DEFAULT_VOICE = "Aoede"
        const val DEFAULT_MEDIA_RESOLUTION = "medium"
        val THINKING_LEVELS = listOf("", "minimal", "low", "medium", "high")
    }
}
