# Hướng dẫn Build & Sử dụng Android (`gehihi-servant`)

Ứng dụng Android cho phép chạy trợ lý giọng nói Gemini Live trực tiếp trên điện thoại, kết nối với lõi Rust qua **UniFFI 0.32** (`platforms/android-bridge` + Gradle module `:uniffi-bindings`) và điều khiển thiết bị thông qua Dịch vụ trợ năng (`AccessibilityService`).

## Yêu cầu hệ thống

- Thiết bị/máy ảo: **Android 11 trở lên (API 30+)**
- Môi trường build:
  - **JDK 17**
  - **Android SDK 37** (`compileSdk = 37`, `targetSdk = 37`, `minSdk = 30`)
  - **Android NDK `30.0.16248370`**
  - **Gradle `9.9.4`**, **AGP `9.5.3`**, **Kotlin `2.5.0`**, **`litertlm-android:0.21.0`**, **JNA `5.17.0@aar`**
  - **Rust** + **`cargo-ndk`** (`cargo install cargo-ndk`)
  - Targets Rust tương ứng:
    ```bash
    rustup target add aarch64-linux-android x86_64-linux-android
    ```
  - Biến môi trường tùy chọn: `ANDROID_HOME` (mặc định `$HOME/Android/Sdk`) và `ANDROID_NDK_HOME` (mặc định `$ANDROID_HOME/ndk/30.0.16248370`).

## Build APK

Chạy script một lệnh từ thư mục gốc repository:

```bash
# Build debug (mặc định, ABI arm64-v8a)
bash scripts/build-android-apk.sh

# Build release
bash scripts/build-android-apk.sh --release

# Build kèm ABI x86_64 cho máy ảo
bash scripts/build-android-apk.sh --all-abis

# Build lại nhanh phần Kotlin (bỏ qua compile Rust)
bash scripts/build-android-apk.sh --skip-rust

# Bỏ qua bước clippy / unit test / lint khi cần build nhanh
bash scripts/build-android-apk.sh --skip-checks
```

Đầu ra APK:
- **Debug:** `apps/android/app/build/outputs/apk/debug/app-debug.apk` (tự ký debug, có thể cài thẳng bằng `adb`).
- **Release:** `apps/android/app/build/outputs/apk/release/app-release-unsigned.apk` (cần ký bằng `apksigner` hoặc cấu hình `signingConfigs` trong Gradle trước khi cài lên thiết bị thật).

Script tự động:
1. Chạy `cargo clippy -p android-bridge --all-targets -- -D warnings` và `cargo test -p android-bridge`.
2. Gọi `scripts/build-android-rust.sh` để build `libandroid_bridge.so` (căn chỉnh trang nhớ 16KB), kiểm tra bằng `llvm-readelf`, và sinh code Kotlin type-safe bằng `uniffi-bindgen` vào `apps/android/uniffi-bindings/src/main/java/`.
3. Chạy Gradle `testDebugUnitTest lintDebug` và `assembleDebug`/`assembleRelease`.
4. Kiểm tra **mọi file `.so` bên trong APK** (`libandroid_bridge.so` và `libjnidispatch.so` từ JNA `5.17.0@aar`) đều đạt alignment `>= 0x4000` (16KB page-size cho Android 15+ / Google Play).

## Kiến trúc cầu nối UniFFI

- **`platforms/android-bridge`**:
  - `ffi.rs`: Định nghĩa contract type-safe (`AndroidSessionConfig`, `AndroidSnapshotData` với `jpeg_bytes: Vec<u8>` thô, `AndroidGroundingResult`, `AndroidUiStatus`, `AndroidBridgeEvent`, `AndroidHostCallback`). Không còn JSON-over-JNI, không Base64, không cache `snapshot_id` 2 phía.
  - `ports.rs`: `AndroidPlatformAdapter` nối trực tiếp vào `AndroidHostCallback`.
  - `runtime.rs`: `AndroidRuntime` bọc `session-runtime::LiveVoiceSession` (dùng chung `SessionUiState` và `CoreSessionConfig` với Desktop; sẵn sàng bật `emit_playback_reference = true` khi tích hợp nhân vật 3D lên Android).
  - `jni_init.rs`: Giữ đúng 1 hàm JNI siêu mỏng `nativeInitAndroidContext` để khởi tạo `ndk_context` (phục vụ `cpal`/Oboe) và `tracing-android`.
- **`apps/android/uniffi-bindings`**: Module chứa code Kotlin sinh tự động + `net.java.dev.jna:jna:5.17.0@aar`.
- **`apps/android/app`**: Giữ nguyên kiểm tra nghiêm ngặt `allWarningsAsErrors = true` và `lint.warningsAsErrors = true`.

## Cài đặt sideload qua `adb`

```bash
adb install -r apps/android/app/build/outputs/apk/debug/app-debug.apk
```

## Cấu hình & 5 quyền cần cấp

Nhấn biểu tượng bánh răng (**⚙**) trên màn hình chính để mở **Cài đặt** (`SettingsActivity`), cấu hình Gemini Live, Voice FX, Tavily Search, VLM On-device (`LiteRT-LM 0.21.0`) và 9 nhóm công cụ.

Cấp đủ 5 quyền:
1. **Microphone (`RECORD_AUDIO`)**
2. **Thông báo (`POST_NOTIFICATIONS`, Android 13+)**
3. **Hiển thị trên ứng dụng khác (`SYSTEM_ALERT_WINDOW`)**
4. **Sửa đổi cài đặt hệ thống (`WRITE_SETTINGS`)**
5. **Dịch vụ trợ năng (`AccessibilityService`)** — trên Android 13+ với APK sideload, cần bật **"Cho phép cài đặt bị hạn chế" (Allow restricted settings)** trong Thông tin ứng dụng trước.
