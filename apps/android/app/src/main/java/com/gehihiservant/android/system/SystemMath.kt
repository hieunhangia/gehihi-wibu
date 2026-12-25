package com.gehihiservant.android.system

data class AppEntry(val packageName: String, val label: String)

object SystemMath {
    private const val MAX_BRIGHTNESS_RAW = 255.0

    fun brightnessRawToPercent(raw: Int): Int {
        val clamped = raw.coerceIn(0, 255)
        return kotlin.math.round((clamped * 100.0) / MAX_BRIGHTNESS_RAW).toInt().coerceIn(0, 100)
    }

    fun percentToBrightnessRaw(percent: Int): Int {
        val clamped = percent.coerceIn(0, 100)
        return kotlin.math.round((clamped * MAX_BRIGHTNESS_RAW) / 100.0).toInt().coerceIn(0, 255)
    }

    fun volumeIndexToPercent(index: Int, maxIndex: Int): Int {
        if (maxIndex <= 0) return 0
        val clamped = index.coerceIn(0, maxIndex)
        return kotlin.math.round((clamped * 100.0) / maxIndex.toDouble()).toInt().coerceIn(0, 100)
    }

    fun percentToVolumeIndex(percent: Int, maxIndex: Int): Int {
        if (maxIndex <= 0) return 0
        val clamped = percent.coerceIn(0, 100)
        return kotlin.math.round((clamped * maxIndex.toDouble()) / 100.0).toInt().coerceIn(0, maxIndex)
    }

    fun filterApps(apps: List<AppEntry>, filter: String?, limit: Int): List<AppEntry> {
        if (limit <= 0) return emptyList()
        val needle = filter?.trim()?.lowercase().orEmpty()
        return apps
            .asSequence()
            .filter { entry ->
                needle.isEmpty() ||
                    entry.label.lowercase().contains(needle) ||
                    entry.packageName.lowercase().contains(needle)
            }
            .sortedWith(compareBy({ it.label.lowercase() }, { it.packageName.lowercase() }))
            .take(limit)
            .toList()
    }

    fun resolveAppMatch(apps: List<AppEntry>, query: String): AppEntry? {
        val q = query.trim()
        if (q.isEmpty()) return null

        // 1. Exact packageName match
        apps.firstOrNull { it.packageName == q }?.let { return it }
        // 2. Exact label match (case-insensitive)
        apps.firstOrNull { it.label.equals(q, ignoreCase = true) }?.let { return it }
        // 3. Label startsWith (case-insensitive)
        apps.firstOrNull { it.label.startsWith(q, ignoreCase = true) }?.let { return it }
        // 4. Label or packageName contains (case-insensitive)
        return apps.firstOrNull {
            it.label.contains(q, ignoreCase = true) ||
                it.packageName.contains(q, ignoreCase = true)
        }
    }
}
