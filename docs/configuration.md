# Cấu hình `.env` & Voice FX

Sao chép `.env.example` thành `.env` và điền thông tin phù hợp:

```bash
cp .env.example .env
```

## Bảng biến môi trường đầy đủ

Tổng hợp toàn bộ biến môi trường được hỗ trợ trong `apps/gehihi-wibu/src/config.rs`, `apps/gehihi-wibu/src/avatar/catalog.rs`, `crates/avatar-core/src/pose_engine.rs`, `crates/voice-audio/src/voice_fx.rs`, `apps/gehihi-wibu/src/ui/shell.rs`, `apps/gehihi-wibu/src/ui/winit_window.rs`, `apps/gehihi-wibu/src/ui/gpu.rs`, `apps/gehihi-wibu/src/ui/renderer.rs` và `apps/gehihi-wibu/src/main.rs`:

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
| `VLM_PROFILE` | Tùy chọn* | *(trống)* | Hồ sơ grounding VLM: `lfm3-vl-2b` hoặc `holo2-4b`. Bắt buộc nếu bất kỳ biến `VLM_*` nào được đặt; cần thiết để kích hoạt `click_screen` và `drag_screen`. |
| `VLM_BASE_URL` | Tùy chọn* | *(trống)* | Endpoint OpenAI-compatible của server VLM (ví dụ `http://127.0.0.1:8080/v1`). Bắt buộc nếu bất kỳ biến `VLM_*` nào được đặt; cần thiết để kích hoạt `click_screen` và `drag_screen`. |
| `VLM_MODEL` | Không | *(theo profile)* | Ghi đè tên model gửi tới endpoint VLM. |
| `VLM_API_KEY` | Không | *(trống)* | API key tùy chọn cho endpoint VLM (không fallback về `GEMINI_API_KEY`). |
| `VLM_TIMEOUT_MS` | Không | `15000` | Timeout gọi VLM theo mili-giây (số nguyên dương > 0). |
| `TOOL_WEB_SEARCH_ENABLED` | Không | `true` | Bật/tắt tool `web_search` (vẫn yêu cầu `TAVILY_API_KEY`). |
| `TOOL_TYPE_TEXT_ENABLED` | Không | `true` | Bật/tắt tool `type_text`. |
| `TOOL_SET_AVATAR_STATE_ENABLED` | Không | `true` | Bật/tắt tool `set_avatar_state`. |
| `TOOL_PRESS_HOTKEY_ENABLED` | Không | `true` | Bật/tắt tool `press_hotkey`. |
| `TOOL_CLIPBOARD_ENABLED` | Không | `true` | Bật/tắt tool `clipboard`. |
| `TOOL_WAIT_ENABLED` | Không | `true` | Bật/tắt tool `wait`. |
| `TOOL_CLICK_SCREEN_ENABLED` | Không | `true` | Bật/tắt tool `click_screen` (vẫn yêu cầu `VLM_PROFILE` + `VLM_BASE_URL`). |
| `TOOL_SCROLL_SCREEN_ENABLED` | Không | `true` | Bật/tắt tool `scroll_screen`. |
| `TOOL_DRAG_SCREEN_ENABLED` | Không | `true` | Bật/tắt tool `drag_screen` (vẫn yêu cầu `VLM_PROFILE` + `VLM_BASE_URL`). |
| `TOOL_OPEN_TARGET_ENABLED` | Không | `true` | Bật/tắt tool `open_target` (hỗ trợ URL `http/https`, app, và allowlist `ms-settings:*` trên Windows). |
| `TOOL_WINDOW_CONTROL_ENABLED` | Không | `true` | Bật/tắt tool `window_control`. |
| `TOOL_SYSTEM_CONTROL_ENABLED` | Không | `true` | Bật/tắt tool `system_control` (độ sáng, âm lượng, mute, media, trạng thái pin/hệ thống). |
| `TOOL_RUN_SHELL_ENABLED` | Không | `true` | Bật/tắt tool `run_shell` (mặc định bật, được bảo vệ bởi `PolicyEngine` 4 cấp và thẻ xác nhận trên HUD). |
| `TOOL_FILE_OPS_ENABLED` | Không | `true` | Bật/tắt tool `file_ops` (mặc định bật, được bảo vệ bởi `PolicyEngine` 4 cấp và thẻ xác nhận trên HUD). |
| `AGENT_APPROVAL_TIMEOUT_SECS` | Không | `20` | Thời gian chờ tự động từ chối (giây) cho thẻ xác nhận thao tác nhạy cảm trên HUD (`5..=120`). |
| `AGENT_FILE_ALLOWED_ROOTS` | Không | *(trống)* | Danh sách thư mục cho phép đọc tự động với `file_ops` (ngăn cách theo `PATH`); đọc ngoài danh sách này sẽ hỏi xác nhận trên HUD. |
| `AGENT_MAX_TOOL_CALLS_PER_TURN` | Không | `50` | Giới hạn cứng số lượt gọi tool cho mỗi tác vụ/lượt trả lời (`1..=500`), hoạt động cùng các cơ chế chống lặp và trì trệ tích hợp sẵn. |
| `GEHIHI_WINDOW_MODE` | Không | `auto` | Chế độ cửa sổ: `auto` (tự động), `standard` / `window` (cửa sổ chuẩn `AlwaysOnTop`), hoặc `layershell` / `layer` (ưu tiên `wlr-layer-shell` trên Wayland). |
| `GEHIHI_HIDE_FROM_CAPTURE` | Không | `false` | *(Chỉ Windows)* Ẩn cửa sổ trợ lý khỏi ảnh chụp màn hình, quay màn hình và chia sẻ màn hình (`true`/`false`). |
| `GEHIHI_GPU_MODE` | Không | `auto` | Ưu tiên chọn adapter GPU trên `wgpu`: `auto` (ưu tiên GPU rời hoạt động tốt, fallback iGPU), `discrete` (`high`/`dedicated`), hoặc `integrated` (`low`/`igpu`). |
| `GEHIHI_VRM_SSAA` | Không | *(thích ứng)* | Ghi đè siêu lấy mẫu offscreen cho VRM 3D (`1` hoặc `2`). Mặc định thích ứng tự động: `2×` SSAA khi cửa sổ nhỏ DPI thấp, `1×` sắc nét khi HiDPI `>= 1.5` hoặc kích thước cạnh `>= 900 px`. |
| `GEHIHI_VRM_ARM_CLEARANCE` | Không | `0.0` | Góc mở rộng vai ra ngoài cộng thêm theo độ (`0.0` .. `30.0`) lên lớp `.vrma` để hạn chế tay chạm vào váy xòe hoặc tay áo rộng trên một số model VRM. |
| `GEHIHI_AVATAR_DIR` | Không | `<app_dir>/avatars` | Thư mục chứa các model 3D (`.vrm`, thư mục model PMX hoặc gói `.zip` chứa PMX) và thư mục con `animations/` (`.vrma`); tự động tạo nếu chưa có. **Lưu ý:** Thư mục `animations/` bắt buộc phải có `idle.vrma`. |
| `GEHIHI_AVATAR_MODEL` | Tùy số lượng | *(trống)* | Tên model mặc định (tên file `.vrm`/`.zip`, tên thư mục PMX như `miku`, hoặc biến thể `pack/variant`; không hỗ trợ `.pmx` rời). Tự chọn nếu chỉ có 1 model; bắt buộc nếu có từ 2 model trở lên. |
| `GEHIHI_VOICE_FX_PRESET` | Không | `off` | Preset biến đổi giọng anime thời gian thực (`off`, `anime_soft`, `anime_cute`, `anime_bright`, `custom`). |
| `GEHIHI_VOICE_PITCH_SEMITONES` | Không | `0.0` | Dịch cao độ giọng theo nửa cung (`-12.0` .. `12.0`), không làm thay đổi tốc độ nói. |
| `GEHIHI_VOICE_FORMANT_BRIGHTNESS` | Không | `0.0` | Tăng/giảm độ sáng và độ trong trẻo của giọng (`-1.0` .. `1.0`). |
| `GEHIHI_VOICE_CHEST_CUT_DB` | Không | `0.0` | Cắt/tăng dải trầm giọng ngực ở ~180 Hz theo dB (`-12.0` .. `6.0`). |
| `RUST_LOG` | Không | `info` + `debug` cho toàn bộ 9 crate workspace (`DEFAULT_LOG_FILTER`) | Bộ lọc mức log cho `tracing-subscriber`. |

