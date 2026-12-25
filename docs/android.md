# Hướng dẫn Build & Sử dụng Android (`gehihi-wibu`)

Ứng dụng Android cho phép chạy trợ lý giọng nói Gemini Live trực tiếp trên điện thoại, kết nối với lõi Rust qua `android-bridge` (JNI) và điều khiển thiết bị thông qua Dịch vụ trợ năng (AccessibilityService).

## Yêu cầu hệ thống

- Thiết bị/máy ảo: **Android 11 trở lên (API 30+)**
- Môi trường build:
  - **JDK 17**
  - **Android SDK 37** (`compileSdk = 37`, `targetSdk = 37`, `minSdk = 30`)
  - **Android NDK `30.0.16248370`**
  - **Gradle `9.9.4`**, **AGP `9.5.3`**, **Kotlin `2.5.0`**, **`litertlm-android:0.21.0`**
  - **Rust** + **`cargo-ndk`** (`cargo install cargo-ndk`)
  - Targets Rust tương ứng (`aarch64-linux-android`, và `x86_64-linux-android` nếu dùng `--all-abis`)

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
```

Script tự động nhận diện `ANDROID_HOME` (`${ANDROID_HOME:-$HOME/Android/Sdk}`), gọi `scripts/build-android-rust.sh` (trừ khi truyền `--skip-rust`), chạy Gradle `assembleDebug`/`assembleRelease`, và in ra đường dẫn APK.

> **Tuân thủ trang nhớ 16KB (Android 15+ / Google Play):** `scripts/build-android-rust.sh` luôn bảo toàn mọi cờ `CARGO_TARGET_*_RUSTFLAGS` do người dùng đặt sẵn và tự nối thêm `-C link-arg=-Wl,-z,max-page-size=16384 -C link-arg=-Wl,-z,common-page-size=16384` nếu chưa có. Sau khi build, script dùng `llvm-readelf` (nếu có trong NDK) để kiểm tra mọi segment `LOAD` của `libandroid_bridge.so` đều đạt alignment `>= 0x4000`.

## Cài đặt sideload qua `adb`

```bash
adb install -r apps/android/app/build/outputs/apk/debug/app-debug.apk
```

(Nếu build `--release`, thay đường dẫn bằng APK trong `apps/android/app/build/outputs/apk/release/`.)

## Cấu hình & Cài đặt

Nhấn biểu tượng bánh răng (**⚙**) ở thanh tiêu đề trên màn hình chính (hoặc nhấn vào thẻ **Cấu hình hiện tại**) để mở màn hình **Cài đặt** (`SettingsActivity`):

- **Gemini Live**: API Key, giọng nói (`ja-jp-assistant-7`), mức suy luận (`minimal`/`low`/`medium`/`high`), độ phân giải media (`low`/`medium`/`high`/`auto`).
- **Hiệu ứng giọng nói (Voice FX)**: Chọn preset (`off`, `anime_soft`, `anime_cute`, `anime_bright`, `custom`) và tinh chỉnh pitch/formant/chest cut theo `.env.example`.
- **Tìm kiếm web (Tavily)**: Tavily API Key và Tavily API URL (`https://api.tavily.com/search`).
- **VLM On-device (LiteRT-LM)**: Bật/tắt fallback VLM on-device và mở **Quản lý model VLM** (`VlmModelsActivity`).
- **Công cụ & Giới hạn Agent**: Giới hạn số lượt gọi tool mỗi lượt (`1..500`) và bật/tắt 9 nhóm công cụ.
- **Khôi phục mặc định**: Đặt lại toàn bộ thông số về mặc định `.env.example` (giữ nguyên các API Key đã lưu).

## Hướng dẫn cấp 5 quyền

Sau khi mở ứng dụng, cấp đủ 5 quyền để trợ lý hoạt động đầy đủ:

