# Kiến trúc Workspace & Plugin Tool

## Cargo Workspace (10 crates — mô hình DAG 4 tầng)

Dự án được tổ chức dưới dạng **Virtual Workspace** (`edition = "2024"`, `resolver = "3"`, `default-members = ["apps/gehihi-wibu"]`) theo đồ thị phụ thuộc 4 tầng một chiều (không phụ thuộc vòng):

- **Tier 0 (không phụ thuộc crate nội bộ nào):**
  - `crates/avatar-core`: Engine nhân vật 3D thuần CPU độc lập GPU hỗ trợ **VRM 0.0 / 1.0**, **PMX 2.0 / 2.1** (thư mục & `.zip`), hoạt ảnh **VRMA 1.0**, vật lý Verlet **SpringBone**, lip-sync và `AssetSource` đa nền tảng.
  - `crates/gemini-live`: WebSocket client kết nối Gemini Live & giao thức `BidiGenerateContent`.
  - `crates/tavily-client`: Async HTTP client gọi Tavily Search API.
  - `crates/vlm-client`: OpenAI-compatible HTTP client cho VLM grounding (`lfm3-vl` / `holo3.1`), phục vụ định vị tọa độ màn hình.
  - `crates/voice-audio`: Thu/phát âm thanh native `cpal`, DSP WebRTC `sonora` (AEC3/NS/AGC2), `EchoGuard` và bộ biến đổi giọng nói 24 kHz WSOLA `VoiceFx`.
  - `crates/desktop-io`: Theo dõi con trỏ chuột toàn màn hình, chụp màn hình, tự động gõ văn bản và điều khiển/so sánh màn hình đa nền tảng (với các Cargo features độc lập: `cursor`, `screen`, `typing`, `control` — mặc định bật cả 4).
- **Tier 1:**
  - `crates/avatar-wgpu` *(phụ thuộc `avatar-core`)*: Pipeline render 3D `wgpu` tái sử dụng với shader MToon, Toon LUT, Sphere/Matcap maps (`.sph`/`.spa`), viền inverted-hull outline và blit.
  - `crates/live-session` *(phụ thuộc `gemini-live`)*: Máy trạng thái phiên thoại, tạo system prompt & lời chào theo khung giờ, WebSocket reconnect runner, trạng thái chiếu UI (`DesktopUiState`) và framework plugin `Tool` / `ToolRegistry`.
- **Tier 2:**
  - `crates/agent-tools` *(phụ thuộc `live-session`, `gemini-live`, `tavily-client`, `vlm-client`, `avatar-core`, `desktop-io` với `default-features = false, features = ["control"]`)*: Các tool tích hợp sẵn (`web_search`, `type_text`, `press_hotkey`, `clipboard`, `click_screen`, `scroll_screen`, `drag_screen`, `system_control`, `wait`, `set_avatar_state`), module xác minh sau thao tác (`verification.rs`), VLM grounding (`grounding.rs`), policy (`policy.rs`) và hàm `build_builtin_tools`.
- **Tier 3 (`default-members`):**
  - `apps/gehihi-wibu`: Desktop shell gọn nhẹ chứa `config`, `avatar` (danh mục model & định dạng lỗi tiếng Việt) và `ui` (`wgpu` + `egui` + `winit` / Wayland `wlr-layer-shell`, `RuntimeBridge`, `LipSyncBridge`).

## Cấu trúc thư mục Workspace

