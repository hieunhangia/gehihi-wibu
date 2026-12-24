# Kiến trúc Workspace & Plugin Tool

## Cargo Workspace (12 crates — mô hình DAG 4 tầng)

Dự án được tổ chức dưới dạng **Virtual Workspace** (`edition = "2024"`, `resolver = "3"`, `default-members = ["apps/gehihi-wibu"]`) theo đồ thị phụ thuộc 4 tầng một chiều (không phụ thuộc vòng):

- **Tier 0 (không phụ thuộc crate nội bộ nào):**
  - `crates/platform-ports`: Các trait cổng điều khiển/nhập liệu/hệ thống/thiết bị độc lập hệ điều hành, DTO và pure validator (phụ thuộc tối thiểu: `anyhow`, `bytes`, `serde`).
  - `crates/avatar-core`: Engine nhân vật 3D thuần CPU độc lập GPU hỗ trợ **VRM 0.0 / 1.0**, **PMX 2.0 / 2.1** (thư mục & `.zip`), hoạt ảnh **VRMA 1.0**, vật lý Verlet **SpringBone**, lip-sync và `AssetSource` đa nền tảng.
  - `crates/gemini-live`: WebSocket client kết nối Gemini Live & giao thức `BidiGenerateContent`.
  - `crates/tavily-client`: Async HTTP client gọi Tavily Search API.
  - `crates/vlm-client`: OpenAI-compatible HTTP client cho VLM grounding (`lfm3-vl` / `holo3.1`), phục vụ định vị tọa độ màn hình.
  - `crates/voice-audio`: Thu/phát âm thanh native `cpal`, DSP WebRTC `sonora` (AEC3/NS/AGC2), `EchoGuard` và bộ biến đổi giọng nói 24 kHz WSOLA `VoiceFx`.
- **Tier 1:**
  - `crates/desktop-io` *(phụ thuộc `platform-ports`)*: Các adapter Linux Wayland & Windows (theo dõi con trỏ chuột, chụp màn hình, tự động gõ và điều khiển desktop — không chứa cổng Android/device, không chứa visual diffing, không được phụ thuộc bởi `agent-tools` hay `android-bridge`; có các Cargo features: `cursor`, `screen`, `typing`, `control`).
  - `crates/avatar-wgpu` *(phụ thuộc `avatar-core`)*: Pipeline render 3D `wgpu` tái sử dụng với shader MToon, Toon LUT, Sphere/Matcap maps (`.sph`/`.spa`), viền inverted-hull outline và blit.
  - `crates/live-session` *(phụ thuộc `gemini-live`)*: Máy trạng thái phiên thoại, tạo system prompt & lời chào theo khung giờ, WebSocket reconnect runner, trạng thái chiếu UI (`DesktopUiState`) và framework plugin `Tool` / `ToolRegistry`.
- **Tier 2:**
  - `crates/agent-tools` *(100% cross-platform — phụ thuộc `live-session`, `gemini-live`, `platform-ports`, `tavily-client`, `vlm-client`)*: Các tool dùng chung (`web_search`, `wait`, `type_text`, `clipboard`, `click_screen`, `scroll_screen`, `drag_screen`, `system_control`), module xác minh sau thao tác (`verification.rs`), so sánh ảnh (`visual_diff.rs`), VLM grounding (`grounding.rs`) và hàm `register_common_tools`.
- **Tier 3:**
  - `apps/gehihi-wibu` *(`default-members`)*: Desktop shell gồm `config`, `avatar` (danh mục model & định dạng lỗi tiếng Việt), `tools` (tool riêng desktop: `set_avatar_state`, `press_hotkey`, `DesktopToolPolicy` và `build_desktop_tools`) và `ui` (`wgpu` + `egui` + `winit` / Wayland `wlr-layer-shell`, `RuntimeBridge`, `LipSyncBridge`).
  - `crates/android-bridge`: Android JNI runtime + tool riêng Android `device_control` (`AndroidPlatformAdapter`, `HostRequest`, cache `snapshot_id` 1 phần tử tránh roundtrip Base64 kép cho VLM local).

