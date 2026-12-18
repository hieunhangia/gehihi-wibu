# Lưu ý vận hành & Xử lý sự cố thường gặp

- **Cấp quyền chia sẻ màn hình 1 lần trên Wayland (`restore_token`):**
  - Khi bấm **"Bắt đầu"** lần đầu trên Wayland, hệ thống mở hộp thoại `xdg-desktop-portal` để bạn chọn màn hình/cửa sổ. Thẻ trợ lý đặt ở `Layer::Top` để hộp thoại cấp quyền luôn hiển thị rõ ràng phía trên.
  - Token khôi phục được lưu tự động (quyền `0600`) tại:
    - `$XDG_STATE_HOME/gehihi-wibu/wayland_restore_token` (nếu có `XDG_STATE_HOME`), hoặc
    - `~/.local/state/gehihi-wibu/wayland_restore_token`
  - **Muốn chọn lại màn hình khác:** Chỉ cần xóa file `wayland_restore_token` trên rồi bấm **"Bắt đầu"** lại.
- **Chế độ cửa sổ trên các môi trường desktop:**
  - Trên **KDE Plasma, Hyprland, Sway, COSMIC, River, LabWC...** hỗ trợ `zwlr_layer_shell_v1`, ứng dụng chạy dạng lớp phủ nổi kèm nút **`Góc`**, nút đổi tỷ lệ (`1x`...) và **`×`**.
  - Trên **GNOME Wayland, X11, hoặc Windows**, ứng dụng tự động dùng cửa sổ `winit` chuẩn luôn nổi (`AlwaysOnTop`).
  - Nếu gặp vấn đề hiển thị hoặc muốn ép dùng cửa sổ chuẩn trên Wayland, hãy đặt `GEHIHI_WINDOW_MODE=standard` trong `.env`.
- **Tối ưu GPU / hiệu năng hiển thị 3D VRM:**
  - Trên máy có GPU yếu hoặc laptop dùng iGPU muốn giảm tải render, đặt `GEHIHI_VRM_SSAA=1` trong `.env` (hoặc chọn `GEHIHI_GPU_MODE=discrete` / `integrated` để ép loại GPU sử dụng).
- **Lỗi thiếu `idle.vrma` hoặc nạp hoạt ảnh `.vrma` trên model 3D VRM:**
  - Nếu mở ứng dụng với model `.vrm` và nhận thông báo lỗi thiếu `idle.vrma`, hãy đặt tối thiểu 1 file `idle.vrma` chuẩn VRM Animation 1.0 vào `<avatar_dir>/animations/` (mặc định `avatars/animations/`) rồi mở lại ứng dụng.
  - Nếu tay nhân vật bị chạm nhẹ vào váy xòe hoặc tay áo rộng khi phát clip `.vrma`, hãy tăng dần `GEHIHI_VRM_ARM_CLEARANCE` (ví dụ `5` .. `12` độ) trong `.env`.
  - Khi mới thêm hoặc đổi tên file `.vrma` trong `avatars/animations/`, cần khởi động lại ứng dụng để cả bộ render và tool `set_avatar_state` của AI nhận danh sách clip mới.
