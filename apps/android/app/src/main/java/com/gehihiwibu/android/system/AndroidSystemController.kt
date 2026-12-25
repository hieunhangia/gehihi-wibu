package com.gehihiwibu.android.system

import android.annotation.SuppressLint
import android.bluetooth.BluetoothManager
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.media.AudioManager
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import android.net.wifi.WifiManager
import android.os.BatteryManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.provider.Settings
import android.view.KeyEvent
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicReference

data class BrightnessData(val percent: Int, val backend: String)

data class VolumeData(val percent: Int, val muted: Boolean, val backend: String)

data class BatteryData(val percent: Int, val status: String)

data class ConnectivityData(
    val wifiEnabled: Boolean?,
    val wifiSsid: String?,
    val bluetoothEnabled: Boolean?,
    val mobileDataEnabled: Boolean?,
    val airplaneMode: Boolean?
)

data class SystemStatusData(
    val os: String,
    val desktop: String?,
    val brightness: BrightnessData?,
    val volume: VolumeData?,
    val battery: BatteryData?,
    val connectivity: ConnectivityData?
)

interface SystemActions {
    fun getBrightness(): BrightnessData
    fun setBrightness(percent: Int): BrightnessData
    fun getVolume(): VolumeData
    fun setVolume(percent: Int): VolumeData
    fun setMute(muted: Boolean?): VolumeData
    fun mediaAction(action: String)
    fun getSystemStatus(): SystemStatusData
    fun clipboardGet(): String?
    fun clipboardSet(text: String)
    fun clipboardClear()
    fun listApps(filter: String?, limit: Int): List<AppEntry>
    fun openApp(query: String): AppEntry
    fun openSettings(target: String)
}

class AndroidSystemController(private val context: Context) : SystemActions {

    private val appContext: Context = context.applicationContext
    private val mainHandler = Handler(Looper.getMainLooper())

    companion object {
        private const val BRIGHTNESS_BACKEND = "android_settings"
        private const val VOLUME_BACKEND = "android_audio"
        private const val CLIPBOARD_TIMEOUT_SECONDS = 3L
    }

    override fun getBrightness(): BrightnessData {
        val raw = Settings.System.getInt(
            appContext.contentResolver,
            Settings.System.SCREEN_BRIGHTNESS
        )
        return BrightnessData(
            percent = SystemMath.brightnessRawToPercent(raw),
            backend = BRIGHTNESS_BACKEND
        )
    }

    override fun setBrightness(percent: Int): BrightnessData {
        if (!Settings.System.canWrite(appContext)) {
            throw SecurityException(
                "Chưa được cấp quyền Thay đổi cài đặt hệ thống (WRITE_SETTINGS)."
            )
        }
        val clampedPercent = percent.coerceIn(0, 100)
        val raw = SystemMath.percentToBrightnessRaw(clampedPercent)
        val resolver = appContext.contentResolver
        Settings.System.putInt(
            resolver,
            Settings.System.SCREEN_BRIGHTNESS_MODE,
            Settings.System.SCREEN_BRIGHTNESS_MODE_MANUAL
        )
        val ok = Settings.System.putInt(resolver, Settings.System.SCREEN_BRIGHTNESS, raw)
        if (!ok) {
            throw IllegalStateException("Không thể ghi giá trị độ sáng màn hình.")
        }
        return BrightnessData(percent = clampedPercent, backend = BRIGHTNESS_BACKEND)
    }

    private fun audioManager(): AudioManager =
        appContext.getSystemService(Context.AUDIO_SERVICE) as AudioManager

    override fun getVolume(): VolumeData {
        val am = audioManager()
        val max = am.getStreamMaxVolume(AudioManager.STREAM_MUSIC)
        val current = am.getStreamVolume(AudioManager.STREAM_MUSIC)
        val muted = am.isStreamMute(AudioManager.STREAM_MUSIC)
        return VolumeData(
            percent = SystemMath.volumeIndexToPercent(current, max),
            muted = muted,
            backend = VOLUME_BACKEND
        )
    }

    override fun setVolume(percent: Int): VolumeData {
        val am = audioManager()
        val max = am.getStreamMaxVolume(AudioManager.STREAM_MUSIC)
        val index = SystemMath.percentToVolumeIndex(percent, max)
        am.setStreamVolume(AudioManager.STREAM_MUSIC, index, 0)
        return getVolume()
    }

    override fun setMute(muted: Boolean?): VolumeData {
        val am = audioManager()
        val direction = when (muted) {
            true -> AudioManager.ADJUST_MUTE
            false -> AudioManager.ADJUST_UNMUTE
            null -> AudioManager.ADJUST_TOGGLE_MUTE
        }
        am.adjustStreamVolume(AudioManager.STREAM_MUSIC, direction, 0)
        return getVolume()
    }

