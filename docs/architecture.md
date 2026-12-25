# Kiến trúc Workspace & Plugin Tool

## Cargo Workspace (3 tầng đối xứng: `crates/` → `platforms/` → `apps/`)

Dự án được tổ chức dưới dạng **Virtual Workspace** (`edition = "2024"`, `resolver = "3"`, `default-members = ["apps/gehihi-wibu"]`) theo mô hình 3 tầng rõ rệt và đồ thị phụ thuộc một chiều (không phụ thuộc vòng):

### Tầng 1: `crates/` — Core 100% OS-agnostic (0 code Wayland / Win32 / JNI)
- `crates/platform-ports`: Các trait cổng điều khiển/nhập liệu/hệ thống/thiết bị độc lập hệ điều hành, DTO và pure validator (`anyhow`, `bytes`, `serde`).
- `crates/avatar-core`: Engine nhân vật 3D thuần CPU độc lập GPU hỗ trợ **VRM 0.0 / 1.0**, **PMX 2.0 / 2.1**, hoạt ảnh **VRMA 1.0**, vật lý Verlet **SpringBone**, lip-sync và `AssetSource` đa nền tảng.
- `crates/avatar-wgpu`: Pipeline render 3D `wgpu` tái sử dụng (MToon shader, Toon LUT, Sphere/Matcap maps, viền outline, blit) kèm các helper `select_transparent_alpha_mode` / `select_surface_format` dùng chung cho Desktop và Android trong tương lai.
- `crates/gemini-live`: WebSocket client kết nối Gemini Live & giao thức `BidiGenerateContent`.
- `crates/tavily-client`: Async HTTP client gọi Tavily Search API.
- `crates/vlm-client`: OpenAI-compatible HTTP client cho VLM grounding (`lfm3-vl` / `holo3.1`).
- `crates/voice-audio`: Thu/phát âm thanh native `cpal`, DSP WebRTC `sonora` (AEC3/NS/AGC2), `EchoGuard` và bộ biến đổi giọng nói 24 kHz WSOLA `VoiceFx`.
- `crates/live-session`: Máy trạng thái phiên thoại (`runner/{mod.rs, tests.rs}`), `PlatformPromptProfile` (tách riêng prompt Desktop và Android, không còn mâu thuẫn), `SessionUiState` / `SessionUiSnapshot` (dùng chung Desktop & Android), `SessionGuard` (`mutates_ui`) và framework plugin `Tool` / `ToolRegistry`.
- `crates/agent-tools`: Các tool dùng chung (`web_search`, `wait`, `type_text` với tùy chọn `include_desktop_paste_hints`, `clipboard`, `click_screen`, `scroll_screen`, `drag_screen`, `system_control`), module xác minh (`verification.rs`), so sánh ảnh (`visual_diff.rs`), VLM grounding (`grounding.rs`) và `register_common_tools`.
  - Feature tùy chọn **`avatar`** (`dep:avatar-core`): chứa `SetAvatarStateTool` (`crates/agent-tools/src/avatar_state.rs`). Desktop bật mặc định; Android hiện chưa bật và chỉ cần bật flag khi tích hợp nhân vật 3D lên Android.
- `crates/session-runtime`: **Single source of truth** cho `CoreSessionConfig`, `VoiceFxSettings` (một bộ defaults & validation duy nhất) và `LiveVoiceSession` (gói `VoiceAudioEngine` + `live_session::spawn_session` + `SessionUiState`, hỗ trợ cờ `emit_playback_reference: bool` để cấp dữ liệu cho `LipSyncAnalyzer` trên Desktop hiện tại và Android 3D Avatar trong tương lai).

