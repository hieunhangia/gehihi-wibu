package com.gehihiservant.android.permissions

import android.Manifest
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.provider.Settings
import androidx.core.content.ContextCompat
import androidx.core.net.toUri

data class PermissionStatus(
    val microphone: Boolean,
    val notifications: Boolean,
    val overlay: Boolean,
    val writeSettings: Boolean,
    val accessibility: Boolean
) {
    val allGranted: Boolean
        get() = microphone && notifications && overlay && writeSettings && accessibility
}

object PermissionChecker {
    const val ACCESSIBILITY_SERVICE_CLASS =
        "com.gehihiservant.android.accessibility.AgentAccessibilityService"

    fun checkAll(context: Context): PermissionStatus {
        val micGranted = ContextCompat.checkSelfPermission(
            context,
            Manifest.permission.RECORD_AUDIO
        ) == PackageManager.PERMISSION_GRANTED

        val notificationsGranted = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            ContextCompat.checkSelfPermission(
                context,
                Manifest.permission.POST_NOTIFICATIONS
            ) == PackageManager.PERMISSION_GRANTED
        } else {
            true
        }

        val overlayGranted = Settings.canDrawOverlays(context)
        val writeSettingsGranted = Settings.System.canWrite(context)

        val enabledServices = Settings.Secure.getString(
            context.contentResolver,
            Settings.Secure.ENABLED_ACCESSIBILITY_SERVICES
        )
        val accessibilityGranted = isAccessibilityServiceEnabled(
            enabledServicesSetting = enabledServices,
            packageName = context.packageName,
            serviceClassName = ACCESSIBILITY_SERVICE_CLASS
        )

        return PermissionStatus(
            microphone = micGranted,
            notifications = notificationsGranted,
            overlay = overlayGranted,
            writeSettings = writeSettingsGranted,
            accessibility = accessibilityGranted
        )
    }

    fun isAccessibilityServiceEnabled(
        enabledServicesSetting: String?,
        packageName: String,
        serviceClassName: String
    ): Boolean {
        if (enabledServicesSetting.isNullOrBlank() || packageName.isBlank() || serviceClassName.isBlank()) {
            return false
        }

        val fullExpected = "$packageName/$serviceClassName"
        val shortClassName = if (serviceClassName.startsWith("$packageName.")) {
            serviceClassName.removePrefix(packageName)
        } else {
            null
        }
        val shortExpected = shortClassName?.let { "$packageName/$it" }

        return enabledServicesSetting
            .split(':')
            .asSequence()
            .map { it.trim() }
            .any { entry ->
                entry == fullExpected || (shortExpected != null && entry == shortExpected)
            }
    }

    fun buildOverlaySettingsIntent(packageName: String): Intent =
        Intent(
            Settings.ACTION_MANAGE_OVERLAY_PERMISSION,
            "package:$packageName".toUri()
        )

    fun buildWriteSettingsIntent(packageName: String): Intent =
        Intent(
            Settings.ACTION_MANAGE_WRITE_SETTINGS,
            "package:$packageName".toUri()
        )

    fun buildAccessibilitySettingsIntent(): Intent =
        Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS)
}
