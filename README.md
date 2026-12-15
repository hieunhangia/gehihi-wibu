# gehihi-talking-desktop-wibu

Trợ lý màn hình tiếng Việt viết bằng **Rust (edition 2024)**, kết nối trực tiếp với **Gemini 4 Live** (`BidiGenerateContent`) qua giọng nói hai chiều, chia sẻ màn hình theo thời gian thực và khử tiếng vọng thuần Rust, hiển thị cùng nhân vật 2D/3D trong suốt gọn nhẹ, sống động.

---

## 1. Tính năng chính

- **Giao tiếp giọng nói 2 chiều thời gian thực (Gemini 4 Live):**
  - Thu âm micro và phát âm thanh phản hồi độ trễ thấp, hỗ trợ ngắt lời tự nhiên (barge-in).
  - **Chủ động chào hỏi theo khung giờ** ngay khi kết nối thành công lần đầu (và không chào lặp khi tự nối lại phiên qua Session Resumption).
- **Chia sẻ toàn màn hình trực tiếp:**
  - Gửi khung hình ~1 FPS định dạng JPEG (kích thước tối đa `1024 px`), tự động lọc khung hình tĩnh để tiết kiệm băng thông.
  - Hỗ trợ native trên **Linux Wayland** (`xdg-desktop-portal` + `PipeWire`, tự động lưu và xoay vòng `restore_token` để chỉ cần cấp quyền 1 lần), **Linux X11** (`x11rb`), và **Windows** (`xcap`).
- **Xử lý âm thanh & Voice FX thuần Rust:**
  - Khử tiếng vọng WebRTC **AEC3 + lọc nhiễu NS + cân bằng âm lượng AGC2** qua `sonora` kết hợp `cpal` và `EchoGuard`, cho phép dùng loa ngoài mà không bị vọng tiếng và vẫn ngắt lời tự nhiên.
  - Bộ biến đổi giọng anime thời gian thực (`Voice FX`) tích hợp ngay trên luồng phát 24 kHz.
- **Lớp phủ trong suốt native (`wgpu` + `egui`):**
  - Render trực tiếp bằng **`wgpu` + `egui` (`egui-wgpu` / `egui-winit`)**, kích thước cơ sở **`260×320`** với các mức phóng nhanh (`0.5x`, `1x`, `1.3x`, `1.6x`, `2x`) và bảng điều khiển HUD phong cách *Warm Porcelain* rõ nét.
  - Hiển thị chính xác từng trạng thái của trợ lý: *Sẵn sàng*, *Kết nối...*, *Đang nghe*, *Suy nghĩ...*, *Đang xử lý*, *Đang nói*, *Tắt mic*, *Kết nối lại*, *Đang dừng*...
- **Hệ thống hoạt ảnh 3D VRM 0.0 / 1.0 & `.vrma` sống động:**
  - Bộ xương humanoid chuẩn hóa **55 xương** (bao gồm 30 xương ngón tay & `Jaw`), tư thế đứng thả lỏng tự nhiên, hô hấp đa khớp trễ pha và ngôn ngữ cơ thể theo trạng thái (`Listening`, `Thinking`, `Speaking`).
  - Hỗ trợ **10 cảm xúc**, **15 cử chỉ** crossfade mượt 2 khe, vật lý **SpringBone có va chạm** (Sphere & Capsule colliders), và phát trực tiếp file hoạt ảnh ngoài **`.vrma`** (VRM Animation 1.0).
- **Thích ứng luôn nổi (`Always-on-Top`) trên mọi môi trường:**
  - **Windows:** Cửa sổ `winit` trong suốt luôn nổi trên cùng (`AlwaysOnTop`), bản release ẩn cửa sổ console đen.
  - **Linux Wayland có `zwlr_layer_shell_v1` (KDE Plasma, Hyprland, Sway, COSMIC, River, LabWC...):** Tự động dùng **`smithay-client-toolkit`** (`wlr-layer-shell`, `Layer::Top`), tích hợp sẵn nút **`Góc`** (chuyển qua lại 4 góc màn hình), nút đổi tỷ lệ cửa sổ và nút **`×`** (đóng).
  - **Linux GNOME Wayland & X11 (hoặc khi đặt `GEHIHI_WINDOW_MODE=standard`):** Tự động fallback về cửa sổ `winit` chuẩn luôn nổi mà không báo lỗi.