1. **Microphone (`RECORD_AUDIO`)**: Thu âm giọng nói gửi lên Gemini Live.
2. **Thông báo (`POST_NOTIFICATIONS`, Android 13+)**: Hiển thị thông báo foreground service và nút điều khiển nhanh (tắt/bật mic, dừng).
3. **Hiển thị trên ứng dụng khác (`SYSTEM_ALERT_WINDOW`)**: Hiển thị nút nổi (floating pill) khi trợ lý đang chạy. Nút nổi tự ẩn tạm thời khi chụp ảnh màn hình xác minh theo yêu cầu tool, và không nhấp nháy trong lúc stream màn hình định kỳ.
4. **Sửa đổi cài đặt hệ thống (`WRITE_SETTINGS`)**: Cho phép điều chỉnh độ sáng màn hình.
5. **Dịch vụ trợ năng (`AccessibilityService`)**: Cho phép chạm, cuộn, kéo, nhập văn bản, điều hướng hệ thống và chụp ảnh màn hình (`takeScreenshot`).

> **Lưu ý Android 13+ (APK sideload):** Khi bật Dịch vụ trợ năng cho ứng dụng cài ngoài Play Store, hệ thống sẽ khóa tùy chọn theo mặc định. Hãy vào **Cài đặt → Ứng dụng → gehihi-wibu → biểu tượng ⋮ (góc trên phải) → "Cho phép cài đặt bị hạn chế" (Allow restricted settings)**, xác thực sinh trắc học/mã PIN, sau đó quay lại bật Dịch vụ trợ năng.

## Các công cụ hoạt động trên Android

- **Điều khiển màn hình (qua AccessibilityService — ưu tiên cây UI, fallback VLM)**:
  - `inspect_ui` (`device_inspect_ui`): Đọc cây Accessibility UI đa cửa sổ theo thứ tự Z-order (`layer` giảm dần), tự gộp nhãn Jetpack Compose/Material 3, lọc bỏ nút ẩn (`visibleToUser = false`) để chống prompt injection, làm sạch nhãn điều khiển và trả về `snapshot_id`/`node_id` tạm thời.
  - `click_node` (`device_click_node`): Nhấn phần tử theo `node_id` (từ `snapshot_id` hiện tại) hoặc `query` với cơ chế 2 lớp: thử `performAction(ACTION_CLICK/ACTION_LONG_CLICK)` trước, tự fallback sang `dispatchGesture` tap tại tâm nút nếu wrapper Compose/WebView từ chối action.
  - `tap` / `click_screen` (fallback VLM on-device qua `LiteRT-LM 0.21.0`): Khi phần tử là hình ảnh, Canvas hoặc WebView không xuất hiện trong cây UI, chuyển sang nhấn theo tọa độ từ `capture_snapshot` + `ground_screen` chạy trực tiếp trên thiết bị bằng model Gemma 4 (`.litertlm`). `AndroidPlatformAdapter` giữ cache `snapshot_id` 1 phần tử giúp tránh roundtrip Base64 kép giữa `capture_snapshot` và `ground_screen` local (vẫn fallback `image_base64` nếu cache hết hạn). Grounding gửi trực tiếp JPEG (không convert PNG), kiểm tra khả năng vision qua `ModelInfo`, cấu hình `maxNumTokens = 4096`, `maxNumImages = 1`, `maxOutputToken = 256`, `SpeculativeDecodingMode.OFF`, greedy sampling, tắt chế độ thinking (`ThinkingConfig(enableThinking = false, thinkingTokenBudget = 0)` + `extraContext`), và ép cấu trúc JSON qua `ResponseFormat.json` (tự fallback 1 lần sang unconstrained nếu backend từ chối). Giao thức `ground_screen` trả về `found: true/false` tường minh (không coi `NotFound` là lỗi cứng) và hỗ trợ hủy ngay qua `Conversation.cancelProcess()` khi dừng phiên hoặc hủy tool. Các ứng dụng Android chuẩn và bảng Cài đặt (`Settings`) hoạt động nhanh và chính xác mà **không cần bật VLM**.
  - **Quản lý model VLM on-device (`VlmModelsActivity`)**:
    - Vào **Cài đặt (⚙) → Quản lý model VLM** để tải preset **Gemma 4 E2B** (~2.6 GB, khuyên dùng RAM >= 6 GB) hoặc **Gemma 4 E4B** (~3.7 GB, RAM >= 8 GB), có hỗ trợ tùy chọn Hugging Face token nếu cần.
    - Hoặc chọn **Nhập file `.litertlm` từ máy** qua Android SAF (`OpenDocument`) để dùng file model đã tải sẵn.
    - Hỗ trợ chọn 3 chế độ backend: **Tự động — Hybrid CPU + GPU Vision (mặc định, khuyên dùng)**, **GPU (toàn bộ trên GPU)**, hoặc **CPU (dự phòng tương thích cao)**. Khi khởi tạo lỗi, app tự fallback theo chuỗi `AUTO: CPU+GPU-vision → CPU+CPU` và `GPU: GPU+GPU → CPU+GPU-vision → CPU+CPU` (manifest khai báo tùy chọn `libOpenCL.so` và `libvndksupport.so` cho tăng tốc GPU). Theo dõi chẩn đoán qua logcat tag `LiteRtVlmGrounder`.
    - **Quản lý RAM**: Engine `LiteRT-LM` chỉ **lazy load** khi thực sự cần gọi `ground_screen`, tự động **unload sau 90 giây nhàn rỗi**, và được giải phóng ngay khi dừng phiên trợ lý.
  - `scroll` (cuộn theo hướng)
  - `drag` (kéo thả)
  - `capture_snapshot` (chụp ảnh màn hình phục vụ VLM/xác minh)
  - `type_text` (nhập văn bản; tự fallback qua clipboard + dán nếu cần)
  - `device_navigate` (`back`, `home`, `recents`, `notifications`, `quick_settings`, `lock_screen`)
