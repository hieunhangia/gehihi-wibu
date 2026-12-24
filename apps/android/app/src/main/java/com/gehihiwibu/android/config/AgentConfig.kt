package com.gehihiwibu.android.config

import org.json.JSONObject

data class AgentConfig(
    val geminiApiKey: String = "",
    val geminiModel: String = DEFAULT_GEMINI_MODEL,
    val voice: String = DEFAULT_VOICE,
    val thinkingLevel: String = "",
    val mediaResolution: String = DEFAULT_MEDIA_RESOLUTION,
    val proactiveVideo: Boolean = true,
    val tavilyApiKey: String = "",
    val enableLocalVlm: Boolean = false
) {
    fun validate(): List<String> {
        val errors = mutableListOf<String>()
        if (geminiApiKey.isBlank()) {
            errors.add("Gemini API Key không được để trống.")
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

        root.put("enable_local_vlm", enableLocalVlm)

        return root.toString()
    }

    companion object {
        const val DEFAULT_GEMINI_MODEL = "gemini-4-live"
        const val DEFAULT_VOICE = "Aoede"
        const val DEFAULT_MEDIA_RESOLUTION = "medium"
        val THINKING_LEVELS = listOf("", "minimal", "low", "medium", "high")
    }
}
