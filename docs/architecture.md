# Kiến trúc Workspace & Plugin Tool

## Cargo Workspace (9 crates — mô hình DAG 4 tầng)

Dự án được tổ chức dưới dạng **Virtual Workspace** (`edition = "2024"`, `resolver = "3"`, `default-members = ["apps/gehihi-wibu"]`) theo đồ thị phụ thuộc 4 tầng một chiều (không phụ thuộc vòng):

- **Tier 0 (không phụ thuộc crate nội bộ nào):**
  - `crates/avatar-core`: Engine nhân vật 3D thuần CPU độc lập GPU hỗ trợ **VRM 0.0 / 1.0**, **PMX 2.0 / 2.1** (thư mục & `.zip`), hoạt ảnh **VRMA 1.0**, vật lý Verlet **SpringBone**, lip-sync và `AssetSource` đa nền tảng.
  - `crates/gemini-live`: WebSocket client kết nối Gemini Live & giao thức `BidiGenerateContent`.
  - `crates/tavily-client`: Async HTTP client gọi Tavily Search API.
  - `crates/voice-audio`: Thu/phát âm thanh native `cpal`, DSP WebRTC `sonora` (AEC3/NS/AGC2), `EchoGuard` và bộ biến đổi giọng nói 24 kHz WSOLA `VoiceFx`.
  - `crates/desktop-io`: Theo dõi con trỏ chuột toàn màn hình, chụp màn hình và tự động gõ văn bản an toàn đa nền tảng (với các Cargo features độc lập: `cursor`, `screen`, `typing`).
- **Tier 1:**
  - `crates/avatar-wgpu` *(phụ thuộc `avatar-core`)*: Pipeline render 3D `wgpu` tái sử dụng với shader MToon, Toon LUT, Sphere/Matcap maps (`.sph`/`.spa`), viền inverted-hull outline và blit.
  - `crates/live-session` *(phụ thuộc `gemini-live`)*: Máy trạng thái phiên thoại, tạo system prompt & lời chào theo khung giờ, WebSocket reconnect runner, trạng thái chiếu UI (`DesktopUiState`) và framework plugin `Tool` / `ToolRegistry`.
- **Tier 2:**
  - `crates/agent-tools` *(phụ thuộc `live-session`, `gemini-live`, `tavily-client`, `avatar-core`, `desktop-io` với `features = ["typing"]`)*: Các tool tích hợp sẵn (`WebSearchTool`, `TypeTextTool`, `SetAvatarStateTool`) và hàm `build_builtin_tools`.
- **Tier 3 (`default-members`):**
  - `apps/gehihi-wibu`: Desktop shell gọn nhẹ chứa `config`, `avatar` (danh mục model & định dạng lỗi tiếng Việt) và `ui` (`wgpu` + `egui` + `winit` / Wayland `wlr-layer-shell`, `RuntimeBridge`, `LipSyncBridge`).

## Cấu trúc thư mục Workspace

```text
.
├── Cargo.toml                        # Virtual workspace root (9 members, default-members = ["apps/gehihi-wibu"])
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
    ├── voice-audio/src/              # engine.rs (cpal), dsp.rs (sonora AEC3/NS/AGC2), echo_guard.rs, voice_fx.rs
    ├── desktop-io/src/               # cursor/ (feature cursor), screen/ (feature screen), typing/ (feature typing), token_store.rs (dùng chung cho screen & typing)
    ├── live-session/src/             # runner.rs, prompt.rs, state.rs, ui_state.rs, tool.rs (Tool trait + ToolRegistry)
    └── agent-tools/src/              # lib.rs (build_builtin_tools), web_search.rs, type_text.rs, avatar_state.rs
```

## Chính sách an toàn & lớp phủ không chiếm focus

- **Chính sách tool (`DesktopToolPolicy`):** Áp dụng cơ chế **hard-deny blacklist** ở tầng hệ điều hành (chặn cứng lệnh shell nguy hiểm, ứng dụng quản trị bị cấm, phím tắt gây gián đoạn hệ thống, bảo vệ file bí mật/hệ thống và giới hạn `AGENT_FILE_ALLOWED_ROOTS`) — không có bước hỏi duyệt tương tác trên HUD. Khi cấu hình `AGENT_FILE_ALLOWED_ROOTS`, `file_ops` bị giới hạn cả **đọc lẫn ghi** trong các thư mục cho phép.
- **Nút dừng khẩn (`CancelActiveTools`):** Khi tool đang chạy, HUD hiển thị nút dừng để hủy ngay các tác vụ tool đang hoạt động trong phiên hiện tại.
- **Lớp phủ không chiếm focus (non-activating HUD):** Mặc định cửa sổ/layer-surface không giành focus khi bấm các nút HUD (Mic, `CancelActiveTools`, đổi tỷ lệ, đổi góc) — trên Windows dùng `WS_EX_NOACTIVATE` + `.with_active(false)`, trên Wayland dùng `KeyboardInteractivity::None`. Ứng dụng chỉ tạm bật focus bàn phím (`WS_EX_NOACTIVATE` tắt + `focus_window()` / `KeyboardInteractivity::OnDemand`) khi khung nhập văn bản đang mở.

## Hướng dẫn 2 bước thêm Plugin Tool mới

1. **Tạo file tool mới tại `crates/agent-tools/src/<ten_tool>.rs`** và implement `trait live_session::Tool` (khai báo `name()`, `declaration()`, tùy chọn `system_instruction()`, `busy_status_text()`, `error_notice_text()`, `response_scheduling()`, `reports_busy_activity()`, và hàm `execute()`). Mọi `FunctionDeclaration` đều được `gemini-live` tự động serialize kèm `"behavior": "NON_BLOCKING"` để trợ lý vừa nói vừa thực hiện; tool chỉ cần tùy chỉnh `response_scheduling()` (mặc định `WhenIdle`, có thể đổi sang `Silent` hoặc `Interrupt`, tự động bỏ qua khi bật background thinking). Khai báo `pub mod <ten_tool>;` trong `crates/agent-tools/src/lib.rs`.
2. **Đăng ký 1 dòng trong `build_builtin_tools`** (`crates/agent-tools/src/lib.rs`):
   ```rust
   registry.register(MyNewTool::new(/* ... */))?;
   ```
   Nếu tool thao tác trực tiếp lên giao diện/chuột/bàn phím/cửa sổ, truyền thêm mutex dùng chung `input_lock` qua `with_exec_lock(...)` để các thao tác desktop luôn chạy tuần tự sạch sẽ. Không cần chỉnh sửa vòng lặp `live-session` hay mã nguồn `apps/gehihi-wibu/src/ui/` — hệ thống tự động gửi `FunctionDeclaration`, gộp `system_instruction`, hiển thị trạng thái bận và điều phối lời gọi hàm từ Gemini.
