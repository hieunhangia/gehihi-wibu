package com.gehihiwibu.android.bridge

import android.content.Context

object NativeBridge {
    @Volatile
    private var loaded: Boolean = false

    @Synchronized
    fun ensureLoaded(): Boolean {
        if (loaded) {
            return true
        }
        return try {
            System.loadLibrary("android_bridge")
            loaded = true
            true
        } catch (_: UnsatisfiedLinkError) {
            false
        }
    }

    @JvmStatic
    external fun nativeInit(appContext: Context, hostCallback: HostBridgeCallback): Boolean

    @JvmStatic
    external fun nativeStartSession(configJson: String): String

    @JvmStatic
    external fun nativeStopSession()

    @JvmStatic
    external fun nativeIsRunning(): Boolean

    @JvmStatic
    external fun nativeSetMicMuted(muted: Boolean): String

    @JvmStatic
    external fun nativeSetScreenActive(active: Boolean): String

    @JvmStatic
    external fun nativeSendVideoFrame(mimeType: String, data: ByteArray): Boolean

    @JvmStatic
    external fun nativeSendText(text: String): String

    @JvmStatic
    external fun nativeCancelActiveTools(): String
}
