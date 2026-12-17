#![cfg_attr(all(target_os = "windows", not(debug_assertions)), windows_subsystem = "windows")]

use std::sync::Arc;

use tracing_subscriber::EnvFilter;

use voice_audio::voice_fx::VoiceFxConfig;
use gehihi_wibu::avatar::{AvatarConfig, VrmaLibrary};
use gehihi_wibu::config::AppConfig;
use gehihi_wibu::ui::controller::RuntimeConfig;
use gehihi_wibu::ui::shell::run_adaptive_desktop;
use live_session::ToolRegistry;

const DEFAULT_LOG_FILTER: &str = "info,gehihi_wibu=debug,agent_tools=debug,avatar_core=debug,avatar_wgpu=debug,desktop_io=debug,gemini_live=debug,live_session=debug,tavily_client=debug,voice_audio=debug";

fn main() -> anyhow::Result<()> {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new(DEFAULT_LOG_FILTER));
    tracing_subscriber::fmt().with_env_filter(filter).init();

    dotenvy::dotenv().ok();
    let _gpu_report = gehihi_wibu::ui::gpu::configure_preferred_gpu_from_env();

    let avatar_config = AvatarConfig::from_env();
    let (_anim_dir, vrma_library) =
        VrmaLibrary::ensure_and_load_from_avatar_dir(&avatar_config.avatar_dir);
    let action_clips = vrma_library.action_clip_names();
    let voice_fx_config = VoiceFxConfig::from_env();

    let runtime_cfg = match AppConfig::from_env() {
        Ok(cfg) => match agent_tools::build_builtin_tools(&cfg.to_builtin_tools_config(action_clips)) {
            Ok(bundle) => RuntimeConfig {
                app_config: Some(cfg),
                avatar_config,
                voice_fx_config,
                startup_error: None,
                tools: Arc::new(bundle.registry),
                avatar_state_tx: Some(bundle.avatar_state_tx),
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
                    avatar_state_tx: None,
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
                avatar_state_tx: None,
            }
        }
    };

    if let Err(err) = run_adaptive_desktop(runtime_cfg) {
        tracing::error!(error = %err, "Desktop UI exited with an error");
        return Err(err);
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_log_filter_parses_cleanly() {
        assert!(EnvFilter::try_new(DEFAULT_LOG_FILTER).is_ok());
    }
}
