package com.gehihiservant.android.bridge

import com.gehihiservant.android.accessibility.AccessibilityActions
import com.gehihiservant.android.accessibility.UiTreeExtractor
import com.gehihiservant.android.system.BatteryData
import com.gehihiservant.android.system.BrightnessData
import com.gehihiservant.android.system.ConnectivityData
import com.gehihiservant.android.system.SystemActions
import com.gehihiservant.android.system.SystemStatusData
import com.gehihiservant.android.system.VolumeData
import com.gehihiservant.android.uniffi.AndroidBatteryInfo
import com.gehihiservant.android.uniffi.AndroidBridgeEvent
import com.gehihiservant.android.uniffi.AndroidBrightnessInfo
import com.gehihiservant.android.uniffi.AndroidClickNodeResult
import com.gehihiservant.android.uniffi.AndroidConnectivityInfo
import com.gehihiservant.android.uniffi.AndroidGroundingResult
import com.gehihiservant.android.uniffi.AndroidHostCallback
import com.gehihiservant.android.uniffi.AndroidInstalledAppInfo
import com.gehihiservant.android.uniffi.AndroidLaunchedAppInfo
import com.gehihiservant.android.uniffi.AndroidSnapshotData
import com.gehihiservant.android.uniffi.AndroidSystemStatus
import com.gehihiservant.android.uniffi.AndroidUiBounds
import com.gehihiservant.android.uniffi.AndroidUiNodeInfo
import com.gehihiservant.android.uniffi.AndroidUiTreeSnapshot
import com.gehihiservant.android.uniffi.AndroidVolumeInfo
import com.gehihiservant.android.uniffi.BridgeException
import com.gehihiservant.android.vlm.LocalVlmGrounder
import com.gehihiservant.android.vlm.VlmGroundingResult

