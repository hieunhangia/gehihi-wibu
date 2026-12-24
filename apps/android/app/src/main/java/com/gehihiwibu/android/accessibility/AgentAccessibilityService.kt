package com.gehihiwibu.android.accessibility

import android.accessibilityservice.AccessibilityService
import android.accessibilityservice.GestureDescription
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.Path
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.util.Base64
import android.view.Display
import android.view.WindowManager
import android.view.accessibility.AccessibilityEvent
import android.view.accessibility.AccessibilityNodeInfo
import java.io.ByteArrayOutputStream
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicReference

data class SnapshotPayload(
    val mimeType: String,
    val dataBase64: String,
    val width: Int,
    val height: Int,
    val sourceWidth: Int,
    val sourceHeight: Int
)

data class RawSnapshot(
    val mimeType: String,
    val jpegBytes: ByteArray,
    val width: Int,
    val height: Int,
    val sourceWidth: Int,
    val sourceHeight: Int
) {
    fun toPayload(): SnapshotPayload = SnapshotPayload(
        mimeType = mimeType,
        dataBase64 = Base64.encodeToString(jpegBytes, Base64.NO_WRAP),
        width = width,
        height = height,
        sourceWidth = sourceWidth,
        sourceHeight = sourceHeight
    )
}

interface AccessibilityActions {
    fun tap(x: Double, y: Double, button: String, doubleClick: Boolean)
    fun scroll(x: Double?, y: Double?, direction: String, ticks: Int)
    fun drag(fromX: Double, fromY: Double, toX: Double, toY: Double)
    fun captureRawSnapshot(maxDimension: Int, jpegQuality: Int): RawSnapshot
    fun captureSnapshot(maxDimension: Int, jpegQuality: Int): SnapshotPayload
    fun typeText(text: String)
    fun navigate(action: String)
}

class AgentAccessibilityService : AccessibilityService(), AccessibilityActions {

    private val mainHandler by lazy { Handler(Looper.getMainLooper()) }
    private val screenshotLock = Any()
    private val screenshotPacer = ScreenshotPacer(SCREENSHOT_MIN_INTERVAL_MS)

    private class ScreenshotIntervalShortException(errorCode: Int) :
        IllegalStateException("Chụp ảnh màn hình thất bại do giới hạn tần suất (mã lỗi: $errorCode).")

    companion object {
        @Volatile
        var instance: AgentAccessibilityService? = null
            private set

        private const val ACTION_TIMEOUT_SECONDS = 5L
        private const val SCREENSHOT_MIN_INTERVAL_MS = 1050L
        private const val TAP_DURATION_MS = 50L
        private const val DOUBLE_TAP_GAP_MS = 80L
        private const val LONG_PRESS_DURATION_MS = 600L
        private const val DRAG_DURATION_MS = 450L
    }

    override fun onServiceConnected() {
        super.onServiceConnected()
        instance = this
    }

    override fun onAccessibilityEvent(event: AccessibilityEvent?) {
        // Events are not streamed; screen state is queried on demand.
    }

    override fun onInterrupt() {
        // No continuous feedback to interrupt.
    }

    override fun onUnbind(intent: Intent?): Boolean {
        instance = null
        return super.onUnbind(intent)
    }

    override fun onDestroy() {
        instance = null
        super.onDestroy()
    }

    private fun getDisplaySize(): Pair<Int, Int> {
        val wm = getSystemService(Context.WINDOW_SERVICE) as WindowManager
        val bounds = wm.currentWindowMetrics.bounds
        val width = bounds.width()
        val height = bounds.height()
        if (width <= 0 || height <= 0) {
            throw IllegalStateException("Không thể xác định kích thước màn hình (${width}x$height).")
        }
        return width to height
    }

    private fun dispatchGestureAndWait(description: GestureDescription, opName: String) {
        val latch = CountDownLatch(1)
        val errorRef = AtomicReference<String?>(null)

        val callback = object : GestureResultCallback() {
            override fun onCompleted(gestureDescription: GestureDescription?) {
                latch.countDown()
            }

            override fun onCancelled(gestureDescription: GestureDescription?) {
                errorRef.set("Thao tác '$opName' đã bị hủy bởi hệ thống.")
                latch.countDown()
            }
        }

        val accepted = dispatchGesture(description, callback, mainHandler)
        if (!accepted) {
            throw IllegalStateException("Hệ thống từ chối thực hiện thao tác '$opName'.")
        }

        val finished = latch.await(ACTION_TIMEOUT_SECONDS, TimeUnit.SECONDS)
        if (!finished) {
            throw IllegalStateException("Hết thời gian chờ khi thực hiện thao tác '$opName'.")
        }
        errorRef.get()?.let { throw IllegalStateException(it) }
    }

