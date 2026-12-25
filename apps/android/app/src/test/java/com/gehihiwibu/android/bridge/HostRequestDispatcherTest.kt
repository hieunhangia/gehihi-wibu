package com.gehihiwibu.android.bridge

import com.gehihiwibu.android.accessibility.AccessibilityActions
import com.gehihiwibu.android.accessibility.ClickNodeResultData
import com.gehihiwibu.android.accessibility.RawSnapshot
import com.gehihiwibu.android.accessibility.UiBoundsData
import com.gehihiwibu.android.accessibility.UiNodeData
import com.gehihiwibu.android.accessibility.UiTreeSnapshotData
import com.gehihiwibu.android.system.AppEntry
import com.gehihiwibu.android.system.BatteryData
import com.gehihiwibu.android.system.BrightnessData
import com.gehihiwibu.android.system.ConnectivityData
import com.gehihiwibu.android.system.SystemActions
import com.gehihiwibu.android.system.SystemStatusData
import com.gehihiwibu.android.system.VolumeData
import com.gehihiwibu.android.vlm.LocalVlmGrounder
import com.gehihiwibu.android.vlm.VlmGroundingResult
import java.util.Base64
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class HostRequestDispatcherTest {

    private class FakeAccessibility(
        private val snapshotError: Throwable? = null
    ) : AccessibilityActions {
        val calls = mutableListOf<String>()

        override fun tap(x: Double, y: Double, button: String, doubleClick: Boolean) {
            calls.add("tap:$x,$y,$button,$doubleClick")
        }

        override fun scroll(x: Double?, y: Double?, direction: String, ticks: Int) {
            calls.add("scroll:$x,$y,$direction,$ticks")
        }

        override fun drag(fromX: Double, fromY: Double, toX: Double, toY: Double) {
            calls.add("drag:$fromX,$fromY->$toX,$toY")
        }

        override fun captureRawSnapshot(maxDimension: Int, jpegQuality: Int): RawSnapshot {
            calls.add("raw_snapshot:$maxDimension,$jpegQuality")
            snapshotError?.let { throw it }
            return RawSnapshot(
                mimeType = "image/jpeg",
                jpegBytes = byteArrayOf(1, 2, 3),
                width = 540,
                height = 1200,
                sourceWidth = 1080,
                sourceHeight = 2400
            )
        }

        override fun typeText(text: String) {
            calls.add("type:$text")
        }

        override fun navigate(action: String) {
            calls.add("nav:$action")
        }

        override fun inspectUi(query: String?, maxNodes: Int): UiTreeSnapshotData {
            calls.add("inspect_ui:$query,$maxNodes")
            return UiTreeSnapshotData(
                snapshotId = 7L,
                packageName = "com.android.settings",
                windowCount = 1,
                totalNodes = 24,
                truncated = true,
                nodes = listOf(
                    UiNodeData(
                        id = 3,
                        role = "switch",
                        text = "Wi-Fi",
                        desc = null,
                        resourceId = "android:id/switch_widget",
                        clickable = true,
                        longClickable = false,
                        editable = false,
                        scrollable = false,
                        checkable = true,
                        checked = true,
                        enabled = true,
                        bounds = UiBoundsData(x = 0.75, y = 0.2, width = 0.15, height = 0.06)
                    )
                )
            )
        }

        override fun clickNode(
            snapshotId: Long?,
            nodeId: Int?,
            query: String?,
            longClick: Boolean
        ): ClickNodeResultData {
            calls.add("click_node:$snapshotId,$nodeId,$query,$longClick")
            return ClickNodeResultData(
                method = "accessibility_action",
                nodeId = nodeId ?: 3,
                label = query ?: "Wi-Fi",
                centerX = 0.825,
                centerY = 0.23
            )
        }
    }

    private class FakeSystem : SystemActions {
        val calls = mutableListOf<String>()
        var clipboard: String? = "hello"
        var brightnessState = BrightnessData(60, "android_settings")
        var volumeState = VolumeData(40, false, "android_audio")
        var apps = listOf(AppEntry("com.android.settings", "Settings"))

        override fun getBrightness(): BrightnessData = brightnessState

        override fun setBrightness(percent: Int): BrightnessData {
            brightnessState = BrightnessData(percent, "android_settings")
            return brightnessState
        }

        override fun getVolume(): VolumeData = volumeState

        override fun setVolume(percent: Int): VolumeData {
            volumeState = volumeState.copy(percent = percent)
            return volumeState
        }

        override fun setMute(muted: Boolean?): VolumeData {
            val next = muted ?: !volumeState.muted
            volumeState = volumeState.copy(muted = next)
            return volumeState
        }

        override fun mediaAction(action: String) {
            calls.add("media:$action")
        }

        override fun getSystemStatus(): SystemStatusData = SystemStatusData(
            os = "android",
            desktop = null,
            brightness = brightnessState,
            volume = volumeState,
            battery = BatteryData(85, "Charging"),
            connectivity = ConnectivityData(
                wifiEnabled = true,
                wifiSsid = null,
                bluetoothEnabled = null,
                mobileDataEnabled = false,
                airplaneMode = false
            )
        )

        override fun clipboardGet(): String? = clipboard

        override fun clipboardSet(text: String) {
            clipboard = text
        }

        override fun clipboardClear() {
            clipboard = null
        }

        override fun listApps(filter: String?, limit: Int): List<AppEntry> {
            calls.add("list_apps:$filter,$limit")
            return apps
        }

        override fun openApp(query: String): AppEntry {
            if (query == "missing") {
                throw IllegalArgumentException("Không tìm thấy ứng dụng phù hợp với 'missing'")
            }
            calls.add("open_app:$query")
            return apps.first()
        }

        override fun openSettings(target: String) {
            calls.add("settings:$target")
        }
    }

    @Test
    fun dispatchesAllSupportedOpsAndMatchesProtocolSchemas() {
        val acc = FakeAccessibility()
        val sys = FakeSystem()
        val events = mutableListOf<String>()
        val dispatcher = HostRequestDispatcher({ acc }, sys) { events.add(it) }

        // Accessibility ops
        assertTrue(JSONObject(dispatcher.dispatchHostRequest(
            """{"op":"tap","x":0.25,"y":0.75,"button":"left","double_click":true}"""
        )).getBoolean("ok"))

        assertTrue(JSONObject(dispatcher.dispatchHostRequest(
            """{"op":"scroll","x":null,"y":0.5,"direction":"down","ticks":3}"""
        )).getBoolean("ok"))

        assertTrue(JSONObject(dispatcher.dispatchHostRequest(
            """{"op":"drag","from_x":0.1,"from_y":0.2,"to_x":0.8,"to_y":0.9}"""
        )).getBoolean("ok"))

        val snap = JSONObject(dispatcher.dispatchHostRequest(
            """{"op":"capture_snapshot","max_dimension":1280,"jpeg_quality":85}"""
        ))
        assertTrue(snap.getBoolean("ok"))
        val snapData = snap.getJSONObject("data")
        assertTrue(snapData.getLong("snapshot_id") > 0L)
        assertEquals("image/jpeg", snapData.getString("mime_type"))
        assertEquals(
            Base64.getEncoder().encodeToString(byteArrayOf(1, 2, 3)),
            snapData.getString("data_base64")
        )
        assertEquals(540, snapData.getInt("width"))
        assertEquals(1200, snapData.getInt("height"))
        assertEquals(1080, snapData.getInt("source_width"))
        assertEquals(2400, snapData.getInt("source_height"))

        assertTrue(JSONObject(dispatcher.dispatchHostRequest(
            """{"op":"type_text","text":"xin chao"}"""
        )).getBoolean("ok"))

        assertTrue(JSONObject(dispatcher.dispatchHostRequest(
            """{"op":"device_navigate","action":"home"}"""
        )).getBoolean("ok"))

        // press_combo removed; falls through to generic unsupported op error
        val combo = JSONObject(dispatcher.dispatchHostRequest(
            """{"op":"press_combo","keys":"Ctrl+V"}"""
        ))
        assertFalse(combo.getBoolean("ok"))
        assertTrue(combo.getString("error").contains("không được hỗ trợ"))
        assertTrue(combo.getString("error").contains("press_combo"))

        // Clipboard ops
        assertEquals(
            "hello",
            JSONObject(dispatcher.dispatchHostRequest("""{"op":"clipboard_get"}"""))
                .getJSONObject("data").getString("text")
        )
        assertTrue(JSONObject(dispatcher.dispatchHostRequest(
            """{"op":"clipboard_set","text":"copied"}"""
        )).getBoolean("ok"))
        assertEquals("copied", sys.clipboard)
        assertTrue(JSONObject(dispatcher.dispatchHostRequest("""{"op":"clipboard_clear"}""")).getBoolean("ok"))
        assertTrue(
            JSONObject(dispatcher.dispatchHostRequest("""{"op":"clipboard_get"}"""))
                .getJSONObject("data").isNull("text")
        )

        // System ops
        val b = JSONObject(dispatcher.dispatchHostRequest("""{"op":"set_brightness","percent":77}"""))
        assertEquals(77, b.getJSONObject("data").getInt("percent"))
        assertEquals("android_settings", b.getJSONObject("data").getString("backend"))
        assertEquals(
            77,
            JSONObject(dispatcher.dispatchHostRequest("""{"op":"get_brightness"}"""))
                .getJSONObject("data").getInt("percent")
        )

        val v = JSONObject(dispatcher.dispatchHostRequest("""{"op":"set_volume","percent":55}"""))
        assertEquals(55, v.getJSONObject("data").getInt("percent"))
        assertEquals("android_audio", v.getJSONObject("data").getString("backend"))
        assertEquals(
            55,
            JSONObject(dispatcher.dispatchHostRequest("""{"op":"get_volume"}"""))
                .getJSONObject("data").getInt("percent")
        )

        val m = JSONObject(dispatcher.dispatchHostRequest("""{"op":"set_mute","muted":true}"""))
        assertTrue(m.getJSONObject("data").getBoolean("muted"))
        val mToggle = JSONObject(dispatcher.dispatchHostRequest("""{"op":"set_mute","muted":null}"""))
        assertFalse(mToggle.getJSONObject("data").getBoolean("muted"))

        assertTrue(JSONObject(dispatcher.dispatchHostRequest(
            """{"op":"media_action","action":"play_pause"}"""
        )).getBoolean("ok"))

        val status = JSONObject(dispatcher.dispatchHostRequest("""{"op":"get_system_status"}"""))
        assertTrue(status.getBoolean("ok"))
        val statusData = status.getJSONObject("data")
        assertEquals("android", statusData.getString("os"))
        assertTrue(statusData.isNull("desktop"))
        assertEquals(85, statusData.getJSONObject("battery").getInt("percent"))
        assertEquals("Charging", statusData.getJSONObject("battery").getString("status"))
        assertTrue(statusData.getJSONObject("connectivity").getBoolean("wifi_enabled"))
        assertTrue(statusData.getJSONObject("connectivity").isNull("bluetooth_enabled"))

        // App & settings ops
        val listApps = JSONObject(dispatcher.dispatchHostRequest(
            """{"op":"device_list_apps","filter":"set","limit":10}"""
        ))
        assertEquals(
            "com.android.settings",
            listApps.getJSONObject("data").getJSONArray("apps").getJSONObject(0).getString("package_name")
        )

        val openApp = JSONObject(dispatcher.dispatchHostRequest(
            """{"op":"device_open_app","query":"Settings"}"""
        ))
        assertEquals("Settings", openApp.getJSONObject("data").getString("label"))

        val missingApp = JSONObject(dispatcher.dispatchHostRequest(
            """{"op":"device_open_app","query":"missing"}"""
        ))
        assertFalse(missingApp.getBoolean("ok"))
        assertTrue(missingApp.getString("error").contains("missing"))

        assertTrue(JSONObject(dispatcher.dispatchHostRequest(
            """{"op":"device_open_settings","target":"wifi"}"""
        )).getBoolean("ok"))

        // UI-tree inspection & node clicking ops
        val inspectResp = JSONObject(dispatcher.dispatchHostRequest(
            """{"op":"device_inspect_ui","query":"Wi-Fi","max_nodes":40}"""
        ))
        assertTrue(inspectResp.getBoolean("ok"))
        val inspectData = inspectResp.getJSONObject("data")
        assertEquals(7L, inspectData.getLong("snapshot_id"))
        assertEquals("com.android.settings", inspectData.getString("package_name"))
        assertEquals(1, inspectData.getInt("window_count"))
        assertEquals(24, inspectData.getInt("total_nodes"))
        assertTrue(inspectData.getBoolean("truncated"))
        val nodeJson = inspectData.getJSONArray("nodes").getJSONObject(0)
        assertEquals(3, nodeJson.getInt("id"))
        assertEquals("switch", nodeJson.getString("role"))
        assertEquals("Wi-Fi", nodeJson.getString("text"))
        assertFalse(nodeJson.has("desc"))
        assertEquals("android:id/switch_widget", nodeJson.getString("resource_id"))
        assertTrue(nodeJson.getBoolean("clickable"))
        assertFalse(nodeJson.getBoolean("long_clickable"))
        assertFalse(nodeJson.getBoolean("editable"))
        assertFalse(nodeJson.getBoolean("scrollable"))
        assertTrue(nodeJson.getBoolean("checkable"))
        assertTrue(nodeJson.getBoolean("checked"))
        assertTrue(nodeJson.getBoolean("enabled"))
        val boundsJson = nodeJson.getJSONObject("bounds")
        assertEquals(0.75, boundsJson.getDouble("x"), 1e-6)
        assertEquals(0.2, boundsJson.getDouble("y"), 1e-6)
        assertEquals(0.15, boundsJson.getDouble("width"), 1e-6)
        assertEquals(0.06, boundsJson.getDouble("height"), 1e-6)

        val clickResp = JSONObject(dispatcher.dispatchHostRequest(
            """{"op":"device_click_node","snapshot_id":7,"node_id":3,"query":null,"long_click":false}"""
        ))
        assertTrue(clickResp.getBoolean("ok"))
        val clickData = clickResp.getJSONObject("data")
        assertEquals("accessibility_action", clickData.getString("method"))
        assertEquals(3, clickData.getInt("node_id"))
        assertEquals("Wi-Fi", clickData.getString("label"))
        assertEquals(0.825, clickData.getDouble("center_x"), 1e-6)
        assertEquals(0.23, clickData.getDouble("center_y"), 1e-6)

        // Missing optional keys on device_click_node should not throw
        val clickSparseResp = JSONObject(dispatcher.dispatchHostRequest(
            """{"op":"device_click_node","query":"Wi-Fi","long_click":true}"""
        ))
        assertTrue(clickSparseResp.getBoolean("ok"))

        // Event forwarding
        dispatcher.onSessionEvent("""{"type":"ready"}""")
        assertEquals(listOf("""{"type":"ready"}"""), events)
    }

    @Test
    fun returnsClearErrorWhenAccessibilityServiceUnavailable() {
        val dispatcher = HostRequestDispatcher({ null }, FakeSystem()) {}

        for (req in listOf(
            """{"op":"tap","x":0.5,"y":0.5,"button":"left","double_click":false}""",
            """{"op":"scroll","x":null,"y":null,"direction":"down","ticks":1}""",
            """{"op":"drag","from_x":0.1,"from_y":0.1,"to_x":0.9,"to_y":0.9}""",
            """{"op":"capture_snapshot","max_dimension":1024,"jpeg_quality":80}""",
            """{"op":"type_text","text":"hi"}""",
            """{"op":"device_navigate","action":"back"}""",
            """{"op":"device_inspect_ui","query":null,"max_nodes":80}""",
            """{"op":"device_click_node","snapshot_id":1,"node_id":2,"query":null,"long_click":false}"""
        )) {
            val resp = JSONObject(dispatcher.dispatchHostRequest(req))
            assertFalse(resp.getBoolean("ok"))
            assertTrue(resp.getString("error").contains("AccessibilityService"))
        }
    }

    @Test
    fun captureSnapshotTogglesOverlayVisibilityOnSuccessAndFailure() {
        val visibilityEventsSuccess = mutableListOf<Boolean>()
        val okDispatcher = HostRequestDispatcher(
            accessibilityProvider = { FakeAccessibility() },
            systemActions = FakeSystem(),
            onSnapshotOverlayVisibility = { visibilityEventsSuccess.add(it) },
            onEvent = {}
        )

        val okResp = JSONObject(
            okDispatcher.dispatchHostRequest(
                """{"op":"capture_snapshot","max_dimension":1024,"jpeg_quality":80}"""
            )
        )
        assertTrue(okResp.getBoolean("ok"))
        assertEquals(listOf(true, false), visibilityEventsSuccess)

        val visibilityEventsFailure = mutableListOf<Boolean>()
        val failDispatcher = HostRequestDispatcher(
            accessibilityProvider = { FakeAccessibility(IllegalStateException("capture boom")) },
            systemActions = FakeSystem(),
            onSnapshotOverlayVisibility = { visibilityEventsFailure.add(it) },
            onEvent = {}
        )

        val failResp = JSONObject(
            failDispatcher.dispatchHostRequest(
                """{"op":"capture_snapshot","max_dimension":1024,"jpeg_quality":80}"""
            )
        )
        assertFalse(failResp.getBoolean("ok"))
        assertTrue(failResp.getString("error").contains("capture boom"))
        assertEquals(listOf(true, false), visibilityEventsFailure)
    }

    @Test
    fun handlesMalformedJsonAndUnknownOpWithoutThrowing() {
        val dispatcher = HostRequestDispatcher({ null }, FakeSystem()) {}

        val malformed = JSONObject(dispatcher.dispatchHostRequest("{not-json"))
        assertFalse(malformed.getBoolean("ok"))
        assertTrue(malformed.getString("error").isNotBlank())

        val missingOp = JSONObject(dispatcher.dispatchHostRequest("""{"foo":"bar"}"""))
        assertFalse(missingOp.getBoolean("ok"))

        val unknownOp = JSONObject(dispatcher.dispatchHostRequest("""{"op":"teleport"}"""))
        assertFalse(unknownOp.getBoolean("ok"))
        assertTrue(unknownOp.getString("error").contains("teleport"))
    }

    @Test
    fun groundScreen_dispatchesHappyPathAndErrorsCleanly() {
        val expectedBytes = byteArrayOf(10, 20, 30, 40)
        val encoded = Base64.getEncoder().encodeToString(expectedBytes)

        var capturedTarget: String? = null
        var capturedContext: String? = null
        var capturedMime: String? = null
        var capturedBytes: ByteArray? = null
        var capturedSize: Pair<Int, Int>? = null

        val fakeGrounder = object : LocalVlmGrounder {
            override fun groundScreen(
                target: String,
                context: String?,
                imageBytes: ByteArray,
                mimeType: String,
                width: Int,
                height: Int
            ): VlmGroundingResult {
                capturedTarget = target
                capturedContext = context
                capturedMime = mimeType
                capturedBytes = imageBytes
                capturedSize = Pair(width, height)
                return VlmGroundingResult.Found(x = 0.42, y = 0.73, rawResponse = """{"box_2d":[700,400,760,440]}""")
            }

            override fun cancelActiveInference() {}

            override fun unload() {}
        }

        val okDispatcher = HostRequestDispatcher(
            accessibilityProvider = { null },
            systemActions = FakeSystem(),
            localVlmGrounder = fakeGrounder,
            onEvent = {}
        )
        val okResp = JSONObject(
            okDispatcher.dispatchHostRequest(
                """{"op":"ground_screen","target":"Gửi","context":"thanh dưới","mime_type":"image/jpeg","image_base64":"$encoded","width":1080,"height":2400}"""
            )
        )
        assertTrue(okResp.getBoolean("ok"))
        val data = okResp.getJSONObject("data")
        assertTrue(data.getBoolean("found"))
        assertEquals(0.42, data.getDouble("x"), 1e-6)
        assertEquals(0.73, data.getDouble("y"), 1e-6)
        assertEquals("""{"box_2d":[700,400,760,440]}""", data.getString("raw_response"))
        assertEquals("Gửi", capturedTarget)
        assertEquals("thanh dưới", capturedContext)
        assertEquals("image/jpeg", capturedMime)
        assertEquals(expectedBytes.toList(), capturedBytes?.toList())
        assertEquals(Pair(1080, 2400), capturedSize)

        val badBase64Resp = JSONObject(
            okDispatcher.dispatchHostRequest(
                """{"op":"ground_screen","target":"Gửi","mime_type":"image/jpeg","image_base64":"%%%bad%%%","width":100,"height":100}"""
            )
        )
        assertFalse(badBase64Resp.getBoolean("ok"))

        val noGrounderDispatcher = HostRequestDispatcher(
            accessibilityProvider = { null },
            systemActions = FakeSystem(),
            localVlmGrounder = null,
            onEvent = {}
        )
        val noGrounderResp = JSONObject(
            noGrounderDispatcher.dispatchHostRequest(
                """{"op":"ground_screen","target":"Gửi","mime_type":"image/jpeg","image_base64":"$encoded","width":100,"height":100}"""
            )
        )
        assertFalse(noGrounderResp.getBoolean("ok"))
        assertTrue(noGrounderResp.getString("error").contains("VLM"))

        val notFoundGrounder = object : LocalVlmGrounder {
            override fun groundScreen(
                target: String,
                context: String?,
                imageBytes: ByteArray,
                mimeType: String,
                width: Int,
                height: Int
            ): VlmGroundingResult = VlmGroundingResult.NotFound("[]")

            override fun cancelActiveInference() {}

            override fun unload() {}
        }
        val notFoundDispatcher = HostRequestDispatcher(
            accessibilityProvider = { null },
            systemActions = FakeSystem(),
            localVlmGrounder = notFoundGrounder,
            onEvent = {}
        )
        val notFoundResp = JSONObject(
            notFoundDispatcher.dispatchHostRequest(
                """{"op":"ground_screen","target":"Nút ẩn","mime_type":"image/jpeg","image_base64":"$encoded","width":100,"height":100}"""
            )
        )
        assertTrue(notFoundResp.getBoolean("ok"))
        val notFoundData = notFoundResp.getJSONObject("data")
        assertFalse(notFoundData.getBoolean("found"))
        assertEquals("[]", notFoundData.getString("raw_response"))

        val failingGrounder = object : LocalVlmGrounder {
            override fun groundScreen(
                target: String,
                context: String?,
                imageBytes: ByteArray,
                mimeType: String,
                width: Int,
                height: Int
            ): VlmGroundingResult {
                throw IllegalStateException("VLM không tìm thấy '$target' trên màn hình.")
            }

            override fun cancelActiveInference() {}

            override fun unload() {}
        }
        val failingDispatcher = HostRequestDispatcher(
            accessibilityProvider = { null },
            systemActions = FakeSystem(),
            localVlmGrounder = failingGrounder,
            onEvent = {}
        )
        val failResp = JSONObject(
            failingDispatcher.dispatchHostRequest(
                """{"op":"ground_screen","target":"Nút ẩn","mime_type":"image/jpeg","image_base64":"$encoded","width":100,"height":100}"""
            )
        )
        assertFalse(failResp.getBoolean("ok"))
        assertTrue(failResp.getString("error").contains("Nút ẩn"))
    }

    @Test
    fun groundScreen_usesCachedSnapshotIdAndRejectsStaleIdWithoutBase64() {
        val acc = FakeAccessibility()
        var capturedBytes: ByteArray? = null
        var capturedMime: String? = null
        var capturedSize: Pair<Int, Int>? = null

        val fakeGrounder = object : LocalVlmGrounder {
            override fun groundScreen(
                target: String,
                context: String?,
                imageBytes: ByteArray,
                mimeType: String,
                width: Int,
                height: Int
            ): VlmGroundingResult {
                capturedBytes = imageBytes
                capturedMime = mimeType
                capturedSize = Pair(width, height)
                return VlmGroundingResult.Found(x = 0.5, y = 0.25, rawResponse = "[]")
            }

            override fun cancelActiveInference() {}

            override fun unload() {}
        }

        val dispatcher = HostRequestDispatcher(
            accessibilityProvider = { acc },
            systemActions = FakeSystem(),
            localVlmGrounder = fakeGrounder,
            onEvent = {}
        )

        val firstSnap = JSONObject(
            dispatcher.dispatchHostRequest(
                """{"op":"capture_snapshot","max_dimension":1280,"jpeg_quality":85}"""
            )
        ).getJSONObject("data")
        val firstId = firstSnap.getLong("snapshot_id")

        // Cache hit using snapshot_id only (no image_base64)
        val cachedResp = JSONObject(
            dispatcher.dispatchHostRequest(
                """{"op":"ground_screen","target":"OK","snapshot_id":$firstId,"mime_type":"image/jpeg","width":540,"height":1200}"""
            )
        )
        assertTrue(cachedResp.getBoolean("ok"))
        assertEquals(byteArrayOf(1, 2, 3).toList(), capturedBytes?.toList())
        assertEquals("image/jpeg", capturedMime)
        assertEquals(Pair(540, 1200), capturedSize)

        // Second capture overwrites cache; stale snapshot_id without image_base64 fails
        val secondSnap = JSONObject(
            dispatcher.dispatchHostRequest(
                """{"op":"capture_snapshot","max_dimension":1280,"jpeg_quality":85}"""
            )
        ).getJSONObject("data")
        val secondId = secondSnap.getLong("snapshot_id")
        assertTrue(secondId != firstId)

        val staleResp = JSONObject(
            dispatcher.dispatchHostRequest(
                """{"op":"ground_screen","target":"OK","snapshot_id":$firstId}"""
            )
        )
        assertFalse(staleResp.getBoolean("ok"))
        assertTrue(staleResp.getString("error").contains("snapshot_id"))

        // Fallback to image_base64 still works even with stale snapshot_id
        val fallbackBytes = byteArrayOf(9, 8, 7)
        val fallbackB64 = Base64.getEncoder().encodeToString(fallbackBytes)
        val fallbackResp = JSONObject(
            dispatcher.dispatchHostRequest(
                """{"op":"ground_screen","target":"OK","snapshot_id":$firstId,"mime_type":"image/png","image_base64":"$fallbackB64","width":100,"height":200}"""
            )
        )
        assertTrue(fallbackResp.getBoolean("ok"))
        assertEquals(fallbackBytes.toList(), capturedBytes?.toList())
        assertEquals("image/png", capturedMime)
        assertEquals(Pair(100, 200), capturedSize)
    }
}