## Biến đổi giọng nói Anime thời gian thực (Voice FX)

Ứng dụng tích hợp bộ xử lý DSP thuần Rust (`crates/voice-audio/src/voice_fx.rs`) gồm **WSOLA pitch-shifting** (giữ nguyên tốc độ nói 1:1), **Catmull-Rom cubic resampling**, **RBJ Biquad EQ 3 băng tần**, và **soft limiter** ngay trên luồng phát 24 kHz (tương thích hoàn toàn với AEC3 và lip-sync).

- **Bật nhanh bằng preset trong `.env`:**
  - `GEHIHI_VOICE_FX_PRESET=anime_soft`: Nhẹ nhàng, tự nhiên (`+1.8` semitones, brightness `0.25`, chest cut `-3.0 dB`).
  - `GEHIHI_VOICE_FX_PRESET=anime_cute`: Ngọt ngào, dễ thương (`+2.8` semitones, brightness `0.45`, chest cut `-5.0 dB`).
  - `GEHIHI_VOICE_FX_PRESET=anime_bright`: Sáng, năng động (`+3.6` semitones, brightness `0.65`, chest cut `-6.5 dB`).
- **Tùy chỉnh chi tiết:** Dùng `GEHIHI_VOICE_FX_PRESET=custom` (hoặc đặt trực tiếp bất kỳ biến `GEHIHI_VOICE_PITCH_SEMITONES`, `GEHIHI_VOICE_FORMANT_BRIGHTNESS`, `GEHIHI_VOICE_CHEST_CUT_DB` nào). Đặt `GEHIHI_VOICE_FX_PRESET=off` để tắt hoàn toàn.
