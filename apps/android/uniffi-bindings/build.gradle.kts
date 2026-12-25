plugins {
    id("com.android.library")
}

android {
    namespace = "com.gehihiservant.android.uniffi"
    compileSdk = 37
    buildToolsVersion = "37.0.0"

    defaultConfig {
        minSdk = 30
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
}

dependencies {
    // JNA 5.17.0 ships 16KB-aligned libjnidispatch.so for Android 15+ compliance.
    api("net.java.dev.jna:jna:5.17.0@aar")
    implementation("androidx.core:core-ktx:1.20.0")
}