- **Kiến trúc Plugin Tool mở rộng sạch sẽ:**
  - Chuẩn hóa qua `Tool` trait và `ToolRegistry`, tích hợp sẵn các công cụ: `web_search` (tra cứu web qua Tavily API khi có `TAVILY_API_KEY`), `type_text` (gõ văn bản tại vị trí con trỏ khi người dùng yêu cầu), và `set_avatar_state` (điều khiển biểu cảm, cử chỉ và `.vrma` clip ở chế độ `NonBlocking` / `Silent`).

---

## 2. Kiến trúc thư mục & Cách thêm Plugin Tool mới

### Cấu trúc `src/`

- `src/main.rs`: Điểm vào ứng dụng, khởi tạo logger (`RUST_LOG`), đọc `AppConfig`, dựng `ToolRegistry` và chạy giao diện thích ứng.
- `src/lib.rs`: Khai báo các module dùng chung của crate.
- `src/config.rs`: Đọc và kiểm tra tính hợp lệ của toàn bộ biến cấu hình từ `.env` / môi trường.
- `src/tavily.rs`: HTTP client gọi Tavily Search API.
- `src/avatar/`: Hệ thống avatar 2D/3D và hoạt ảnh gồm 12 module:
  - `mod.rs`: Export các kiểu dùng chung và `AvatarBackend` (`TwoD` / `ThreeDVrm`).
  - `catalog.rs`: Đọc `GEHIHI_AVATAR_DIR`, `GEHIHI_AVATAR_MODEL`, tự động tạo thư mục `avatars/` và chọn model lúc khởi động.
  - `humanoid.rs`: Chuẩn hóa 55 xương `HumanoidBone`, 18 `ExpressionKey` (gồm `BlinkLeft`/`BlinkRight`), hiệu chuẩn T-pose `RigCalibration` và `NormalizedPose`.
  - `hands.rs`: Mô hình ngón tay `FingerPose` / `ThumbPose` và 10 preset `HandPose` giải phẫu học.
  - `gestures.rs`: Bộ sinh 15 cử chỉ procedural chi tiết cho đầu, thân, tay và ngón tay.
  - `pose_engine.rs`: `VrmPoseEngine` 6 tầng phối trộn dáng đứng tự nhiên, hoạt ảnh `.vrma`, ngôn ngữ cơ thể, cử chỉ crossfade, ánh mắt và lip-sync.
  - `spring.rs`: Mô phỏng vật lý `SpringBoneSystem` / `SpringBoneRuntime` có va chạm Sphere & Capsule colliders.
  - `vrma.rs`: Bộ giải mã & retarget hoạt ảnh VRM Animation 1.0 (`.vrma`) với nội suy `STEP` / `LINEAR` / `CUBICSPLINE` và `VrmaLibrary`.
  - `vrm.rs`: Giải mã glTF/VRM 0.0 & 1.0, `SparseMorphTarget`, skinning, camera framing và dữ liệu render GPU.
  - `state.rs`: `AvatarAnimator`, 10 `AvatarEmotion`, 15 `AvatarGesture` (`+ None`), crossfade 2 khe, chớp mắt và lò xo ánh mắt.
  - `lipsync.rs`: Phân tích năng lượng giọng nói thành 5 nguyên âm (`aa`, `ih`, `ou`, `ee`, `oh`) và độ mở miệng.
  - `pack2d.rs`: Nạp và hiển thị Custom Layered 2D PNG Pack (`avatar.json`).