## Cấu trúc thư mục Workspace

```text
.
├── Cargo.toml                        # Virtual workspace root (12 members, default-members = ["apps/gehihi-wibu"])
├── apps/gehihi-wibu/src/
│   ├── main.rs                       # Điểm vào ứng dụng, khởi tạo logger (DEFAULT_LOG_FILTER / RUST_LOG), đọc AppConfig, dựng tool và chạy UI
│   ├── lib.rs                        # Khai báo các module desktop (avatar, config, tools, ui)
│   ├── config.rs                     # Đọc và kiểm tra tính hợp lệ của toàn bộ biến cấu hình từ .env / môi trường
│   ├── avatar/
│   │   ├── mod.rs                    # Re-export từ avatar-core và AvatarBackend (AvatarModel + AvatarRig)
│   │   └── catalog.rs                # Quét GEHIHI_AVATAR_DIR (.vrm, thư mục PMX, gói .zip), chọn model & định dạng lỗi tiếng Việt
│   ├── tools/                        # mod.rs (build_desktop_tools), avatar_state.rs, press_hotkey.rs, policy.rs (DesktopToolPolicy)
│   └── ui/                           # Giao diện wgpu + egui (shell.rs, winit_window.rs, wayland_layer.rs, app_state.rs, controller.rs, renderer.rs, hud.rs, gpu.rs, theme.rs)
└── crates/
    ├── platform-ports/src/           # lib.rs, device.rs, pointer.rs, system.rs, typing.rs
    ├── avatar-core/src/              # assets.rs, humanoid.rs, lipsync.rs, loader.rs, model.rs, pose_engine.rs, rig.rs, spring.rs, state.rs, formats/{vrm,pmx,vrma}
    ├── avatar-wgpu/src/              # pipeline.rs, texture.rs, shaders/{mtoon.wgsl,blit.wgsl}
    ├── gemini-live/src/              # protocol.rs (BidiGenerateContent), client.rs (WebSocket client)
    ├── tavily-client/src/            # lib.rs (Tavily Search HTTP client)
    ├── vlm-client/src/               # lib.rs (OpenAI-compatible VLM grounding client: lfm3-vl / holo3.1)
    ├── voice-audio/src/              # engine.rs (cpal, CaptureEvent/AudioEvent), dsp.rs (sonora AEC3/NS/AGC2), echo_guard.rs, voice_fx.rs
    ├── desktop-io/src/               # cursor/ (cursor), screen/ (screen), typing/ (typing), control/ (control), token_store.rs (dùng chung cho screen & typing)
    ├── live-session/src/             # runner.rs, prompt.rs, state.rs, ui_state.rs, guard.rs, policy.rs, tool.rs (Tool trait + ToolRegistry)
    ├── agent-tools/src/              # lib.rs (register_common_tools), click_screen.rs, clipboard.rs, drag_screen.rs, grounding.rs, scroll_screen.rs, system_control.rs, type_text.rs, verification.rs, visual_diff.rs, wait.rs, web_search.rs
    └── android-bridge/src/           # lib.rs, jni_api.rs, runtime.rs, protocol.rs, ports.rs (AndroidPlatformAdapter), device_control.rs
```

## Giao thức thời gian thực, âm thanh, video & xác minh

- **Gemini Live & vòng lặp `live-session`:**
  - Văn bản người dùng được gửi qua `realtimeInput.text` (`build_realtime_text_message`).
  - `setup.realtimeInputConfig.turnCoverage` luôn được đặt là `"TURN_INCLUDES_AUDIO_ACTIVITY_AND_ALL_VIDEO"` nhằm giữ lại các khung hình gửi sau tool ngay cả khi người dùng đang im lặng; `setup.proactivity.proactiveVideo` luôn bật mặc định (`true`).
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
  - `agent-tools::verification` đợi `450 ms` (`DEFAULT_INPUT_SETTLE_DELAY`), so sánh ảnh trước/sau bằng `agent_tools::visual_diff` (ngưỡng toàn cục `0.5%` / vùng ROI cục bộ `1.5%`, bán kính ROI `0.08`, chênh lệch kênh pixel `20`), gắn `verified` (`true` / `false` / `null`) và đặt `ok: false` kèm `action_dispatched: true` khi `status == "unchanged"`. Khi `live-session` gửi phản hồi, `verification.frame_sent` (`true`/`false`) được ghi vào payload.

