package com.gehihiwibu.android.ui

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.RectF
import android.graphics.Typeface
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
import com.gehihiwibu.android.R
import com.gehihiwibu.android.databinding.ActivityVlmModelsBinding
import com.gehihiwibu.android.databinding.ItemVlmModelBinding
import com.gehihiwibu.android.vlm.DownloadState
import com.gehihiwibu.android.vlm.InstalledVlmModel
import com.gehihiwibu.android.vlm.LiteRtVlmGrounder
import com.gehihiwibu.android.vlm.LocalVlmBackend
import com.gehihiwibu.android.vlm.ModelDownloadProgress
import com.gehihiwibu.android.vlm.VlmDiagnosticRecord
import com.gehihiwibu.android.vlm.VlmDiagnosticsStore
import com.gehihiwibu.android.vlm.VlmModelCatalog
import com.gehihiwibu.android.vlm.VlmModelManager
import com.gehihiwibu.android.vlm.VlmModelSpec
import com.gehihiwibu.android.vlm.formatReport
import java.io.ByteArrayOutputStream
import kotlinx.coroutines.CancellationException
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
        bindDiagnosticsCard()
        observeDownloads()
        observeDiagnostics()
        renderModels()
    }

    override fun onSupportNavigateUp(): Boolean {
        finish()
        return true
    }

    private fun bindBackendSelector() {
        when (modelManager.getPreferredBackend()) {
            LocalVlmBackend.CPU -> binding.radioBackendCpu.isChecked = true
            LocalVlmBackend.GPU -> binding.radioBackendGpu.isChecked = true
        }
        binding.radioGroupBackend.setOnCheckedChangeListener { _, checkedId ->
            val selected = if (checkedId == R.id.radioBackendGpu) {
                LocalVlmBackend.GPU
            } else {
                LocalVlmBackend.CPU
            }
            modelManager.setPreferredBackend(selected)
        }
    }

    private fun bindImportButton() {
        binding.btnImportModel.setOnClickListener {
            openModelLauncher.launch(arrayOf("*/*"))
        }
    }

    private fun bindDiagnosticsCard() {
        binding.btnCopyVlmLog.setOnClickListener {
            val report = VlmDiagnosticsStore.latest.value?.formatReport() ?: return@setOnClickListener
            val clipboard = getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
            clipboard.setPrimaryClip(ClipData.newPlainText("VLM Diagnostic Log", report))
            showFeedback(getString(R.string.msg_vlm_log_copied), isError = false)
        }
        binding.btnTestVlm.setOnClickListener {
            runVlmSelfTest()
        }
    }

    private fun observeDiagnostics() {
        lifecycleScope.launch {
            repeatOnLifecycle(Lifecycle.State.STARTED) {
                VlmDiagnosticsStore.latest.collect { record ->
                    renderDiagnosticRecord(record)
                }
            }
        }
    }

    private fun renderDiagnosticRecord(record: VlmDiagnosticRecord?) {
        if (record == null) {
            binding.textVlmDiagLog.text = getString(R.string.vlm_diag_empty_hint)
            binding.btnCopyVlmLog.isEnabled = false
        } else {
            binding.textVlmDiagLog.text = record.formatReport()
            binding.btnCopyVlmLog.isEnabled = true
        }
    }

    private fun runVlmSelfTest() {
        binding.btnTestVlm.isEnabled = false
        binding.progressVlmTest.visibility = View.VISIBLE
        showFeedback(getString(R.string.status_vlm_self_test_running), isError = false)

        lifecycleScope.launch {
            try {
                val result = withContext(Dispatchers.IO) {
                    val jpegBytes = createSelfTestJpeg()
                    val grounder = LiteRtVlmGrounder(applicationContext)
                    try {
                        grounder.runSelfTest(
                            target = "SAVE button",
                            imageBytes = jpegBytes,
                            mimeType = "image/jpeg",
                            width = SELF_TEST_WIDTH,
                            height = SELF_TEST_HEIGHT
                        )
                    } finally {
                        grounder.unload()
                    }
                }
                val hitSave = result.x in 0.62..0.94 && result.y in 0.61..0.86
                val msg = if (hitSave) {
                    getString(R.string.msg_vlm_self_test_pass, result.x, result.y)
                } else {
                    getString(R.string.msg_vlm_self_test_miss, result.x, result.y)
                }
                showFeedback(msg, isError = !hitSave)
            } catch (ce: CancellationException) {
                throw ce
            } catch (t: Throwable) {
                val detail = t.message?.takeIf { it.isNotBlank() } ?: t.javaClass.simpleName
                showFeedback(getString(R.string.err_vlm_self_test_failed, detail), isError = true)
            } finally {
                binding.progressVlmTest.visibility = View.GONE
                binding.btnTestVlm.isEnabled = true
            }
        }
    }

    private fun createSelfTestJpeg(): ByteArray {
        val bitmap = Bitmap.createBitmap(SELF_TEST_WIDTH, SELF_TEST_HEIGHT, Bitmap.Config.ARGB_8888)
        try {
            val canvas = Canvas(bitmap)
            canvas.drawColor(Color.parseColor("#F5F5F5"))

            val fillPaint = Paint(Paint.ANTI_ALIAS_FLAG)
            val textPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
                color = Color.WHITE
                textSize = 32f
                typeface = Typeface.create(Typeface.DEFAULT, Typeface.BOLD)
                textAlign = Paint.Align.CENTER
            }

            // Red CANCEL button at top-left (40, 40, 220, 120)
            fillPaint.color = Color.parseColor("#D32F2F")
            val cancelRect = RectF(40f, 40f, 220f, 120f)
            canvas.drawRoundRect(cancelRect, 12f, 12f, fillPaint)
            val cancelBaseline = cancelRect.centerY() - (textPaint.descent() + textPaint.ascent()) / 2f
            canvas.drawText("CANCEL", cancelRect.centerX(), cancelBaseline, textPaint)

            // Blue SAVE button at bottom-right (400, 220, 600, 310)
            fillPaint.color = Color.parseColor("#1976D2")
            val saveRect = RectF(400f, 220f, 600f, 310f)
            canvas.drawRoundRect(saveRect, 12f, 12f, fillPaint)
            val saveBaseline = saveRect.centerY() - (textPaint.descent() + textPaint.ascent()) / 2f
            canvas.drawText("SAVE", saveRect.centerX(), saveBaseline, textPaint)

            val out = ByteArrayOutputStream()
            bitmap.compress(Bitmap.CompressFormat.JPEG, 90, out)
            return out.toByteArray()
        } finally {
            bitmap.recycle()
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

    companion object {
        private const val SELF_TEST_WIDTH = 640
        private const val SELF_TEST_HEIGHT = 360
    }
}
