package com.gehihiwibu.android.permissions

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class PermissionCheckerTest {
    private val pkg = "com.gehihiwibu.android"
    private val cls = "com.gehihiwibu.android.accessibility.AgentAccessibilityService"

    @Test
    fun isAccessibilityServiceEnabled_handlesNullAndBlank() {
        assertFalse(PermissionChecker.isAccessibilityServiceEnabled(null, pkg, cls))
        assertFalse(PermissionChecker.isAccessibilityServiceEnabled("", pkg, cls))
        assertFalse(PermissionChecker.isAccessibilityServiceEnabled("   ", pkg, cls))
    }

    @Test
    fun isAccessibilityServiceEnabled_matchesFullAndShortNames() {
        val full = "$pkg/$cls"
        val shorthand = "$pkg/.accessibility.AgentAccessibilityService"

        assertTrue(PermissionChecker.isAccessibilityServiceEnabled(full, pkg, cls))
        assertTrue(PermissionChecker.isAccessibilityServiceEnabled(shorthand, pkg, cls))
        assertTrue(
            PermissionChecker.isAccessibilityServiceEnabled(
                "com.other.app/.Svc:$full:com.another/com.another.Service",
                pkg,
                cls
            )
        )
        assertTrue(
            PermissionChecker.isAccessibilityServiceEnabled(
                "com.other.app/.Svc:$shorthand",
                pkg,
                cls
            )
        )
    }

    @Test
    fun isAccessibilityServiceEnabled_rejectsPartialPrefixCollision() {
        val fakeFull = "com.gehihiwibu.android.fake/$cls"
        val fakeShort = "com.gehihiwibu.android.fake/.accessibility.AgentAccessibilityService"

        assertFalse(PermissionChecker.isAccessibilityServiceEnabled(fakeFull, pkg, cls))
        assertFalse(PermissionChecker.isAccessibilityServiceEnabled(fakeShort, pkg, cls))
        assertFalse(
            PermissionChecker.isAccessibilityServiceEnabled(
                "$pkg/${cls}Extra",
                pkg,
                cls
            )
        )
    }

    @Test
    fun permissionStatus_allGrantedRequiresEveryFlag() {
        assertTrue(
            PermissionStatus(
                microphone = true,
                notifications = true,
                overlay = true,
                writeSettings = true,
                accessibility = true
            ).allGranted
        )
        assertFalse(
            PermissionStatus(
                microphone = true,
                notifications = false,
                overlay = true,
                writeSettings = true,
                accessibility = true
            ).allGranted
        )
    }
}