    override fun mediaAction(action: String) {
        val keyCode = when (action.trim().lowercase()) {
            "play_pause", "playpause", "toggle" -> KeyEvent.KEYCODE_MEDIA_PLAY_PAUSE
            "next" -> KeyEvent.KEYCODE_MEDIA_NEXT
            "previous", "prev" -> KeyEvent.KEYCODE_MEDIA_PREVIOUS
            "stop" -> KeyEvent.KEYCODE_MEDIA_STOP
            else -> throw IllegalArgumentException("Hành động media không hợp lệ: '$action'")
        }
        val am = audioManager()
        val now = SystemClock.uptimeMillis()
        am.dispatchMediaKeyEvent(KeyEvent(now, now, KeyEvent.ACTION_DOWN, keyCode, 0))
        am.dispatchMediaKeyEvent(KeyEvent(now, now, KeyEvent.ACTION_UP, keyCode, 0))
    }

    private fun readBattery(): BatteryData? {
        return try {
            val bm = appContext.getSystemService(Context.BATTERY_SERVICE) as BatteryManager
            val intent = appContext.registerReceiver(
                null,
                IntentFilter(Intent.ACTION_BATTERY_CHANGED)
            )
            val capacity = bm.getIntProperty(BatteryManager.BATTERY_PROPERTY_CAPACITY)
                .takeIf { it in 0..100 }
                ?: run {
                    val level = intent?.getIntExtra(BatteryManager.EXTRA_LEVEL, -1) ?: -1
                    val scale = intent?.getIntExtra(BatteryManager.EXTRA_SCALE, -1) ?: -1
                    if (level >= 0 && scale > 0) {
                        ((level * 100.0) / scale.toDouble()).toInt().coerceIn(0, 100)
                    } else {
                        return null
                    }
                }

            val rawStatus = intent?.getIntExtra(
                BatteryManager.EXTRA_STATUS,
                BatteryManager.BATTERY_STATUS_UNKNOWN
            ) ?: BatteryManager.BATTERY_STATUS_UNKNOWN

            val status = when (rawStatus) {
                BatteryManager.BATTERY_STATUS_CHARGING -> "Charging"
                BatteryManager.BATTERY_STATUS_DISCHARGING -> "Discharging"
                BatteryManager.BATTERY_STATUS_FULL -> "Full"
                BatteryManager.BATTERY_STATUS_NOT_CHARGING -> "Not charging"
                else -> "Unknown"
            }

            BatteryData(percent = capacity, status = status)
        } catch (_: Exception) {
            null
        }
    }

    @SuppressLint("MissingPermission")
    private fun readConnectivity(): ConnectivityData {
        val wifiEnabled = try {
            val wm = appContext.getSystemService(Context.WIFI_SERVICE) as? WifiManager
            wm?.isWifiEnabled
        } catch (_: SecurityException) {
            null
        } catch (_: Exception) {
            null
        }

        val bluetoothEnabled = try {
            val bm = appContext.getSystemService(Context.BLUETOOTH_SERVICE) as? BluetoothManager
            bm?.adapter?.isEnabled
        } catch (_: SecurityException) {
            null
        } catch (_: Exception) {
            null
        }

        val mobileDataEnabled = try {
            val cm = appContext.getSystemService(Context.CONNECTIVITY_SERVICE) as? ConnectivityManager
            val network = cm?.activeNetwork
            val caps = if (network != null) cm.getNetworkCapabilities(network) else null
            caps?.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR)
        } catch (_: SecurityException) {
            null
        } catch (_: Exception) {
            null
        }

        val airplaneMode = try {
            Settings.Global.getInt(
                appContext.contentResolver,
                Settings.Global.AIRPLANE_MODE_ON,
                0
            ) == 1
        } catch (_: Exception) {
            null
        }

