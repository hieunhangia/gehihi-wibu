# Keep minimal JNI context initializer called from Kotlin
-keep class com.gehihiservant.android.bridge.NativeBridge {
    *;
}

# Preserve UniFFI generated bindings and JNA runtime
-keep class com.gehihiservant.android.uniffi.** { *; }
-keep class com.sun.jna.** { *; }
-keep class * extends com.sun.jna.Structure { *; }
-keep class * implements com.sun.jna.Structure$ByValue { *; }
-keep class * implements com.sun.jna.Structure$ByReference { *; }
-keep interface * extends com.sun.jna.Library { *; }
-keep interface * extends com.sun.jna.Callback { *; }
-keep class * implements com.sun.jna.Callback { *; }

# Preserve WorkManager worker constructor invoked via reflection
-keep class com.gehihiservant.android.vlm.VlmModelDownloadWorker {
    public <init>(android.content.Context, androidx.work.WorkerParameters);
}

# Preserve LiteRT-LM and LiteRT runtime JNI bindings under R8
-keep class com.google.ai.edge.litertlm.** { *; }
-keep class com.google.ai.edge.litert.** { *; }

# Strip verbose and debug Android logs in release builds (keep info/warn/error)
-assumenosideeffects class android.util.Log {
    public static int v(...);
    public static int d(...);
}

# JNA references desktop AWT classes that do not exist on Android
-dontwarn java.awt.Component
-dontwarn java.awt.GraphicsEnvironment
-dontwarn java.awt.HeadlessException
-dontwarn java.awt.Window