## Chính sách an toàn & lớp phủ không chiếm focus

- **Chính sách tool (`DesktopToolPolicy` tại `apps/gehihi-wibu/src/tools/policy.rs`):** Áp dụng cơ chế **hard-deny blacklist** ở tầng hệ điều hành (chặn phím tắt gây gián đoạn hệ thống như `Ctrl+Alt+Delete`) — không có bước hỏi duyệt tương tác trên HUD.
- **Nút dừng khẩn (`CancelActiveTools`):** Khi tool đang chạy, HUD hiển thị nút dừng để hủy ngay các tác vụ tool đang hoạt động trong phiên hiện tại.
- **Lớp phủ không chiếm focus (non-activating HUD):** Mặc định cửa sổ/layer-surface không giành focus khi bấm các nút HUD (Mic, `CancelActiveTools`, đổi tỷ lệ, đổi góc) — trên Windows dùng `WS_EX_NOACTIVATE` + `.with_active(false)`, trên Wayland dùng `KeyboardInteractivity::None`. Ứng dụng chỉ tạm bật focus bàn phím (`WS_EX_NOACTIVATE` tắt + `focus_window()` / `KeyboardInteractivity::OnDemand`) khi khung nhập văn bản đang mở.

## Hướng dẫn 2 bước thêm Plugin Tool mới

1. **Tạo file tool mới** theo đúng phạm vi nền tảng:
   - Tool dùng chung đa nền tảng: `crates/agent-tools/src/<ten_tool>.rs` (khai báo `pub mod <ten_tool>;` trong `crates/agent-tools/src/lib.rs`).
   - Tool riêng desktop: `apps/gehihi-wibu/src/tools/<ten_tool>.rs` (ví dụ `set_avatar_state`, `press_hotkey`).
   - Tool riêng Android: `crates/android-bridge/src/<ten_tool>.rs` (ví dụ `device_control`).

   Implement `trait live_session::Tool` (khai báo `name()`, `declaration()`, tùy chọn `system_instruction()`, `busy_status_text()`, `error_notice_text()`, `response_scheduling()`, `preferred_behavior()`, `reports_busy_activity()`, và hàm `execute()`). `FunctionDeclaration` chỉ chứa schema thuần; khi khởi tạo phiên, `ToolRegistry::declarations_for(thinking_level)` ghép thành `SessionFunctionDeclaration` kèm `FunctionBehavior::{Blocking, NonBlocking}`, và `resolve_scheduling()` quyết định trường `scheduling` (chỉ gửi khi `NON_BLOCKING` ở chế độ nhanh, ví dụ `SILENT` cho `set_avatar_state`).
2. **Đăng ký 1 dòng** trong `register_common_tools` (`crates/agent-tools/src/lib.rs`) cho tool dùng chung, hoặc trong `build_desktop_tools` (`apps/gehihi-wibu/src/tools/mod.rs`) cho tool desktop:
   ```rust
   registry.register(MyNewTool::new(/* ... */))?;
   ```
   Nếu tool thao tác trực tiếp lên giao diện/chuột/bàn phím/cửa sổ, truyền thêm mutex dùng chung `input_lock` qua `with_exec_lock(...)` để các thao tác UI luôn chạy tuần tự sạch sẽ. Không cần chỉnh sửa vòng lặp `live-session` hay mã nguồn `apps/gehihi-wibu/src/ui/` — hệ thống tự động gửi `FunctionDeclaration`, gộp `system_instruction`, hiển thị trạng thái bận và điều phối lời gọi hàm từ Gemini.
