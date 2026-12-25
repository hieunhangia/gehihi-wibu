# Lưu ý vận hành & Xử lý sự cố thường gặp

- **Cấp quyền chia sẻ màn hình & điều khiển 1 lần trên Wayland (`restore_token`):**
  - Khi bấm **"Bắt đầu"** lần đầu trên Wayland, hệ thống mở hộp thoại `xdg-desktop-portal` để bạn chọn màn hình/cửa sổ. Thanh công cụ đặt ở `Layer::Top` để hộp thoại cấp quyền luôn hiển thị rõ ràng phía trên.
  - Các token khôi phục được lưu tự động (quyền `0600`) trong `$XDG_STATE_HOME/gehihi-servant/` (hoặc `~/.local/state/gehihi-servant/` nếu chưa đặt `XDG_STATE_HOME`):
    - `wayland_restore_token` — quyền chia sẻ màn hình chính (`ScreenCast`).
    - `wayland_control_restore_token` — quyền điều khiển `RemoteDesktop` / EIS (`Portal`).
    - `wayland_wlr_screencast_restore_token` — quyền chụp ảnh xác minh fallback trên wlroots.
  - **Muốn chọn lại màn hình hoặc cấp lại quyền:** Chỉ cần xóa tệp token tương ứng trên rồi bấm **"Bắt đầu"** lại.
- **Chế độ cửa sổ trên các môi trường desktop:**
  - Trên **KDE Plasma, Hyprland, Sway, COSMIC, River, LabWC...** hỗ trợ `zwlr_layer_shell_v1`, ứng dụng chạy dạng thanh công cụ nổi kèm nút **`Đổi góc`**, nút chuyển chế độ (`1x` / `0.5x`) và **`×`**.
  - Trên **GNOME Wayland hoặc Windows**, ứng dụng tự động dùng cửa sổ `winit` chuẩn luôn nổi (`AlwaysOnTop`).
- **Focus bàn phím và dừng khẩn tool:**
  - Bấm các nút trên thanh công cụ (Mic, `CancelActiveTools`, đổi tỷ lệ, đổi góc) mặc định không chiếm focus từ ứng dụng khác. Nếu cần gõ văn bản/IME, hãy mở khung nhập văn bản (composer) để ứng dụng tạm cấp focus bàn phím (`KeyboardInteractivity::OnDemand` trên Wayland / gỡ `WS_EX_NOACTIVATE` và gọi `focus_window()` trên Windows).
  - Khi cần hủy gấp tool đang chạy, bấm biểu tượng dừng (`CancelActiveTools`) ngay cạnh nhãn trạng thái trên thanh công cụ.
- **Lưu ý riêng cho ứng dụng Android:**
  - **Không bật được `AccessibilityService` trên Android 13+ (APK sideload):** Mở *Thông tin ứng dụng* → menu góc trên → chọn **Cho phép cài đặt bị hạn chế (Allow restricted settings)** trước khi quay lại bật Dịch vụ trợ năng.
  - **Kiểm tra tương thích Android 15+ (16KB page-size):** Script `scripts/build-android-apk.sh` tự động dùng `llvm-readelf` xác nhận mọi file `.so` bên trong APK (`libandroid_bridge.so`, `libjnidispatch.so`, LiteRT-LM) đều đạt căn chỉnh `>= 0x4000`.
  - **Lỗi model VLM On-device (`.litertlm`):** Phải dùng model **Gemma 4 hỗ trợ đầu vào hình ảnh (vision)**. Nếu GPU backend gặp lỗi trên thiết bị, ứng dụng sẽ tự động fallback về CPU.
