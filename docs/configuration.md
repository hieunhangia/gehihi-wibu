# Cấu hình `.env` & Voice FX

Sao chép `.env.example` thành `.env` và điền thông tin phù hợp:

```bash
cp .env.example .env
```

## Bảng biến môi trường đầy đủ

Tổng hợp toàn bộ biến môi trường được hỗ trợ trong `apps/gehihi-servant/src/config.rs`, `crates/voice-audio/src/voice_fx.rs`, `apps/gehihi-servant/src/ui/shell/mod.rs`, `apps/gehihi-servant/src/ui/shell/winit.rs`, `apps/gehihi-servant/src/ui/hud/mod.rs`, `apps/gehihi-servant/src/ui/gpu.rs`, `apps/gehihi-servant/src/ui/renderer.rs` và `apps/gehihi-servant/src/main.rs`:

| Biến | Bắt buộc | Mặc định | Mô tả |
| :--- | :---: | :--- | :--- |
| `GEMINI_API_KEY` | Có | — | API key Google Gemini. |
| `GEMINI_VOICE` | Có | — | Tên giọng đọc (ví dụ `Aoede` hoặc custom `voice_...`). |
| `GEMINI_THINKING_LEVEL` | Không | *(trống)* | Mức độ suy luận: `minimal`, `low`, `medium`, hoặc `high`. |
| `GEMINI_MEDIA_RESOLUTION` | Không | `medium` | Độ phân giải media gửi lên Gemini Live (`low`, `medium`, `high`, hoặc `auto` để bỏ qua `mediaResolution` trong `setup`). Ánh xạ sang ngân sách token thị giác; ảnh chụp màn hình phía client luôn thu phóng tối đa `768 px`. |
| `TAVILY_API_KEY` | Không | *(trống)* | API key Tavily; khi cấu hình sẽ tự động kích hoạt tool `web_search`. |
| `TAVILY_API_URL` | Không | `https://api.tavily.com/search` | Endpoint của Tavily Search API. |
| `VLM_PROFILE` | Tùy chọn* | *(trống)* | Hồ sơ grounding VLM: `lfm3-vl` hoặc `holo3.1`. Bắt buộc nếu bất kỳ biến `VLM_*` nào được đặt; cần thiết để kích hoạt `click_screen` và `drag_screen`. |
| `VLM_BASE_URL` | Tùy chọn* | *(trống)* | Endpoint OpenAI-compatible của server VLM (ví dụ `http://127.0.0.1:8080/v1`). Bắt buộc nếu bất kỳ biến `VLM_*` nào được đặt; cần thiết để kích hoạt `click_screen` và `drag_screen`. |
| `VLM_MODEL` | Không | *(theo profile)* | Ghi đè tên model gửi tới endpoint VLM. |
| `VLM_API_KEY` | Không | *(trống)* | API key tùy chọn cho endpoint VLM (không fallback về `GEMINI_API_KEY`). |
| `VLM_TIMEOUT_MS` | Không | `15000` | Timeout gọi VLM theo mili-giây (số nguyên dương > 0). |
| `TOOL_WEB_SEARCH_ENABLED` | Không | `true` | Bật/tắt tool `web_search` (vẫn yêu cầu `TAVILY_API_KEY`). |
| `TOOL_TYPE_TEXT_ENABLED` | Không | `true` | Bật/tắt tool `type_text`. |
| `TOOL_PRESS_HOTKEY_ENABLED` | Không | `true` | Bật/tắt tool `press_hotkey`. |
| `TOOL_CLIPBOARD_ENABLED` | Không | `true` | Bật/tắt tool `clipboard`. |
| `TOOL_WAIT_ENABLED` | Không | `true` | Bật/tắt tool `wait`. |
| `TOOL_CLICK_SCREEN_ENABLED` | Không | `true` | Bật/tắt tool `click_screen` (vẫn yêu cầu `VLM_PROFILE` + `VLM_BASE_URL`). |
| `TOOL_SCROLL_SCREEN_ENABLED` | Không | `true` | Bật/tắt tool `scroll_screen`. |
| `TOOL_DRAG_SCREEN_ENABLED` | Không | `true` | Bật/tắt tool `drag_screen` (vẫn yêu cầu `VLM_PROFILE` + `VLM_BASE_URL`). |
| `TOOL_SYSTEM_CONTROL_ENABLED` | Không | `true` | Bật/tắt tool `system_control` (độ sáng, âm lượng, mute, media, trạng thái pin/hệ thống). |
| `AGENT_MAX_TOOL_CALLS_PER_TURN` | Không | `50` | Giới hạn cứng số lượt gọi tool cho mỗi tác vụ/lượt trả lời (`1..=500`), hoạt động cùng các cơ chế chống lặp và trì trệ tích hợp sẵn. |
| `GEHIHI_HIDE_FROM_CAPTURE` | Không | `false` | *(Chỉ Windows)* Ẩn thanh công cụ trợ lý khỏi ảnh chụp màn hình, quay màn hình và chia sẻ màn hình (`true`/`false`). |
| `GEHIHI_CLICK_THROUGH` | Không | `true` | Bật/tắt chế độ cho phép chuột bấm xuyên qua vùng trong suốt bên ngoài thanh công cụ/thẻ HUD tương tác (`true`/`false`). |
| `GEHIHI_GPU_MODE` | Không | `auto` | Ưu tiên chọn adapter GPU trên `wgpu`: `auto` (ưu tiên GPU rời hoạt động tốt, fallback iGPU), `discrete` (`high`/`dedicated`), hoặc `integrated` (`low`/`igpu`). |
| `GEHIHI_VOICE_FX_PRESET` | Không | `off` | Preset biến đổi giọng nói thời gian thực (`off`, `anime_soft`, `anime_cute`, `anime_bright`, `custom`). |
| `GEHIHI_VOICE_PITCH_SEMITONES` | Không | `0.0` | Dịch cao độ giọng theo nửa cung (`-12.0` .. `12.0`), không làm thay đổi tốc độ nói. |
| `GEHIHI_VOICE_FORMANT_BRIGHTNESS` | Không | `0.0` | Tăng/giảm độ sáng giọng (`-1.0` .. `1.0`). |
| `GEHIHI_VOICE_CHEST_CUT_DB` | Không | `0.0` | Cắt/tăng dải trầm giọng ở ~180 Hz theo dB (`-12.0` .. `6.0`). |
| `RUST_LOG` | Không | `info` + `debug` cho các crate/target nội bộ của workspace (`DEFAULT_LOG_FILTER` trong `apps/gehihi-servant/src/main.rs`) | Bộ lọc mức log cho `tracing-subscriber`. |

## Biến đổi giọng nói thời gian thực (Voice FX)

Ứng dụng tích hợp bộ xử lý DSP thuần Rust (`crates/voice-audio/src/voice_fx.rs`) gồm **WSOLA pitch-shifting** (giữ nguyên tốc độ nói 1:1), **Catmull-Rom cubic resampling**, **RBJ Biquad EQ 3 băng tần**, và **soft limiter** ngay trên luồng phát 24 kHz (mặc định tắt: `GEHIHI_VOICE_FX_PRESET=off`).

- Có thể tùy chỉnh bằng `GEHIHI_VOICE_FX_PRESET=custom` kết hợp các biến `GEHIHI_VOICE_PITCH_SEMITONES`, `GEHIHI_VOICE_FORMANT_BRIGHTNESS`, `GEHIHI_VOICE_CHEST_CUT_DB`, hoặc dùng các preset có sẵn (`anime_soft`, `anime_cute`, `anime_bright`).
