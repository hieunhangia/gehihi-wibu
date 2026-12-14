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
                    size: surface_size(),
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
            LayerMessage::CloseApp,
        )
    }
}

fn surface_size() -> LayerSize {
    LayerSize::px(theme::WINDOW_WIDTH as u32, theme::WINDOW_HEIGHT as u32)
}

/// Launch the desktop application inside a floating `wlr-layer-shell` surface.
pub fn run_wayland_layer_shell(runtime_cfg: RuntimeConfig) -> Result<(), iced_exwlshell::Error> {
    iced_exwlshell::disable_clipboard();

    let wl_settings = ExWlSettings {
        layer_settings: LayerShellSettings {
            anchor: OverlayCorner::TopRight.to_anchor(),
            layer: Layer::Top,
            exclusive_zone: 0,
            size: surface_size(),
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
}
