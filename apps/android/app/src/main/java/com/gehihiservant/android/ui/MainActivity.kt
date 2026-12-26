package com.gehihiservant.android.ui

import android.Manifest
import android.content.Intent
import android.os.Build
import android.os.Bundle
import android.view.View
import android.widget.TextView
import androidx.activity.result.contract.ActivityResultContracts
import androidx.appcompat.app.AppCompatActivity
import androidx.core.content.ContextCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.lifecycleScope
import androidx.lifecycle.repeatOnLifecycle
import com.gehihiservant.android.R
import com.gehihiservant.android.config.AgentConfig
import com.gehihiservant.android.config.AgentConfigStore
import com.gehihiservant.android.databinding.ActivityMainBinding
import com.gehihiservant.android.permissions.PermissionChecker
import com.gehihiservant.android.permissions.PermissionStatus
import com.gehihiservant.android.service.AgentForegroundService
import com.gehihiservant.android.service.AgentRuntimeHub
import com.gehihiservant.android.service.AgentSessionUiState
import com.gehihiservant.android.service.SessionPhase
import com.gehihiservant.android.vlm.VlmModelManager
import com.google.android.material.button.MaterialButton
import kotlinx.coroutines.launch

class MainActivity : AppCompatActivity() {

    private lateinit var binding: ActivityMainBinding
    private lateinit var configStore: AgentConfigStore
    private var currentConfig: AgentConfig = AgentConfig()
    private var lastSessionState: AgentSessionUiState = AgentSessionUiState()
    private var updatingScreenSwitch: Boolean = false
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
        currentConfig = configStore.load()

        bindToolbarAndSummary()
        bindPermissionButtons()
        bindSessionControls()
        observeSessionState()
        refreshState()
    }

    override fun onResume() {
        super.onResume()
        currentConfig = configStore.load()
        refreshState()
    }

    private fun openSettings() {
        startActivity(Intent(this, SettingsActivity::class.java))
    }

    private fun bindToolbarAndSummary() {
        binding.toolbarMain.setOnMenuItemClickListener { item ->
            if (item.itemId == R.id.action_settings) {
                openSettings()
                true
            } else {
                false
            }
        }
        binding.cardConfigSummary.setOnClickListener { openSettings() }
        binding.btnOpenSettings.setOnClickListener { openSettings() }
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

    private fun bindSessionControls() {
        binding.btnStartAssistant.setOnClickListener {
            val phase = lastSessionState.phase
            if (phase == SessionPhase.STARTING || phase == SessionPhase.RUNNING) {
                AgentForegroundService.stop(this)
                return@setOnClickListener
            }

            currentConfig = configStore.load()
            if (currentConfig.validate().isNotEmpty()) {
                updateConfigSummary()
                updateSessionControlState()
                return@setOnClickListener
            }

            AgentRuntimeHub.resetErrorIfIdle()
            AgentForegroundService.start(this)
        }

        binding.btnToggleMic.setOnClickListener {
            AgentForegroundService.toggleMic(this)
        }

        binding.btnCancelTools.setOnClickListener {
            AgentForegroundService.cancelActiveTools(this)
        }

        binding.switchScreenActive.setOnCheckedChangeListener { _, isChecked ->
            if (!updatingScreenSwitch) {
                AgentForegroundService.setScreenActive(this, isChecked)
            }
        }
    }

    private fun observeSessionState() {
        lifecycleScope.launch {
            repeatOnLifecycle(Lifecycle.State.STARTED) {
                AgentRuntimeHub.state.collect { state ->
                    lastSessionState = state
                    updateSessionControlState()
                }
            }
        }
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
        updateConfigSummary()
        updateSessionControlState()
    }

    private fun updateConfigSummary() {
        val apiKeyStatus = getString(
            if (currentConfig.geminiApiKey.isNotBlank()) {
                R.string.status_api_key_configured
            } else {
                R.string.status_api_key_missing
            }
        )
        binding.textConfigSummaryPrimary.text = getString(
            R.string.config_summary_primary,
            apiKeyStatus,
            currentConfig.voice,
            currentConfig.thinkingLevel
        )

        val vlmStatus = if (currentConfig.enableLocalVlm) {
            val modelManager = VlmModelManager(this)
            val installed = modelManager.listInstalled()
            val activeId = modelManager.getActiveModelId()
            val active = installed.firstOrNull { it.id == activeId } ?: installed.firstOrNull()
            if (active != null) {
                getString(R.string.status_summary_vlm_on_model, active.displayName)
            } else {
                getString(R.string.status_summary_vlm_on_no_model)
            }
        } else {
            getString(R.string.status_summary_vlm_off)
        }
        binding.textConfigSummarySecondary.text = getString(
            R.string.config_summary_secondary,
            currentConfig.mediaResolution,
            vlmStatus
        )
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
        val session = lastSessionState
        val isActive = session.phase == SessionPhase.STARTING || session.phase == SessionPhase.RUNNING
        val configValid = currentConfig.validate().isEmpty()
        val permissionsReady = lastPermissionStatus.allGranted

        binding.btnStartAssistant.text = getString(
            if (isActive) R.string.btn_stop_assistant else R.string.btn_start_assistant
        )
        binding.btnStartAssistant.isEnabled = isActive || (configValid && permissionsReady)

        binding.containerActiveSessionControls.visibility =
            if (isActive) View.VISIBLE else View.GONE

        binding.btnToggleMic.text = getString(
            if (session.micMuted) R.string.btn_unmute_mic else R.string.btn_mute_mic
        )
        binding.btnCancelTools.isEnabled = session.activityState == "tool_running"

        updatingScreenSwitch = true
        binding.switchScreenActive.isChecked = session.screenActive
        updatingScreenSwitch = false

        val errorMsg = session.lastError?.takeIf { it.isNotBlank() }
        if (errorMsg != null) {
            binding.textSessionError.visibility = View.VISIBLE
            binding.textSessionError.text = errorMsg
        } else {
            binding.textSessionError.visibility = View.GONE
            binding.textSessionError.text = ""
        }

        binding.textSessionStatus.text = when {
            isActive -> session.statusText
            session.phase == SessionPhase.ERROR -> session.statusText
            !configValid -> getString(R.string.status_missing_config)
            !permissionsReady -> getString(R.string.status_missing_permissions)
            session.statusText == "Đã dừng." -> session.statusText
            else -> getString(R.string.status_ready)
        }
    }
}
