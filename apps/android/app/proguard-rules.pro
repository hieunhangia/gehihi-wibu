# Keep minimal JNI context initializer called from Kotlin
-keep class com.gehihiwibu.android.bridge.NativeBridge {
    *;
}

# Preserve UniFFI generated bindings and JNA runtime
-keep class com.gehihiwibu.android.uniffi.** { *; }
-keep class com.sun.jna.** { *; }
-keep class * implements com.sun.jna.Structure { *; }
-keep class * implements com.sun.jna.Callback { *; }

# Preserve LiteRT-LM and LiteRT runtime JNI bindings under R8
-keep class com.google.ai.edge.litertlm.** { *; }
-keep class com.google.ai.edge.litert.** { *; }