- `src/cursor/`: Theo dõi vị trí con trỏ chuột toàn màn hình (`mod.rs`, `linux.rs` cho Hyprland/X11/Wayland-PipeWire, `windows.rs` dùng `GetCursorPos`).
- `src/typing/`: Tự động hóa gõ văn bản an toàn vào hệ điều hành (`mod.rs` kiểm tra ký tự in được, `wayland.rs` và `windows.rs` dán văn bản tại vị trí con trỏ).
- `src/tools/`: Hệ thống plugin tool (`mod.rs` chứa `Tool` trait + `ToolRegistry`; `web_search.rs`, `avatar_state.rs`, `type_text.rs`).
- `src/audio/`: Thu/phát âm thanh `cpal` (`engine.rs`), DSP AEC3/NS/AGC2 với `sonora` (`dsp.rs`), `EchoGuard` (`echo_guard.rs`), và biến đổi giọng nói (`voice_fx.rs`).
- `src/gemini/`: Giao thức `BidiGenerateContent` (`protocol.rs`) và WebSocket client (`client.rs`) kết nối Gemini 4 Live.
- `src/session/`: Điều phối vòng đời phiên thoại (`runner.rs`), prompt hệ thống & lời chào theo khung giờ (`prompt.rs`), trạng thái phiên & UI (`state.rs`, `ui_state.rs`).
- `src/screen/`: Chụp màn hình đa nền tảng (`linux_wayland.rs`, `linux_x11.rs`, `windows.rs`), nén/lọc khung hình (`frame.rs`), và lưu trữ `restore_token` (`token_store.rs`).
- `src/ui/`: Giao diện `wgpu` + `egui` (`shell.rs`, `winit_window.rs`, `wayland_layer.rs`, `app_state.rs`, `controller.rs`, `renderer.rs`, `hud.rs`, `gpu.rs`, `theme.rs`).

### Hướng dẫn 2 bước thêm Plugin Tool mới

1. **Tạo file tool mới tại `src/tools/<ten_tool>.rs`** và implement `trait Tool` (khai báo `name()`, `declaration()`, tùy chọn `system_instruction()`, `busy_status_text()`, `error_notice_text()`, `non_blocking_scheduling()`, `reports_busy_activity()`, và hàm `execute()`). Khai báo `pub mod <ten_tool>;` trong `src/tools/mod.rs`.
2. **Đăng ký 1 dòng trong `ToolRegistry::from_config`** (`src/tools/mod.rs`):
   ```rust
   registry.register(MyNewTool::new(/* ... */))?;
   ```
   Không cần chỉnh sửa vòng lặp `session` hay mã nguồn `ui` — hệ thống tự động gửi `FunctionDeclaration`, gộp `system_instruction`, hiển thị trạng thái bận và điều phối lời gọi hàm từ Gemini.

---

## 3. Yêu cầu hệ thống

### Linux (Ubuntu/Debian, Arch/CachyOS, Fedora)

Cần cài đặt Rust toolchain cùng các thư viện phát triển cho PipeWire, ALSA, D-Bus, Wayland, X11 và bộ công cụ `clang` / `lld` / `llvm` (phục vụ `pipewire-sys`/`bindgen`, `sonora` và cross-compile Windows):

- **Ubuntu / Debian:**
  ```bash
  sudo apt update && sudo apt install -y \
    build-essential pkg-config clang libclang-dev lld llvm \
    libasound2-dev libpipewire-0.3-dev libdbus-1-dev \
    libwayland-dev libxkbcommon-dev libx11-dev libxcb1-dev
  ```
- **Arch / CachyOS:**
  ```bash
  sudo pacman -S --needed base-devel pkgconf clang lld llvm \
    pipewire alsa-lib dbus wayland libxkbcommon libx11 libxcb
  ```
- **Fedora:**
  ```bash
  sudo dnf install -y gcc gcc-c++ pkgconf-pkg-config clang clang-devel lld llvm \
    alsa-lib-devel pipewire-devel dbus-devel wayland-devel libxkbcommon-devel libX11-devel libxcb-devel
  ```

