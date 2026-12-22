use desktop_io::screen::{DisplayServer, detect_display_server};
use crate::ui::controller::RuntimeConfig;
use crate::ui::winit_window::run_winit_window;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowShellMode {
    WaylandLayerShell,
    StandardWindow,
}

/// Select the window shell mode for the current environment.
///
/// `probe_layer_shell` is only invoked when `display_server == DisplayServer::Wayland`
/// and `GEHIHI_WINDOW_MODE` is not `"standard"` / `"window"`.
pub fn select_shell_mode_with<F, P>(
    display_server: DisplayServer,
    lookup_env: F,
    probe_layer_shell: P,
) -> WindowShellMode
where
    F: Fn(&str) -> Option<String>,
    P: FnOnce() -> bool,
{
    let raw_mode = lookup_env("GEHIHI_WINDOW_MODE");
    let normalized = raw_mode
        .as_deref()
        .map(str::trim)
        .unwrap_or("")
        .to_ascii_lowercase();

    match normalized.as_str() {
        "standard" | "window" => WindowShellMode::StandardWindow,
        "layer" | "layershell" => {
            if display_server == DisplayServer::Wayland && probe_layer_shell() {
                WindowShellMode::WaylandLayerShell
            } else {
                tracing::warn!(
                    ?display_server,
                    "GEHIHI_WINDOW_MODE=layershell requested, but zwlr_layer_shell_v1 is unavailable; falling back to standard window"
                );
                WindowShellMode::StandardWindow
            }
        }
        _ => {
            if display_server == DisplayServer::Wayland && probe_layer_shell() {
                WindowShellMode::WaylandLayerShell
            } else {
                WindowShellMode::StandardWindow
            }
        }
    }
}

pub fn select_shell_mode() -> WindowShellMode {
    #[cfg(target_os = "linux")]
    {
        select_shell_mode_with(
            detect_display_server(),
            |key| std::env::var(key).ok(),
            crate::ui::wayland_layer::probe_wlr_layer_shell,
        )
    }

    #[cfg(not(target_os = "linux"))]
    {
        select_shell_mode_with(
            detect_display_server(),
            |key| std::env::var(key).ok(),
            || false,
        )
    }
}

pub fn run_adaptive_desktop(runtime_cfg: RuntimeConfig) -> anyhow::Result<()> {
    let mode = select_shell_mode();
    tracing::info!(?mode, "Starting desktop UI shell");

    match mode {
        WindowShellMode::WaylandLayerShell => {
            #[cfg(target_os = "linux")]
            {
                crate::ui::wayland_layer::run_wayland_layer_shell(runtime_cfg)
                    .map_err(|err| anyhow::anyhow!("Wayland layer-shell error: {err}"))
            }
            #[cfg(not(target_os = "linux"))]
            {
                run_winit_window(runtime_cfg)
                    .map_err(|err| anyhow::anyhow!("Standard window error: {err}"))
            }
        }
        WindowShellMode::StandardWindow => run_winit_window(runtime_cfg)
            .map_err(|err| anyhow::anyhow!("Standard window error: {err}")),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    #[test]
    fn wayland_auto_with_layer_shell_selects_wayland_layer_shell() {
        let mode = select_shell_mode_with(DisplayServer::Wayland, |_| None, || true);
        assert_eq!(mode, WindowShellMode::WaylandLayerShell);

        let mode_auto = select_shell_mode_with(
            DisplayServer::Wayland,
            |k| (k == "GEHIHI_WINDOW_MODE").then(|| "auto".to_string()),
            || true,
        );
        assert_eq!(mode_auto, WindowShellMode::WaylandLayerShell);
    }

    #[test]
    fn wayland_auto_without_layer_shell_falls_back_to_standard_window() {
        let mode = select_shell_mode_with(DisplayServer::Wayland, |_| None, || false);
        assert_eq!(mode, WindowShellMode::StandardWindow);
    }

    #[test]
    fn wayland_standard_override_skips_probe_and_selects_standard_window() {
        let probed = Cell::new(false);
        let mode = select_shell_mode_with(
            DisplayServer::Wayland,
            |k| (k == "GEHIHI_WINDOW_MODE").then(|| "standard".to_string()),
            || {
                probed.set(true);
                true
            },
        );
        assert_eq!(mode, WindowShellMode::StandardWindow);
        assert!(!probed.get(), "probe must not be called when GEHIHI_WINDOW_MODE=standard");
    }

    #[test]
    fn wayland_layershell_override_falls_back_gracefully_when_probe_false() {
        let mode = select_shell_mode_with(
            DisplayServer::Wayland,
            |k| (k == "GEHIHI_WINDOW_MODE").then(|| "layershell".to_string()),
            || false,
        );
        assert_eq!(mode, WindowShellMode::StandardWindow);
    }

    #[test]
    fn windows_and_unknown_always_select_standard_window_without_probing() {
        for server in [DisplayServer::Windows, DisplayServer::Unknown] {
            let probed = Cell::new(false);
            let mode = select_shell_mode_with(
                server,
                |k| (k == "GEHIHI_WINDOW_MODE").then(|| "layershell".to_string()),
                || {
                    probed.set(true);
                    true
                },
            );
            assert_eq!(mode, WindowShellMode::StandardWindow);
            assert!(!probed.get(), "probe must not be called on {server:?}");
        }
    }
}
