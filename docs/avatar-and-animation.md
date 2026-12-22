# Nhân vật 3D VRM / PMX & Hệ thống Hoạt ảnh VRMA

Ứng dụng hiển thị trợ lý dưới dạng nhân vật 3D nổi trong suốt kích thước cơ sở `260×320` (phóng/thu linh hoạt `0.5x`, `1x`, `1.3x`, `1.6x`, `2x`) từ thư mục `avatars/` nằm cùng cấp với tệp chạy ứng dụng (tự động tạo thư mục này khi khởi động nếu chưa có):

- **Định dạng được hỗ trợ (3 nguồn model đầy đủ asset):**
  - **3D VRM 0.0 / 1.0 (`.vrm`):** Nạp trực tiếp file `.vrm` xuất từ VRoid Studio / VRoid Hub bằng bộ giải mã glTF/VRM & shader `wgpu` MToon thuần Rust.
  - **3D MMD PMX 2.0 / 2.1 từ thư mục (`avatars/miku/`) hoặc gói `.zip` (`avatars/miku.zip`):** Nạp theo thư mục model chứa `.pmx` + texture đi kèm hoặc nạp trực tiếp gói `.zip` trong RAM (không giải nén tạm ra ổ đĩa, tự giải mã tên tệp **UTF-8 & Shift-JIS**, hỗ trợ nhiều biến thể `.pmx` trong cùng gói ZIP như `pack/variant`, **không hỗ trợ file `.pmx` rời** đặt trực tiếp trong `avatars/` vì thiếu texture). Hỗ trợ giải mã texture **PNG / JPEG / BMP / TGA** (không phân biệt hoa/thường), **Toon LUT**, **Sphere/Matcap maps (`.sph`/`.spa` nhân/cộng)**, viền **inverted-hull outline**, tự động ánh xạ xương & biểu cảm **JP/EN** (`腰`, `頭`, `あ`, `笑い`, group morphs, append/twist bones), chuyển đổi RigidBody/Joint sang **SpringBone**, và dùng chung thư viện hoạt ảnh **`.vrma`**.

- **Quy tắc chọn và nạp model khi khởi động:**
  - **Tự động tạo `<app_dir>/avatars`:** Khi mở app, hệ thống tự tạo thư mục `avatars/` cùng cấp tệp thực thi (hoặc thư mục chỉ định bởi `GEHIHI_AVATAR_DIR`) nếu chưa tồn tại.
  - **Chỉ có 1 model trong thư mục:** App tự động chọn và nạp ngay model đó mà không cần cấu hình thêm (hỗ trợ file `.vrm`, thư mục model PMX hoặc gói `.zip` chứa 1 model PMX).
  - **Có từ 2 model trở lên (hoặc muốn chỉ định rõ):** Bắt buộc đặt `GEHIHI_AVATAR_MODEL=<tên_model>` trong `.env` (khớp tên thư mục như `miku`, `<thư_mục>/<variant>`, tên gói `.zip` hoặc `<gói_zip>/<variant>`, hoặc tên file `.vrm` có/không có đuôi). Nếu thiếu hoặc nhập sai tên, app sẽ hiển thị thông báo hướng dẫn chi tiết.

- **Theo dõi ánh mắt toàn màn hình (Global Cursor Eye-Tracking):**
  - Nhân vật tự động liếc mắt và xoay nhẹ đầu theo vị trí con trỏ chuột toàn hệ thống trên **Windows** (`GetCursorPos`), **Linux Hyprland / X11**, và **Wayland** (`PipeWire` `MetaCursor`).

## Yêu cầu bắt buộc đối với model 3D (`avatars/animations/idle.vrma`)

- Khi sử dụng model **3D (`.vrm` hoặc `.pmx`)**, thư mục `<avatar_dir>/animations/` (mặc định `avatars/animations/`, tự động tạo khi khởi động) **bắt buộc phải có tệp `idle.vrma`** hợp lệ chuẩn VRM Animation 1.0 (`VRMC_vrm_animation`).
- Nếu thiếu hoặc tệp `idle.vrma` bị hỏng, ứng dụng sẽ **không nạp model 3D** và hiển thị thông báo lỗi tiếng Việt chỉ rõ đường dẫn thư mục `animations/` cần đặt tệp.
- Cấu trúc thư mục mẫu:
  ```text
  avatars/
  ├── MyAvatar.vrm           # Model VRM 0.0 / 1.0 (tùy chọn)
  ├── miku.zip               # Gói ZIP model PMX 2.0 / 2.1 (đọc trực tiếp trong RAM; hỗ trợ nhiều biến thể .pmx trong cùng gói)
  ├── miku/                  # Hoặc thư mục model PMX 2.0 / 2.1 (chọn bằng GEHIHI_AVATAR_MODEL=miku)
  │   ├── miku.pmx
  │   └── tex/               # Texture ngoài (.png, .jpg, .bmp, .tga, .sph, .spa, toon...)
  └── animations/
      ├── idle.vrma          # BẮT BUỘC cho mọi model 3D VRM & PMX (dáng đứng chờ lặp mượt)
      ├── listening.vrma     # Tùy chọn: vòng lặp khi đang nghe
      ├── thinking.vrma      # Tùy chọn: vòng lặp khi đang suy nghĩ / chạy tool
      ├── speaking.vrma      # Tùy chọn: vòng lặp khi đang nói chuyện
      ├── wave.vrma          # Tùy chọn: hành động 1 lần (AI tự nhận diện qua tên file)
      └── bow.vrma           # Tùy chọn: thêm bất kỳ file .vrma nào, AI tự thấy khi khởi động
  ```

