package com.gehihiwibu.android.overlay

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Color
import android.graphics.PixelFormat
import android.graphics.drawable.GradientDrawable
import android.os.Handler
import android.os.Looper
import android.provider.Settings
import android.view.Gravity
import android.view.LayoutInflater
import android.view.MotionEvent
import android.view.View
import android.view.ViewConfiguration
import android.view.WindowManager
import android.widget.TextView
import com.gehihiwibu.android.R
import com.gehihiwibu.android.service.AgentSessionUiState
import com.gehihiwibu.android.service.SessionPhase
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.math.abs

class FloatingPillOverlay(
    context: Context,
    private val onMicToggle: () -> Unit,
    private val onCancelTools: () -> Unit,
    private val onStop: () -> Unit
) {
    private val appContext: Context = context.applicationContext
    private val windowManager = appContext.getSystemService(Context.WINDOW_SERVICE) as WindowManager
    private val mainHandler = Handler(Looper.getMainLooper())
    private val touchSlop = ViewConfiguration.get(appContext).scaledTouchSlop

    private var rootView: View? = null
    private var statusDot: View? = null
    private var statusText: TextView? = null
    private var micButton: TextView? = null
    private var cancelButton: TextView? = null
    private var stopButton: TextView? = null
    private var layoutParams: WindowManager.LayoutParams? = null
    private var attached: Boolean = false
    private var temporarilyHidden: Boolean = false
    private var lastState: AgentSessionUiState = AgentSessionUiState()

    fun show() {
        runOnMain { showInternal() }
    }

    fun hide() {
        runOnMain { hideInternal() }
    }

    fun setTemporarilyHidden(hidden: Boolean) {
        runOnMain {
            temporarilyHidden = hidden
            rootView?.visibility = if (hidden) View.INVISIBLE else View.VISIBLE
        }
    }

    fun setTemporarilyHiddenSync(hidden: Boolean) {
        val wasAttached = AtomicBoolean(false)
        if (Looper.myLooper() == Looper.getMainLooper()) {
            temporarilyHidden = hidden
            wasAttached.set(attached && rootView != null)
            rootView?.visibility = if (hidden) View.INVISIBLE else View.VISIBLE
            return
        }

        val latch = CountDownLatch(1)
        mainHandler.post {
            try {
                temporarilyHidden = hidden
                wasAttached.set(attached && rootView != null)
                rootView?.visibility = if (hidden) View.INVISIBLE else View.VISIBLE
            } finally {
                latch.countDown()
            }
        }
        latch.await(300L, TimeUnit.MILLISECONDS)
        if (hidden && wasAttached.get()) {
            try {
                Thread.sleep(50L)
            } catch (_: InterruptedException) {
                Thread.currentThread().interrupt()
            }
        }
    }

    fun updateState(state: AgentSessionUiState) {
        runOnMain {
            lastState = state
            if (!attached && !temporarilyHidden) {
                if (!Settings.canDrawOverlays(appContext)) {
                    return@runOnMain
                }
                showInternal()
            }
            if (!attached) {
                return@runOnMain
            }
            if (!Settings.canDrawOverlays(appContext)) {
                hideInternal()
                return@runOnMain
            }
            bindState(state)
        }
    }

    @SuppressLint("InflateParams", "ClickableViewAccessibility")
    private fun showInternal() {
        if (attached) {
            bindState(lastState)
            return
        }
        if (!Settings.canDrawOverlays(appContext)) {
            return
        }

        val view = LayoutInflater.from(appContext).inflate(R.layout.view_floating_pill, null)
        val dot = view.findViewById<View>(R.id.viewPillStatusDot)
        val status = view.findViewById<TextView>(R.id.textPillStatus)
        val btnMic = view.findViewById<TextView>(R.id.btnPillMic)
        val btnCancel = view.findViewById<TextView>(R.id.btnPillCancel)
        val btnStop = view.findViewById<TextView>(R.id.btnPillStop)

        btnMic.setOnClickListener { onMicToggle() }
        btnCancel.setOnClickListener { onCancelTools() }
        btnStop.setOnClickListener { onStop() }

        val bounds = windowManager.currentWindowMetrics.bounds
        val density = appContext.resources.displayMetrics.density
        val initialX = (16f * density).toInt()
        val initialY = (bounds.height() * 0.14f).toInt()

        val params = WindowManager.LayoutParams(
            WindowManager.LayoutParams.WRAP_CONTENT,
            WindowManager.LayoutParams.WRAP_CONTENT,
            WindowManager.LayoutParams.TYPE_APPLICATION_OVERLAY,
            WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE or WindowManager.LayoutParams.FLAG_LAYOUT_IN_SCREEN,
            PixelFormat.TRANSLUCENT
        ).apply {
            gravity = Gravity.TOP or Gravity.START
            x = initialX
            y = initialY
        }

        var downRawX = 0f
        var downRawY = 0f
        var startX = 0
        var startY = 0
        var dragging = false

        val dragListener = View.OnTouchListener { v, event ->
            when (event.actionMasked) {
                MotionEvent.ACTION_DOWN -> {
                    downRawX = event.rawX
                    downRawY = event.rawY
                    startX = params.x
                    startY = params.y
                    dragging = false
                    true
                }

                MotionEvent.ACTION_MOVE -> {
                    val dx = event.rawX - downRawX
                    val dy = event.rawY - downRawY
                    if (!dragging && (abs(dx) > touchSlop || abs(dy) > touchSlop)) {
                        dragging = true
                    }
                    if (dragging && attached) {
                        val screen = windowManager.currentWindowMetrics.bounds
                        val maxX = (screen.width() - (rootView?.width ?: 0)).coerceAtLeast(0)
                        val maxY = (screen.height() - (rootView?.height ?: 0)).coerceAtLeast(0)
                        params.x = (startX + dx.toInt()).coerceIn(0, maxX)
                        params.y = (startY + dy.toInt()).coerceIn(0, maxY)
                        try {
                            windowManager.updateViewLayout(v, params)
                        } catch (_: IllegalArgumentException) {
                            // View was detached concurrently.
                        }
                    }
                    true
                }

                MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
                    dragging = false
                    true
                }

                else -> false
            }
        }
        view.setOnTouchListener(dragListener)

        view.visibility = if (temporarilyHidden) View.INVISIBLE else View.VISIBLE

        try {
            windowManager.addView(view, params)
            rootView = view
            statusDot = dot
            statusText = status
            micButton = btnMic
            cancelButton = btnCancel
            stopButton = btnStop
            layoutParams = params
            attached = true
            bindState(lastState)
        } catch (_: WindowManager.BadTokenException) {
            cleanupRefs()
        } catch (_: SecurityException) {
            cleanupRefs()
        } catch (_: IllegalArgumentException) {
            cleanupRefs()
        }
    }

    private fun hideInternal() {
        val view = rootView
        if (attached && view != null) {
            try {
                windowManager.removeViewImmediate(view)
            } catch (_: IllegalArgumentException) {
                // Already removed.
            } catch (_: SecurityException) {
                // Overlay permission revoked.
            }
        }
        cleanupRefs()
    }

    private fun bindState(state: AgentSessionUiState) {
        statusText?.text = state.statusText
        micButton?.text = appContext.getString(
            if (state.micMuted) R.string.pill_mic_muted else R.string.pill_mic
        )
        cancelButton?.visibility =
            if (state.activityState == "tool_running") View.VISIBLE else View.GONE

        val dotColor = when {
            state.phase == SessionPhase.ERROR -> Color.parseColor("#FF5252")
            state.phase == SessionPhase.STARTING -> Color.parseColor("#FFC107")
            state.phase == SessionPhase.RUNNING && state.activityState == "reconnecting" ->
                Color.parseColor("#FFC107")
            state.phase == SessionPhase.RUNNING && state.activityState == "tool_running" ->
                Color.parseColor("#FF9800")
            state.phase == SessionPhase.RUNNING && state.activityState == "thinking" ->
                Color.parseColor("#448AFF")
            state.phase == SessionPhase.RUNNING && state.playing ->
                Color.parseColor("#18FFFF")
            state.phase == SessionPhase.RUNNING && state.micMuted ->
                Color.parseColor("#9E9E9E")
            state.phase == SessionPhase.RUNNING ->
                Color.parseColor("#4CAF50")
            else -> Color.parseColor("#9E9E9E")
        }
        (statusDot?.background as? GradientDrawable)?.setColor(dotColor)
    }

    private fun cleanupRefs() {
        rootView = null
        statusDot = null
        statusText = null
        micButton = null
        cancelButton = null
        stopButton = null
        layoutParams = null
        attached = false
    }

    private fun runOnMain(block: () -> Unit) {
        if (Looper.myLooper() == Looper.getMainLooper()) {
            block()
        } else {
            mainHandler.post(block)
        }
    }
}
