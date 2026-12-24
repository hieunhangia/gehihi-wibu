# gehihi-wibu

Trợ lý màn hình tiếng Việt viết bằng **Rust (edition 2024)**, kết nối trực tiếp với **Gemini 4 Live** (`BidiGenerateContent`) qua giọng nói hai chiều, chia sẻ màn hình theo thời gian thực và khử tiếng vọng thuần Rust, hiển thị cùng nhân vật 3D VRM / PMX trong suốt gọn nhẹ, sống động.

## Điểm nổi bật

- **Thoại 2 chiều & chia sẻ màn hình:** Giao tiếp giọng nói độ trễ thấp với Gemini 4 Live (hỗ trợ ngắt lời barge-in, chào theo khung giờ) cùng chia sẻ màn hình ~1 FPS trên native Wayland và Windows.
- **Âm thanh thuần Rust:** Khử tiếng vọng WebRTC AEC3 / NS / AGC2 (`sonora`) và biến đổi giọng anime thời gian thực (`Voice FX`).
- **Nhân vật 3D VRM & PMX + `.vrma`:** Lớp phủ trong suốt `wgpu` + `egui` luôn nổi (`Always-on-Top` / `wlr-layer-shell`), hỗ trợ VRM 0.0/1.0, PMX 2.0/2.1, lip-sync, theo dõi con trỏ chuột và SpringBone có va chạm.
- **Mở rộng Plugin Tool:** Kiến trúc 12 crates sạch sẽ với `Tool` / `ToolRegistry`; ở chế độ nhanh (`GEMINI_THINKING_LEVEL` để trống/`minimal`), tool desktop/hành động dùng `BLOCKING` (không gửi `scheduling`) và `set_avatar_state` dùng `NON_BLOCKING` + `SILENT`; ở chế độ suy nghĩ nền (`low`/`medium`/`high`), mọi tool được ép `NON_BLOCKING` không gửi `scheduling` (tích hợp sẵn `web_search`, điều khiển màn hình/hệ thống dùng chung qua `register_common_tools`, tool riêng desktop `set_avatar_state`/`press_hotkey` qua `build_desktop_tools`, và `device_control` trên Android).

## Khởi động nhanh

1. Cài đặt thư viện hệ thống theo hướng dẫn tại [Cài đặt, Phát triển & Build](docs/setup-and-build.md).
2. Tạo file cấu hình và điền `GEMINI_API_KEY`, `GEMINI_VOICE`:
   ```bash
   cp .env.example .env
   ```
3. Đặt model `.vrm` / `.pmx` vào `avatars/` và tối thiểu file `idle.vrma` vào `avatars/animations/` (xem [Nhân vật 3D & Hoạt ảnh](docs/avatar-and-animation.md)).
4. Chạy ứng dụng:
   ```bash
   cargo run
   ```

## Tài liệu chi tiết

| Chủ đề | Nội dung | Tài liệu |
| :--- | :--- | :--- |
| **Tính năng** | Chi tiết thoại 2 chiều, chia sẻ màn hình, Voice FX, lớp phủ UI, 3D/VRMA và plugin tools | [docs/features.md](docs/features.md) |
| **Kiến trúc & Plugin** | Cargo Workspace 12 crates (DAG 4 tầng), cấu trúc thư mục và hướng dẫn thêm Tool mới | [docs/architecture.md](docs/architecture.md) |
| **Cài đặt & Build** | Yêu cầu hệ thống Linux/Windows, chạy kiểm thử và build release / cross-compile `.exe` | [docs/setup-and-build.md](docs/setup-and-build.md) |
| **Cấu hình `.env`** | Bảng đầy đủ biến môi trường và thiết lập preset / thông số `Voice FX` | [docs/configuration.md](docs/configuration.md) |
| **Nhân vật 3D & VRMA** | Định dạng VRM/PMX, quy tắc chọn model, yêu cầu `idle.vrma`, kiến trúc 2 tầng & tối ưu | [docs/avatar-and-animation.md](docs/avatar-and-animation.md) |
| **Vận hành & Sự cố** | Quyền chia sẻ màn hình Wayland (`restore_token`), chế độ cửa sổ, GPU/SSAA và lỗi thường gặp | [docs/troubleshooting.md](docs/troubleshooting.md) |