### Windows (nếu build trực tiếp trên Windows)

- Cài đặt **Rust** (`rustup`) với toolchain `x86_64-pc-windows-msvc`.
- Cài đặt **Visual Studio Build Tools** (chọn workload *Desktop development with C++* và Windows SDK).

---

## 4. Cấu hình `.env` đầy đủ

Sao chép `.env.example` thành `.env` và điền thông tin phù hợp:

```bash
cp .env.example .env
```

Bảng tổng hợp toàn bộ biến môi trường được hỗ trợ trong `src/config.rs`, `src/avatar/catalog.rs`, `src/audio/voice_fx.rs`, `src/ui/shell.rs`, `src/ui/winit_window.rs`, `src/ui/gpu.rs`, `src/ui/renderer.rs` và `src/main.rs`:

| Biến | Bắt buộc | Mặc định | Mô tả |
| :--- | :---: | :--- | :--- |
| `GEMINI_API_KEY` | Có | — | API key Google Gemini. |
| `GEMINI_MODEL` | Có | — | Tên model Gemini Live (ví dụ `gemini-4-live`). |
| `GEMINI_VOICE` | Có | — | Tên giọng đọc (ví dụ `Aoede` hoặc custom `voice_...`). |
| `GEMINI_WS_URL` | Không | `wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent` | WebSocket endpoint của Gemini Live. |
| `GEMINI_LANGUAGE_CODE` | Không | *(trống)* | Mã ngôn ngữ gợi ý cho phiên (ví dụ `vi-VN`). |
| `GEMINI_THINKING_LEVEL` | Không | *(trống)* | Mức độ suy luận: `minimal`, `low`, `medium`, hoặc `high`. |
| `GEMINI_PROACTIVE_VIDEO` | Không | `true` | Cho phép xử lý video chủ động (`true`/`false`/`1`/`0`/`yes`/`no`/`on`/`off`). |
| `GEMINI_SESSION_RESUMPTION` | Không | `true` | Bật tự động nối lại phiên khi rớt kết nối (`true`/`false`). |
| `GEMINI_GREET_ON_CONNECT` | Không | `true` | AI chủ động chào hỏi theo khung giờ khi mới kết nối (`true`/`false`). |
| `TAVILY_API_KEY` | Không | *(trống)* | API key Tavily; khi cấu hình sẽ tự động kích hoạt tool `web_search`. |
| `TAVILY_API_URL` | Không | `https://api.tavily.com/search` | Endpoint của Tavily Search API. |
| `GEHIHI_WINDOW_MODE` | Không | `auto` | Chế độ cửa sổ: `auto` (tự động), `standard` / `window` (cửa sổ chuẩn `AlwaysOnTop`), hoặc `layershell` / `layer` (ưu tiên `wlr-layer-shell` trên Wayland). |
| `GEHIHI_HIDE_FROM_CAPTURE` | Không | `false` | *(Chỉ Windows)* Ẩn cửa sổ trợ lý khỏi ảnh chụp màn hình, quay màn hình và chia sẻ màn hình (`true`/`false`). |
| `GEHIHI_GPU_MODE` | Không | `auto` | Ưu tiên chọn adapter GPU trên `wgpu`: `auto` (ưu tiên GPU rời hoạt động tốt, fallback iGPU), `discrete` (`high`/`dedicated`), hoặc `integrated` (`low`/`igpu`). |
| `GEHIHI_VRM_SSAA` | Không | *(thích ứng)* | Ghi đè siêu lấy mẫu offscreen cho VRM 3D (`1` hoặc `2`). Mặc định thích ứng tự động: `2×` SSAA khi cửa sổ nhỏ DPI thấp, `1×` sắc nét khi HiDPI `>= 1.5` hoặc kích thước cạnh `>= 900 px`. |
| `GEHIHI_AVATAR_DIR` | Không | `<app_dir>/avatars` | Thư mục chứa các model `.vrm` (3D), thư mục pack 2D (chứa `avatar.json`) và thư mục con `animations/` (`.vrma`); tự động tạo nếu chưa có. |
| `GEHIHI_AVATAR_MODEL` | Tùy số lượng | *(trống)* | Tên model mặc định (tên hiển thị, tên file `.vrm` hoặc tên thư mục pack 2D). Tự chọn nếu chỉ có 1 model; bắt buộc nếu có từ 2 model trở lên. |
| `GEHIHI_VOICE_FX_PRESET` | Không | `off` | Preset biến đổi giọng anime thời gian thực (`off`, `anime_soft`, `anime_cute`, `anime_bright`, `custom`). |
| `GEHIHI_VOICE_PITCH_SEMITONES` | Không | `0.0` | Dịch cao độ giọng theo nửa cung (`-12.0` .. `12.0`), không làm thay đổi tốc độ nói. |
| `GEHIHI_VOICE_FORMANT_BRIGHTNESS` | Không | `0.0` | Tăng/giảm độ sáng và độ trong trẻo của giọng (`-1.0` .. `1.0`). |
| `GEHIHI_VOICE_CHEST_CUT_DB` | Không | `0.0` | Cắt/tăng dải trầm giọng ngực ở ~180 Hz theo dB (`-12.0` .. `6.0`). |
| `RUST_LOG` | Không | `info,gehihi_talking_desktop_wibu=debug` | Bộ lọc mức log cho `tracing-subscriber`. |

