package com.gehihiservant.android.accessibility

import kotlin.math.roundToInt

data class PixelPoint(val x: Float, val y: Float)

object GestureMath {
    private const val SAFE_MIN = 0.1
    private const val SAFE_MAX = 0.9

    fun normalizedToPixel(nx: Double, ny: Double, width: Int, height: Int): PixelPoint {
        require(width > 0 && height > 0) {
            "Display dimensions must be positive (got ${width}x$height)"
        }
        val cx = nx.coerceIn(0.0, 1.0)
        val cy = ny.coerceIn(0.0, 1.0)
        val maxX = (width - 1).toFloat()
        val maxY = (height - 1).toFloat()
        val px = (cx * width).toFloat().coerceIn(0f, maxX)
        val py = (cy * height).toFloat().coerceIn(0f, maxY)
        return PixelPoint(px, py)
    }

    fun computeScrollSwipe(
        anchorX: Double?,
        anchorY: Double?,
        direction: String,
        ticks: Int,
        width: Int,
        height: Int
    ): Pair<PixelPoint, PixelPoint> {
        require(width > 0 && height > 0) {
            "Display dimensions must be positive (got ${width}x$height)"
        }

        val ax = (anchorX ?: 0.5).coerceIn(SAFE_MIN, SAFE_MAX)
        val ay = (anchorY ?: 0.5).coerceIn(SAFE_MIN, SAFE_MAX)
        val safeTicks = ticks.coerceAtLeast(1)
        val halfSpan = (0.12 + 0.06 * safeTicks.coerceAtMost(8)).coerceAtMost(0.38)

        val (startNx, startNy, endNx, endNy) = when (direction.trim().lowercase()) {
            // Scroll content down -> swipe finger UP
            "down" -> Quad(
                ax,
                (ay + halfSpan).coerceIn(SAFE_MIN, SAFE_MAX),
                ax,
                (ay - halfSpan).coerceIn(SAFE_MIN, SAFE_MAX)
            )
            // Scroll content up -> swipe finger DOWN
            "up" -> Quad(
                ax,
                (ay - halfSpan).coerceIn(SAFE_MIN, SAFE_MAX),
                ax,
                (ay + halfSpan).coerceIn(SAFE_MIN, SAFE_MAX)
            )
            // Scroll content right -> swipe finger LEFT
            "right" -> Quad(
                (ax + halfSpan).coerceIn(SAFE_MIN, SAFE_MAX),
                ay,
                (ax - halfSpan).coerceIn(SAFE_MIN, SAFE_MAX),
                ay
            )
            // Scroll content left -> swipe finger RIGHT
            "left" -> Quad(
                (ax - halfSpan).coerceIn(SAFE_MIN, SAFE_MAX),
                ay,
                (ax + halfSpan).coerceIn(SAFE_MIN, SAFE_MAX),
                ay
            )
            else -> throw IllegalArgumentException("Unsupported scroll direction: '$direction'")
        }

        return normalizedToPixel(startNx, startNy, width, height) to
            normalizedToPixel(endNx, endNy, width, height)
    }

    fun computeScaledDimensions(srcW: Int, srcH: Int, maxDim: Int): Pair<Int, Int> {
        require(srcW > 0 && srcH > 0) {
            "Source dimensions must be positive (got ${srcW}x$srcH)"
        }
        require(maxDim > 0) {
            "maxDim must be positive (got $maxDim)"
        }

        val largest = maxOf(srcW, srcH)
        if (largest <= maxDim) {
            return srcW to srcH
        }

        val scale = maxDim.toDouble() / largest.toDouble()
        val dstW = (srcW * scale).roundToInt().coerceAtLeast(1)
        val dstH = (srcH * scale).roundToInt().coerceAtLeast(1)
        return dstW to dstH
    }

    private data class Quad(val a: Double, val b: Double, val c: Double, val d: Double)
}
