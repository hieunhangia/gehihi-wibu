# Keep JNI bridge entry points and callback interface called from Rust (libandroid_bridge.so)
-keep class com.gehihiwibu.android.bridge.NativeBridge {
    *;
}

-keep interface com.gehihiwibu.android.bridge.HostBridgeCallback {
    public java.lang.String dispatchHostRequest(java.lang.String);
    public void onSessionEvent(java.lang.String);
}

-keep class * implements com.gehihiwibu.android.bridge.HostBridgeCallback {
    public java.lang.String dispatchHostRequest(java.lang.String);
    public void onSessionEvent(java.lang.String);
}

# Preserve LiteRT-LM and LiteRT runtime JNI bindings under R8
-keep class com.google.ai.edge.litertlm.** { *; }
-keep class com.google.ai.edge.litert.** { *; }
