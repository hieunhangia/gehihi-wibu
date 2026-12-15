#![cfg_attr(all(target_os = "windows", not(debug_assertions)), windows_subsystem = "windows")]

use std::sync::Arc;

use tracing_subscriber::EnvFilter;

use gehihi_talking_desktop_wibu::audio::voice_fx::VoiceFxConfig;
use gehihi_talking_desktop_wibu::avatar::{AvatarConfig, VrmaLibrary};
use gehihi_talking_desktop_wibu::config::AppConfig;
use gehihi_talking_desktop_wibu::tools::ToolRegistry;
use gehihi_talking_desktop_wibu::ui::controller::RuntimeConfig;
use gehihi_talking_desktop_wibu::ui::shell::run_adaptive_desktop;

fn main() -> anyhow::Result<()> {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("info,gehihi_talking_desktop_wibu=debug"));
    tracing_subscriber::fmt().with_env_filter(filter).init();

    dotenvy::dotenv().ok();
    let _gpu_report = gehihi_talking_desktop_wibu::ui::gpu::configure_preferred_gpu_from_env();

    let avatar_config = AvatarConfig::from_env();
    let (_anim_dir, vrma_library) =
        VrmaLibrary::ensure_and_load_from_avatar_dir(&avatar_config.avatar_dir);
    let action_clips = vrma_library.action_clip_names();
    let voice_fx_config = VoiceFxConfig::from_env();

    let runtime_cfg = match AppConfig::from_env() {
        Ok(cfg) => match ToolRegistry::from_config_with_avatar_clips(&cfg, action_clips) {
            Ok(tools) => RuntimeConfig {
                app_config: Some(cfg),
                avatar_config,
                voice_fx_config,
                startup_error: None,
                tools: Arc::new(tools),
            },
            Err(err) => {
                tracing::warn!(error = %err, "Failed to initialize tool registry");
                RuntimeConfig {
                    app_config: Some(cfg),
                    avatar_config,
                    voice_fx_config,
                    startup_error: Some(
                        "Không thể khởi tạo công cụ tra cứu web. Trợ lý vẫn hoạt động bình thường."
                            .to_string(),
                    ),
                    tools: Arc::new(ToolRegistry::new()),
                }
            }
        },
        Err(err) => {
            tracing::warn!(error = %err, "Startup configuration missing or invalid");
            RuntimeConfig {
                app_config: None,
                avatar_config,
                voice_fx_config,
                startup_error: Some(
                    "Chưa tìm thấy cấu hình kết nối (tệp .env hoặc biến GEMINI_API_KEY, GEMINI_MODEL, GEMINI_VOICE). Bạn vui lòng kiểm tra lại cấu hình trước khi bấm Bắt đầu."
                        .to_string(),
                ),
                tools: Arc::new(ToolRegistry::new()),
            }
        }
    };

    if let Err(err) = run_adaptive_desktop(runtime_cfg) {
        tracing::error!(error = %err, "Desktop UI exited with an error");
        return Err(err);
    }

    Ok(())
}