class HostRequestDispatcher(
    private val accessibilityProvider: () -> AccessibilityActions?,
    private val systemActions: SystemActions,
    private val onSnapshotOverlayVisibility: ((Boolean) -> Unit)? = null,
    private val localVlmGrounder: LocalVlmGrounder? = null,
    private val onBridgeEvent: (AndroidBridgeEvent) -> Unit
) : AndroidHostCallback {

    companion object {
        private const val ERR_ACCESSIBILITY_UNAVAILABLE =
            "Dịch vụ trợ năng (AccessibilityService) chưa được bật hoặc chưa sẵn sàng."
    }

    override fun tap(x: Double, y: Double, button: String, doubleClick: Boolean) {
        runTyped {
            requireAccessibility().tap(x = x, y = y, button = button, doubleClick = doubleClick)
        }
    }

    override fun scroll(x: Double?, y: Double?, direction: String, ticks: UInt) {
        runTyped {
            requireAccessibility().scroll(x = x, y = y, direction = direction, ticks = ticks.toInt())
        }
    }

    override fun drag(fromX: Double, fromY: Double, toX: Double, toY: Double) {
        runTyped {
            requireAccessibility().drag(fromX = fromX, fromY = fromY, toX = toX, toY = toY)
        }
    }

    override fun captureSnapshot(maxDimension: UInt, jpegQuality: UByte): AndroidSnapshotData =
        runTyped {
            val acc = requireAccessibility()
            onSnapshotOverlayVisibility?.invoke(true)
            val raw = try {
                acc.captureRawSnapshot(
                    maxDimension = maxDimension.toInt(),
                    jpegQuality = jpegQuality.toInt()
                )
            } finally {
                onSnapshotOverlayVisibility?.invoke(false)
            }
            AndroidSnapshotData(
                mimeType = raw.mimeType,
                jpegBytes = raw.jpegBytes,
                width = raw.width.toUInt(),
                height = raw.height.toUInt(),
                sourceWidth = raw.sourceWidth.toUInt(),
                sourceHeight = raw.sourceHeight.toUInt()
            )
        }

    override fun groundScreen(
        target: String,
        context: String?,
        mimeType: String,
        imageBytes: ByteArray,
        width: UInt,
        height: UInt
    ): AndroidGroundingResult = runTyped {
        val grounder = localVlmGrounder
            ?: throw BridgeException.Message("VLM on-device chưa được kích hoạt.")
        when (
            val result = grounder.groundScreen(
                target = target,
                context = context,
                imageBytes = imageBytes,
                mimeType = mimeType,
                width = width.toInt(),
                height = height.toInt()
            )
        ) {
            is VlmGroundingResult.Found -> AndroidGroundingResult(
                found = true,
                x = result.x,
                y = result.y,
                rawResponse = result.rawResponse
            )

            is VlmGroundingResult.NotFound -> AndroidGroundingResult(
                found = false,
                x = null,
                y = null,
                rawResponse = result.rawResponse
            )
        }
    }

    override fun typeText(text: String) {
        runTyped { requireAccessibility().typeText(text) }
    }

    override fun clipboardGet(): String? = runTyped { systemActions.clipboardGet() }

    override fun clipboardSet(text: String) {
        runTyped { systemActions.clipboardSet(text) }
    }

    override fun clipboardClear() {
        runTyped { systemActions.clipboardClear() }
    }

    override fun getBrightness(): AndroidBrightnessInfo =
        runTyped { systemActions.getBrightness().toBridge() }

    override fun setBrightness(percent: UByte): AndroidBrightnessInfo =
        runTyped { systemActions.setBrightness(percent.toInt()).toBridge() }

    override fun getVolume(): AndroidVolumeInfo =
        runTyped { systemActions.getVolume().toBridge() }

    override fun setVolume(percent: UByte): AndroidVolumeInfo =
        runTyped { systemActions.setVolume(percent.toInt()).toBridge() }

    override fun setMute(muted: Boolean?): AndroidVolumeInfo =
        runTyped { systemActions.setMute(muted).toBridge() }

    override fun mediaAction(action: String) {
        runTyped { systemActions.mediaAction(action) }
    }

    override fun getSystemStatus(): AndroidSystemStatus =
        runTyped { systemActions.getSystemStatus().toBridge() }

    override fun deviceNavigate(action: String) {
        runTyped { requireAccessibility().navigate(action) }
    }

    override fun deviceOpenApp(query: String): AndroidLaunchedAppInfo = runTyped {
        val launched = systemActions.openApp(query)
        AndroidLaunchedAppInfo(packageName = launched.packageName, label = launched.label)
    }

    override fun deviceListApps(filter: String?, limit: UInt): List<AndroidInstalledAppInfo> =
        runTyped {
            systemActions.listApps(filter = filter, limit = limit.toInt()).map {
                AndroidInstalledAppInfo(packageName = it.packageName, label = it.label)
            }
        }

    override fun deviceOpenSettings(target: String) {
        runTyped { systemActions.openSettings(target) }
    }

    override fun deviceInspectUi(query: String?, maxNodes: UInt): AndroidUiTreeSnapshot =
        runTyped {
            val acc = requireAccessibility()
            val requested = if (maxNodes == 0u) UiTreeExtractor.DEFAULT_MAX_NODES else maxNodes.toInt()
            val snapshot = acc.inspectUi(query = query, maxNodes = requested)
            AndroidUiTreeSnapshot(
                snapshotId = snapshot.snapshotId.toULong(),
                packageName = snapshot.packageName,
                windowCount = snapshot.windowCount.toUInt(),
                totalNodes = snapshot.totalNodes.toUInt(),
                truncated = snapshot.truncated,
                nodes = snapshot.nodes.map { node ->
                    AndroidUiNodeInfo(
                        id = node.id.toUInt(),
                        role = node.role,
                        text = node.text,
                        desc = node.desc,
                        resourceId = node.resourceId,
                        clickable = node.clickable,
                        longClickable = node.longClickable,
                        editable = node.editable,
                        scrollable = node.scrollable,
                        checkable = node.checkable,
                        checked = node.checked,
                        enabled = node.enabled,
                        bounds = AndroidUiBounds(
                            x = node.bounds.x,
                            y = node.bounds.y,
                            width = node.bounds.width,
                            height = node.bounds.height
                        )
                    )
                }
            )
        }

    override fun deviceClickNode(
        snapshotId: ULong?,
        nodeId: UInt?,
        query: String?,
        longClick: Boolean
    ): AndroidClickNodeResult = runTyped {
        val result = requireAccessibility().clickNode(
            snapshotId = snapshotId?.toLong(),
            nodeId = nodeId?.toInt(),
            query = query,
            longClick = longClick
        )
        AndroidClickNodeResult(
            method = result.method,
            nodeId = result.nodeId?.toUInt(),
            label = result.label,
            centerX = result.centerX,
            centerY = result.centerY
        )
    }

    override fun onEvent(event: AndroidBridgeEvent) {
        onBridgeEvent(event)
    }

    private fun requireAccessibility(): AccessibilityActions =
        accessibilityProvider() ?: throw IllegalStateException(ERR_ACCESSIBILITY_UNAVAILABLE)

    private inline fun <T> runTyped(block: () -> T): T {
        return try {
            block()
        } catch (be: BridgeException) {
            throw be
        } catch (t: Throwable) {
            val msg = t.message?.takeIf { it.isNotBlank() } ?: t.javaClass.simpleName
            throw BridgeException.Message(msg)
        }
    }

    private fun BrightnessData.toBridge(): AndroidBrightnessInfo =
        AndroidBrightnessInfo(percent = percent.toUByte(), backend = backend)

    private fun VolumeData.toBridge(): AndroidVolumeInfo =
        AndroidVolumeInfo(percent = percent.toUByte(), muted = muted, backend = backend)

    private fun BatteryData.toBridge(): AndroidBatteryInfo =
        AndroidBatteryInfo(percent = percent.toUByte(), status = status)

    private fun ConnectivityData.toBridge(): AndroidConnectivityInfo =
        AndroidConnectivityInfo(
            wifiEnabled = wifiEnabled,
            wifiSsid = wifiSsid,
            bluetoothEnabled = bluetoothEnabled,
            mobileDataEnabled = mobileDataEnabled,
            airplaneMode = airplaneMode
        )

    private fun SystemStatusData.toBridge(): AndroidSystemStatus =
        AndroidSystemStatus(
            os = os,
            desktop = desktop,
            brightness = brightness?.toBridge(),
            volume = volume?.toBridge(),
            battery = battery?.toBridge(),
            connectivity = connectivity?.toBridge()
        )
}
