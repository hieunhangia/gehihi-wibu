package com.gehihiservant.android.service

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.IBinder
import android.util.Log
import androidx.core.app.NotificationCompat
import androidx.core.app.ServiceCompat
import androidx.core.content.ContextCompat
import com.gehihiservant.android.R
import com.gehihiservant.android.accessibility.AgentAccessibilityService
import com.gehihiservant.android.config.AgentConfigStore
import com.gehihiservant.android.overlay.FloatingPillOverlay
import com.gehihiservant.android.ui.MainActivity
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch

class AgentForegroundService : Service() {

    private val serviceScope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private lateinit var configStore: AgentConfigStore
    private lateinit var notificationManager: NotificationManager
    private var pillOverlay: FloatingPillOverlay? = null
    private var stateObserverJob: Job? = null
    private var screenStreamJob: Job? = null
    private var sessionActiveInService: Boolean = false
    private var sawActivePhase: Boolean = false
    private var shuttingDown: Boolean = false

    companion object {
        private const val TAG = "AgentForegroundService"
        private const val STREAM_INTERVAL_MS = 1000L
        private const val STREAM_ERROR_BACKOFF_MS = 500L
        private const val STREAM_MAX_DIMENSION = 768
        private const val STREAM_JPEG_QUALITY = 70

        const val CHANNEL_ID = "gehihi_servant_agent"
        const val NOTIFICATION_ID = 1001

        const val ACTION_START = "com.gehihiservant.android.action.START"
        const val ACTION_STOP = "com.gehihiservant.android.action.STOP"
        const val ACTION_TOGGLE_MIC = "com.gehihiservant.android.action.TOGGLE_MIC"
        const val ACTION_SET_SCREEN_ACTIVE = "com.gehihiservant.android.action.SET_SCREEN_ACTIVE"
        const val ACTION_CANCEL_TOOLS = "com.gehihiservant.android.action.CANCEL_TOOLS"
        const val EXTRA_SCREEN_ACTIVE = "extra_screen_active"

        fun start(context: Context) {
            val intent = Intent(context, AgentForegroundService::class.java).setAction(ACTION_START)
            ContextCompat.startForegroundService(context, intent)
        }

        fun stop(context: Context) {
            val intent = Intent(context, AgentForegroundService::class.java).setAction(ACTION_STOP)
            context.startService(intent)
        }

        fun toggleMic(context: Context) {
            val intent =
                Intent(context, AgentForegroundService::class.java).setAction(ACTION_TOGGLE_MIC)
            context.startService(intent)
        }

        fun setScreenActive(context: Context, active: Boolean) {
            val intent = Intent(context, AgentForegroundService::class.java)
                .setAction(ACTION_SET_SCREEN_ACTIVE)
                .putExtra(EXTRA_SCREEN_ACTIVE, active)
            context.startService(intent)
        }

        fun cancelActiveTools(context: Context) {
            val intent =
                Intent(context, AgentForegroundService::class.java).setAction(ACTION_CANCEL_TOOLS)
            context.startService(intent)
        }
    }

