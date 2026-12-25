package com.gehihiservant.android.config

import com.gehihiservant.android.uniffi.AndroidSessionConfig
import com.gehihiservant.android.uniffi.AndroidToolsEnableConfig
import com.gehihiservant.android.uniffi.AndroidVoiceFxConfig
import java.net.URI

data class EnabledToolsConfig(
    val webSearch: Boolean = true,
    val typeText: Boolean = true,
    val clipboard: Boolean = true,
    val wait: Boolean = true,
    val clickScreen: Boolean = true,
    val scrollScreen: Boolean = true,
    val dragScreen: Boolean = true,
    val systemControl: Boolean = true,
    val deviceControl: Boolean = true
) {
    fun toBridgeConfig(): AndroidToolsEnableConfig = AndroidToolsEnableConfig(
        webSearch = webSearch,
        typeText = typeText,
        clipboard = clipboard,
        wait = wait,
        clickScreen = clickScreen,
        scrollScreen = scrollScreen,
        dragScreen = dragScreen,
        systemControl = systemControl,
        deviceControl = deviceControl
    )
}

data class AgentConfig(
    val geminiApiKey: String = "",
    val voice: String = DEFAULT_VOICE,
    val thinkingLevel: String = DEFAULT_THINKING_LEVEL,
    val mediaResolution: String = DEFAULT_MEDIA_RESOLUTION,
    val voiceFxPreset: String = DEFAULT_VOICE_FX_PRESET,
    val voicePitchSemitones: String = "",
    val voiceFormantBrightness: String = "",
    val voiceChestCutDb: String = "",
    val tavilyApiKey: String = "",
    val tavilyApiUrl: String = DEFAULT_TAVILY_API_URL,
    val maxToolCallsPerTurn: Int = DEFAULT_MAX_TOOL_CALLS_PER_TURN,
    val enabledTools: EnabledToolsConfig = EnabledToolsConfig(),
    val enableLocalVlm: Boolean = false
) {
    fun validate(): List<String> {
        val errors = mutableListOf<String>()
        if (geminiApiKey.isBlank()) {
            errors.add("Gemini API Key không được để trống.")
        }
        if (voice.isBlank()) {
            errors.add("Giọng nói không được để trống.")
        }
        val normalizedThinking = thinkingLevel.trim().lowercase()
        if (normalizedThinking !in THINKING_LEVELS) {
            errors.add("Mức suy luận không hợp lệ (chọn: ${THINKING_LEVELS.joinToString(", ")}).")
        }
        val normalizedRes = mediaResolution.trim().lowercase()
        if (normalizedRes !in MEDIA_RESOLUTIONS) {
            errors.add("Độ phân giải media không hợp lệ (chọn: ${MEDIA_RESOLUTIONS.joinToString(", ")}).")
        }
        val normalizedFxPreset = voiceFxPreset.trim().lowercase()
        if (normalizedFxPreset !in VOICE_FX_PRESETS) {
            errors.add("Preset Voice FX không hợp lệ (chọn: ${VOICE_FX_PRESETS.joinToString(", ")}).")
        }
        validateOptionalFloat(
            raw = voicePitchSemitones,
            label = "Pitch (semitones)",
            min = MIN_VOICE_PITCH_SEMITONES,
            max = MAX_VOICE_PITCH_SEMITONES,
            errors = errors
        )
        validateOptionalFloat(
            raw = voiceFormantBrightness,
            label = "Formant brightness",
            min = MIN_VOICE_FORMANT_BRIGHTNESS,
            max = MAX_VOICE_FORMANT_BRIGHTNESS,
            errors = errors
        )
        validateOptionalFloat(
            raw = voiceChestCutDb,
            label = "Chest cut (dB)",
            min = MIN_VOICE_CHEST_CUT_DB,
            max = MAX_VOICE_CHEST_CUT_DB,
            errors = errors
        )
        val trimmedTavilyUrl = tavilyApiUrl.trim()
        if (!isValidHttpUrl(trimmedTavilyUrl)) {
            errors.add("Tavily API URL phải bắt đầu bằng http:// hoặc https:// và hợp lệ.")
        }
        if (maxToolCallsPerTurn !in MIN_MAX_TOOL_CALLS_PER_TURN..MAX_MAX_TOOL_CALLS_PER_TURN) {
            errors.add(
                "Giới hạn tool mỗi lượt phải nằm trong khoảng $MIN_MAX_TOOL_CALLS_PER_TURN..$MAX_MAX_TOOL_CALLS_PER_TURN."
            )
        }
        return errors
    }

    fun toBridgeConfig(): AndroidSessionConfig = AndroidSessionConfig(
        geminiApiKey = geminiApiKey.trim(),
        geminiWsUrl = null,
        voice = voice.trim(),
        thinkingLevel = thinkingLevel.trim().lowercase(),
        mediaResolution = mediaResolution.trim().lowercase(),
        voiceFx = AndroidVoiceFxConfig(
            preset = voiceFxPreset.trim().lowercase(),
            pitchSemitones = voicePitchSemitones.trim().toFloatOrNull()?.takeIf { it.isFinite() },
            formantBrightness = voiceFormantBrightness.trim().toFloatOrNull()?.takeIf { it.isFinite() },
            chestCutDb = voiceChestCutDb.trim().toFloatOrNull()?.takeIf { it.isFinite() }
        ),
        maxToolCallsPerTurn = maxToolCallsPerTurn.toUInt(),
        enabledTools = enabledTools.toBridgeConfig(),
        proactiveVideo = true,
        enableSessionResumption = true,
        initialScreenActive = true,
        greetOnConnect = true,
        enableAudio = true,
        tavilyApiKey = tavilyApiKey.trim().takeIf { it.isNotEmpty() },
        tavilyApiUrl = tavilyApiUrl.trim().ifEmpty { DEFAULT_TAVILY_API_URL },
        enableLocalVlm = enableLocalVlm
    )

    private fun validateOptionalFloat(
        raw: String,
        label: String,
        min: Double,
        max: Double,
        errors: MutableList<String>
    ) {
        val trimmed = raw.trim()
        if (trimmed.isEmpty()) return
        val value = trimmed.toDoubleOrNull()
        if (value == null || !value.isFinite() || value !in min..max) {
            errors.add("$label phải là số thực trong khoảng $min..$max.")
        }
    }

    private fun isValidHttpUrl(raw: String): Boolean {
        if (raw.isEmpty()) return false
        return try {
            val uri = URI(raw)
            val scheme = uri.scheme?.lowercase()
            (scheme == "http" || scheme == "https") && !uri.host.isNullOrBlank()
        } catch (_: Exception) {
            false
        }
    }

    companion object {
        const val DEFAULT_VOICE = "ja-jp-assistant-7"
        const val DEFAULT_THINKING_LEVEL = "minimal"
        const val DEFAULT_MEDIA_RESOLUTION = "medium"
        const val DEFAULT_VOICE_FX_PRESET = "off"
        const val DEFAULT_TAVILY_API_URL = "https://api.tavily.com/search"
        const val DEFAULT_MAX_TOOL_CALLS_PER_TURN = 50
        const val MIN_MAX_TOOL_CALLS_PER_TURN = 1
        const val MAX_MAX_TOOL_CALLS_PER_TURN = 500

        const val MIN_VOICE_PITCH_SEMITONES = -12.0
        const val MAX_VOICE_PITCH_SEMITONES = 12.0
        const val MIN_VOICE_FORMANT_BRIGHTNESS = -1.0
        const val MAX_VOICE_FORMANT_BRIGHTNESS = 1.0
        const val MIN_VOICE_CHEST_CUT_DB = -12.0
        const val MAX_VOICE_CHEST_CUT_DB = 6.0

        val THINKING_LEVELS = listOf("minimal", "low", "medium", "high")
        val MEDIA_RESOLUTIONS = listOf("low", "medium", "high", "auto")
        val VOICE_FX_PRESETS = listOf("off", "anime_soft", "anime_cute", "anime_bright", "custom")

        fun defaults(): AgentConfig = AgentConfig()
    }
}
