package com.gehihiservant.android.system

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class SystemMathTest {

    @Test
    fun brightnessConversions_clampAndRound() {
        assertEquals(0, SystemMath.brightnessRawToPercent(0))
        assertEquals(0, SystemMath.brightnessRawToPercent(-10))
        assertEquals(50, SystemMath.brightnessRawToPercent(128))
        assertEquals(100, SystemMath.brightnessRawToPercent(255))
        assertEquals(100, SystemMath.brightnessRawToPercent(300))

        assertEquals(0, SystemMath.percentToBrightnessRaw(0))
        assertEquals(0, SystemMath.percentToBrightnessRaw(-5))
        assertEquals(128, SystemMath.percentToBrightnessRaw(50))
        assertEquals(255, SystemMath.percentToBrightnessRaw(100))
        assertEquals(255, SystemMath.percentToBrightnessRaw(150))
    }

    @Test
    fun volumeConversions_handleZeroMaxAndClamp() {
        assertEquals(0, SystemMath.volumeIndexToPercent(5, 0))
        assertEquals(0, SystemMath.percentToVolumeIndex(50, 0))

        assertEquals(0, SystemMath.volumeIndexToPercent(0, 15))
        assertEquals(53, SystemMath.volumeIndexToPercent(8, 15))
        assertEquals(100, SystemMath.volumeIndexToPercent(20, 15))

        assertEquals(0, SystemMath.percentToVolumeIndex(-10, 15))
        assertEquals(8, SystemMath.percentToVolumeIndex(50, 15))
        assertEquals(15, SystemMath.percentToVolumeIndex(120, 15))
    }

    @Test
    fun filterApps_matchesCaseInsensitiveAndSortsAndCaps() {
        val apps = listOf(
            AppEntry("com.example.zeta", "Zeta Mail"),
            AppEntry("com.android.settings", "Settings"),
            AppEntry("com.google.android.youtube", "YouTube"),
            AppEntry("com.example.alpha", "Alpha Settings")
        )

        val allSorted = SystemMath.filterApps(apps, null, 10)
        assertEquals(
            listOf("Alpha Settings", "Settings", "YouTube", "Zeta Mail"),
            allSorted.map { it.label }
        )

        val filtered = SystemMath.filterApps(apps, "settings", 10)
        assertEquals(
            listOf("Alpha Settings", "Settings"),
            filtered.map { it.label }
        )

        val byPackage = SystemMath.filterApps(apps, "YOUTUBE", 10)
        assertEquals(listOf("com.google.android.youtube"), byPackage.map { it.packageName })

        assertEquals(2, SystemMath.filterApps(apps, null, 2).size)
        assertEquals(emptyList<AppEntry>(), SystemMath.filterApps(apps, null, 0))
    }

    @Test
    fun resolveAppMatch_followsPriorityOrder() {
        val apps = listOf(
            AppEntry("com.other.chrome_helper", "Chrome Helper"),
            AppEntry("com.android.chrome", "Chrome"),
            AppEntry("com.example.notes", "My Notes")
        )

        // Exact package name
        assertEquals(
            "com.other.chrome_helper",
            SystemMath.resolveAppMatch(apps, "com.other.chrome_helper")?.packageName
        )
        // Exact label case-insensitive beats startsWith/contains
        assertEquals(
            "com.android.chrome",
            SystemMath.resolveAppMatch(apps, "chrome")?.packageName
        )
        // startsWith
        assertEquals(
            "com.example.notes",
            SystemMath.resolveAppMatch(apps, "my no")?.packageName
        )
        // contains (package or label)
        assertEquals(
            "com.other.chrome_helper",
            SystemMath.resolveAppMatch(apps, "helper")?.packageName
        )
        assertEquals(
            "com.example.notes",
            SystemMath.resolveAppMatch(apps, "example.notes")?.packageName
        )
        assertNull(SystemMath.resolveAppMatch(apps, "   "))
        assertNull(SystemMath.resolveAppMatch(apps, "nonexistent"))
    }
}