        return ConnectivityData(
            wifiEnabled = wifiEnabled,
            wifiSsid = null,
            bluetoothEnabled = bluetoothEnabled,
            mobileDataEnabled = mobileDataEnabled,
            airplaneMode = airplaneMode
        )
    }

    override fun getSystemStatus(): SystemStatusData {
        return SystemStatusData(
            os = "android",
            desktop = null,
            brightness = try {
                getBrightness()
            } catch (_: Exception) {
                null
            },
            volume = try {
                getVolume()
            } catch (_: Exception) {
                null
            },
            battery = readBattery(),
            connectivity = readConnectivity()
        )
    }

    private fun <T> runOnMainWithTimeout(block: () -> T): T {
        if (Looper.myLooper() == Looper.getMainLooper()) {
            return block()
        }
        val latch = CountDownLatch(1)
        val resultRef = AtomicReference<T?>(null)
        val errorRef = AtomicReference<Throwable?>(null)
        mainHandler.post {
            try {
                resultRef.set(block())
            } catch (t: Throwable) {
                errorRef.set(t)
            } finally {
                latch.countDown()
            }
        }
        val finished = latch.await(CLIPBOARD_TIMEOUT_SECONDS, TimeUnit.SECONDS)
        if (!finished) {
            throw IllegalStateException("Hết thời gian chờ khi truy cập clipboard.")
        }
        errorRef.get()?.let { throw it }
        @Suppress("UNCHECKED_CAST")
        return resultRef.get() as T
    }

    private fun clipboardManager(): ClipboardManager =
        appContext.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager

    override fun clipboardGet(): String? {
        return runOnMainWithTimeout {
            val cm = clipboardManager()
            val clip = cm.primaryClip ?: return@runOnMainWithTimeout null
            if (clip.itemCount <= 0) return@runOnMainWithTimeout null
            clip.getItemAt(0).coerceToText(appContext)?.toString()
        }
    }

    override fun clipboardSet(text: String) {
        runOnMainWithTimeout {
            val cm = clipboardManager()
            cm.setPrimaryClip(ClipData.newPlainText("gehihi-wibu", text))
        }
    }

    override fun clipboardClear() {
        runOnMainWithTimeout {
            val cm = clipboardManager()
            cm.clearPrimaryClip()
        }
    }

    private fun queryLauncherApps(): List<AppEntry> {
        val pm = appContext.packageManager
        val intent = Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER)
        val resolveInfos = pm.queryIntentActivities(intent, 0)
        val seenPackages = HashSet<String>()
        val result = ArrayList<AppEntry>(resolveInfos.size)
        for (info in resolveInfos) {
            val pkg = info.activityInfo?.packageName ?: continue
            if (!seenPackages.add(pkg)) continue
            val label = info.loadLabel(pm)?.toString()?.trim().takeUnless { it.isNullOrEmpty() } ?: pkg
            result.add(AppEntry(packageName = pkg, label = label))
        }
        return result
    }

    override fun listApps(filter: String?, limit: Int): List<AppEntry> {
        return SystemMath.filterApps(queryLauncherApps(), filter, limit)
    }

    override fun openApp(query: String): AppEntry {
        val apps = queryLauncherApps()
        val match = SystemMath.resolveAppMatch(apps, query)
            ?: throw IllegalArgumentException("Không tìm thấy ứng dụng phù hợp với '$query'")

        val launchIntent = appContext.packageManager.getLaunchIntentForPackage(match.packageName)
            ?: throw IllegalStateException("Không thể tạo Intent mở ứng dụng '${match.label}' (${match.packageName}).")

        launchIntent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        appContext.startActivity(launchIntent)
        return match
    }

    private fun startSettingsIntent(primaryAction: String, fallbackAction: String? = null) {
        val pm = appContext.packageManager
        val primary = Intent(primaryAction).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        if (primary.resolveActivity(pm) != null || fallbackAction == null) {
            try {
                appContext.startActivity(primary)
                return
            } catch (e: Exception) {
                if (fallbackAction == null) throw e
            }
        }
        val fallback = Intent(fallbackAction).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        appContext.startActivity(fallback)
    }

    override fun openSettings(target: String) {
        when (target.trim().lowercase()) {
            "wifi", "wi-fi" ->
                startSettingsIntent(Settings.Panel.ACTION_WIFI, Settings.ACTION_WIFI_SETTINGS)
            "internet" ->
                startSettingsIntent(Settings.Panel.ACTION_INTERNET_CONNECTIVITY, Settings.ACTION_SETTINGS)
            "bluetooth" ->
                startSettingsIntent(Settings.ACTION_BLUETOOTH_SETTINGS)
            "volume" ->
                startSettingsIntent(Settings.Panel.ACTION_VOLUME, Settings.ACTION_SOUND_SETTINGS)
            "display" ->
                startSettingsIntent(Settings.ACTION_DISPLAY_SETTINGS)
            "battery" ->
                startSettingsIntent(Intent.ACTION_POWER_USAGE_SUMMARY, Settings.ACTION_BATTERY_SAVER_SETTINGS)
            "apps" ->
                startSettingsIntent(Settings.ACTION_APPLICATION_SETTINGS)
            "location" ->
                startSettingsIntent(Settings.ACTION_LOCATION_SOURCE_SETTINGS)
            "notifications" ->
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                    startSettingsIntent(Settings.ACTION_ALL_APPS_NOTIFICATION_SETTINGS, Settings.ACTION_SETTINGS)
                } else {
                    startSettingsIntent(Settings.ACTION_SETTINGS)
                }
            "main", "general", "settings" ->
                startSettingsIntent(Settings.ACTION_SETTINGS)
            else ->
                throw IllegalArgumentException("Mục cài đặt không hợp lệ: '$target'")
        }
    }
}
