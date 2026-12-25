package com.gehihiservant.android.accessibility

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class GestureMathTest {

    @Test
    fun normalizedToPixel_mapsAndClamps() {
        assertEquals(PixelPoint(0f, 0f), GestureMath.normalizedToPixel(0.0, 0.0, 1080, 2400))
        assertEquals(PixelPoint(540f, 1200f), GestureMath.normalizedToPixel(0.5, 0.5, 1080, 2400))
        assertEquals(PixelPoint(1079f, 2399f), GestureMath.normalizedToPixel(1.0, 1.0, 1080, 2400))
        // Out-of-bounds values clamp cleanly
        assertEquals(PixelPoint(0f, 2399f), GestureMath.normalizedToPixel(-0.5, 1.8, 1080, 2400))
    }

    @Test(expected = IllegalArgumentException::class)
    fun normalizedToPixel_rejectsZeroWidth() {
        GestureMath.normalizedToPixel(0.5, 0.5, 0, 100)
    }

    @Test(expected = IllegalArgumentException::class)
    fun normalizedToPixel_rejectsNegativeHeight() {
        GestureMath.normalizedToPixel(0.5, 0.5, 100, -1)
    }

    @Test
    fun computeScrollSwipe_directionsMatchFingerMovement() {
        val w = 1000
        val h = 2000

        // Scroll down => finger swipes UP (start.y > end.y)
        val (downStart, downEnd) = GestureMath.computeScrollSwipe(null, null, "down", 2, w, h)
        assertEquals(downStart.x, downEnd.x, 0.01f)
        assertTrue(downStart.y > downEnd.y)

        // Scroll up => finger swipes DOWN (start.y < end.y)
        val (upStart, upEnd) = GestureMath.computeScrollSwipe(0.5, 0.5, "up", 2, w, h)
        assertEquals(upStart.x, upEnd.x, 0.01f)
        assertTrue(upStart.y < upEnd.y)

        // Scroll right => finger swipes LEFT (start.x > end.x)
        val (rightStart, rightEnd) = GestureMath.computeScrollSwipe(0.5, 0.5, "right", 2, w, h)
        assertEquals(rightStart.y, rightEnd.y, 0.01f)
        assertTrue(rightStart.x > rightEnd.x)

        // Scroll left => finger swipes RIGHT (start.x < end.x)
        val (leftStart, leftEnd) = GestureMath.computeScrollSwipe(0.5, 0.5, "left", 2, w, h)
        assertEquals(leftStart.y, leftEnd.y, 0.01f)
        assertTrue(leftStart.x < leftEnd.x)
    }

    @Test
    fun computeScrollSwipe_scalesWithTicksAndRespectsSafeMargins() {
        val w = 1000
        val h = 1000

        val (shortStart, shortEnd) = GestureMath.computeScrollSwipe(0.5, 0.5, "down", 1, w, h)
        val (longStart, longEnd) = GestureMath.computeScrollSwipe(0.5, 0.5, "down", 10, w, h)

        val shortDist = shortStart.y - shortEnd.y
        val longDist = longStart.y - longEnd.y
        assertTrue(longDist > shortDist)

        // Clamped within [0.1, 0.9] -> [100, 900]
        assertTrue(longEnd.y >= 100f)
        assertTrue(longStart.y <= 900f)
    }

    @Test(expected = IllegalArgumentException::class)
    fun computeScrollSwipe_rejectsInvalidDirection() {
        GestureMath.computeScrollSwipe(0.5, 0.5, "diagonal", 1, 1000, 1000)
    }

    @Test
    fun computeScaledDimensions_preservesAspectAndNeverUpscales() {
        assertEquals(1080 to 2400, GestureMath.computeScaledDimensions(1080, 2400, 3000))
        assertEquals(576 to 1280, GestureMath.computeScaledDimensions(1080, 2400, 1280))
        assertEquals(1280 to 720, GestureMath.computeScaledDimensions(2560, 1440, 1280))
        // Extreme aspect ratio still returns >= 1
        val (dstW, dstH) = GestureMath.computeScaledDimensions(5000, 1, 500)
        assertEquals(500, dstW)
        assertEquals(1, dstH)
    }

    @Test(expected = IllegalArgumentException::class)
    fun computeScaledDimensions_rejectsNonPositiveMaxDim() {
        GestureMath.computeScaledDimensions(100, 100, 0)
    }
}
