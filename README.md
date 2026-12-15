# gehihi-talking-desktop-wibu

Trợ lý màn hình tiếng Việt viết bằng **Rust (edition 2024)**, kết nối trực tiếp với **Gemini 4 Live** (`BidiGenerateContent`) qua giọng nói hai chiều, chia sẻ màn hình theo thời gian thực và khử tiếng vọng thuần Rust, hiển thị trong giao diện sáng gọn nhẹ, dễ dùng.

---

## 1. Tính năng chính

- **Giao tiếp giọng nói 2 chiều thời gian thực (Gemini 4 Live):**
  - Thu âm micro và phát âm thanh phản hồi độ trễ thấp, hỗ trợ ngắt lời tự nhiên (barge-in).
  - **Chủ động chào hỏi theo khung giờ** ngay khi kết nối thành công lần đầu (và không chào lặp khi tự nối lại phiên qua Session Resumption).
- **Chia sẻ toàn màn hình trực tiếp:**
  - Gửi khung hình ~1 FPS định dạng JPEG (kích thước tối đa `1024 px`), tự động lọc khung hình tĩnh để tiết kiệm băng thông.
  - Hỗ trợ native trên **Linux Wayland** (`xdg-desktop-portal` + `PipeWire`, tự động lưu và xoay vòng `restore_token` để chỉ cần cấp quyền 1 lần), **Linux X11** (`x11rb`), và **Windows** (`xcap`).
- **Xử lý âm thanh chuyên sâu thuần Rust:**
  - Khử tiếng vọng WebRTC **AEC3 + lọc nhiễu NS + cân bằng âm lượng AGC2** qua `sonora` kết hợp `cpal` và `EchoGuard`, cho phép dùng loa ngoài mà không bị vọng tiếng và vẫn ngắt lời tự nhiên.
- **Giao diện sáng gọn nhẹ & trực quan:**
  - Cửa sổ kích thước `340×240` phong cách *Warm Porcelain* (`iced 0.14`), chữ to rõ, độ tương phản cao phù hợp cả người lớn tuổi.
  - Hiển thị chính xác từng trạng thái của trợ lý: *Đang kết nối*, *Đang nghe và xem màn hình*, *Trợ lý đang suy nghĩ*, *Đang tra cứu thông tin*, *Trợ lý đang trả lời*, *Đang giữ kết nối*, *Micro đang tắt*...
- **Thích ứng luôn nổi (`Always-on-Top`) trên mọi môi trường:**
  - **Windows:** Cửa sổ chuẩn luôn nổi trên cùng (`AlwaysOnTop`), bản release ẩn cửa sổ console đen.
  - **Linux Wayland có `zwlr_layer_shell_v1` (KDE Plasma, Hyprland, Sway, COSMIC, River, LabWC...):** Tự động dùng `iced_exwlshell` (`wlr-layer-shell`, `Layer::Top`), tích hợp sẵn nút **`Góc`** (chuyển qua lại 4 góc màn hình) và nút **`×`** (đóng).
  - **Linux GNOME Wayland & X11 (hoặc khi đặt `GEHIHI_WINDOW_MODE=standard`):** Tự động fallback về cửa sổ chuẩn luôn nổi mà không báo lỗi.
- **Kiến trúc Plugin Tool mở rộng sạch sẽ:**
  - Chuẩn hóa qua `Tool` trait và `ToolRegistry`, tích hợp sẵn công cụ `web_search` qua Tavily API.

---

## 2. Kiến trúc thư mục & Cách thêm Plugin Tool mới

### Cấu trúc `src/`

- `src/main.rs`: Điểm vào ứng dụng, khởi tạo logger (`RUST_LOG`), đọc `AppConfig`, dựng `ToolRegistry` và chạy giao diện thích ứng.
- `src/config.rs`: Đọc và kiểm tra tính hợp lệ của toàn bộ biến cấu hình từ `.env` / môi trường.
- `src/gemini/`: Giao thức `BidiGenerateContent` (`protocol.rs`) và WebSocket client (`client.rs`) kết nối Gemini 4 Live.
- `src/tools/`: Hệ thống plugin tool (`mod.rs` chứa `Tool` trait + `ToolRegistry`; `web_search.rs` là tool tra cứu web).
- `src/tavily.rs`: HTTP client gọi Tavily Search API.
- `src/session/`: Điều phối vòng đời phiên thoại (`runner.rs`), prompt hệ thống & lời chào theo khung giờ (`prompt.rs`), trạng thái phiên & UI (`state.rs`, `ui_state.rs`).
- `src/audio/`: Thu/phát âm thanh `cpal` (`engine.rs`), DSP AEC3/NS/AGC2 với `sonora` (`dsp.rs`), và `EchoGuard` (`echo_guard.rs`).
- `src/screen/`: Chụp màn hình đa nền tảng (`linux_wayland.rs`, `linux_x11.rs`, `windows.rs`), nén/lọc khung hình (`frame.rs`), và lưu trữ `restore_token` (`token_store.rs`).
- `src/ui/`: Giao diện `iced 0.14` (`app.rs`, `wayland_layer.rs`, `shell.rs`, `controller.rs`, `theme.rs`, `icons.rs`).