```text
.
├── Cargo.toml                        # Virtual workspace root (10 members, default-members = ["apps/gehihi-wibu"])
├── apps/gehihi-wibu/src/
│   ├── main.rs                       # Điểm vào ứng dụng, khởi tạo logger (DEFAULT_LOG_FILTER / RUST_LOG), đọc AppConfig, dựng tool và chạy UI
│   ├── lib.rs                        # Khai báo các module desktop (avatar, config, ui)
│   ├── config.rs                     # Đọc và kiểm tra tính hợp lệ của toàn bộ biến cấu hình từ .env / môi trường
│   ├── avatar/
│   │   ├── mod.rs                    # Re-export từ avatar-core và AvatarBackend (AvatarModel + AvatarRig)
│   │   └── catalog.rs                # Quét GEHIHI_AVATAR_DIR (.vrm, thư mục PMX, gói .zip), chọn model & định dạng lỗi tiếng Việt
│   └── ui/                           # Giao diện wgpu + egui (shell.rs, winit_window.rs, wayland_layer.rs, app_state.rs, controller.rs, renderer.rs, hud.rs, gpu.rs, theme.rs)
└── crates/
    ├── avatar-core/src/              # assets.rs, humanoid.rs, lipsync.rs, loader.rs, model.rs, pose_engine.rs, rig.rs, spring.rs, state.rs, formats/{vrm,pmx,vrma}
    ├── avatar-wgpu/src/              # pipeline.rs, texture.rs, shaders/{mtoon.wgsl,blit.wgsl}
    ├── gemini-live/src/              # protocol.rs (BidiGenerateContent), client.rs (WebSocket client)
    ├── tavily-client/src/            # lib.rs (Tavily Search HTTP client)
    ├── vlm-client/src/               # lib.rs (OpenAI-compatible VLM grounding client: lfm3-vl / holo3.1)
    ├── voice-audio/src/              # engine.rs (cpal, CaptureEvent/AudioEvent), dsp.rs (sonora AEC3/NS/AGC2), echo_guard.rs, voice_fx.rs
    ├── desktop-io/src/               # cursor/ (cursor), screen/ (screen), typing/ (typing), control/ (control), token_store.rs (dùng chung cho screen & typing)
    ├── live-session/src/             # runner.rs, prompt.rs, state.rs, ui_state.rs, guard.rs, policy.rs, tool.rs (Tool trait + ToolRegistry)
    └── agent-tools/src/              # lib.rs (build_builtin_tools), avatar_state.rs, click_screen.rs, clipboard.rs, drag_screen.rs, grounding.rs, policy.rs, press_hotkey.rs, scroll_screen.rs, system_control.rs, type_text.rs, verification.rs, wait.rs, web_search.rs
```

## Giao thức thời gian thực, âm thanh, video & xác minh

- **Gemini Live & vòng lặp `live-session`:**
  - Văn bản người dùng được gửi qua `realtimeInput.text` (`build_realtime_text_message`).
  - `setup.realtimeInputConfig.turnCoverage` luôn được đặt là `"TURN_INCLUDES_AUDIO_ACTIVITY_AND_ALL_VIDEO"` bất kể giá trị `GEMINI_PROACTIVE_VIDEO`, nhằm giữ lại các khung hình gửi sau tool ngay cả khi người dùng đang im lặng; chỉ `setup.proactivity.proactiveVideo` bị điều khiển bởi `GEMINI_PROACTIVE_VIDEO`.
  - Vòng lặp chính dùng `tokio::select!` chế độ `biased;` ưu tiên inbound-first: tín hiệu dừng → sự kiện từ Gemini (`gemini_rx.next_events()`) → kết quả tool hoàn tất (`tool_done_rx.recv()`) → lệnh outbound từ ứng dụng/audio/video (`cmd_rx.recv()`).
  - `gemini-live` tách schema thuần `FunctionDeclaration` khỏi `SessionFunctionDeclaration` (kèm `behavior: FunctionBehavior::{Blocking, NonBlocking}`). `ToolRegistry::declarations_for(thinking_level)` và `ToolRegistry::resolve_scheduling(name, thinking_level)` phân giải hành vi theo chế độ:
    - Chế độ nhanh (`GEMINI_THINKING_LEVEL` để trống hoặc `minimal`): các tool mặc định (`preferred_behavior()`) dùng `BLOCKING` và không gửi `scheduling`; riêng tool có `response_scheduling() == Silent` (`set_avatar_state`) dùng `NON_BLOCKING` kèm `scheduling: SILENT`.
    - Chế độ suy nghĩ nền (`low` | `medium` | `high`): ép `NON_BLOCKING` cho mọi tool và không gửi `scheduling`.
- **Pipeline âm thanh (`voice-audio`):**
  - Tách riêng kênh thu âm `CaptureEvent::{Chunk, StreamEnded}` khỏi kênh sự kiện âm thanh `AudioEvent` (`PlaybackReferenceChunk`, `PlaybackStateChanged`, `BargeInStateChanged`, `Error`).
  - `EchoGuard` duy trì echo hangover sau khi loa ngừng phát (`playback_hangover_chunks = 6` chunk 40 ms = `240 ms`). Khi phát hiện người dùng ngắt lời trong cửa sổ gate, `engine.rs` phát lại bộ đệm `pre_roll` (tối đa `barge_in_trigger_chunks = 3` chunk 40 ms) để không mất âm tiết đầu tiên.
