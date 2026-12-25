package com.gehihiservant.android.accessibility

import org.junit.Assert.assertEquals
import org.junit.Test

class ScreenshotPacerTest {

    @Test
    fun noCooldownBeforeFirstAttemptOrSuccess() {
        var now = 1000L
        val pacer = ScreenshotPacer(minIntervalMs = 1050L, nowMs = { now })

        assertEquals(0L, pacer.remainingCooldownMs())
    }

    @Test
    fun computesRemainingCooldownAfterAttemptAndSuccess() {
        var now = 5000L
        val pacer = ScreenshotPacer(minIntervalMs = 1050L, nowMs = { now })

        pacer.recordAttempt()
        assertEquals(1050L, pacer.remainingCooldownMs())

        now = 5400L
        assertEquals(650L, pacer.remainingCooldownMs())

        now = 5600L
        pacer.recordSuccess()
        assertEquals(1050L, pacer.remainingCooldownMs())

        now = 6650L
        assertEquals(0L, pacer.remainingCooldownMs())

        now = 8000L
        assertEquals(0L, pacer.remainingCooldownMs())
    }

    @Test
    fun clampsNegativeClockDeltaToZero() {
        var now = 2000L
        val pacer = ScreenshotPacer(minIntervalMs = 1050L, nowMs = { now })

        pacer.recordAttempt()
        now = 1500L
        assertEquals(0L, pacer.remainingCooldownMs())
    }
}