### Hướng dẫn 2 bước thêm Plugin Tool mới

1. **Tạo file tool mới tại `src/tools/<ten_tool>.rs`** và implement `trait Tool` (khai báo `name()`, `declaration()`, tùy chọn `system_instruction()`, `busy_status_text()`, `error_notice_text()`, và hàm `execute()`). Khai báo `pub mod <ten_tool>;` trong `src/tools/mod.rs`.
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

Bảng tổng hợp toàn bộ biến môi trường được hỗ trợ trong `src/config.rs`, `src/ui/shell.rs` và `src/main.rs`:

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
| `GEHIHI_WINDOW_MODE` | Không | `auto` | Chế độ cửa sổ: `auto` (tự động), `standard` (cửa sổ chuẩn `AlwaysOnTop`), hoặc `layershell` (ưu tiên `wlr-layer-shell` trên Wayland). |
| `GEHIHI_HIDE_FROM_CAPTURE` | Không | `false` | *(Chỉ Windows)* Ẩn cửa sổ trợ lý khỏi ảnh chụp màn hình, quay màn hình và chia sẻ màn hình (`true`/`false`). |
| `GEHIHI_AVATAR_DIR` | Không | `<app_dir>/avatars` | Thư mục chứa các model `.vrm` (3D) và thư mục pack 2D (chứa `avatar.json`); tự động tạo nếu chưa có. |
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

## 5. Nhân vật 2D / 3D (Avatar Overlay)

Ứng dụng hiển thị trợ lý dưới dạng nhân vật nổi trong suốt kích thước `260×320` từ thư mục `avatars/` nằm cùng cấp với tệp chạy ứng dụng (tự động tạo thư mục này khi khởi động nếu chưa có):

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
  - **Kéo thả trực tiếp (Drag & Drop):** Có thể kéo thả một file `.vrm`, thư mục pack 2D, hoặc file `avatar.json` trực tiếp vào cửa sổ nhân vật để nạp bất đồng bộ ngay lập tức.

- **Theo dõi ánh mắt toàn màn hình (Global Cursor Eye-Tracking):**
  - Nhân vật tự động liếc mắt và xoay nhẹ đầu theo vị trí con trỏ chuột toàn hệ thống trên **Windows** (`GetCursorPos`), **Linux Hyprland / X11**, và **Wayland** (`PipeWire` `MetaCursor`).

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

## 6. Build 1 file thực thi tối ưu (trực tiếp trên Linux)

`Cargo.toml` đã cấu hình sẵn `[profile.release]` (`opt-level = 3`, `lto = "thin"`, `codegen-units = 1`, `strip = "symbols"`).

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

## 7. Lưu ý vận hành & Xử lý sự cố thường gặp

- **Cấp quyền chia sẻ màn hình 1 lần trên Wayland (`restore_token`):**
  - Khi bấm **"Bắt đầu"** lần đầu trên Wayland, hệ thống mở hộp thoại `xdg-desktop-portal` để bạn chọn màn hình/cửa sổ. Thẻ trợ lý đặt ở `Layer::Top` để hộp thoại cấp quyền luôn hiển thị rõ ràng phía trên.
  - Token khôi phục được lưu tự động (quyền `0600`) tại:
    - `$XDG_STATE_HOME/gehihi-talking-desktop-wibu/wayland_restore_token` (nếu có `XDG_STATE_HOME`), hoặc
    - `~/.local/state/gehihi-talking-desktop-wibu/wayland_restore_token`
  - **Muốn chọn lại màn hình khác:** Chỉ cần xóa file `wayland_restore_token` trên rồi bấm **"Bắt đầu"** lại.
- **Chế độ cửa sổ trên các môi trường desktop:**
  - Trên **KDE Plasma, Hyprland, Sway, COSMIC, River, LabWC...** hỗ trợ `zwlr_layer_shell_v1`, ứng dụng chạy dạng lớp phủ nổi kèm nút **`Góc`** và **`×`**.
  - Trên **GNOME Wayland, X11, hoặc Windows**, ứng dụng tự động dùng cửa sổ chuẩn luôn nổi (`AlwaysOnTop`).
  - Nếu gặp vấn đề hiển thị hoặc muốn ép dùng cửa sổ chuẩn trên Wayland, hãy đặt `GEHIHI_WINDOW_MODE=standard` trong `.env`.