### Biến đổi giọng nói Anime thời gian thực (Voice FX)

Ứng dụng tích hợp bộ xử lý DSP thuần Rust (`src/audio/voice_fx.rs`) gồm **WSOLA pitch-shifting** (giữ nguyên tốc độ nói 1:1), **Catmull-Rom cubic resampling**, **RBJ Biquad EQ 3 băng tần**, và **soft limiter** ngay trên luồng phát 24 kHz (tương thích hoàn toàn với AEC3 và lip-sync).

- **Bật nhanh bằng preset trong `.env`:**
  - `GEHIHI_VOICE_FX_PRESET=anime_soft`: Nhẹ nhàng, tự nhiên (`+1.8` semitones, brightness `0.25`, chest cut `-3.0 dB`).
  - `GEHIHI_VOICE_FX_PRESET=anime_cute`: Ngọt ngào, dễ thương (`+2.8` semitones, brightness `0.45`, chest cut `-5.0 dB`).
  - `GEHIHI_VOICE_FX_PRESET=anime_bright`: Sáng, năng động (`+3.6` semitones, brightness `0.65`, chest cut `-6.5 dB`).
- **Tùy chỉnh chi tiết:** Dùng `GEHIHI_VOICE_FX_PRESET=custom` (hoặc đặt trực tiếp bất kỳ biến `GEHIHI_VOICE_PITCH_SEMITONES`, `GEHIHI_VOICE_FORMANT_BRIGHTNESS`, `GEHIHI_VOICE_CHEST_CUT_DB` nào). Đặt `GEHIHI_VOICE_FX_PRESET=off` để tắt hoàn toàn.

---

## 5. Nhân vật 2D / 3D & Hệ thống Hoạt ảnh VRM / VRMA

Ứng dụng hiển thị trợ lý dưới dạng nhân vật nổi trong suốt kích thước cơ sở `260×320` (phóng/thu linh hoạt `0.5x`, `1x`, `1.3x`, `1.6x`, `2x`) từ thư mục `avatars/` nằm cùng cấp với tệp chạy ứng dụng (tự động tạo thư mục này khi khởi động nếu chưa có):

