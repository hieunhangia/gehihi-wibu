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
- **Hệ thống hoạt ảnh 3D VRM 0.0 / 1.0 & `.vrma` (100% VRMA-driven):**
  - Cơ thể nhân vật 3D được điều khiển hoàn toàn từ hoạt ảnh **`.vrma`** (VRM Animation 1.0) qua bộ retarget chuẩn hóa **55 xương** (gồm 30 xương ngón tay & `Jaw`): **bắt buộc có `idle.vrma`**, hỗ trợ tùy chọn vòng lặp trạng thái (`listening.vrma`, `thinking.vrma`, `speaking.vrma`) và tự động nhận diện mọi clip hành động `.vrma` để Gemini Live chủ động kích hoạt.
  - Kết hợp tầng phản xạ thời gian thực (ánh mắt & đầu/cổ dõi theo con trỏ chuột, chớp mắt, lip-sync 5 nguyên âm + `Jaw`, **10 cảm xúc khuôn mặt**, cử chỉ đầu) và vật lý **SpringBone có va chạm** (Sphere & Capsule colliders).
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
- `src/avatar/`: Hệ thống avatar 2D/3D và hoạt ảnh gồm 10 module:
  - `mod.rs`: Export các kiểu dùng chung và `AvatarBackend` (`TwoD` / `ThreeDVrm`).
  - `catalog.rs`: Đọc `GEHIHI_AVATAR_DIR`, `GEHIHI_AVATAR_MODEL`, tự động tạo thư mục `avatars/`, chọn model lúc khởi động và định dạng thông báo lỗi tiếng Việt (bao gồm lỗi thiếu `idle.vrma`).
  - `humanoid.rs`: Chuẩn hóa 55 xương `HumanoidBone`, 18 `ExpressionKey` (gồm `BlinkLeft`/`BlinkRight`), hiệu chuẩn T-pose `RigCalibration` và `NormalizedPose`.
  - `pose_engine.rs`: `VrmPoseEngine` kiến trúc **2 tầng** — Tầng 1: 100% VRMA cho cơ thể + `GEHIHI_VRM_ARM_CLEARANCE`; Tầng 2: ánh mắt, đầu/cổ, chớp mắt, lip-sync 5 nguyên âm + `Jaw` và 10 cảm xúc thời gian thực.
  - `spring.rs`: Mô phỏng vật lý `SpringBoneSystem` / `SpringBoneRuntime` có va chạm Sphere & Capsule colliders.
  - `vrma.rs`: Bộ giải mã & retarget hoạt ảnh VRM Animation 1.0 (`.vrma`) với nội suy `STEP` / `LINEAR` / `CUBICSPLINE`, `REQUIRED_IDLE_CLIP`, `RESERVED_LOOP_CLIPS`, `VrmaLibrary` và quét động danh sách clip hành động.
  - `vrm.rs`: Giải mã glTF/VRM 0.0 & 1.0, `SparseMorphTarget`, skinning, camera framing và dữ liệu render GPU.
  - `state.rs`: `AvatarAnimator`, 10 `AvatarEmotion`, 6 biến thể `AvatarGesture` (`none`, `nod`, `shake_head`, `tilt_head`, `wave`, `shrug`), crossfade cử chỉ, chớp mắt và lò xo ánh mắt.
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

Bảng tổng hợp toàn bộ biến môi trường được hỗ trợ trong `src/config.rs`, `src/avatar/catalog.rs`, `src/avatar/pose_engine.rs`, `src/audio/voice_fx.rs`, `src/ui/shell.rs`, `src/ui/winit_window.rs`, `src/ui/gpu.rs`, `src/ui/renderer.rs` và `src/main.rs`:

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
| `GEHIHI_VRM_ARM_CLEARANCE` | Không | `0.0` | Góc mở rộng vai ra ngoài cộng thêm theo độ (`0.0` .. `30.0`) lên lớp `.vrma` để hạn chế tay chạm vào váy xòe hoặc tay áo rộng trên một số model VRM. |
| `GEHIHI_AVATAR_DIR` | Không | `<app_dir>/avatars` | Thư mục chứa các model `.vrm` (3D), thư mục pack 2D (chứa `avatar.json`) và thư mục con `animations/` (`.vrma`); tự động tạo nếu chưa có. **Lưu ý:** Khi dùng model 3D `.vrm`, thư mục `animations/` bắt buộc phải có `idle.vrma`. |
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

### Yêu cầu bắt buộc đối với model 3D VRM (`avatars/animations/idle.vrma`)

- Khi sử dụng model **3D `.vrm`**, thư mục `<avatar_dir>/animations/` (mặc định `avatars/animations/`, tự động tạo khi khởi động) **bắt buộc phải có tệp `idle.vrma`** hợp lệ chuẩn VRM Animation 1.0 (`VRMC_vrm_animation`).
- Nếu thiếu hoặc tệp `idle.vrma` bị hỏng, ứng dụng sẽ **không nạp model 3D VRM** và hiển thị thông báo lỗi tiếng Việt chỉ rõ đường dẫn thư mục `animations/` cần đặt tệp. *(Pack 2D PNG không yêu cầu file `.vrma`.)*
- Cấu trúc thư mục mẫu:
  ```text
  avatars/
  ├── MyAvatar.vrm
  └── animations/
      ├── idle.vrma          # BẮT BUỘC cho model 3D VRM (dáng đứng chờ lặp mượt)
      ├── listening.vrma     # Tùy chọn: vòng lặp khi đang nghe
      ├── thinking.vrma      # Tùy chọn: vòng lặp khi đang suy nghĩ / chạy tool
      ├── speaking.vrma      # Tùy chọn: vòng lặp khi đang nói chuyện
      ├── wave.vrma          # Tùy chọn: hành động 1 lần (AI tự nhận diện qua tên file)
      └── bow.vrma           # Tùy chọn: thêm bất kỳ file .vrma nào, AI tự thấy khi khởi động
  ```

