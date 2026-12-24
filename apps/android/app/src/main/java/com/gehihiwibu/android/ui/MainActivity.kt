package com.gehihiwibu.android.ui

import android.Manifest
import android.os.Build
import android.os.Bundle
import android.view.View
import android.widget.ArrayAdapter
import android.widget.TextView
import android.widget.Toast
import androidx.activity.result.contract.ActivityResultContracts
import androidx.appcompat.app.AppCompatActivity
import androidx.core.content.ContextCompat
import com.gehihiwibu.android.R
import com.gehihiwibu.android.config.AgentConfig
import com.gehihiwibu.android.config.AgentConfigStore
import com.gehihiwibu.android.config.VlmConfig
import com.gehihiwibu.android.databinding.ActivityMainBinding
import com.gehihiwibu.android.permissions.PermissionChecker
import com.gehihiwibu.android.permissions.PermissionStatus
import com.google.android.material.button.MaterialButton

class MainActivity : AppCompatActivity() {

    private lateinit var binding: ActivityMainBinding
    private lateinit var configStore: AgentConfigStore
    private var currentConfig: AgentConfig = AgentConfig()
    private var lastPermissionStatus: PermissionStatus = PermissionStatus(
        microphone = false,
        notifications = false,
        overlay = false,
        writeSettings = false,
        accessibility = false
    )

    private val micPermissionLauncher = registerForActivityResult(
        ActivityResultContracts.RequestPermission()
    ) { refreshState() }

    private val notificationPermissionLauncher = registerForActivityResult(
        ActivityResultContracts.RequestPermission()
    ) { refreshState() }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        binding = ActivityMainBinding.inflate(layoutInflater)
        setContentView(binding.root)