    override fun tap(x: Double, y: Double, button: String, doubleClick: Boolean) {
        val (width, height) = getDisplaySize()
        val point = GestureMath.normalizedToPixel(x, y, width, height)
        val path = Path().apply { moveTo(point.x, point.y) }

        val builder = GestureDescription.Builder()
        if (button.trim().equals("right", ignoreCase = true)) {
            builder.addStroke(
                GestureDescription.StrokeDescription(path, 0L, LONG_PRESS_DURATION_MS)
            )
            dispatchGestureAndWait(builder.build(), "long_press")
        } else if (doubleClick) {
            val secondStart = TAP_DURATION_MS + DOUBLE_TAP_GAP_MS
            builder.addStroke(
                GestureDescription.StrokeDescription(path, 0L, TAP_DURATION_MS)
            )
            builder.addStroke(
                GestureDescription.StrokeDescription(path, secondStart, TAP_DURATION_MS)
            )
            dispatchGestureAndWait(builder.build(), "double_tap")
        } else {
            builder.addStroke(
                GestureDescription.StrokeDescription(path, 0L, TAP_DURATION_MS)
            )
            dispatchGestureAndWait(builder.build(), "tap")
        }
    }

    override fun scroll(x: Double?, y: Double?, direction: String, ticks: Int) {
        val (width, height) = getDisplaySize()
        val (start, end) = GestureMath.computeScrollSwipe(
            anchorX = x,
            anchorY = y,
            direction = direction,
            ticks = ticks,
            width = width,
            height = height
        )
        val durationMs = (250L + ticks.coerceIn(1, 5) * 40L).coerceIn(250L, 450L)
        val path = Path().apply {
            moveTo(start.x, start.y)
            lineTo(end.x, end.y)
        }
        val gesture = GestureDescription.Builder()
            .addStroke(GestureDescription.StrokeDescription(path, 0L, durationMs))
            .build()
        dispatchGestureAndWait(gesture, "scroll")
    }

    override fun drag(fromX: Double, fromY: Double, toX: Double, toY: Double) {
        val (width, height) = getDisplaySize()
        val start = GestureMath.normalizedToPixel(fromX, fromY, width, height)
        val end = GestureMath.normalizedToPixel(toX, toY, width, height)
        val path = Path().apply {
            moveTo(start.x, start.y)
            lineTo(end.x, end.y)
        }
        val gesture = GestureDescription.Builder()
            .addStroke(GestureDescription.StrokeDescription(path, 0L, DRAG_DURATION_MS))
            .build()
        dispatchGestureAndWait(gesture, "drag")
    }

    override fun captureSnapshot(maxDimension: Int, jpegQuality: Int): SnapshotPayload =
        captureRawSnapshot(maxDimension, jpegQuality).toPayload()

    override fun captureRawSnapshot(maxDimension: Int, jpegQuality: Int): RawSnapshot {
        val quality = jpegQuality.coerceIn(10, 100)
        val targetMaxDim = maxDimension.coerceAtLeast(1)

        synchronized(screenshotLock) {
            val cooldownMs = screenshotPacer.remainingCooldownMs()
            if (cooldownMs > 0L) {
                Thread.sleep(cooldownMs)
            }

            return try {
                takeScreenshotOnce(targetMaxDim, quality)
            } catch (_: ScreenshotIntervalShortException) {
                Thread.sleep(SCREENSHOT_MIN_INTERVAL_MS)
                takeScreenshotOnce(targetMaxDim, quality)
            }
        }
    }