### Tầng 2: `platforms/` — Platform Adapters riêng rẽ (không feature flag/cfg đan chéo)
- `platforms/desktop-common`: Helper thuần CPU dùng chung giữa Wayland và Windows (`control`, `cursor`, `keys`, `screen`, `screen_frame`, `system_math`, `token_store`, `typing`).
- `platforms/wayland`: Toàn bộ backend Linux Wayland (Portal, PipeWire, EIS, wlr-virtual-input, ext-capture, Hyprland cursor, `sysfs`/`wpctl`/`ddcutil`/`pactl`). Không còn Cargo features `cursor/screen/typing/control` thừa.
- `platforms/windows`: Toàn bộ backend Windows (`Win32` SendInput, Clipboard, `xcap`, Core Audio WASAPI, WMI/DDC brightness, Per-Monitor DPI v2, `GetCursorPos`). Kiểm tra cross-compile trực tiếp trên Linux qua `cargo check --target x86_64-pc-windows-msvc -p platform-windows -p platform-desktop-common`.
- `platforms/android-bridge`: Cầu nối **UniFFI 0.32** type-safe (`ffi.rs`, `ports.rs`, `runtime.rs` dùng `session-runtime::LiveVoiceSession` + `PlatformPromptProfile::android()`), truyền thẳng byte ảnh thô (`Vec<u8>` — bỏ hẳn Base64 & cache `snapshot_id` 2 phía), cùng tool riêng Android `device_control`. Chỉ giữ một hàm JNI siêu mỏng (`jni_init.rs`: `nativeInitAndroidContext`) để khởi tạo `ndk_context` cho `cpal`/Oboe và `tracing-android`.

### Tầng 3: `apps/` — Ứng dụng đầu cuối
- `apps/gehihi-wibu` *(`default-members`)*: Desktop shell gồm `platform.rs` (dispatch gọn giữa `platform-wayland` và `platform-windows`), `config.rs`, `avatar/`, `tools/` (`press_hotkey`, `DesktopToolPolicy`, re-export `SetAvatarStateTool`), và `ui/` (`shell/{mod.rs, wayland/{mod.rs, tests.rs}, winit.rs, win32.rs}`, `hud/{mod.rs, font_loader.rs}`, `app_state.rs`, `controller.rs`, `renderer.rs`, `gpu.rs`, `theme.rs`).
- `apps/android`: Ứng dụng Android Kotlin gồm:
  - `:uniffi-bindings`: Gradle library module chứa code Kotlin sinh tự động từ `uniffi-bindgen` (`com.gehihiwibu.android.uniffi`) và `net.java.dev.jna:jna:5.17.0@aar` (đạt chuẩn trang nhớ 16KB cho Android 15+).
  - `:app`: UI, `AccessibilityService`, `AndroidSystemController`, `LiteRT-LM` VLM on-device, giữ nguyên `allWarningsAsErrors = true` và `lint.warningsAsErrors = true`.

## Sẵn sàng cho nhân vật 3D trên Android

Kiến trúc mới đã chuẩn bị sẵn 3 móc nối sạch để tích hợp Avatar 3D lên Android mà không cần refactor lại core:
1. `crates/avatar-core` và `crates/avatar-wgpu` hoàn toàn độc lập `egui`/`winit` và đã chứa sẵn `select_transparent_alpha_mode` / `select_surface_format`.
2. `crates/agent-tools` có sẵn feature `avatar` chứa `SetAvatarStateTool` (Android hiện không kéo `avatar-core` vào APK).
3. `crates/session-runtime::LiveVoiceSession` hỗ trợ `emit_playback_reference: bool` để bật `LipSyncAnalyzer` khi Android gắn renderer 3D.

## Hướng dẫn 2 bước thêm Plugin Tool mới

1. **Tạo file tool mới** theo đúng phạm vi nền tảng:
   - Tool dùng chung đa nền tảng: `crates/agent-tools/src/<ten_tool>.rs`.
   - Tool riêng desktop: `apps/gehihi-wibu/src/tools/<ten_tool>.rs`.
   - Tool riêng Android: `platforms/android-bridge/src/<ten_tool>.rs`.
2. **Đăng ký 1 dòng** trong `register_common_tools` (`crates/agent-tools/src/lib.rs`), `build_desktop_tools` (`apps/gehihi-wibu/src/tools/mod.rs`), hoặc `AndroidRuntime::start_session_inner` (`platforms/android-bridge/src/runtime.rs`).

## Kiểm tra đa nền tảng

Chạy một lệnh kiểm tra toàn bộ Linux, Windows cross-check, Android Rust bridge và Android Gradle tests/lint:

```bash
bash scripts/check-all.sh
```
