package com.gehihiservant.android.ui

import android.net.Uri
import android.os.Bundle
import android.provider.OpenableColumns
import android.view.LayoutInflater
import android.view.View
import androidx.activity.result.contract.ActivityResultContracts
import androidx.appcompat.app.AppCompatActivity
import androidx.core.content.ContextCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.lifecycleScope
import androidx.lifecycle.repeatOnLifecycle
import com.gehihiservant.android.R
import com.gehihiservant.android.databinding.ActivityVlmModelsBinding
import com.gehihiservant.android.databinding.ItemVlmModelBinding
import com.gehihiservant.android.vlm.DownloadState
import com.gehihiservant.android.vlm.InstalledVlmModel
import com.gehihiservant.android.vlm.LocalVlmBackend
import com.gehihiservant.android.vlm.ModelDownloadProgress
import com.gehihiservant.android.vlm.VlmModelCatalog
import com.gehihiservant.android.vlm.VlmModelManager
import com.gehihiservant.android.vlm.VlmModelSpec
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

class VlmModelsActivity : AppCompatActivity() {

    private lateinit var binding: ActivityVlmModelsBinding
    private lateinit var modelManager: VlmModelManager

    private var downloadStates: Map<String, ModelDownloadProgress> = emptyMap()

    private val openModelLauncher = registerForActivityResult(
        ActivityResultContracts.OpenDocument()
    ) { uri ->
        if (uri != null) {
            importSelectedModel(uri)
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        binding = ActivityVlmModelsBinding.inflate(layoutInflater)
        setContentView(binding.root)

        supportActionBar?.setDisplayHomeAsUpEnabled(true)
        supportActionBar?.title = getString(R.string.title_vlm_models)

        modelManager = VlmModelManager(this)
        bindBackendSelector()
        bindImportButton()
        observeDownloads()
        renderModels()
    }

    override fun onSupportNavigateUp(): Boolean {
        finish()
        return true
    }

    private fun bindBackendSelector() {
        when (modelManager.getPreferredBackend()) {
            LocalVlmBackend.AUTO -> binding.radioBackendAuto.isChecked = true
            LocalVlmBackend.GPU -> binding.radioBackendGpu.isChecked = true
            LocalVlmBackend.CPU -> binding.radioBackendCpu.isChecked = true
        }
        binding.radioGroupBackend.setOnCheckedChangeListener { _, checkedId ->
            val selected = when (checkedId) {
                R.id.radioBackendGpu -> LocalVlmBackend.GPU
                R.id.radioBackendCpu -> LocalVlmBackend.CPU
                else -> LocalVlmBackend.AUTO
            }
            modelManager.setPreferredBackend(selected)
        }
    }

    private fun bindImportButton() {
        binding.btnImportModel.setOnClickListener {
            openModelLauncher.launch(arrayOf("*/*"))
        }
    }

    private fun observeDownloads() {
        lifecycleScope.launch {
            repeatOnLifecycle(Lifecycle.State.STARTED) {
                modelManager.observeDownloads().collect { map ->
                    downloadStates = map
                    renderModels()
                }
            }
        }
    }

    private fun importSelectedModel(uri: Uri) {
        val displayName = resolveDisplayName(uri)
        if (!VlmModelCatalog.validateModelFileName(displayName)) {
            showFeedback(getString(R.string.err_vlm_invalid_extension, displayName), isError = true)
            return
        }

        binding.progressImport.visibility = View.VISIBLE
        binding.btnImportModel.isEnabled = false
        showFeedback(getString(R.string.msg_vlm_importing, displayName), isError = false)

        lifecycleScope.launch {
            val result = withContext(Dispatchers.IO) {
                runCatching { modelManager.importModel(uri, displayName) }
            }
            binding.progressImport.visibility = View.GONE
            binding.btnImportModel.isEnabled = true

            result.onSuccess { installed ->
                showFeedback(
                    getString(R.string.msg_vlm_import_success, installed.fileName),
                    isError = false
                )
                renderModels()
            }.onFailure { err ->
                showFeedback(
                    err.message?.takeIf { it.isNotBlank() } ?: getString(R.string.err_vlm_import_failed),
                    isError = true
                )
            }
        }
    }

    private fun resolveDisplayName(uri: Uri): String {
        val queried = runCatching {
            contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { cursor ->
                if (cursor.moveToFirst()) {
                    val idx = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                    if (idx >= 0) cursor.getString(idx) else null
                } else {
                    null
                }
            }
        }.getOrNull()
        return queried?.takeIf { it.isNotBlank() }
            ?: uri.lastPathSegment?.substringAfterLast('/').orEmpty()
    }

    private fun renderModels() {
        val installedList = modelManager.listInstalled()
        val installedById = installedList.associateBy { it.id }
        val activeId = modelManager.getActiveModelId() ?: installedList.firstOrNull()?.id
        val inflater = LayoutInflater.from(this)

        binding.containerPresetModels.removeAllViews()
        for (preset in modelManager.listPresets()) {
            val installed = installedById[preset.id]
            val progress = downloadStates[preset.id]
            val itemBinding = ItemVlmModelBinding.inflate(inflater, binding.containerPresetModels, false)
            bindPresetItem(itemBinding, preset, installed, activeId == preset.id, progress)
            binding.containerPresetModels.addView(itemBinding.root)
        }

        val customModels = installedList.filter { it.isCustom }
        binding.containerCustomModels.removeAllViews()
        if (customModels.isEmpty()) {
            binding.headerCustomModels.visibility = View.GONE
        } else {
            binding.headerCustomModels.visibility = View.VISIBLE
            for (custom in customModels) {
                val itemBinding = ItemVlmModelBinding.inflate(inflater, binding.containerCustomModels, false)
                bindCustomItem(itemBinding, custom, activeId == custom.id)
                binding.containerCustomModels.addView(itemBinding.root)
            }
        }
    }

    private fun bindPresetItem(
        item: ItemVlmModelBinding,
        spec: VlmModelSpec,
        installed: InstalledVlmModel?,
        isActive: Boolean,
        progress: ModelDownloadProgress?
    ) {
        item.textModelName.text = spec.displayName
        val sizeText = if (installed != null) {
            VlmModelCatalog.formatBytes(installed.sizeBytes)
        } else {
            "~${VlmModelCatalog.formatBytes(spec.estimatedSizeBytes)}"
        }
        item.textModelMeta.text = getString(R.string.vlm_model_meta_preset, sizeText, spec.minRamGb)
        item.textModelDescription.visibility = View.VISIBLE
        item.textModelDescription.text = spec.description
        item.badgeModelActive.visibility = if (installed != null && isActive) View.VISIBLE else View.GONE

        val isDownloading = progress?.state == DownloadState.ENQUEUED || progress?.state == DownloadState.RUNNING
        bindDownloadProgress(item, progress, isDownloading)

        item.btnDownload.visibility = if (installed == null && !isDownloading) View.VISIBLE else View.GONE
        item.btnCancelDownload.visibility = if (isDownloading) View.VISIBLE else View.GONE
        item.btnSelectModel.visibility = if (installed != null && !isActive) View.VISIBLE else View.GONE
        item.btnDeleteModel.visibility = if (installed != null) View.VISIBLE else View.GONE

        item.btnDownload.setOnClickListener {
            val token = binding.inputHfToken.text?.toString()?.trim()?.takeIf { it.isNotEmpty() }
            modelManager.enqueueDownload(spec, authToken = token)
            showFeedback(getString(R.string.msg_vlm_download_started, spec.displayName), isError = false)
        }
        item.btnCancelDownload.setOnClickListener {
            modelManager.cancelDownload(spec.id)
        }
        item.btnSelectModel.setOnClickListener {
            modelManager.selectModel(spec.id)
            renderModels()
        }
        item.btnDeleteModel.setOnClickListener {
            modelManager.deleteModel(spec.id)
            renderModels()
        }
    }

    private fun bindCustomItem(
        item: ItemVlmModelBinding,
        model: InstalledVlmModel,
        isActive: Boolean
    ) {
        item.textModelName.text = model.displayName
        item.textModelMeta.text = getString(
            R.string.vlm_model_meta_custom,
            model.fileName,
            VlmModelCatalog.formatBytes(model.sizeBytes)
        )
        item.textModelDescription.visibility = View.GONE
        item.badgeModelActive.visibility = if (isActive) View.VISIBLE else View.GONE
        item.progressDownload.visibility = View.GONE
        item.textDownloadStatus.visibility = View.GONE

        item.btnDownload.visibility = View.GONE
        item.btnCancelDownload.visibility = View.GONE
        item.btnSelectModel.visibility = if (!isActive) View.VISIBLE else View.GONE
        item.btnDeleteModel.visibility = View.VISIBLE

        item.btnSelectModel.setOnClickListener {
            modelManager.selectModel(model.id)
            renderModels()
        }
        item.btnDeleteModel.setOnClickListener {
            modelManager.deleteModel(model.id)
            renderModels()
        }
    }

    private fun bindDownloadProgress(
        item: ItemVlmModelBinding,
        progress: ModelDownloadProgress?,
        isDownloading: Boolean
    ) {
        if (progress == null || progress.state == DownloadState.IDLE) {
            item.progressDownload.visibility = View.GONE
            item.textDownloadStatus.visibility = View.GONE
            return
        }

        if (isDownloading) {
            item.progressDownload.visibility = View.VISIBLE
            val percent = progress.progressPercent
            if (percent != null) {
                item.progressDownload.isIndeterminate = false
                item.progressDownload.progress = percent
            } else {
                item.progressDownload.isIndeterminate = true
            }
            item.textDownloadStatus.visibility = View.VISIBLE
            item.textDownloadStatus.setTextColor(
                ContextCompat.getColor(this, android.R.color.darker_gray)
            )
            item.textDownloadStatus.text = if (progress.state == DownloadState.ENQUEUED) {
                getString(R.string.status_vlm_download_enqueued)
            } else {
                val downloaded = VlmModelCatalog.formatBytes(progress.downloadedBytes)
                if (progress.totalBytes > 0L) {
                    val total = VlmModelCatalog.formatBytes(progress.totalBytes)
                    getString(R.string.status_vlm_downloading_known, downloaded, total, percent ?: 0)
                } else {
                    getString(R.string.status_vlm_downloading_unknown, downloaded)
                }
            }
            return
        }

        item.progressDownload.visibility = View.GONE
        when (progress.state) {
            DownloadState.FAILED -> {
                item.textDownloadStatus.visibility = View.VISIBLE
                item.textDownloadStatus.setTextColor(
                    ContextCompat.getColor(this, android.R.color.holo_red_dark)
                )
                item.textDownloadStatus.text = progress.error
                    ?.takeIf { it.isNotBlank() }
                    ?: getString(R.string.err_vlm_download_failed)
            }
            DownloadState.CANCELLED -> {
                item.textDownloadStatus.visibility = View.VISIBLE
                item.textDownloadStatus.setTextColor(
                    ContextCompat.getColor(this, android.R.color.darker_gray)
                )
                item.textDownloadStatus.text = getString(R.string.status_vlm_download_cancelled)
            }
            else -> {
                item.textDownloadStatus.visibility = View.GONE
            }
        }
    }

    private fun showFeedback(message: String, isError: Boolean) {
        binding.textVlmFeedback.visibility = View.VISIBLE
        binding.textVlmFeedback.setTextColor(
            ContextCompat.getColor(
                this,
                if (isError) android.R.color.holo_red_dark else android.R.color.holo_green_dark
            )
        )
        binding.textVlmFeedback.text = message
    }
}
