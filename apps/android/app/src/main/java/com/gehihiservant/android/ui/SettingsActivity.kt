package com.gehihiservant.android.ui

import android.content.Intent
import android.os.Bundle
import android.view.View
import android.widget.ArrayAdapter
import androidx.appcompat.app.AppCompatActivity
import androidx.core.content.ContextCompat
import com.gehihiservant.android.R
import com.gehihiservant.android.config.AgentConfig
import com.gehihiservant.android.config.AgentConfigStore
import com.gehihiservant.android.config.EnabledToolsConfig
import com.gehihiservant.android.databinding.ActivitySettingsBinding
import com.gehihiservant.android.vlm.VlmModelCatalog
import com.gehihiservant.android.vlm.VlmModelManager
import com.google.android.material.dialog.MaterialAlertDialogBuilder
import java.util.Locale

class SettingsActivity : AppCompatActivity() {

    private lateinit var binding: ActivitySettingsBinding
    private lateinit var configStore: AgentConfigStore

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        binding = ActivitySettingsBinding.inflate(layoutInflater)
        setContentView(binding.root)

        configStore = AgentConfigStore(this)

        binding.toolbarSettings.setNavigationOnClickListener { finish() }

        setupDropdowns()
        loadConfigIntoForm(configStore.load())
        bindControls()
    }

    override fun onResume() {
        super.onResume()
        updateActiveVlmSummary()
    }

    private fun setupDropdowns() {
        binding.inputThinkingLevel.setAdapter(
            ArrayAdapter(
                this,
                android.R.layout.simple_dropdown_item_1line,
                AgentConfig.THINKING_LEVELS
            )
        )
        binding.inputMediaResolution.setAdapter(
            ArrayAdapter(
                this,
                android.R.layout.simple_dropdown_item_1line,
                AgentConfig.MEDIA_RESOLUTIONS
            )
        )
        binding.inputVoiceFxPreset.setAdapter(
            ArrayAdapter(
                this,
                android.R.layout.simple_dropdown_item_1line,
                AgentConfig.VOICE_FX_PRESETS
            )
        )

        binding.inputVoiceFxPreset.setOnItemClickListener { _, _, _, _ ->
            updateVoiceFxOverridesVisibility(
                binding.inputVoiceFxPreset.text?.toString().orEmpty()
            )
        }
    }

    private fun loadConfigIntoForm(config: AgentConfig) {
        binding.inputGeminiApiKey.setText(config.geminiApiKey)
        binding.inputVoice.setText(config.voice)
        binding.inputThinkingLevel.setText(config.thinkingLevel, false)
        binding.inputMediaResolution.setText(config.mediaResolution, false)

        binding.inputVoiceFxPreset.setText(config.voiceFxPreset, false)
        binding.inputVoicePitch.setText(config.voicePitchSemitones)
        binding.inputVoiceFormant.setText(config.voiceFormantBrightness)
        binding.inputVoiceChestCut.setText(config.voiceChestCutDb)
        updateVoiceFxOverridesVisibility(config.voiceFxPreset)

        binding.inputTavilyApiKey.setText(config.tavilyApiKey)
        binding.inputTavilyApiUrl.setText(config.tavilyApiUrl)

        binding.switchLocalVlmEnabled.isChecked = config.enableLocalVlm
        updateActiveVlmSummary()

        binding.inputMaxToolCallsPerTurn.setText(
            String.format(Locale.US, "%d", config.maxToolCallsPerTurn)
        )
        binding.switchToolWebSearch.isChecked = config.enabledTools.webSearch
        binding.switchToolTypeText.isChecked = config.enabledTools.typeText
        binding.switchToolClipboard.isChecked = config.enabledTools.clipboard
        binding.switchToolWait.isChecked = config.enabledTools.wait
        binding.switchToolClickScreen.isChecked = config.enabledTools.clickScreen
        binding.switchToolScrollScreen.isChecked = config.enabledTools.scrollScreen
        binding.switchToolDragScreen.isChecked = config.enabledTools.dragScreen
        binding.switchToolSystemControl.isChecked = config.enabledTools.systemControl
        binding.switchToolDeviceControl.isChecked = config.enabledTools.deviceControl
    }

    private fun updateVoiceFxOverridesVisibility(preset: String) {
        val normalized = preset.trim().lowercase()
        binding.containerVoiceFxOverrides.visibility =
            if (normalized == "off") View.GONE else View.VISIBLE
    }

    private fun updateActiveVlmSummary() {
        val modelManager = VlmModelManager(this)
        val installed = modelManager.listInstalled()
        val activeId = modelManager.getActiveModelId()
        val active = installed.firstOrNull { it.id == activeId } ?: installed.firstOrNull()
        binding.textActiveVlmModel.text = if (active != null) {
            getString(
                R.string.status_local_vlm_active,
                active.displayName,
                VlmModelCatalog.formatBytes(active.sizeBytes)
            )
        } else {
            getString(R.string.status_local_vlm_none)
        }
    }

    private fun bindControls() {
        binding.btnManageVlmModels.setOnClickListener {
            startActivity(Intent(this, VlmModelsActivity::class.java))
        }

        binding.btnSaveSettings.setOnClickListener {
            saveSettings()
        }

        binding.btnResetDefaults.setOnClickListener {
            MaterialAlertDialogBuilder(this)
                .setTitle(R.string.dialog_reset_defaults_title)
                .setMessage(R.string.dialog_reset_defaults_message)
                .setNegativeButton(R.string.btn_cancel, null)
                .setPositiveButton(R.string.btn_reset_confirm) { _, _ ->
                    val defaults = configStore.resetToDefaults(preserveApiKeys = true)
                    loadConfigIntoForm(defaults)
                    showFeedback(getString(R.string.msg_defaults_restored), isError = false)
                }
                .show()
        }
    }

    private fun saveSettings() {
        val rawMaxToolCalls = binding.inputMaxToolCallsPerTurn.text?.toString()?.trim().orEmpty()
        val parsedMaxToolCalls = rawMaxToolCalls.toIntOrNull()
        if (parsedMaxToolCalls == null) {
            showFeedback(
                getString(
                    R.string.err_invalid_max_tool_calls,
                    AgentConfig.MIN_MAX_TOOL_CALLS_PER_TURN,
                    AgentConfig.MAX_MAX_TOOL_CALLS_PER_TURN
                ),
                isError = true
            )
            return
        }

        val voice = binding.inputVoice.text?.toString().orEmpty().trim()
            .ifEmpty { AgentConfig.DEFAULT_VOICE }
        val thinkingLevel = binding.inputThinkingLevel.text?.toString().orEmpty().trim()
            .ifEmpty { AgentConfig.DEFAULT_THINKING_LEVEL }
        val mediaResolution = binding.inputMediaResolution.text?.toString().orEmpty().trim()
            .ifEmpty { AgentConfig.DEFAULT_MEDIA_RESOLUTION }
        val voiceFxPreset = binding.inputVoiceFxPreset.text?.toString().orEmpty().trim()
            .ifEmpty { AgentConfig.DEFAULT_VOICE_FX_PRESET }
        val tavilyApiUrl = binding.inputTavilyApiUrl.text?.toString().orEmpty().trim()
            .ifEmpty { AgentConfig.DEFAULT_TAVILY_API_URL }

        val candidate = AgentConfig(
            geminiApiKey = binding.inputGeminiApiKey.text?.toString().orEmpty(),
            voice = voice,
            thinkingLevel = thinkingLevel,
            mediaResolution = mediaResolution,
            voiceFxPreset = voiceFxPreset,
            voicePitchSemitones = binding.inputVoicePitch.text?.toString().orEmpty(),
            voiceFormantBrightness = binding.inputVoiceFormant.text?.toString().orEmpty(),
            voiceChestCutDb = binding.inputVoiceChestCut.text?.toString().orEmpty(),
            tavilyApiKey = binding.inputTavilyApiKey.text?.toString().orEmpty(),
            tavilyApiUrl = tavilyApiUrl,
            maxToolCallsPerTurn = parsedMaxToolCalls,
            enabledTools = EnabledToolsConfig(
                webSearch = binding.switchToolWebSearch.isChecked,
                typeText = binding.switchToolTypeText.isChecked,
                clipboard = binding.switchToolClipboard.isChecked,
                wait = binding.switchToolWait.isChecked,
                clickScreen = binding.switchToolClickScreen.isChecked,
                scrollScreen = binding.switchToolScrollScreen.isChecked,
                dragScreen = binding.switchToolDragScreen.isChecked,
                systemControl = binding.switchToolSystemControl.isChecked,
                deviceControl = binding.switchToolDeviceControl.isChecked
            ),
            enableLocalVlm = binding.switchLocalVlmEnabled.isChecked
        )

        val errors = candidate.validate()
        if (errors.isNotEmpty()) {
            showFeedback(errors.joinToString("\n"), isError = true)
            return
        }

        configStore.save(candidate)
        showFeedback(getString(R.string.msg_settings_saved), isError = false)
    }

    private fun showFeedback(message: String, isError: Boolean) {
        binding.textSettingsFeedback.visibility = View.VISIBLE
        binding.textSettingsFeedback.setTextColor(
            ContextCompat.getColor(
                this,
                if (isError) android.R.color.holo_red_dark else android.R.color.holo_green_dark
            )
        )
        binding.textSettingsFeedback.text = message
    }
}