        configStore = AgentConfigStore(this)
        setupDropdowns()
        loadConfigIntoForm()
        bindPermissionButtons()
        bindConfigControls()
        bindSessionControls()
        refreshState()
    }

    override fun onResume() {
        super.onResume()
        refreshState()
    }

    private fun setupDropdowns() {
        val thinkingOptions = AgentConfig.THINKING_LEVELS
        val thinkingAdapter = ArrayAdapter(
            this,
            android.R.layout.simple_dropdown_item_1line,
            thinkingOptions
        )
        binding.inputThinkingLevel.setAdapter(thinkingAdapter)

        val vlmProfiles = VlmConfig.SUPPORTED_PROFILES.toList()
        val vlmAdapter = ArrayAdapter(
            this,
            android.R.layout.simple_dropdown_item_1line,
            vlmProfiles
        )
        binding.inputVlmProfile.setAdapter(vlmAdapter)
    }

    private fun loadConfigIntoForm() {
        currentConfig = configStore.load()
        binding.inputGeminiApiKey.setText(currentConfig.geminiApiKey)
        binding.inputGeminiModel.setText(currentConfig.geminiModel)
        binding.inputVoice.setText(currentConfig.voice)
        binding.inputThinkingLevel.setText(currentConfig.thinkingLevel, false)
        binding.inputTavilyApiKey.setText(currentConfig.tavilyApiKey)
        binding.switchVlmEnabled.isChecked = currentConfig.vlm.enabled
        binding.inputVlmProfile.setText(currentConfig.vlm.profile, false)
        binding.inputVlmBaseUrl.setText(currentConfig.vlm.baseUrl)
        binding.inputVlmModel.setText(currentConfig.vlm.model)
        binding.inputVlmApiKey.setText(currentConfig.vlm.apiKey)
        binding.containerVlmFields.visibility = if (currentConfig.vlm.enabled) View.VISIBLE else View.GONE
    }

    private fun bindPermissionButtons() {
        binding.btnGrantMicrophone.setOnClickListener {
            micPermissionLauncher.launch(Manifest.permission.RECORD_AUDIO)
        }
        binding.btnGrantNotifications.setOnClickListener {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                notificationPermissionLauncher.launch(Manifest.permission.POST_NOTIFICATIONS)
            } else {
                refreshState()
            }
        }
        binding.btnGrantOverlay.setOnClickListener {
            startActivity(PermissionChecker.buildOverlaySettingsIntent(packageName))
        }
        binding.btnGrantWriteSettings.setOnClickListener {
            startActivity(PermissionChecker.buildWriteSettingsIntent(packageName))
        }
        binding.btnGrantAccessibility.setOnClickListener {
            startActivity(PermissionChecker.buildAccessibilitySettingsIntent())
        }
    }

    private fun bindConfigControls() {
        binding.switchVlmEnabled.setOnCheckedChangeListener { _, isChecked ->
            binding.containerVlmFields.visibility = if (isChecked) View.VISIBLE else View.GONE
        }

        binding.btnSaveConfig.setOnClickListener {
            val candidate = readConfigFromForm()
            val errors = candidate.validate()
            if (errors.isNotEmpty()) {
                binding.textConfigFeedback.visibility = View.VISIBLE
                binding.textConfigFeedback.setTextColor(
                    ContextCompat.getColor(this, android.R.color.holo_red_dark)
                )
                binding.textConfigFeedback.text = errors.joinToString("\n")
                return@setOnClickListener
            }

            configStore.save(candidate)
            currentConfig = candidate
            binding.textConfigFeedback.visibility = View.VISIBLE
            binding.textConfigFeedback.setTextColor(
                ContextCompat.getColor(this, android.R.color.holo_green_dark)
            )
            binding.textConfigFeedback.text = getString(R.string.msg_config_saved)
            updateSessionControlState()
        }
    }

    private fun bindSessionControls() {
        binding.btnStartAssistant.setOnClickListener {
            val msg = getString(R.string.status_service_placeholder)
            binding.textSessionStatus.text = msg
            Toast.makeText(this, msg, Toast.LENGTH_SHORT).show()
        }
    }

    private fun readConfigFromForm(): AgentConfig {
        val model = binding.inputGeminiModel.text?.toString().orEmpty().trim()
            .ifEmpty { AgentConfig.DEFAULT_GEMINI_MODEL }
        val voice = binding.inputVoice.text?.toString().orEmpty().trim()
            .ifEmpty { AgentConfig.DEFAULT_VOICE }
        val vlmProfile = binding.inputVlmProfile.text?.toString().orEmpty().trim()
            .ifEmpty { VlmConfig.DEFAULT_VLM_PROFILE }

        return AgentConfig(
            geminiApiKey = binding.inputGeminiApiKey.text?.toString().orEmpty(),
            geminiModel = model,
            voice = voice,
            thinkingLevel = binding.inputThinkingLevel.text?.toString().orEmpty(),
            mediaResolution = currentConfig.mediaResolution,
            proactiveVideo = currentConfig.proactiveVideo,
            tavilyApiKey = binding.inputTavilyApiKey.text?.toString().orEmpty(),
            vlm = VlmConfig(
                enabled = binding.switchVlmEnabled.isChecked,
                profile = vlmProfile,
                baseUrl = binding.inputVlmBaseUrl.text?.toString().orEmpty(),
                model = binding.inputVlmModel.text?.toString().orEmpty(),
                apiKey = binding.inputVlmApiKey.text?.toString().orEmpty()
            )
        )
    }

    private fun refreshState() {
        lastPermissionStatus = PermissionChecker.checkAll(this)
        updatePermissionRow(
            binding.statusMicrophone,
            binding.btnGrantMicrophone,
            lastPermissionStatus.microphone
        )
        updatePermissionRow(
            binding.statusNotifications,
            binding.btnGrantNotifications,
            lastPermissionStatus.notifications
        )
        updatePermissionRow(
            binding.statusOverlay,
            binding.btnGrantOverlay,
            lastPermissionStatus.overlay
        )
        updatePermissionRow(
            binding.statusWriteSettings,
            binding.btnGrantWriteSettings,
            lastPermissionStatus.writeSettings
        )
        updatePermissionRow(
            binding.statusAccessibility,
            binding.btnGrantAccessibility,
            lastPermissionStatus.accessibility
        )
        updateSessionControlState()
    }

    private fun updatePermissionRow(statusView: TextView, button: MaterialButton, granted: Boolean) {
        statusView.text = if (granted) {
            getString(R.string.perm_status_granted)
        } else {
            getString(R.string.perm_status_missing)
        }
        statusView.setTextColor(
            ContextCompat.getColor(
                this,
                if (granted) android.R.color.holo_green_dark else android.R.color.holo_red_dark
            )
        )
        button.isEnabled = !granted
    }

    private fun updateSessionControlState() {
        val configValid = currentConfig.validate().isEmpty()
        val permissionsReady = lastPermissionStatus.allGranted
        binding.btnStartAssistant.isEnabled = configValid && permissionsReady
        binding.textSessionStatus.text = when {
            !configValid -> getString(R.string.status_missing_config)
            !permissionsReady -> getString(R.string.status_missing_permissions)
            else -> getString(R.string.status_ready)
        }
    }
}