- **Định dạng được hỗ trợ:**
  1. **3D VRM 0.0 / 1.0 (`.vrm`):** Nạp trực tiếp file `.vrm` xuất từ VRoid Studio / VRoid Hub bằng bộ giải mã glTF/VRM & shader `wgpu` MToon thuần Rust.
  2. **Custom Layered 2D PNG Pack:** Một thư mục chứa `avatar.json` và các lớp ảnh PNG trong suốt (đầu, thân, mắt, miệng, tóc...). Xem hướng dẫn chi tiết đầy đủ tại [docs/CUSTOM_2D_PACK_GUIDE.md](docs/CUSTOM_2D_PACK_GUIDE.md). Ví dụ `avatar.json` tối giản:
     ```json
     {
       "version": 1,
       "name": "Mika 2D",
       "canvas_width": 512,
       "canvas_height": 512,
       "layers": [
         { "id": "body", "file": "body.png", "role": "body", "z_index": 1 },
         { "id": "head", "file": "head.png", "role": "head", "z_index": 2 },
         { "id": "mouth_closed", "file": "mouth_closed.png", "role": "mouth", "mouth_shape": "closed", "z_index": 3 },
         { "id": "mouth_aa", "file": "mouth_aa.png", "role": "mouth", "mouth_shape": "aa", "z_index": 3 }
       ]
     }
     ```

- **Quy tắc chọn và nạp model khi khởi động:**
  - **Tự động tạo `<app_dir>/avatars`:** Khi mở app, hệ thống tự tạo thư mục `avatars/` cùng cấp tệp thực thi (hoặc thư mục chỉ định bởi `GEHIHI_AVATAR_DIR`) nếu chưa tồn tại.
  - **Chỉ có 1 model trong thư mục:** App tự động chọn và nạp ngay model đó mà không cần cấu hình thêm.
  - **Có từ 2 model trở lên (hoặc muốn chỉ định rõ):** Bắt buộc đặt `GEHIHI_AVATAR_MODEL=<tên_model>` trong `.env` (khớp tên hiển thị, tên file `.vrm` có/không có đuôi, hoặc tên thư mục pack 2D). Nếu thiếu hoặc nhập sai tên, app sẽ hiển thị thông báo hướng dẫn chi tiết.

- **Theo dõi ánh mắt toàn màn hình (Global Cursor Eye-Tracking):**
  - Nhân vật tự động liếc mắt và xoay nhẹ đầu theo vị trí con trỏ chuột toàn hệ thống trên **Windows** (`GetCursorPos`), **Linux Hyprland / X11**, và **Wayland** (`PipeWire` `MetaCursor`).

### Kiến trúc Hoạt ảnh Đa Tầng & 55 Xương Humanoid

- Tự động hiệu chuẩn T-pose 1 lần khi nạp model (`RigCalibration`) để đồng nhất trục tọa độ giữa VRM 0.0 và VRM 1.0; hỗ trợ đầy đủ **55 xương `HumanoidBone`** (gồm toàn bộ **30 xương ngón tay** và `Jaw`) cùng **18 biểu cảm `ExpressionKey`** (bao gồm `BlinkLeft` / `BlinkRight`).
- **Tư thế mặc định thả lỏng tự nhiên:** Thay thế dáng A-pose cứng bằng tư thế contrapposto nhẹ ở hông và gối, vai/khuỷu tay cong mềm, và **30 ngón tay** mở tự nhiên thông qua **10 preset `HandPose`** giải phẫu học.
- **Đứng chờ sống động & Ngôn ngữ cơ thể:** Hô hấp trễ pha đa khớp kết hợp đổi trọng tâm nhẹ khi đứng chờ; tự động chuyển ngôn ngữ cơ thể mượt mà theo trạng thái (`Listening`, `Thinking`, `Speaking` với cử chỉ tay bất đối xứng đồng bộ năng lượng giọng nói) và **10 cảm xúc**:
  - `neutral`, `happy`, `excited`, `thinking`, `confused`, `surprised`, `concerned`, `sad`, `playful`, `focused`.

### 15 Cử chỉ Chi tiết & Crossfade 2 Khe

