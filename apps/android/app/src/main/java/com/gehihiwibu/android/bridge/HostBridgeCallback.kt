package com.gehihiwibu.android.bridge

interface HostBridgeCallback {
    fun dispatchHostRequest(requestJson: String): String
    fun onSessionEvent(eventJson: String)
}
