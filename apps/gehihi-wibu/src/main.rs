#![cfg_attr(all(target_os = "windows", not(debug_assertions)), windows_subsystem = "windows")]

use std::sync::Arc;

use tracing_subscriber::EnvFilter;

use voice_audio::voice_fx::VoiceFxConfig;
use gehihi_wibu::avatar::{AvatarConfig, VrmaLibrary};
use gehihi_wibu::config::AppConfig;
use gehihi_wibu::ui::controller::RuntimeConfig;
use gehihi_wibu::ui::shell::run_adaptive_desktop;
use live_session::ToolRegistry;

#[cfg(debug_assertions)]
const DEFAULT_LOG_FILTER: &str = "info,gehihi_wibu=debug,agent_tools=debug,avatar_core=debug,avatar_wgpu=debug,desktop_io=debug,gemini_live=debug,live_session=debug,tavily_client=debug,vlm_client=debug,voice_audio=debug";
#[cfg(not(debug_assertions))]
const DEFAULT_LOG_FILTER: &str = "info";

fn main() -> anyhow::Result<()> {
    desktop_io::init_windows_dpi_awareness();
    dotenvy::dotenv().ok();

    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new(DEFAULT_LOG_FILTER));
    tracing_subscriber::fmt().with_env_filter(filter).init();

    let avatar_config = AvatarConfig::from_env();
    let (anim_dir, vrma_library) =
        VrmaLibrary::ensure_and_load_from_avatar_dir(&avatar_config.avatar_dir);
    let vrma_library = Arc::new(vrma_library);
    let action_clips = vrma_library.action_clip_names();
    let preloaded_vrma = Some((anim_dir, Arc::clone(&vrma_library)));
    let voice_fx_config = VoiceFxConfig::from_env();

    let self_window_region = desktop_io::control::new_self_window_region();

    let runtime_cfg = match AppConfig::from_env() {
        Ok(cfg) => {
            let mut builtin_cfg = cfg.to_builtin_tools_config(action_clips);
            builtin_cfg.self_window_region = Some(Arc::clone(&self_window_region));
            match agent_tools::build_builtin_tools(&builtin_cfg) {
                Ok(bundle) => RuntimeConfig {
                    app_config: Some(cfg),
                    avatar_config,
                    voice_fx_config,
                    startup_error: None,
                    tools: Arc::new(bundle.registry),
                    avatar_state_tx: Some(bundle.avatar_state_tx),
                    preloaded_vrma,
                    self_window_region: Arc::clone(&self_window_region),
                },
                Err(err) => {
                    tracing::warn!(error = %err, "Failed to initialize tool registry");
                    RuntimeConfig {
                        app_config: Some(cfg),
                        avatar_config,
                        voice_fx_config,
                        startup_error: Some(
                            "Không thể khởi tạo một số công cụ. Trợ lý vẫn hoạt động bình thường."
                                .to_string(),
                        ),
                        tools: Arc::new(ToolRegistry::new()),
                        avatar_state_tx: None,
                        preloaded_vrma,
                        self_window_region: Arc::clone(&self_window_region),
                    }
                }
            }
        }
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
                preloaded_vrma,
                self_window_region: Arc::clone(&self_window_region),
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