- Hỗ trợ **15 cử chỉ** toàn thân và bàn tay:
  - `nod`, `shake_head`, `tilt_head`, `wave`, `shrug`, `bow`, `cheer`, `think`, `point`, `clap`, `stretch`, `shy`, `peace`, `salute`, `thumbs_up`.
- Hệ thống chuyển tiếp **crossfade 2 khe (`0.22s`)** giúp chuyển mượt giữa các cử chỉ mà không giật khựng khi ngắt giữa chừng; được AI chủ động kích hoạt tự nhiên qua tool `set_avatar_state` ở chế độ `NonBlocking` / `Silent` (không ngắt lời nói).

### Vật lý SpringBone có Va chạm (Colliders)

- Hỗ trợ đầy đủ **Sphere** và **Capsule** colliders, bán kính `hitRadius`, không gian `center` node, truyền lực trực tiếp theo chuỗi cha-con và sub-stepping cố định `1/60s` trên cả VRM 0.0 và VRM 1.0 — giúp tóc, tai, phụ kiện và quần áo chuyển động tự nhiên, hạn chế xuyên thân.

### Hỗ trợ Nạp File Hoạt ảnh Ngoài `.vrma` (VRM Animation 1.0)

- Hệ thống tự động tạo và quét thư mục `<avatar_dir>/animations/` (mặc định `avatars/animations/`) khi khởi động.
- Hỗ trợ đầy đủ 3 chế độ nội suy glTF 2.0 (`STEP`, `LINEAR`, `CUBICSPLINE`), retarget góc xoay chuẩn hóa sang bộ xương model đích, co giãn dịch chuyển hông theo tỷ lệ chiều cao nhân vật và nạp expression tracks.
- **Quy ước đặt tên file `.vrma`** (không phân biệt hoa/thường; khoảng trắng và `-` được chuẩn hóa thành `_`):
  - `idle.vrma`: Tự động thay thế tư thế đứng chờ mặc định (lặp mượt).
  - `<ten_cu_chi>.vrma` (ví dụ `wave.vrma`, `bow.vrma`, `cheer.vrma`): Tự động ưu tiên phát clip `.vrma` thay cho cử chỉ procedural tương ứng.
  - Clip tùy chọn (ví dụ `dance.vrma`): AI có thể gọi phát trực tiếp qua tham số `animation_clip` của tool `set_avatar_state`.
- Trong khi phát `.vrma`, **lip-sync 5 nguyên âm**, **chớp mắt** và **theo dõi ánh mắt theo con trỏ chuột** vẫn hoạt động sống động ở tầng trên cùng.

### Tối ưu Hiệu năng CPU / GPU

- Đánh giá khung xương 1-pass không cấp phát heap trong vòng lặp 60 Hz (`VrmPoseEngine`).
- Nén **`SparseMorphTarget`** chỉ tính toán và upload đúng dải đỉnh biến dạng của từng primitive thay đổi.
- Cache camera uniforms trên GPU, dùng **SSAA thích ứng (`GEHIHI_VRM_SSAA=1|2`)** kết hợp **4× MSAA** và khử các lần chuyển trạng thái pipeline/material thừa trên `wgpu`.

---

## 6. Chạy phát triển & Kiểm thử

```bash
cp .env.example .env
cargo run
```

Chạy kiểm tra mã nguồn và unit test:

```bash
cargo check --all-targets
cargo clippy --all-targets
cargo test
```

---

## 7. Build 1 file thực thi tối ưu (trực tiếp trên Linux)

`Cargo.toml` đã cấu hình sẵn `[profile.release]` (`opt-level = 3`, `lto = "fat"`, `codegen-units = 1`, `panic = "abort"`, `strip = "symbols"`).

### Cho Linux (1 file binary)

```bash
cargo build --release --locked
```

- File đầu ra: `target/release/gehihi-talking-desktop-wibu`
- **Cách chạy:** Đặt file `.env` cùng thư mục (hoặc tại thư mục làm việc hiện tại) rồi chạy:
  ```bash
  ./gehihi-talking-desktop-wibu
  ```
