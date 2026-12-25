use crate::platform::{DisplayServer, detect_display_server};
use crate::ui::controller::RuntimeConfig;
#[cfg(target_os = "linux")]
pub mod wayland;
#[cfg(target_os = "windows")]
pub mod win32;
pub mod winit;

use crate::ui::shell::winit::run_winit_window;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowShellMode {
    WaylandLayerShell,
    StandardWindow,
}

/// Select the window shell mode for the current environment.
///
/// Uses Wayland `wlr-layer-shell` automatically when running on Wayland and the compositor
/// advertises `zwlr_layer_shell_v1`; otherwise falls back to a standard `winit` window.
/// `probe_layer_shell` is only invoked when `display_server == DisplayServer::Wayland`.
pub fn select_shell_mode_with<P>(
    display_server: DisplayServer,
    probe_layer_shell: P,
) -> WindowShellMode
where
    P: FnOnce() -> bool,
{
    if display_server == DisplayServer::Wayland && probe_layer_shell() {
        WindowShellMode::WaylandLayerShell
    } else {
        WindowShellMode::StandardWindow
    }
}

pub fn select_shell_mode() -> WindowShellMode {
    #[cfg(target_os = "linux")]
    {
        select_shell_mode_with(
            detect_display_server(),
            crate::ui::shell::wayland::probe_wlr_layer_shell,
        )
    }

    #[cfg(not(target_os = "linux"))]
    {
        select_shell_mode_with(detect_display_server(), || false)
    }
}

pub fn run_adaptive_desktop(runtime_cfg: RuntimeConfig) -> anyhow::Result<()> {
    let mode = select_shell_mode();
    tracing::info!(?mode, "Starting desktop UI shell");

    match mode {
        WindowShellMode::WaylandLayerShell => {
            #[cfg(target_os = "linux")]
            {
                crate::ui::shell::wayland::run_wayland_layer_shell(runtime_cfg)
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
    fn wayland_with_layer_shell_selects_wayland_layer_shell() {
        let mode = select_shell_mode_with(DisplayServer::Wayland, || true);
        assert_eq!(mode, WindowShellMode::WaylandLayerShell);
    }

    #[test]
    fn wayland_without_layer_shell_falls_back_to_standard_window() {
        let mode = select_shell_mode_with(DisplayServer::Wayland, || false);
        assert_eq!(mode, WindowShellMode::StandardWindow);
    }

    #[test]
    fn windows_and_unknown_always_select_standard_window_without_probing() {
        for server in [DisplayServer::Windows, DisplayServer::Unknown] {
            let probed = Cell::new(false);
            let mode = select_shell_mode_with(server, || {
                probed.set(true);
                true
            });
            assert_eq!(mode, WindowShellMode::StandardWindow);
            assert!(!probed.get(), "probe must not be called on {server:?}");
        }
    }
}
