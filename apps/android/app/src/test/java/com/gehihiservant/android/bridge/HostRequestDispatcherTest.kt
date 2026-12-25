package com.gehihiservant.android.bridge

import com.gehihiservant.android.accessibility.AccessibilityActions
import com.gehihiservant.android.accessibility.ClickNodeResultData
import com.gehihiservant.android.accessibility.RawSnapshot
import com.gehihiservant.android.accessibility.UiBoundsData
import com.gehihiservant.android.accessibility.UiNodeData
import com.gehihiservant.android.accessibility.UiTreeSnapshotData
import com.gehihiservant.android.system.AppEntry
import com.gehihiservant.android.system.BatteryData
import com.gehihiservant.android.system.BrightnessData
import com.gehihiservant.android.system.ConnectivityData
import com.gehihiservant.android.system.SystemActions
import com.gehihiservant.android.system.SystemStatusData
import com.gehihiservant.android.system.VolumeData
import com.gehihiservant.android.uniffi.AndroidBridgeEvent
import com.gehihiservant.android.uniffi.BridgeException
import com.gehihiservant.android.vlm.LocalVlmGrounder
import com.gehihiservant.android.vlm.VlmGroundingResult
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test

class HostRequestDispatcherTest {

    private class FakeAccessibility : AccessibilityActions {
        var calls = mutableListOf<String>()
        var lastSnapshot = RawSnapshot("image/jpeg", byteArrayOf(1, 2, 3), 768, 1280, 1080, 2400)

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
            calls.add("snapshot:$maxDimension,$jpegQuality")
            return lastSnapshot
        }

        override fun typeText(text: String) {
            calls.add("type:$text")
        }

        override fun navigate(action: String) {
            calls.add("nav:$action")
        }