- **Lưu ý:** Bản binary Linux vẫn liên kết động với các thư viện hệ thống chuẩn có sẵn trên desktop Linux như `pipewire`, `alsa`, `wayland`, `glibc`.

### Cross-compile từ Linux sang Windows (1 file `.exe` độc lập)

Tạo ra 1 file `.exe` duy nhất liên kết tĩnh CRT (không cần cài VC++ Redistributable hay kèm DLL MinGW), đồng thời tự động ẩn cửa sổ console đen ở bản release.

1. **Cài đặt 1 lần trên Linux** (đã cài `clang`, `lld`, `llvm` ở mục Yêu cầu hệ thống):
   ```bash
   rustup target add x86_64-pc-windows-msvc
   cargo install --locked cargo-xwin
   ```
2. **Build 1 file `.exe` tối ưu:**
   ```bash
   RUSTFLAGS="-C target-feature=+crt-static" cargo xwin build --release --locked --target x86_64-pc-windows-msvc
   ```
3. **File đầu ra:** `target/x86_64-pc-windows-msvc/release/gehihi-talking-desktop-wibu.exe`
   - Chỉ cần copy đúng file `.exe` này kèm file `.env` đặt cùng thư mục trên máy Windows là mở chạy ngay, không hiện cửa sổ đen console.

---

## 8. Lưu ý vận hành & Xử lý sự cố thường gặp

- **Cấp quyền chia sẻ màn hình 1 lần trên Wayland (`restore_token`):**
  - Khi bấm **"Bắt đầu"** lần đầu trên Wayland, hệ thống mở hộp thoại `xdg-desktop-portal` để bạn chọn màn hình/cửa sổ. Thẻ trợ lý đặt ở `Layer::Top` để hộp thoại cấp quyền luôn hiển thị rõ ràng phía trên.
  - Token khôi phục được lưu tự động (quyền `0600`) tại:
    - `$XDG_STATE_HOME/gehihi-talking-desktop-wibu/wayland_restore_token` (nếu có `XDG_STATE_HOME`), hoặc
    - `~/.local/state/gehihi-talking-desktop-wibu/wayland_restore_token`
  - **Muốn chọn lại màn hình khác:** Chỉ cần xóa file `wayland_restore_token` trên rồi bấm **"Bắt đầu"** lại.
- **Chế độ cửa sổ trên các môi trường desktop:**
  - Trên **KDE Plasma, Hyprland, Sway, COSMIC, River, LabWC...** hỗ trợ `zwlr_layer_shell_v1`, ứng dụng chạy dạng lớp phủ nổi kèm nút **`Góc`**, nút đổi tỷ lệ (`1x`...) và **`×`**.
  - Trên **GNOME Wayland, X11, hoặc Windows**, ứng dụng tự động dùng cửa sổ `winit` chuẩn luôn nổi (`AlwaysOnTop`).
  - Nếu gặp vấn đề hiển thị hoặc muốn ép dùng cửa sổ chuẩn trên Wayland, hãy đặt `GEHIHI_WINDOW_MODE=standard` trong `.env`.
- **Tối ưu GPU / hiệu năng hiển thị 3D VRM:**
  - Trên máy có GPU yếu hoặc laptop dùng iGPU muốn giảm tải render, đặt `GEHIHI_VRM_SSAA=1` trong `.env` (hoặc chọn `GEHIHI_GPU_MODE=discrete` / `integrated` để ép loại GPU sử dụng).
- **Nạp hoạt ảnh `.vrma` không có tác dụng:**
  - Kiểm tra lại file `.vrma` đã đặt đúng trong thư mục `<avatar_dir>/animations/` (mặc định `avatars/animations/`) và tên file khớp quy ước (`idle.vrma`, `<ten_cu_chi>.vrma`, hoặc tên truyền vào `animation_clip` — hệ thống tự bỏ qua hoa/thường và đổi khoảng trắng/`-` thành `_`).