    override fun onCreate() {
        super.onCreate()
        configStore = AgentConfigStore(applicationContext)
        notificationManager =
            getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
        ensureNotificationChannel()
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_START -> handleStart()
            ACTION_STOP -> shutdownService(resetToIdle = true)
            ACTION_TOGGLE_MIC -> handleToggleMic()
            ACTION_SET_SCREEN_ACTIVE -> {
                val active = intent.getBooleanExtra(EXTRA_SCREEN_ACTIVE, true)
                serviceScope.launch(Dispatchers.IO) {
                    AgentRuntimeHub.setScreenActive(active)
                }
            }
            ACTION_CANCEL_TOOLS -> {
                serviceScope.launch(Dispatchers.IO) {
                    AgentRuntimeHub.cancelActiveTools()
                }
            }
        }
        return START_NOT_STICKY
    }

    private fun handleStart() {
        val currentPhase = AgentRuntimeHub.state.value.phase
        if (sessionActiveInService || currentPhase == SessionPhase.STARTING || currentPhase == SessionPhase.RUNNING) {
            return
        }

        val initialState = AgentRuntimeHub.state.value.copy(
            phase = SessionPhase.STARTING,
            statusText = getString(R.string.status_starting)
        )

        try {
            ServiceCompat.startForeground(
                this,
                NOTIFICATION_ID,
                buildNotification(initialState),
                ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE
            )
        } catch (_: SecurityException) {
            AgentRuntimeHub.reportError(getString(R.string.err_missing_mic_permission))
            stopSelf()
            return
        }

        sessionActiveInService = true
        sawActivePhase = false
        shuttingDown = false

        val overlay = pillOverlay ?: FloatingPillOverlay(
            context = applicationContext,
            onMicToggle = { handleToggleMic() },
            onCancelTools = {
                serviceScope.launch(Dispatchers.IO) {
                    AgentRuntimeHub.cancelActiveTools()
                }
            },
            onStop = { shutdownService(resetToIdle = true) }
        ).also { pillOverlay = it }
        overlay.show()
        AgentRuntimeHub.attachOverlayVisibilityHook { hidden ->
            pillOverlay?.setTemporarilyHiddenSync(hidden)
        }

        observeState()
        startScreenStream()

        val config = configStore.load()
        serviceScope.launch(Dispatchers.IO) {
            val result = AgentRuntimeHub.startSession(applicationContext, config)
            if (result.isFailure) {
                serviceScope.launch(Dispatchers.Main.immediate) {
                    shutdownService(resetToIdle = false)
                }
            }
        }
    }

    private fun handleToggleMic() {
        val targetMuted = !AgentRuntimeHub.state.value.micMuted
        serviceScope.launch(Dispatchers.IO) {
            AgentRuntimeHub.setMicMuted(targetMuted)
        }
    }

    private fun observeState() {
        stateObserverJob?.cancel()
        stateObserverJob = serviceScope.launch {
            AgentRuntimeHub.state.collectLatest { state ->
                if (state.phase == SessionPhase.STARTING || state.phase == SessionPhase.RUNNING) {
                    sawActivePhase = true
                }

                notificationManager.notify(NOTIFICATION_ID, buildNotification(state))
                pillOverlay?.updateState(state)

                if (sawActivePhase &&
                    !shuttingDown &&
                    (state.phase == SessionPhase.IDLE || state.phase == SessionPhase.ERROR)
                ) {
                    shutdownService(resetToIdle = false)
                }
            }
        }
    }

    private fun startScreenStream() {
        screenStreamJob?.cancel()
        screenStreamJob = serviceScope.launch(Dispatchers.IO) {
            while (isActive && !shuttingDown) {
                val tickStart = System.currentTimeMillis()
                val current = AgentRuntimeHub.state.value
                val acc = AgentAccessibilityService.instance
                if (
                    current.phase == SessionPhase.RUNNING &&
                    current.screenActive &&
                    current.activityState != "tool_running" &&
                    acc != null
                ) {
                    try {
                        val snap = acc.captureRawSnapshot(
                            maxDimension = STREAM_MAX_DIMENSION,
                            jpegQuality = STREAM_JPEG_QUALITY
                        )
                        AgentRuntimeHub.sendVideoFrame(snap.mimeType, snap.jpegBytes)
                    } catch (ce: CancellationException) {
                        throw ce
                    } catch (t: Throwable) {
                        Log.w(TAG, "Bỏ qua khung hình stream do lỗi tạm thời: ${t.message}")
                        delay(STREAM_ERROR_BACKOFF_MS)
                    }
                }
                val elapsed = System.currentTimeMillis() - tickStart
                val remaining = (STREAM_INTERVAL_MS - elapsed).coerceAtLeast(100L)
                delay(remaining)
            }
        }
    }

    private fun shutdownService(resetToIdle: Boolean) {
        if (shuttingDown) {
            return
        }
        shuttingDown = true
        sessionActiveInService = false
        screenStreamJob?.cancel()
        screenStreamJob = null
        stateObserverJob?.cancel()
        stateObserverJob = null

        AgentRuntimeHub.attachOverlayVisibilityHook(null)
        pillOverlay?.hide()
        pillOverlay = null

        Thread {
            AgentRuntimeHub.stopSession(preserveErrorState = !resetToIdle)
        }.start()

        ServiceCompat.stopForeground(this, ServiceCompat.STOP_FOREGROUND_REMOVE)
        stopSelf()
    }

    override fun onDestroy() {
        screenStreamJob?.cancel()
        screenStreamJob = null
        AgentRuntimeHub.attachOverlayVisibilityHook(null)
        pillOverlay?.hide()
        pillOverlay = null
        stateObserverJob?.cancel()
        stateObserverJob = null
        if (sessionActiveInService && !shuttingDown) {
            shuttingDown = true
            sessionActiveInService = false
            Thread {
                AgentRuntimeHub.stopSession()
            }.start()
        }
        serviceScope.cancel()
        super.onDestroy()
    }

    private fun ensureNotificationChannel() {
        val channel = NotificationChannel(
            CHANNEL_ID,
            getString(R.string.notification_channel_name),
            NotificationManager.IMPORTANCE_LOW
        ).apply {
            description = getString(R.string.notification_channel_desc)
            setShowBadge(false)
        }
        notificationManager.createNotificationChannel(channel)
    }

    private fun buildNotification(state: AgentSessionUiState): Notification {
        val openAppIntent = Intent(this, MainActivity::class.java).apply {
            flags = Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP
        }
        val contentPendingIntent = PendingIntent.getActivity(
            this,
            0,
            openAppIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        )

        val micIntent = Intent(this, AgentForegroundService::class.java).setAction(ACTION_TOGGLE_MIC)
        val micPendingIntent = PendingIntent.getService(
            this,
            1,
            micIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        )

        val stopIntent = Intent(this, AgentForegroundService::class.java).setAction(ACTION_STOP)
        val stopPendingIntent = PendingIntent.getService(
            this,
            2,
            stopIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        )

        val micLabel = getString(
            if (state.micMuted) R.string.btn_unmute_mic else R.string.btn_mute_mic
        )

        return NotificationCompat.Builder(this, CHANNEL_ID)
            .setSmallIcon(android.R.drawable.ic_btn_speak_now)
            .setContentTitle(getString(R.string.app_name))
            .setContentText(state.statusText)
            .setContentIntent(contentPendingIntent)
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setPriority(NotificationCompat.PRIORITY_LOW)
            .addAction(0, micLabel, micPendingIntent)
            .addAction(0, getString(R.string.pill_stop), stopPendingIntent)
            .build()
    }
}