        override fun inspectUi(query: String?, maxNodes: Int): UiTreeSnapshotData {
            calls.add("inspect:$query,$maxNodes")
            return UiTreeSnapshotData(
                snapshotId = 7L,
                packageName = "com.android.settings",
                windowCount = 1,
                totalNodes = 1,
                truncated = false,
                nodes = listOf(
                    UiNodeData(
                        id = 1,
                        role = "button",
                        text = "Wi-Fi",
                        desc = null,
                        resourceId = "wifi",
                        clickable = true,
                        longClickable = false,
                        editable = false,
                        scrollable = false,
                        checkable = true,
                        checked = true,
                        enabled = true,
                        bounds = UiBoundsData(0.1, 0.2, 0.3, 0.1)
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
            return ClickNodeResultData("accessibility", nodeId, "Wi-Fi", 0.25, 0.25)
        }
    }

    private class FakeSystem : SystemActions {
        var clipboard: String? = "initial"

        override fun clipboardGet(): String? = clipboard
        override fun clipboardSet(text: String) { clipboard = text }
        override fun clipboardClear() { clipboard = null }
        override fun getBrightness(): BrightnessData = BrightnessData(60, "android")
        override fun setBrightness(percent: Int): BrightnessData = BrightnessData(percent, "android")
        override fun getVolume(): VolumeData = VolumeData(45, false, "android")
        override fun setVolume(percent: Int): VolumeData = VolumeData(percent, false, "android")
        override fun setMute(muted: Boolean?): VolumeData = VolumeData(45, muted ?: true, "android")
        override fun mediaAction(action: String) {}
        override fun getSystemStatus(): SystemStatusData = SystemStatusData(
            os = "android",
            desktop = null,
            brightness = BrightnessData(60, "android"),
            volume = VolumeData(45, false, "android"),
            battery = BatteryData(90, "Charging"),
            connectivity = ConnectivityData(true, "Home", false, false, false)
        )
        override fun openApp(query: String): AppEntry = AppEntry("com.example", query)
        override fun listApps(filter: String?, limit: Int): List<AppEntry> =
            listOf(AppEntry("com.example", "Example"))
        override fun openSettings(target: String) {}
    }

    private class FakeGrounder : LocalVlmGrounder {
        var lastBytes: ByteArray? = null
        override fun groundScreen(
            target: String,
            context: String?,
            imageBytes: ByteArray,
            mimeType: String,
            width: Int,
            height: Int
        ): VlmGroundingResult {
            lastBytes = imageBytes
            return if (target == "OK") {
                VlmGroundingResult.Found(0.5, 0.7, "ok")
            } else {
                VlmGroundingResult.NotFound("missing")
            }
        }
        override fun cancelActiveInference() {}
        override fun unload() {}
    }

    @Test
    fun typedCallbacks_passRawBytesAndToggleOverlayVisibility() {
        val acc = FakeAccessibility()
        val sys = FakeSystem()
        val grounder = FakeGrounder()
        val overlayEvents = mutableListOf<Boolean>()
        val bridgeEvents = mutableListOf<AndroidBridgeEvent>()

        val dispatcher = HostRequestDispatcher(
            accessibilityProvider = { acc },
            systemActions = sys,
            onSnapshotOverlayVisibility = { overlayEvents.add(it) },
            localVlmGrounder = grounder,
            onBridgeEvent = { bridgeEvents.add(it) }
        )

        dispatcher.tap(0.2, 0.3, "left", false)
        dispatcher.scroll(0.5, 0.5, "down", 2u)
        dispatcher.drag(0.1, 0.2, 0.8, 0.9)
        dispatcher.typeText("Xin chào")
        dispatcher.deviceNavigate("home")

        val snap = dispatcher.captureSnapshot(768u, 70u)
        assertEquals("image/jpeg", snap.mimeType)
        assertArrayEquals(byteArrayOf(1, 2, 3), snap.jpegBytes)
        assertEquals(listOf(true, false), overlayEvents)

        val found = dispatcher.groundScreen("OK", null, "image/jpeg", byteArrayOf(9, 8, 7), 768u, 1280u)
        assertTrue(found.found)
        assertEquals(0.5, found.x!!, 1e-6)
        assertEquals(0.7, found.y!!, 1e-6)
        assertArrayEquals(byteArrayOf(9, 8, 7), grounder.lastBytes)

        val notFound = dispatcher.groundScreen("MISSING", null, "image/jpeg", byteArrayOf(9), 768u, 1280u)
        assertFalse(notFound.found)

        assertEquals("initial", dispatcher.clipboardGet())
        dispatcher.clipboardSet("updated")
        assertEquals("updated", dispatcher.clipboardGet())
        dispatcher.clipboardClear()
        assertEquals(null, dispatcher.clipboardGet())

        val status = dispatcher.getSystemStatus()
        assertEquals("android", status.os)
        assertEquals(90.toUByte(), status.battery?.percent)
        assertEquals(true, status.connectivity?.wifiEnabled)

        val tree = dispatcher.deviceInspectUi("wifi", 0u)
        assertEquals(7uL, tree.snapshotId)
        assertEquals(1, tree.nodes.size)

        val clicked = dispatcher.deviceClickNode(7uL, 1u, null, false)
        assertEquals("accessibility", clicked.method)
        assertEquals(1u, clicked.nodeId)

        dispatcher.onEvent(AndroidBridgeEvent.Stopped)
        assertEquals(listOf<AndroidBridgeEvent>(AndroidBridgeEvent.Stopped), bridgeEvents)
    }

    @Test
    fun missingAccessibility_throwsBridgeException() {
        val dispatcher = HostRequestDispatcher(
            accessibilityProvider = { null },
            systemActions = FakeSystem(),
            onBridgeEvent = {}
        )
        try {
            dispatcher.tap(0.5, 0.5, "left", false)
            fail("Expected BridgeException.Message")
        } catch (e: BridgeException.Message) {
            assertTrue(e.detail.contains("AccessibilityService"))
        }
    }
}
