package com.gehihiwibu.android.bridge

import com.gehihiwibu.android.accessibility.AccessibilityActions
import com.gehihiwibu.android.accessibility.RawSnapshot
import com.gehihiwibu.android.accessibility.UiNodeData
import com.gehihiwibu.android.accessibility.UiTreeExtractor
import com.gehihiwibu.android.system.BatteryData
import com.gehihiwibu.android.system.BrightnessData
import com.gehihiwibu.android.system.ConnectivityData
import com.gehihiwibu.android.system.SystemActions
import com.gehihiwibu.android.system.SystemStatusData
import com.gehihiwibu.android.system.VolumeData
import com.gehihiwibu.android.vlm.LocalVlmGrounder
import com.gehihiwibu.android.vlm.VlmGroundingResult
import java.util.Base64
import java.util.concurrent.atomic.AtomicLong
import java.util.concurrent.atomic.AtomicReference
import org.json.JSONArray
import org.json.JSONObject

class HostRequestDispatcher(
    private val accessibilityProvider: () -> AccessibilityActions?,
    private val systemActions: SystemActions,
    private val onSnapshotOverlayVisibility: ((Boolean) -> Unit)? = null,
    private val localVlmGrounder: LocalVlmGrounder? = null,
    private val onEvent: (String) -> Unit
) : HostBridgeCallback {

    private data class CachedSnapshot(val id: Long, val raw: RawSnapshot)

    private val nextSnapshotId = AtomicLong(0L)
    private val cachedSnapshot = AtomicReference<CachedSnapshot?>(null)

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
                    val raw = try {
                        acc.captureRawSnapshot(
                            maxDimension = req.getInt("max_dimension"),
                            jpegQuality = req.getInt("jpeg_quality")
                        )
                    } finally {
                        onSnapshotOverlayVisibility?.invoke(false)
                    }
                    val sid = nextSnapshotId.incrementAndGet()
                    cachedSnapshot.set(CachedSnapshot(sid, raw))
                    val dataBase64 = Base64.getEncoder().encodeToString(raw.jpegBytes)
                    JSONObject()
                        .put("snapshot_id", sid)
                        .put("mime_type", raw.mimeType)
                        .put("data_base64", dataBase64)
                        .put("width", raw.width)
                        .put("height", raw.height)
                        .put("source_width", raw.sourceWidth)
                        .put("source_height", raw.sourceHeight)
                }

                "ground_screen" -> {
                    val grounder = localVlmGrounder
                        ?: return errorJson("VLM on-device chưa được kích hoạt.")
                    val target = req.getString("target")
                    val context = req.optNullableString("context")
                    val snapshotId = req.optNullableLong("snapshot_id")
                    val imageBase64 = req.optNullableString("image_base64")
                    val cached = cachedSnapshot.get()
                    val imageBytes: ByteArray
                    val mimeType: String
                    val width: Int
                    val height: Int
                    if (snapshotId != null && cached != null && cached.id == snapshotId) {
                        imageBytes = cached.raw.jpegBytes
                        mimeType = cached.raw.mimeType
                        width = cached.raw.width
                        height = cached.raw.height
                    } else if (imageBase64 != null) {
                        mimeType = req.optString("mime_type", "image/jpeg")
                        width = req.optInt("width", 0)
                        height = req.optInt("height", 0)
                        imageBytes = Base64.getDecoder().decode(imageBase64)
                    } else {
                        return errorJson(
                            "Thiếu dữ liệu ảnh để định vị màn hình (snapshot_id không còn trong cache và không có image_base64)."
                        )
                    }
                    when (val result = grounder.groundScreen(target, context, imageBytes, mimeType, width, height)) {
                        is VlmGroundingResult.Found -> JSONObject()
                            .put("found", true)
                            .put("x", result.x)
                            .put("y", result.y)
                            .put("raw_response", result.rawResponse)
                        is VlmGroundingResult.NotFound -> JSONObject()
                            .put("found", false)
                            .put("raw_response", result.rawResponse)
                    }
                }

                "type_text" -> {
                    val acc = requireAccessibility()
                    acc.typeText(req.getString("text"))
                    JSONObject()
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

                "device_inspect_ui" -> {
                    val acc = requireAccessibility()
                    val snapshot = acc.inspectUi(
                        query = req.optNullableString("query"),
                        maxNodes = req.optInt("max_nodes", UiTreeExtractor.DEFAULT_MAX_NODES)
                    )
                    val nodesArray = JSONArray()
                    for (node in snapshot.nodes) {
                        nodesArray.put(node.toJson())
                    }
                    JSONObject()
                        .put("snapshot_id", snapshot.snapshotId)
                        .apply {
                            snapshot.packageName?.let { put("package_name", it) }
                        }
                        .put("window_count", snapshot.windowCount)
                        .put("total_nodes", snapshot.totalNodes)
                        .put("truncated", snapshot.truncated)
                        .put("nodes", nodesArray)
                }

                "device_click_node" -> {
                    val acc = requireAccessibility()
                    val result = acc.clickNode(
                        snapshotId = req.optNullableLong("snapshot_id"),
                        nodeId = req.optNullableInt("node_id"),
                        query = req.optNullableString("query"),
                        longClick = req.optBoolean("long_click", false)
                    )
                    JSONObject()
                        .put("method", result.method)
                        .apply {
                            result.nodeId?.let { put("node_id", it) }
                            result.label?.let { put("label", it) }
                        }
                        .put("center_x", result.centerX)
                        .put("center_y", result.centerY)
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
        if (!has(key) || isNull(key)) null else getString(key)

    private fun JSONObject.optNullableLong(key: String): Long? =
        if (!has(key) || isNull(key)) null else getLong(key)

    private fun JSONObject.optNullableInt(key: String): Int? =
        if (!has(key) || isNull(key)) null else getInt(key)

    private fun UiNodeData.toJson(): JSONObject =
        JSONObject()
            .put("id", id)
            .put("role", role)
            .apply {
                text?.let { put("text", it) }
                desc?.let { put("desc", it) }
                resourceId?.let { put("resource_id", it) }
            }
            .put("clickable", clickable)
            .put("long_clickable", longClickable)
            .put("editable", editable)
            .put("scrollable", scrollable)
            .put("checkable", checkable)
            .apply {
                checked?.let { put("checked", it) }
            }
            .put("enabled", enabled)
            .put(
                "bounds",
                JSONObject()
                    .put("x", bounds.x)
                    .put("y", bounds.y)
                    .put("width", bounds.width)
                    .put("height", bounds.height)
            )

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
