use iced::{Color, Element, Task, Theme};
use iced_exwlshell::ExWlSettings;
use iced_exwlshell::layershell::application;
use iced_exwlshell::reexport::{Anchor, KeyboardInteractivity, Layer, LayerSize, Margin};
use iced_exwlshell::settings::LayerShellSettings;
use wayland_client::protocol::wl_registry;
use wayland_client::{Connection, Dispatch, QueueHandle};

use crate::cursor::AvatarAnchor;
use crate::ui::app::{AppMessage, DesktopApp};
use crate::ui::controller::RuntimeConfig;
use crate::ui::theme;

const LAYER_NAMESPACE: &str = "gehihi-talking-desktop-wibu";
const LAYER_MARGIN: i32 = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayCorner {
    TopRight,
    BottomRight,
    BottomLeft,
    TopLeft,
}

impl OverlayCorner {
    pub fn next(self) -> Self {
        match self {
            Self::TopRight => Self::BottomRight,
            Self::BottomRight => Self::BottomLeft,
            Self::BottomLeft => Self::TopLeft,
            Self::TopLeft => Self::TopRight,
        }
    }

    pub fn to_anchor(self) -> Anchor {
        match self {
            Self::TopRight => Anchor::Top | Anchor::Right,
            Self::BottomRight => Anchor::Bottom | Anchor::Right,
            Self::BottomLeft => Anchor::Bottom | Anchor::Left,
            Self::TopLeft => Anchor::Top | Anchor::Left,
        }
    }

    pub fn to_avatar_anchor(self) -> AvatarAnchor {
        match self {
            Self::TopRight => AvatarAnchor::TopRight,
            Self::BottomRight => AvatarAnchor::BottomRight,
            Self::BottomLeft => AvatarAnchor::BottomLeft,
            Self::TopLeft => AvatarAnchor::TopLeft,
        }
    }
}

#[derive(Default)]
struct RegistryProbeState {
    has_wlr_layer_shell: bool,
}

impl Dispatch<wl_registry::WlRegistry, ()> for RegistryProbeState {
    fn event(
        state: &mut Self,
        _proxy: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global { interface, .. } = event
            && interface == "zwlr_layer_shell_v1"
        {
            state.has_wlr_layer_shell = true;
        }
    }
}

/// Probe the active Wayland compositor registry for `zwlr_layer_shell_v1`.
///
/// Returns `false` cleanly on any connection or roundtrip error (never panics).
pub fn probe_wlr_layer_shell() -> bool {
    let Ok(conn) = Connection::connect_to_env() else {
        return false;
    };
    let display = conn.display();
    let mut event_queue = conn.new_event_queue::<RegistryProbeState>();
    let qh = event_queue.handle();
    let _registry = display.get_registry(&qh, ());
    let mut state = RegistryProbeState::default();
    if event_queue.roundtrip(&mut state).is_err() {
        return false;
    }
    state.has_wlr_layer_shell
}

#[iced_exwlshell::to_layer_message]
#[derive(Debug, Clone)]
enum LayerMessage {
    App(AppMessage),
    CycleCorner,
    CycleScale,
    CloseApp,
}

struct WaylandLayerApp {
    app: DesktopApp,
    corner: OverlayCorner,
}

impl WaylandLayerApp {
    fn new(runtime_cfg: RuntimeConfig) -> Self {
        let mut app = DesktopApp::new(runtime_cfg);
        app.set_avatar_anchor(OverlayCorner::TopRight.to_avatar_anchor());
        Self {
            app,
            corner: OverlayCorner::TopRight,
        }
    }

    fn update(&mut self, message: LayerMessage) -> Task<LayerMessage> {
        match message {
            LayerMessage::App(app_msg) => self.app.update(app_msg).map(LayerMessage::App),
            LayerMessage::CycleCorner => {
                self.corner = self.corner.next();
                self.app.set_avatar_anchor(self.corner.to_avatar_anchor());
                Task::done(LayerMessage::LayoutChange {
                    anchor: self.corner.to_anchor(),
                    size: surface_size(self.app.window_scale()),
                })
            }
            LayerMessage::CycleScale => {
                let next_scale = self.app.cycle_window_scale();
                Task::done(LayerMessage::LayoutChange {
                    anchor: self.corner.to_anchor(),
                    size: surface_size(next_scale),
                })
            }
            LayerMessage::CloseApp => {
                self.app.request_stop_if_active();
                iced::exit()
            }
            _ => Task::none(),
        }
    }

    fn subscription(&self) -> iced::Subscription<LayerMessage> {
        self.app.subscription().map(LayerMessage::App)
    }

    fn view(&self) -> Element<'_, LayerMessage> {
        self.app.view_with_overlay_controls(
            LayerMessage::App,
            LayerMessage::CycleCorner,
            LayerMessage::CycleScale,
            LayerMessage::CloseApp,
        )
    }
}

