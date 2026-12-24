package com.gehihiwibu.android.bridge

import com.gehihiwibu.android.accessibility.AccessibilityActions
import com.gehihiwibu.android.system.BatteryData
import com.gehihiwibu.android.system.BrightnessData
import com.gehihiwibu.android.system.ConnectivityData
import com.gehihiwibu.android.system.SystemActions
import com.gehihiwibu.android.system.SystemStatusData
import com.gehihiwibu.android.system.VolumeData
import org.json.JSONArray
import org.json.JSONObject

class HostRequestDispatcher(
    private val accessibilityProvider: () -> AccessibilityActions?,
    private val systemActions: SystemActions,
    private val onSnapshotOverlayVisibility: ((Boolean) -> Unit)? = null,
    private val onEvent: (String) -> Unit
) : HostBridgeCallback {

    companion object {
        private const val ERR_ACCESSIBILITY_UNAVAILABLE =
            "Dịch vụ trợ năng (AccessibilityService) chưa được bật hoặc chưa sẵn sàng."
    }

    override fun dispatchHostRequest(requestJson: String): String {
        return try {
            val req = JSONObject(requestJson)
            val op = req.optString("op", "").trim()
            if (op.isEmpty()) {
                return errorJson("Thiếu trường 'op' trong yêu cầu.")
            }

            val data = when (op) {
                "tap" -> {
                    val acc = requireAccessibility()
                    acc.tap(
                        x = req.getDouble("x"),
                        y = req.getDouble("y"),
                        button = req.optString("button", "left"),
                        doubleClick = req.optBoolean("double_click", false)
                    )
                    JSONObject()
                }

                "scroll" -> {
                    val acc = requireAccessibility()
                    acc.scroll(
                        x = req.optNullableDouble("x"),
                        y = req.optNullableDouble("y"),
                        direction = req.getString("direction"),
                        ticks = req.optInt("ticks", 1)
                    )
                    JSONObject()
                }

                "drag" -> {
                    val acc = requireAccessibility()
                    acc.drag(
                        fromX = req.getDouble("from_x"),
                        fromY = req.getDouble("from_y"),
                        toX = req.getDouble("to_x"),
                        toY = req.getDouble("to_y")
                    )
                    JSONObject()
                }

                "capture_snapshot" -> {
                    val acc = requireAccessibility()
                    onSnapshotOverlayVisibility?.invoke(true)
                    val snapshot = try {
                        acc.captureSnapshot(
                            maxDimension = req.getInt("max_dimension"),
                            jpegQuality = req.getInt("jpeg_quality")
                        )
                    } finally {
                        onSnapshotOverlayVisibility?.invoke(false)
                    }
                    JSONObject()
                        .put("mime_type", snapshot.mimeType)
                        .put("data_base64", snapshot.dataBase64)
                        .put("width", snapshot.width)
                        .put("height", snapshot.height)
                        .put("source_width", snapshot.sourceWidth)
                        .put("source_height", snapshot.sourceHeight)
                }

                "type_text" -> {
                    val acc = requireAccessibility()
                    acc.typeText(req.getString("text"))
                    JSONObject()
                }

                "press_combo" -> {
                    return errorJson("press_combo không được hỗ trợ trên Android.")
                }

                "clipboard_get" -> {
                    val text = systemActions.clipboardGet()
                    JSONObject().put("text", text ?: JSONObject.NULL)
                }

                "clipboard_set" -> {
                    systemActions.clipboardSet(req.getString("text"))
                    JSONObject()
                }

                "clipboard_clear" -> {
                    systemActions.clipboardClear()
                    JSONObject()
                }

                "get_brightness" -> systemActions.getBrightness().toJson()

                "set_brightness" -> systemActions.setBrightness(req.getInt("percent")).toJson()

                "get_volume" -> systemActions.getVolume().toJson()

                "set_volume" -> systemActions.setVolume(req.getInt("percent")).toJson()

                "set_mute" -> systemActions.setMute(req.optNullableBoolean("muted")).toJson()

                "media_action" -> {
                    systemActions.mediaAction(req.getString("action"))
                    JSONObject()
                }

                "get_system_status" -> systemActions.getSystemStatus().toJson()

                "device_navigate" -> {
                    val acc = requireAccessibility()
                    acc.navigate(req.getString("action"))
                    JSONObject()
                }

                "device_open_app" -> {
                    val launched = systemActions.openApp(req.getString("query"))
                    JSONObject()
                        .put("package_name", launched.packageName)
                        .put("label", launched.label)
                }

                "device_list_apps" -> {
                    val apps = systemActions.listApps(
                        filter = req.optNullableString("filter"),
                        limit = req.optInt("limit", 50)
                    )
                    val array = JSONArray()
                    for (app in apps) {
                        array.put(
                            JSONObject()
                                .put("package_name", app.packageName)
                                .put("label", app.label)
                        )
                    }
                    JSONObject().put("apps", array)
                }

                "device_open_settings" -> {
                    systemActions.openSettings(req.getString("target"))
                    JSONObject()
                }

                else -> return errorJson("Thao tác không được hỗ trợ: '$op'")
            }

            okJson(data)
        } catch (t: Throwable) {
            errorJson(t.message?.takeIf { it.isNotBlank() } ?: t.javaClass.simpleName)
        }
    }

    override fun onSessionEvent(eventJson: String) {
        onEvent(eventJson)
    }

    private fun requireAccessibility(): AccessibilityActions =
        accessibilityProvider() ?: throw IllegalStateException(ERR_ACCESSIBILITY_UNAVAILABLE)

    private fun okJson(data: JSONObject): String =
        JSONObject()
            .put("ok", true)
            .put("data", data)
            .toString()

    private fun errorJson(message: String): String =
        JSONObject()
            .put("ok", false)
            .put("error", message)
            .toString()

    private fun JSONObject.optNullableDouble(key: String): Double? =
        if (isNull(key)) null else getDouble(key)

    private fun JSONObject.optNullableBoolean(key: String): Boolean? =
        if (isNull(key)) null else getBoolean(key)

    private fun JSONObject.optNullableString(key: String): String? =
        if (isNull(key)) null else getString(key)

    private fun BrightnessData.toJson(): JSONObject =
        JSONObject()
            .put("percent", percent)
            .put("backend", backend)

    private fun VolumeData.toJson(): JSONObject =
        JSONObject()
            .put("percent", percent)
            .put("muted", muted)
            .put("backend", backend)

    private fun BatteryData.toJson(): JSONObject =
        JSONObject()
            .put("percent", percent)
            .put("status", status)

    private fun ConnectivityData.toJson(): JSONObject =
        JSONObject()
            .put("wifi_enabled", wifiEnabled ?: JSONObject.NULL)
            .put("wifi_ssid", wifiSsid ?: JSONObject.NULL)
            .put("bluetooth_enabled", bluetoothEnabled ?: JSONObject.NULL)
            .put("mobile_data_enabled", mobileDataEnabled ?: JSONObject.NULL)
            .put("airplane_mode", airplaneMode ?: JSONObject.NULL)

    private fun SystemStatusData.toJson(): JSONObject =
        JSONObject()
            .put("os", os)
            .put("desktop", desktop ?: JSONObject.NULL)
            .put("brightness", brightness?.toJson() ?: JSONObject.NULL)
            .put("volume", volume?.toJson() ?: JSONObject.NULL)
            .put("battery", battery?.toJson() ?: JSONObject.NULL)
            .put("connectivity", connectivity?.toJson() ?: JSONObject.NULL)
}