- **Stream màn hình định kỳ**: Gửi khung hình JPEG mỗi ~1.5s khi phiên đang chạy và không bận thực thi tool.
- **Hệ thống & Tiện ích**:
  - Đọc/ghi/xóa clipboard (`clipboard_get`, `clipboard_set`, `clipboard_clear`)
  - Đọc/chỉnh độ sáng (`get_brightness`, `set_brightness`)
  - Đọc/chỉnh âm lượng & tắt tiếng (`get_volume`, `set_volume`, `set_mute`)
  - Điều khiển phát nhạc/media (`media_action`)
  - Xem trạng thái thiết bị (`get_system_status`: pin, âm lượng, độ sáng, kết nối)
  - Liệt kê & mở ứng dụng (`device_list_apps`, `device_open_app`)
  - **Kết nối Wi-Fi / Bluetooth / Cài đặt (`device_open_settings`)**: Mở trực tiếp Settings Panel của Android (không cần Shizuku hay root) để người dùng bật/tắt nhanh.
- **Tool riêng Android**: Các thao tác trên được đóng gói qua tool `device_control` trong `crates/android-bridge` (`AndroidPlatformAdapter`).

## Xử lý sự cố thường gặp

- **Không bật được Dịch vụ trợ năng**: Trên Android 13+, kiểm tra đã bật **"Cho phép cài đặt bị hạn chế" / Allow restricted settings** trong thông tin ứng dụng chưa.
- **Không tìm thấy `libandroid_bridge.so`**: Chạy `bash scripts/build-android-apk.sh` (không dùng `--skip-rust`) và đảm bảo đúng ABI của thiết bị (`arm64-v8a` hoặc `--all-abis` cho máy ảo `x86_64`).
- **Lỗi `ERROR_TAKE_SCREENSHOT_INTERVAL_TIME_SHORT` trên Android 11–13**: Hệ thống giới hạn tần suất `takeScreenshot` khoảng ~1s/lần. Ứng dụng đã tự đồng bộ hóa và chờ cooldown (`ScreenshotPacer` 1050ms) kèm 1 lần retry.
- **Không thể chỉnh độ sáng**: Cấp lại quyền **Sửa đổi cài đặt hệ thống** (`WRITE_SETTINGS`).
- **Nút nổi không hiện hoặc bị ẩn sau khi chụp ảnh**: Kiểm tra quyền **Hiển thị trên ứng dụng khác**; nếu hệ thống thu hồi quyền giữa chừng, mở lại app để cấp quyền.