    private fun takeScreenshotOnce(targetMaxDim: Int, quality: Int): RawSnapshot {
        val latch = CountDownLatch(1)
        val resultRef = AtomicReference<RawSnapshot?>(null)
        val errorRef = AtomicReference<Throwable?>(null)

        screenshotPacer.recordAttempt()
        takeScreenshot(
            Display.DEFAULT_DISPLAY,
            mainExecutor,
            object : TakeScreenshotCallback {
                override fun onSuccess(screenshot: ScreenshotResult) {
                    val hardwareBuffer = screenshot.hardwareBuffer
                    var hardwareBitmap: Bitmap? = null
                    var softwareBitmap: Bitmap? = null
                    var scaledBitmap: Bitmap? = null
                    try {
                        hardwareBitmap = Bitmap.wrapHardwareBuffer(
                            hardwareBuffer,
                            screenshot.colorSpace
                        ) ?: throw IllegalStateException("Không thể tạo Bitmap từ HardwareBuffer.")

                        softwareBitmap = hardwareBitmap.copy(Bitmap.Config.ARGB_8888, false)
                            ?: throw IllegalStateException("Không thể sao chép ảnh màn hình sang ARGB_8888.")

                        val srcW = softwareBitmap.width
                        val srcH = softwareBitmap.height
                        val (dstW, dstH) = GestureMath.computeScaledDimensions(srcW, srcH, targetMaxDim)

                        scaledBitmap = if (dstW != srcW || dstH != srcH) {
                            Bitmap.createScaledBitmap(softwareBitmap, dstW, dstH, true)
                        } else {
                            softwareBitmap
                        }

                        val output = ByteArrayOutputStream()
                        val compressed = scaledBitmap.compress(Bitmap.CompressFormat.JPEG, quality, output)
                        if (!compressed) {
                            throw IllegalStateException("Không thể nén ảnh màn hình sang JPEG.")
                        }

                        screenshotPacer.recordSuccess()
                        resultRef.set(
                            RawSnapshot(
                                mimeType = "image/jpeg",
                                jpegBytes = output.toByteArray(),
                                width = dstW,
                                height = dstH,
                                sourceWidth = srcW,
                                sourceHeight = srcH
                            )
                        )
                    } catch (t: Throwable) {
                        errorRef.set(t)
                    } finally {
                        if (scaledBitmap != null && scaledBitmap !== softwareBitmap && !scaledBitmap.isRecycled) {
                            scaledBitmap.recycle()
                        }
                        if (softwareBitmap != null && !softwareBitmap.isRecycled) {
                            softwareBitmap.recycle()
                        }
                        if (hardwareBitmap != null && !hardwareBitmap.isRecycled) {
                            hardwareBitmap.recycle()
                        }
                        hardwareBuffer.close()
                        latch.countDown()
                    }
                }

                override fun onFailure(errorCode: Int) {
                    val error = if (errorCode == ERROR_TAKE_SCREENSHOT_INTERVAL_TIME_SHORT) {
                        ScreenshotIntervalShortException(errorCode)
                    } else {
                        IllegalStateException("Chụp ảnh màn hình thất bại (mã lỗi: $errorCode).")
                    }
                    errorRef.set(error)
                    latch.countDown()
                }
            }
        )

        val finished = latch.await(ACTION_TIMEOUT_SECONDS, TimeUnit.SECONDS)
        if (!finished) {
            throw IllegalStateException("Hết thời gian chờ khi chụp ảnh màn hình.")
        }
        errorRef.get()?.let { throw it }
        return resultRef.get() ?: throw IllegalStateException("Không nhận được dữ liệu ảnh màn hình.")
    }

    override fun typeText(text: String) {
        val focusedNode = rootInActiveWindow?.findFocus(AccessibilityNodeInfo.FOCUS_INPUT)
            ?: findFocus(AccessibilityNodeInfo.FOCUS_INPUT)
            ?: throw IllegalStateException("Không có ô nhập liệu nào đang được chọn để gõ văn bản.")

        val setTextArgs = Bundle().apply {
            putCharSequence(AccessibilityNodeInfo.ACTION_ARGUMENT_SET_TEXT_CHARSEQUENCE, text)
        }
        val setTextOk = focusedNode.performAction(AccessibilityNodeInfo.ACTION_SET_TEXT, setTextArgs)
        if (setTextOk) {
            return
        }

        // Fallback: copy to clipboard and paste into the focused node
        setClipboardTextOnMain(text)
        val pasteOk = focusedNode.performAction(AccessibilityNodeInfo.ACTION_PASTE)
        if (!pasteOk) {
            throw IllegalStateException("Không thể nhập văn bản vào ô đang chọn.")
        }
    }

    private fun setClipboardTextOnMain(text: String) {
        val writeAction = {
            val clipboard = getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
            clipboard.setPrimaryClip(ClipData.newPlainText("gehihi-wibu", text))
        }
        if (Looper.myLooper() == Looper.getMainLooper()) {
            writeAction()
            return
        }
        val latch = CountDownLatch(1)
        val errorRef = AtomicReference<Throwable?>(null)
        mainHandler.post {
            try {
                writeAction()
            } catch (t: Throwable) {
                errorRef.set(t)
            } finally {
                latch.countDown()
            }
        }
        if (!latch.await(ACTION_TIMEOUT_SECONDS, TimeUnit.SECONDS)) {
            throw IllegalStateException("Hết thời gian chờ khi ghi clipboard để dán văn bản.")
        }
        errorRef.get()?.let { throw it }
    }

    override fun navigate(action: String) {
        val globalAction = when (action.trim().lowercase()) {
            "back" -> GLOBAL_ACTION_BACK
            "home" -> GLOBAL_ACTION_HOME
            "recents" -> GLOBAL_ACTION_RECENTS
            "notifications" -> GLOBAL_ACTION_NOTIFICATIONS
            "quick_settings", "quicksettings" -> GLOBAL_ACTION_QUICK_SETTINGS
            "lock_screen", "lockscreen" -> GLOBAL_ACTION_LOCK_SCREEN
            else -> throw IllegalArgumentException("Hành động điều hướng không hợp lệ: '$action'")
        }
        val ok = performGlobalAction(globalAction)
        if (!ok) {
            throw IllegalStateException("Không thể thực hiện hành động điều hướng '$action'.")
        }
    }
}
