package com.gehihiservant.android.accessibility

import android.os.SystemClock

class ScreenshotPacer(
    private val minIntervalMs: Long = 1050L,
    private val nowMs: () -> Long = { SystemClock.elapsedRealtime() }
) {
    private val lock = Any()
    private var lastTimestampMs: Long? = null

    fun remainingCooldownMs(): Long = synchronized(lock) {
        val last = lastTimestampMs ?: return 0L
        val elapsed = nowMs() - last
        if (elapsed < 0L) {
            return 0L
        }
        (minIntervalMs - elapsed).coerceAtLeast(0L)
    }

    fun recordAttempt() {
        synchronized(lock) {
            lastTimestampMs = nowMs()
        }
    }

    fun recordSuccess() {
        synchronized(lock) {
            lastTimestampMs = nowMs()
        }
    }
}