- **Điều tiết video & xác minh sau thao tác:**
  - `desktop-io::screen` phát khung hình JPEG tối đa `768 px` (`DEFAULT_MAX_DIMENSION`) đều đặn ở **1 FPS liên tục** (`DEFAULT_CAPTURE_INTERVAL = 1000 ms`) theo đúng khuyến nghị Gemini 4 Live (trên Wayland tái sử dụng khung hình đã mã hóa cuối cùng khi màn hình tĩnh).
  - `live-session` chỉ giữ giới hạn đơn giản **tối đa 1 FPS** (`PERIODIC_VIDEO_MIN_INTERVAL = 1000 ms`) dựa trên `last_video_sent_at`; khung hình `post_action_frame` của tool và frame tín hiệu tắt màn hình đi thẳng không bị chặn, trong đó `post_action_frame` cập nhật luôn `last_video_sent_at`.
  - `agent-tools::verification` đợi `450 ms` (`DEFAULT_INPUT_SETTLE_DELAY`), so sánh ảnh trước/sau bằng `desktop_io::control::compare_snapshots` (ngưỡng toàn cục `0.5%` / vùng ROI cục bộ `1.5%`, bán kính ROI `0.08`, chênh lệch kênh pixel `20`), gắn `verified` (`true` / `false` / `null`) và đặt `ok: false` kèm `action_dispatched: true` khi `status == "unchanged"`. Khi `live-session` gửi phản hồi, `verification.frame_sent` (`true`/`false`) được ghi vào payload.

## Chính sách an toàn & lớp phủ không chiếm focus

- **Chính sách tool (`DesktopToolPolicy`):** Áp dụng cơ chế **hard-deny blacklist** ở tầng hệ điều hành (chặn phím tắt gây gián đoạn hệ thống như `Ctrl+Alt+Delete`) — không có bước hỏi duyệt tương tác trên HUD.
- **Nút dừng khẩn (`CancelActiveTools`):** Khi tool đang chạy, HUD hiển thị nút dừng để hủy ngay các tác vụ tool đang hoạt động trong phiên hiện tại.
- **Lớp phủ không chiếm focus (non-activating HUD):** Mặc định cửa sổ/layer-surface không giành focus khi bấm các nút HUD (Mic, `CancelActiveTools`, đổi tỷ lệ, đổi góc) — trên Windows dùng `WS_EX_NOACTIVATE` + `.with_active(false)`, trên Wayland dùng `KeyboardInteractivity::None`. Ứng dụng chỉ tạm bật focus bàn phím (`WS_EX_NOACTIVATE` tắt + `focus_window()` / `KeyboardInteractivity::OnDemand`) khi khung nhập văn bản đang mở.

## Hướng dẫn 2 bước thêm Plugin Tool mới

1. **Tạo file tool mới tại `crates/agent-tools/src/<ten_tool>.rs`** và implement `trait live_session::Tool` (khai báo `name()`, `declaration()`, tùy chọn `system_instruction()`, `busy_status_text()`, `error_notice_text()`, `response_scheduling()`, `preferred_behavior()`, `reports_busy_activity()`, và hàm `execute()`). `FunctionDeclaration` chỉ chứa schema thuần; khi khởi tạo phiên, `ToolRegistry::declarations_for(thinking_level)` ghép thành `SessionFunctionDeclaration` kèm `FunctionBehavior::{Blocking, NonBlocking}`, và `resolve_scheduling()` quyết định trường `scheduling` (chỉ gửi khi `NON_BLOCKING` ở chế độ nhanh, ví dụ `SILENT` cho `set_avatar_state`). Khai báo `pub mod <ten_tool>;` trong `crates/agent-tools/src/lib.rs`.
2. **Đăng ký 1 dòng trong `build_builtin_tools`** (`crates/agent-tools/src/lib.rs`):
   ```rust
   registry.register(MyNewTool::new(/* ... */))?;
   ```
   Nếu tool thao tác trực tiếp lên giao diện/chuột/bàn phím/cửa sổ, truyền thêm mutex dùng chung `input_lock` qua `with_exec_lock(...)` để các thao tác desktop luôn chạy tuần tự sạch sẽ. Không cần chỉnh sửa vòng lặp `live-session` hay mã nguồn `apps/gehihi-wibu/src/ui/` — hệ thống tự động gửi `FunctionDeclaration`, gộp `system_instruction`, hiển thị trạng thái bận và điều phối lời gọi hàm từ Gemini.