### Kiến trúc 2 Tầng (100% VRMA Cơ thể + Phản xạ Thời gian thực)

- **Tầng 1 (Cơ thể hoàn toàn từ `.vrma`):**
  - Tự động hiệu chuẩn T-pose 1 lần khi nạp model (`RigCalibration`) để đồng nhất trục tọa độ giữa VRM 0.0 và VRM 1.0; chuẩn hóa **55 xương `HumanoidBone`** (gồm toàn bộ **30 xương ngón tay** và `Jaw`) cùng **18 biểu cảm `ExpressionKey`** (gồm `BlinkLeft` / `BlinkRight`).
  - Hỗ trợ đầy đủ 3 chế độ nội suy glTF 2.0 (`STEP`, `LINEAR`, `CUBICSPLINE`), retarget góc xoay sang bộ xương model đích, co giãn dịch chuyển hông theo tỷ lệ chiều cao nhân vật và nạp expression tracks từ `.vrma`.
  - Chuyển tiếp crossfade mượt **`0.30s`** giữa các vòng lặp trạng thái (`idle` / `listening` / `thinking` / `speaking`, tự động giữ `idle.vrma` nếu thiếu clip trạng thái tùy chọn), và crossfade **`0.18s`** fade-in / **`0.22s`** fade-out khi phát clip hành động 1 lần.
  - Hỗ trợ biến môi trường `GEHIHI_VRM_ARM_CLEARANCE` (`0.0` .. `30.0` độ, mặc định `0.0`) để nới nhẹ góc mở vai ra ngoài nếu trang phục hoặc tay áo quá rộng.
- **Tầng 2 (Phản xạ thời gian thực):**
  - Luôn hoạt động sống động trên mọi clip `.vrma`: ánh mắt & xoay nhẹ đầu/cổ dõi theo con trỏ chuột toàn màn hình, chớp mắt tự động, lip-sync 5 nguyên âm (`aa`, `ih`, `ou`, `ee`, `oh`) + xương `Jaw`.
  - Hỗ trợ **10 cảm xúc khuôn mặt**: `neutral`, `happy`, `excited`, `thinking`, `confused`, `surprised`, `concerned`, `sad`, `playful`, `focused`.
  - Hỗ trợ **6 biến thể `AvatarGesture`**: `none`, `nod`, `shake_head`, `tilt_head`, `wave`, `shrug` — trong đó các cử chỉ đầu (`nod`, `shake_head`, `tilt_head`) hoạt động cộng thêm trên cả 3D & 2D; `wave` và `shrug` điều khiển lớp 2D hoặc tự động kích hoạt `wave.vrma` / `shrug.vrma` trên 3D nếu có trong thư mục `animations/`.
  - **Vật lý SpringBone có va chạm:** Hỗ trợ đầy đủ **Sphere** và **Capsule** colliders, bán kính `hitRadius`, không gian `center` node, truyền lực trực tiếp theo chuỗi cha-con và sub-stepping cố định `1/60s` trên cả VRM 0.0 và VRM 1.0 — giúp tóc, tai, phụ kiện và quần áo chuyển động tự nhiên, hạn chế xuyên thân.

### Tự động nhận diện clip `.vrma` cho Gemini Live (`set_avatar_state`)

- Khi khởi động, ứng dụng tự quét toàn bộ file `.vrma` trong `<avatar_dir>/animations/`, chuẩn hóa tên file (bỏ phân biệt hoa/thường, đổi khoảng trắng và `-` thành `_`), loại trừ 4 clip vòng lặp nền (`idle`, `listening`, `thinking`, `speaking`).
- Danh sách clip hành động còn lại được nạp thẳng vào `enum` của tham số `animation_clip` và `system_instruction` của tool `set_avatar_state` (chế độ `NonBlocking` / `Silent`, không ngắt lời nói).
- Chỉ cần thả thêm file `.vrma` vào thư mục `animations/` rồi khởi động lại là Gemini Live tự biết gọi qua `animation_clip` mà không cần sửa mã nguồn Rust.

### Tối ưu Hiệu năng CPU / GPU

- Đánh giá khung xương 1-pass không cấp phát heap trong vòng lặp 60 Hz (`VrmPoseEngine`).
- Nén **`SparseMorphTarget`** chỉ tính toán và upload đúng dải đỉnh biến dạng bị bẩn (per-span dirty upload) của từng primitive thay đổi.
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
- **Lỗi thiếu `idle.vrma` hoặc nạp hoạt ảnh `.vrma` trên model 3D VRM:**
  - Nếu mở ứng dụng với model `.vrm` và nhận thông báo lỗi thiếu `idle.vrma`, hãy đặt tối thiểu 1 file `idle.vrma` chuẩn VRM Animation 1.0 vào `<avatar_dir>/animations/` (mặc định `avatars/animations/`) rồi mở lại ứng dụng.
  - Nếu tay nhân vật bị chạm nhẹ vào váy xòe hoặc tay áo rộng khi phát clip `.vrma`, hãy tăng dần `GEHIHI_VRM_ARM_CLEARANCE` (ví dụ `5` .. `12` độ) trong `.env`.
  - Khi mới thêm hoặc đổi tên file `.vrma` trong `avatars/animations/`, cần khởi động lại ứng dụng để cả bộ render và tool `set_avatar_state` của AI nhận danh sách clip mới.