fn surface_size(scale: theme::WindowScalePreset) -> LayerSize {
    let (w, h) = scale.window_size_px();
    LayerSize::px(w, h)
}

/// Launch the desktop application inside a floating `wlr-layer-shell` surface.
pub fn run_wayland_layer_shell(runtime_cfg: RuntimeConfig) -> Result<(), iced_exwlshell::Error> {
    iced_exwlshell::disable_clipboard();

    let wl_settings = ExWlSettings {
        layer_settings: LayerShellSettings {
            anchor: OverlayCorner::TopRight.to_anchor(),
            layer: Layer::Top,
            exclusive_zone: 0,
            size: surface_size(theme::WindowScalePreset::OneX),
            margin: Margin {
                top: LAYER_MARGIN,
                right: LAYER_MARGIN,
                bottom: LAYER_MARGIN,
                left: LAYER_MARGIN,
            },
            keyboard_interactivity: KeyboardInteractivity::OnDemand,
            ..Default::default()
        },
        ..Default::default()
    };

    application(
        move || WaylandLayerApp::new(runtime_cfg.clone()),
        LAYER_NAMESPACE,
        WaylandLayerApp::update,
        WaylandLayerApp::view,
    )
    .subscription(WaylandLayerApp::subscription)
    .theme(|_: &WaylandLayerApp| Theme::Light)
    .style(|_state, _theme| iced::theme::Style {
        background_color: Color::TRANSPARENT,
        text_color: theme::INK_PRIMARY,
    })
    .wl_settings(wl_settings)
    .run()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlay_corner_cycles_through_all_four_corners_and_wraps() {
        let start = OverlayCorner::TopRight;
        let second = start.next();
        let third = second.next();
        let fourth = third.next();
        let wrapped = fourth.next();

        assert_eq!(second, OverlayCorner::BottomRight);
        assert_eq!(third, OverlayCorner::BottomLeft);
        assert_eq!(fourth, OverlayCorner::TopLeft);
        assert_eq!(wrapped, OverlayCorner::TopRight);
    }

    #[test]
    fn overlay_corner_maps_to_avatar_anchor() {
        assert_eq!(
            OverlayCorner::TopRight.to_avatar_anchor(),
            AvatarAnchor::TopRight
        );
        assert_eq!(
            OverlayCorner::BottomRight.to_avatar_anchor(),
            AvatarAnchor::BottomRight
        );
        assert_eq!(
            OverlayCorner::BottomLeft.to_avatar_anchor(),
            AvatarAnchor::BottomLeft
        );
        assert_eq!(
            OverlayCorner::TopLeft.to_avatar_anchor(),
            AvatarAnchor::TopLeft
        );
    }

    #[test]
    fn surface_size_matches_all_window_scale_presets() {
        assert_eq!(
            surface_size(theme::WindowScalePreset::Half),
            LayerSize::px(130, 160)
        );
        assert_eq!(
            surface_size(theme::WindowScalePreset::OneX),
            LayerSize::px(260, 320)
        );
        assert_eq!(
            surface_size(theme::WindowScalePreset::OnePointThreeX),
            LayerSize::px(338, 416)
        );
        assert_eq!(
            surface_size(theme::WindowScalePreset::OnePointSixX),
            LayerSize::px(416, 512)
        );
        assert_eq!(
            surface_size(theme::WindowScalePreset::TwoX),
            LayerSize::px(520, 640)
        );
    }

    #[test]
    fn wayland_layer_app_preserves_scale_across_corner_cycles() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let temp_dir = std::env::temp_dir().join(format!(
            "gehihi_wl_test_{}_{}",
            std::process::id(),
            unique
        ));
        std::fs::create_dir_all(&temp_dir).unwrap();

        let runtime_cfg = RuntimeConfig {
            app_config: None,
            avatar_config: crate::avatar::AvatarConfig {
                avatar_dir: temp_dir.clone(),
                avatar_model: None,
            },
            voice_fx_config: crate::audio::voice_fx::VoiceFxConfig::default(),
            startup_error: None,
            tools: std::sync::Arc::new(crate::tools::ToolRegistry::new()),
        };

        let mut layer_app = WaylandLayerApp::new(runtime_cfg);
        assert_eq!(layer_app.app.window_scale(), theme::WindowScalePreset::OneX);

        let _ = layer_app.update(LayerMessage::CycleScale);
        assert_eq!(
            layer_app.app.window_scale(),
            theme::WindowScalePreset::OnePointThreeX
        );

        let _ = layer_app.update(LayerMessage::CycleCorner);
        assert_eq!(layer_app.corner, OverlayCorner::BottomRight);
        assert_eq!(
            layer_app.app.window_scale(),
            theme::WindowScalePreset::OnePointThreeX
        );

        let _ = std::fs::remove_dir_all(&temp_dir);
    }
}