## Kiến trúc 2 Tầng (100% VRMA Cơ thể + Phản xạ Thời gian thực)

- **Tầng 1 (Cơ thể hoàn toàn từ `.vrma`):**
  - Tự động hiệu chuẩn T-pose 1 lần khi nạp model (`RigCalibration`) để đồng nhất trục tọa độ giữa VRM 0.0 và VRM 1.0; chuẩn hóa **55 xương `HumanoidBone`** (gồm toàn bộ **30 xương ngón tay** và `Jaw`) cùng **18 biểu cảm `ExpressionKey`** (gồm `BlinkLeft` / `BlinkRight`).
  - Hỗ trợ đầy đủ 3 chế độ nội suy glTF 2.0 (`STEP`, `LINEAR`, `CUBICSPLINE`), retarget góc xoay sang bộ xương model đích, co giãn dịch chuyển hông theo tỷ lệ chiều cao nhân vật và nạp expression tracks từ `.vrma`.
  - Chuyển tiếp crossfade mượt **`0.30s`** giữa các vòng lặp trạng thái (`idle` / `listening` / `thinking` / `speaking`, tự động giữ `idle.vrma` nếu thiếu clip trạng thái tùy chọn), và crossfade **`0.18s`** fade-in / **`0.22s`** fade-out khi phát clip hành động 1 lần.
  - Hỗ trợ biến môi trường `GEHIHI_VRM_ARM_CLEARANCE` (`0.0` .. `30.0` độ, mặc định `0.0`) để nới nhẹ góc mở vai ra ngoài nếu trang phục hoặc tay áo quá rộng.
- **Tầng 2 (Phản xạ thời gian thực):**
  - Luôn hoạt động sống động trên mọi clip `.vrma`: ánh mắt & xoay nhẹ đầu/cổ dõi theo con trỏ chuột toàn màn hình, chớp mắt tự động, lip-sync 5 nguyên âm (`aa`, `ih`, `ou`, `ee`, `oh`) + xương `Jaw`.
  - Hỗ trợ **10 cảm xúc khuôn mặt**: `neutral`, `happy`, `excited`, `thinking`, `confused`, `surprised`, `concerned`, `sad`, `playful`, `focused`.
  - Hỗ trợ **6 biến thể `AvatarGesture`**: `none`, `nod`, `shake_head`, `tilt_head`, `wave`, `shrug` — trong đó các cử chỉ đầu (`nod`, `shake_head`, `tilt_head`) hoạt động cộng thêm trực tiếp trên đầu/cổ của model 3D VRM; `wave` và `shrug` tự động kích hoạt `wave.vrma` / `shrug.vrma` nếu có trong thư mục `animations/`.
  - **Vật lý SpringBone có va chạm:** Hỗ trợ đầy đủ **Sphere** và **Capsule** colliders, bán kính `hitRadius`, không gian `center` node, truyền lực trực tiếp theo chuỗi cha-con và sub-stepping cố định `1/60s` trên cả VRM 0.0 và VRM 1.0 — giúp tóc, tai, phụ kiện và quần áo chuyển động tự nhiên, hạn chế xuyên thân.

## Tự động nhận diện clip `.vrma` cho Gemini Live (`set_avatar_state`)

- Khi khởi động, ứng dụng tự quét toàn bộ file `.vrma` trong `<avatar_dir>/animations/`, chuẩn hóa tên file (bỏ phân biệt hoa/thường, đổi khoảng trắng và `-` thành `_`), loại trừ 4 clip vòng lặp nền (`idle`, `listening`, `thinking`, `speaking`).
- Danh sách clip hành động còn lại được nạp thẳng vào `enum` của tham số `animation_clip` và `system_instruction` của tool `set_avatar_state` (chế độ `NonBlocking` / `Silent`, không ngắt lời nói).
- Chỉ cần thả thêm file `.vrma` vào thư mục `animations/` rồi khởi động lại là Gemini Live tự biết gọi qua `animation_clip` mà không cần sửa mã nguồn Rust.

## Tối ưu Hiệu năng CPU / GPU

- Đánh giá khung xương 1-pass không cấp phát heap trong vòng lặp 60 Hz (`AvatarPoseEngine` / `VrmPoseEngine`).
- Nén **`SparseMorphTarget`** chỉ tính toán và upload đúng dải đỉnh biến dạng bị bẩn (per-span dirty upload) của từng primitive thay đổi.
- Cache camera uniforms trên GPU, dùng **SSAA thích ứng (`GEHIHI_VRM_SSAA=1|2`)** kết hợp **4× MSAA** và khử các lần chuyển trạng thái pipeline/material thừa trên `wgpu`.
