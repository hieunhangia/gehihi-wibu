# gehihi-servant

Trợ lý điều khiển thiết bị và hỗ trợ công việc tiếng Việt viết bằng **Rust (edition 2024)**, kết nối trực tiếp với **Gemini 4 Live** (`BidiGenerateContent`) qua giọng nói hai chiều, chia sẻ màn hình theo thời gian thực và khử tiếng vọng thuần Rust, đi kèm thanh công cụ nổi trong suốt gọn nhẹ.

## Điểm nổi bật

- **Thoại 2 chiều & chia sẻ màn hình:** Giao tiếp giọng nói trung lập, ngắn gọn với Gemini 4 Live (hỗ trợ ngắt lời barge-in, chào ngắn gọn theo khung giờ) cùng chia sẻ màn hình ~1 FPS trên native Wayland và Windows.
- **Âm thanh thuần Rust:** Khử tiếng vọng WebRTC AEC3 / NS / AGC2 (`sonora`) và tùy chọn biến đổi giọng nói thời gian thực (`Voice FX`, mặc định `off`).
- **Thanh công cụ nổi gọn nhẹ:** Lớp phủ trong suốt `wgpu` + `egui` luôn nổi (`Always-on-Top` / `wlr-layer-shell`), sắp xếp toàn bộ trạng thái và nút điều khiển cạnh nhau trên một thanh ngang duy nhất (hỗ trợ chế độ thu gọn `0.5x`, khung nhập văn bản và thông báo mở rộng tự động).
- **Mở rộng Plugin Tool:** Kiến trúc 3 tầng đối xứng (`crates/` → `platforms/` → `apps/`) với `Tool` / `ToolRegistry`, `session-runtime` dùng chung Desktop & Android, `PlatformPromptProfile` tách biệt rõ ngữ cảnh Desktop/Android, và cầu nối Android type-safe qua **UniFFI 0.32**.
- **Ứng dụng Android (API 30+ / Android 11+):** Trợ lý giọng nói Gemini Live + chia sẻ màn hình, floating pill overlay, điều khiển thiết bị qua `AccessibilityService` (`device_control`), VLM on-device Gemma 4 (`LiteRT-LM 0.21.0`), cầu nối **UniFFI 0.32** căn chỉnh trang nhớ 16KB cho Android 15+.

## Khởi động nhanh

1. Cài đặt thư viện hệ thống theo hướng dẫn tại [Cài đặt, Phát triển & Build](docs/setup-and-build.md).
2. Tạo file cấu hình và điền `GEMINI_API_KEY`, `GEMINI_VOICE`:
   ```bash
   cp .env.example .env
   ```
3. Chạy ứng dụng Desktop:
   ```bash
   cargo run
   ```
4. Hoặc build APK Android nhanh (chi tiết xem [docs/android.md](docs/android.md)):
   ```bash
   bash scripts/build-android-apk.sh
   ```

## Tài liệu chi tiết

| Chủ đề | Nội dung | Tài liệu |
| :--- | :--- | :--- |
| **Tính năng** | Chi tiết thoại 2 chiều, chia sẻ màn hình, Voice FX, thanh công cụ HUD và plugin tools | [docs/features.md](docs/features.md) |
| **Kiến trúc & Plugin** | Workspace 3 tầng (`crates/` / `platforms/` / `apps/`), `session-runtime`, UniFFI & hướng dẫn thêm Tool mới | [docs/architecture.md](docs/architecture.md) |
| **Cài đặt & Build** | Yêu cầu hệ thống Linux/Windows, chạy kiểm thử, build release / cross-compile `.exe` & Android APK | [docs/setup-and-build.md](docs/setup-and-build.md) |
| **Android & Build APK** | Yêu cầu SDK/NDK, lệnh build APK, kiểm tra 16KB ELF alignment, cầu nối UniFFI 0.32 & 5 quyền Android | [docs/android.md](docs/android.md) |
| **Cấu hình `.env`** | Bảng đầy đủ biến môi trường và thiết lập `Voice FX` | [docs/configuration.md](docs/configuration.md) |
| **Vận hành & Sự cố** | Quyền chia sẻ màn hình Wayland (`restore_token`), chế độ cửa sổ, GPU và lỗi thường gặp | [docs/troubleshooting.md](docs/troubleshooting.md) |
