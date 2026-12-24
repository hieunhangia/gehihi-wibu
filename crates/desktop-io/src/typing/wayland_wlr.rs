//! Native wlroots Wayland input, clipboard, and lazy ScreenCast snapshot backend
//! using `zwp_virtual_keyboard_v1`, `zwlr_virtual_pointer_v1` (v2), and
//! `ext-data-control-v1`.

use std::env;
use std::io::{ErrorKind, Seek, SeekFrom, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use rustix::fs::{MemfdFlags, SealFlags, fcntl_add_seals, memfd_create};
use tokio::io::unix::AsyncFd;
use tokio::runtime::Builder;
use tokio::sync::{mpsc, oneshot};
use wayland_client::backend::WaylandError;
#[cfg(feature = "control")]
use wayland_client::protocol::wl_output::{self, WlOutput};
#[cfg(feature = "control")]
use wayland_client::protocol::wl_pointer::{Axis, AxisSource, ButtonState};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::WlSeat;
use wayland_client::protocol::wl_keyboard::KeymapFormat;
use wayland_client::{Connection, Dispatch, QueueHandle};
#[cfg(feature = "control")]
use wayland_client::Proxy as _;
use wayland_protocols::ext::data_control::v1::client::ext_data_control_device_v1::{
    self, ExtDataControlDeviceV1,
};
use wayland_protocols::ext::data_control::v1::client::ext_data_control_manager_v1::ExtDataControlManagerV1;
use wayland_protocols::ext::data_control::v1::client::ext_data_control_offer_v1::{
    self, ExtDataControlOfferV1,
};
use wayland_protocols::ext::data_control::v1::client::ext_data_control_source_v1::{
    self, ExtDataControlSourceV1,
};
#[cfg(feature = "control")]
use wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_manager_v1::ZxdgOutputManagerV1;
#[cfg(feature = "control")]
use wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_v1::{self, ZxdgOutputV1};
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1;
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1;
#[cfg(feature = "control")]
use wayland_protocols_wlr::virtual_pointer::v1::client::zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1;
#[cfg(feature = "control")]
use wayland_protocols_wlr::virtual_pointer::v1::client::zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1;

#[cfg(feature = "control")]
use ashpd::desktop::screencast::{
    CursorMode, OpenPipeWireRemoteOptions, Screencast, SelectSourcesOptions, SourceType,
};
#[cfg(feature = "control")]
use ashpd::desktop::{PersistMode, Session};

#[cfg(feature = "control")]
use crate::control::wayland_ext_capture;
#[cfg(feature = "control")]
use crate::control::wayland_pw::PipeWireSnapshotReceiver;
#[cfg(feature = "control")]
use crate::control::{
    DEFAULT_DRAG_STEPS, mouse_button_to_evdev, run_click_with, run_drag_with,
};
#[cfg(feature = "control")]
use platform_ports::{
    MouseButton, NormalizedPoint, PointerPort, ScreenSnapshot, ScreenSnapshotPort, ScrollDirection,
    validate_scroll_ticks,
};
#[cfg(feature = "control")]
use crate::screen::frame::encode_frame_jpeg;
#[cfg(feature = "control")]
use crate::token_store::{clear_restore_token, load_restore_token, save_restore_token};
use crate::typing::wayland::{
    ADVERTISED_TEXT_MIMES, DEFAULT_CLIPBOARD_TIMEOUT, MAX_CLIPBOARD_BYTES,
    TRANSFER_WRITE_TIMEOUT, decode_clipboard_bytes, encode_clipboard_bytes,
    read_owned_fd_with_timeout, select_preferred_text_mime, write_owned_fd_with_timeout,
};
#[cfg(feature = "control")]
use crate::typing::wayland_eis::PortalStreamInfo;
#[cfg(feature = "control")]
use crate::typing::wayland::{
    DEFAULT_PORTAL_START_TIMEOUT, HANDSHAKE_TIMEOUT, close_portal_session,
    is_portal_cancelled_error, restore_token_path,
};
use crate::typing::{key_code_to_evdev, send_key_combo_with};
use platform_ports::{ClipboardPort, KeyCombo, KeyboardPort};

const KEY_HOLD_DELAY: Duration = Duration::from_millis(10);
#[cfg(feature = "control")]
const POINTER_SETTLE_DELAY: Duration = Duration::from_millis(20);
#[cfg(feature = "control")]
const POINTER_HOLD_DELAY: Duration = Duration::from_millis(15);
#[cfg(feature = "control")]
const DOUBLE_CLICK_GAP: Duration = Duration::from_millis(50);
#[cfg(feature = "control")]
const DRAG_STEP_DELAY: Duration = Duration::from_millis(15);
#[cfg(feature = "control")]
const SNAPSHOT_TIMEOUT: Duration = Duration::from_secs(3);
#[cfg(feature = "control")]
const WLR_SCREENCAST_TOKEN_FILE: &str = "wayland_wlr_screencast_restore_token";

const CLIPBOARD_UNSUPPORTED_MSG: &str =
    "Wayland data-control clipboard is not supported by the active compositor (missing ext-data-control-v1)";
const CLIPBOARD_FINISHED_MSG: &str =
    "Wayland data-control device was invalidated by the compositor";

#[cfg_attr(not(feature = "control"), allow(dead_code))]
pub(crate) const WLR_POINTER_EXTENT: u32 = 65_535;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct WaylandProtocolSupport {
    pub has_virtual_keyboard: bool,
    pub has_virtual_pointer: bool,
    pub has_ext_data_control: bool,
    pub desktop_env: Option<String>,
    pub has_hyprland_env: bool,
    pub has_sway_env: bool,
    pub has_niri_env: bool,
}

#[cfg(feature = "control")]
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct WlrOutputMeta {
    pub name: Option<String>,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// Select the best matching `wl_output` index for a ScreenCast [`PortalStreamInfo`].
///
/// Priority order:
/// 1. Exact match on non-empty `stream.mapping_id == out.name`.
/// 2. Exact match on `(stream.position, stream.logical_size) == ((out.x, out.y), (out.width, out.height))`.
/// 3. Exact match on `stream.position == (out.x, out.y)`.
/// 4. Exact match on `stream.logical_size == (out.width, out.height)`.
/// 5. Fallback to `Some(0)` if `!outputs.is_empty()`, else `None`.
#[cfg(feature = "control")]
pub(crate) fn select_wlr_output(
    outputs: &[WlrOutputMeta],
    stream: &PortalStreamInfo,
) -> Option<usize> {
    if outputs.is_empty() {
        return None;
    }

    if let Some(ref mid) = stream.mapping_id
        && !mid.is_empty()
        && let Some(idx) = outputs
            .iter()
            .position(|o| o.name.as_deref() == Some(mid.as_str()))
    {
        return Some(idx);
    }

    if let (Some((sx, sy)), Some((sw, sh))) = (stream.position, stream.logical_size)
        && let Some(idx) = outputs
            .iter()
            .position(|o| o.x == sx && o.y == sy && o.width == sw && o.height == sh)
    {
        return Some(idx);
    }

    if let Some((sx, sy)) = stream.position
        && let Some(idx) = outputs.iter().position(|o| o.x == sx && o.y == sy)
    {
        return Some(idx);
    }

    if let Some((sw, sh)) = stream.logical_size
        && let Some(idx) = outputs
            .iter()
            .position(|o| o.width == sw && o.height == sh)
    {
        return Some(idx);
    }

    Some(0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WaylandBackendKind {
    PortalEis,
    Wlr,
}

pub(crate) fn select_wayland_backend(
    support: &WaylandProtocolSupport,
    include_control: bool,
) -> WaylandBackendKind {
    let is_gnome_or_kde = support.desktop_env.as_deref().is_some_and(|env_val| {
        env_val.split(':').any(|tok| {
            let t = tok.trim().to_ascii_lowercase();
            t.contains("gnome") || t == "kde" || t.contains("plasma")
        })
    });
    let is_explicit_wlr_env =
        support.has_hyprland_env || support.has_sway_env || support.has_niri_env;

    if is_gnome_or_kde && !is_explicit_wlr_env {
        return WaylandBackendKind::PortalEis;
    }

    if support.has_virtual_keyboard && (!include_control || support.has_virtual_pointer) {
        return WaylandBackendKind::Wlr;
    }

    WaylandBackendKind::PortalEis
}

pub(crate) fn modifier_bit_for_evdev(evdev_keycode: u32) -> u32 {
    match evdev_keycode {
        29 => 1 << 2,  // Ctrl
        42 => 1 << 0,  // Shift
        56 => 1 << 3,  // Alt / Mod1
        125 => 1 << 6, // Super / Mod4
        _ => 0,
    }
}

/// Self-contained valid XKB v1 keymap covering every [`crate::typing::KeyCode`] variant
/// with XKB keycode = `evdev + 8`.
pub(crate) fn build_minimal_xkb_keymap() -> String {
    r#"xkb_keymap {
xkb_keycodes "evdev_minimal" {
    minimum = 8;
    maximum = 255;
    <ESC>  = 9;
    <AE01> = 10;
    <AE02> = 11;
    <AE03> = 12;
    <AE04> = 13;
    <AE05> = 14;
    <AE06> = 15;
    <AE07> = 16;
    <AE08> = 17;
    <AE09> = 18;
    <AE10> = 19;
    <AE11> = 20;
    <AE12> = 21;
    <BKSP> = 22;
    <TAB>  = 23;
    <AD01> = 24;
    <AD02> = 25;
    <AD03> = 26;
    <AD04> = 27;
    <AD05> = 28;
    <AD06> = 29;
    <AD07> = 30;
    <AD08> = 31;
    <AD09> = 32;
    <AD10> = 33;
    <AD11> = 34;
    <AD12> = 35;
    <RTRN> = 36;
    <LCTL> = 37;
    <AC01> = 38;
    <AC02> = 39;
    <AC03> = 40;
    <AC04> = 41;
    <AC05> = 42;
    <AC06> = 43;
    <AC07> = 44;
    <AC08> = 45;
    <AC09> = 46;
    <AC10> = 47;
    <AC11> = 48;
    <TLDE> = 49;
    <LFSH> = 50;
    <BKSL> = 51;
    <AB01> = 52;
    <AB02> = 53;
    <AB03> = 54;
    <AB04> = 55;
    <AB05> = 56;
    <AB06> = 57;
    <AB07> = 58;
    <AB08> = 59;
    <AB09> = 60;
    <AB10> = 61;
    <LALT> = 64;
    <SPCE> = 65;
    <FK01> = 67;
    <FK02> = 68;
    <FK03> = 69;
    <FK04> = 70;
    <FK05> = 71;
    <FK06> = 72;
    <FK07> = 73;
    <FK08> = 74;
    <FK09> = 75;
    <FK10> = 76;
    <FK11> = 95;
    <FK12> = 96;
    <PRSC> = 107;
    <HOME> = 110;
    <UP>   = 111;
    <PGUP> = 112;
    <LEFT> = 113;
    <RGHT> = 114;
    <END>  = 115;
    <DOWN> = 116;
    <PGDN> = 117;
    <INS>  = 118;
    <DELE> = 119;
    <MUTE> = 121;
    <VOL-> = 122;
    <VOL+> = 123;
    <LWIN> = 133;
    <NEXT> = 171;
    <PLAY> = 172;
    <PREV> = 173;
    <STOP> = 174;
    <BRDN> = 232;
    <BRUP> = 233;
};
xkb_types "minimal" {
    type "ONE_LEVEL" {
        modifiers = none;
        level_name[Level1] = "Any";
    };
    type "TWO_LEVEL" {
        modifiers = Shift;
        map[Shift] = Level2;
        level_name[Level1] = "Base";
        level_name[Level2] = "Shift";
    };
    type "ALPHABETIC" {
        modifiers = Shift;
        map[Shift] = Level2;
        level_name[Level1] = "Base";
        level_name[Level2] = "Caps";
    };
};
xkb_compatibility "minimal" {
    interpret Any+AnyOf(all) {
        action = SetMods(modifiers=modMapMods);
    };
};
xkb_symbols "us_minimal" {
    name[Group1] = "English (US)";

    key <ESC>  { [ Escape ] };
    key <AE01> { [ 1, exclam ] };
    key <AE02> { [ 2, at ] };
    key <AE03> { [ 3, numbersign ] };
    key <AE04> { [ 4, dollar ] };
    key <AE05> { [ 5, percent ] };
    key <AE06> { [ 6, asciicircum ] };
    key <AE07> { [ 7, ampersand ] };
    key <AE08> { [ 8, asterisk ] };
    key <AE09> { [ 9, parenleft ] };
    key <AE10> { [ 0, parenright ] };
    key <AE11> { [ minus, underscore ] };
    key <AE12> { [ equal, plus ] };
    key <BKSP> { [ BackSpace ] };
    key <TAB>  { [ Tab ] };

    key <AD01> { [ q, Q ] };
    key <AD02> { [ w, W ] };
    key <AD03> { [ e, E ] };
    key <AD04> { [ r, R ] };
    key <AD05> { [ t, T ] };
    key <AD06> { [ y, Y ] };
    key <AD07> { [ u, U ] };
    key <AD08> { [ i, I ] };
    key <AD09> { [ o, O ] };
    key <AD10> { [ p, P ] };
    key <AD11> { [ bracketleft, braceleft ] };
    key <AD12> { [ bracketright, braceright ] };
    key <RTRN> { [ Return ] };

    key <LCTL> { [ Control_L ] };
    key <AC01> { [ a, A ] };
    key <AC02> { [ s, S ] };
    key <AC03> { [ d, D ] };
    key <AC04> { [ f, F ] };
    key <AC05> { [ g, G ] };
    key <AC06> { [ h, H ] };
    key <AC07> { [ j, J ] };
    key <AC08> { [ k, K ] };
    key <AC09> { [ l, L ] };
    key <AC10> { [ semicolon, colon ] };
    key <AC11> { [ apostrophe, quotedbl ] };
    key <TLDE> { [ grave, asciitilde ] };

    key <LFSH> { [ Shift_L ] };
    key <BKSL> { [ backslash, bar ] };
    key <AB01> { [ z, Z ] };
    key <AB02> { [ x, X ] };
    key <AB03> { [ c, C ] };
    key <AB04> { [ v, V ] };
    key <AB05> { [ b, B ] };
    key <AB06> { [ n, N ] };
    key <AB07> { [ m, M ] };
    key <AB08> { [ comma, less ] };
    key <AB09> { [ period, greater ] };
    key <AB10> { [ slash, question ] };

    key <LALT> { [ Alt_L ] };
    key <SPCE> { [ space ] };

    key <FK01> { [ F1 ] };
    key <FK02> { [ F2 ] };
    key <FK03> { [ F3 ] };
    key <FK04> { [ F4 ] };
    key <FK05> { [ F5 ] };
    key <FK06> { [ F6 ] };
    key <FK07> { [ F7 ] };
    key <FK08> { [ F8 ] };
    key <FK09> { [ F9 ] };
    key <FK10> { [ F10 ] };
    key <FK11> { [ F11 ] };
    key <FK12> { [ F12 ] };

    key <PRSC> { [ Print ] };
    key <HOME> { [ Home ] };
    key <UP>   { [ Up ] };
    key <PGUP> { [ Prior ] };
    key <LEFT> { [ Left ] };
    key <RGHT> { [ Right ] };
    key <END>  { [ End ] };
    key <DOWN> { [ Down ] };
    key <PGDN> { [ Next ] };
    key <INS>  { [ Insert ] };
    key <DELE> { [ Delete ] };

    key <MUTE> { [ XF86AudioMute ] };
    key <VOL-> { [ XF86AudioLowerVolume ] };
    key <VOL+> { [ XF86AudioRaiseVolume ] };
    key <LWIN> { [ Super_L ] };
    key <NEXT> { [ XF86AudioNext ] };
    key <PLAY> { [ XF86AudioPlay ] };
    key <PREV> { [ XF86AudioPrev ] };
    key <STOP> { [ XF86AudioStop ] };
    key <BRDN> { [ XF86MonBrightnessDown ] };
    key <BRUP> { [ XF86MonBrightnessUp ] };

    modifier_map Shift   { <LFSH> };
    modifier_map Control { <LCTL> };
    modifier_map Mod1    { <LALT> };
    modifier_map Mod4    { <LWIN> };
};
};
"#
    .to_string()
}

#[cfg(feature = "control")]
pub(crate) fn normalized_to_wlr_extent(point: NormalizedPoint, extent: u32) -> Result<(u32, u32)> {
    if extent == 0 {
        bail!("wlroots virtual pointer extent must be greater than zero");
    }
    let max_f = extent as f64;
    let x = (point.x * max_f).round().clamp(0.0, max_f) as u32;
    let y = (point.y * max_f).round().clamp(0.0, max_f) as u32;
    Ok((x, y))
}

#[cfg(feature = "control")]
pub(crate) fn scroll_to_wlr_axis(direction: ScrollDirection, ticks: u32) -> (bool, i32, f64) {
    match direction {
        ScrollDirection::Up => (false, -(ticks as i32), -(ticks as f64) * 15.0),
        ScrollDirection::Down => (false, ticks as i32, (ticks as f64) * 15.0),
        ScrollDirection::Left => (true, -(ticks as i32), -(ticks as f64) * 15.0),
        ScrollDirection::Right => (true, ticks as i32, (ticks as f64) * 15.0),
    }
}

struct ProbeState {
    support: WaylandProtocolSupport,
}

impl Dispatch<WlRegistry, ()> for ProbeState {
    fn event(
        state: &mut Self,
        _registry: &WlRegistry,
        event: wl_registry::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global { interface, .. } = event {
            match interface.as_str() {
                "zwp_virtual_keyboard_manager_v1" => state.support.has_virtual_keyboard = true,
                "zwlr_virtual_pointer_manager_v1" => state.support.has_virtual_pointer = true,
                "ext_data_control_manager_v1" => state.support.has_ext_data_control = true,
                _ => {}
            }
        }
    }
}

fn env_is_non_empty(name: &str) -> bool {
    env::var_os(name).is_some_and(|v| !v.is_empty())
}

pub(crate) fn probe_wayland_protocols() -> Result<WaylandProtocolSupport> {
    let conn = Connection::connect_to_env()
        .context("failed to connect to Wayland display for protocol probe")?;
    let display = conn.display();
    let mut event_queue = conn.new_event_queue::<ProbeState>();
    let qh = event_queue.handle();

    let mut state = ProbeState {
        support: WaylandProtocolSupport {
            desktop_env: env::var("XDG_CURRENT_DESKTOP")
                .ok()
                .filter(|s| !s.trim().is_empty()),
            has_hyprland_env: env_is_non_empty("HYPRLAND_INSTANCE_SIGNATURE"),
            has_sway_env: env_is_non_empty("SWAYSOCK"),
            has_niri_env: env_is_non_empty("NIRI_SOCKET"),
            ..WaylandProtocolSupport::default()
        },
    };

    let _registry = display.get_registry(&qh, ());
    event_queue
        .roundtrip(&mut state)
        .context("Wayland registry roundtrip failed during protocol probe")?;

    Ok(state.support)
}

#[cfg(feature = "control")]
struct TrackedOutput {
    global_name: u32,
    output: WlOutput,
    xdg_output: Option<ZxdgOutputV1>,
    has_logical_pos: bool,
    has_logical_size: bool,
    meta: WlrOutputMeta,
}

struct PendingOffer {
    offer: ExtDataControlOfferV1,
    mimes: Vec<String>,
}

struct WlrState {
    seat: Option<WlSeat>,
    #[cfg(feature = "control")]
    outputs: Vec<TrackedOutput>,
    #[cfg(feature = "control")]
    bound_output_global: Option<u32>,
    #[cfg(feature = "control")]
    xdg_output_mgr: Option<ZxdgOutputManagerV1>,
    #[cfg(feature = "control")]
    has_ext_copy_capture_mgr: bool,
    #[cfg(feature = "control")]
    has_ext_output_source_mgr: bool,
    vk_mgr: Option<ZwpVirtualKeyboardManagerV1>,
    #[cfg(feature = "control")]
    vp_mgr: Option<(ZwlrVirtualPointerManagerV1, u32)>,
    ext_dc_mgr: Option<ExtDataControlManagerV1>,
    clipboard_finished: bool,
    pending_offers: Vec<PendingOffer>,
    current_offer: Option<PendingOffer>,
    active_source: Option<ExtDataControlSourceV1>,
    owned_text: Option<String>,
}

impl WlrState {
    fn new() -> Self {
        Self {
            seat: None,
            #[cfg(feature = "control")]
            outputs: Vec::new(),
            #[cfg(feature = "control")]
            bound_output_global: None,
            #[cfg(feature = "control")]
            xdg_output_mgr: None,
            #[cfg(feature = "control")]
            has_ext_copy_capture_mgr: false,
            #[cfg(feature = "control")]
            has_ext_output_source_mgr: false,
            vk_mgr: None,
            #[cfg(feature = "control")]
            vp_mgr: None,
            ext_dc_mgr: None,
            clipboard_finished: false,
            pending_offers: Vec::new(),
            current_offer: None,
            active_source: None,
            owned_text: None,
        }
    }

    #[cfg(feature = "control")]
    fn attach_xdg_outputs(&mut self, qh: &QueueHandle<Self>) {
        let Some(ref mgr) = self.xdg_output_mgr else {
            return;
        };
        for out in &mut self.outputs {
            if out.xdg_output.is_none() {
                out.xdg_output = Some(mgr.get_xdg_output(&out.output, qh, out.global_name));
            }
        }
    }

    #[cfg(feature = "control")]
    fn supports_ext_image_copy_capture(&self) -> bool {
        self.has_ext_copy_capture_mgr && self.has_ext_output_source_mgr
    }

    #[cfg(feature = "control")]
    fn bound_output_name(&self) -> Option<String> {
        let global = self.bound_output_global?;
        self.outputs
            .iter()
            .find(|o| o.global_name == global)
            .and_then(|o| o.meta.name.clone())
    }

    fn invalidate_clipboard(&mut self) {
        self.clipboard_finished = true;
        if let Some(old) = self.current_offer.take() {
            old.offer.destroy();
        }
        for pending in self.pending_offers.drain(..) {
            pending.offer.destroy();
        }
        if let Some(src) = self.active_source.take() {
            src.destroy();
        }
        self.owned_text = None;
    }

    fn record_ext_offer_mime(&mut self, offer: &ExtDataControlOfferV1, mime: String) {
        if let Some(pending) = self.pending_offers.iter_mut().find(|p| p.offer == *offer) {
            pending.mimes.push(mime);
        } else if let Some(cur) = self.current_offer.as_mut()
            && cur.offer == *offer
        {
            cur.mimes.push(mime);
        }
    }

    fn set_selection_ext(&mut self, offer: Option<ExtDataControlOfferV1>) {
        if let Some(old) = self.current_offer.take() {
            old.offer.destroy();
        }
        if let Some(new_offer) = offer {
            if let Some(idx) = self
                .pending_offers
                .iter()
                .position(|p| p.offer == new_offer)
            {
                self.current_offer = Some(self.pending_offers.swap_remove(idx));
            } else {
                self.current_offer = Some(PendingOffer {
                    offer: new_offer,
                    mimes: Vec::new(),
                });
            }
        }
    }

    fn handle_send_request(&self, mime_type: String, fd: OwnedFd) {
        let payload = if ADVERTISED_TEXT_MIMES.contains(&mime_type.as_str()) {
            self.owned_text.clone()
        } else {
            None
        };

        let Some(text) = payload else {
            drop(fd);
            return;
        };

        tokio::spawn(async move {
            let encoded = encode_clipboard_bytes(&mime_type, &text);
            let _ = write_owned_fd_with_timeout(fd, encoded, TRANSFER_WRITE_TIMEOUT).await;
        });
    }
}

impl Dispatch<WlRegistry, ()> for WlrState {
    fn event(
        state: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        _data: &(),
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } => match interface.as_str() {
                "wl_seat" if state.seat.is_none() => {
                    state.seat = Some(registry.bind::<WlSeat, _, _>(name, version.min(7), qh, ()));
                }
                #[cfg(feature = "control")]
                "wl_output" => {
                    if !state.outputs.iter().any(|o| o.global_name == name) {
                        let output =
                            registry.bind::<WlOutput, _, _>(name, version.min(4), qh, name);
                        let xdg_output = state
                            .xdg_output_mgr
                            .as_ref()
                            .map(|mgr| mgr.get_xdg_output(&output, qh, name));
                        state.outputs.push(TrackedOutput {
                            global_name: name,
                            output,
                            xdg_output,
                            has_logical_pos: false,
                            has_logical_size: false,
                            meta: WlrOutputMeta::default(),
                        });
                    }
                }
                #[cfg(feature = "control")]
                "zxdg_output_manager_v1" if state.xdg_output_mgr.is_none() => {
                    state.xdg_output_mgr = Some(registry.bind::<ZxdgOutputManagerV1, _, _>(
                        name,
                        version.min(3),
                        qh,
                        (),
                    ));
                    state.attach_xdg_outputs(qh);
                }
                #[cfg(feature = "control")]
                "ext_image_copy_capture_manager_v1" => {
                    state.has_ext_copy_capture_mgr = true;
                }
                #[cfg(feature = "control")]
                "ext_output_image_capture_source_manager_v1" => {
                    state.has_ext_output_source_mgr = true;
                }
                "zwp_virtual_keyboard_manager_v1" if state.vk_mgr.is_none() => {
                    state.vk_mgr = Some(registry.bind::<ZwpVirtualKeyboardManagerV1, _, _>(
                        name,
                        version.min(1),
                        qh,
                        (),
                    ));
                }
                #[cfg(feature = "control")]
                "zwlr_virtual_pointer_manager_v1" if state.vp_mgr.is_none() => {
                    let bound_ver = version.min(2);
                    let mgr = registry.bind::<ZwlrVirtualPointerManagerV1, _, _>(
                        name,
                        bound_ver,
                        qh,
                        (),
                    );
                    state.vp_mgr = Some((mgr, bound_ver));
                }
                "ext_data_control_manager_v1" if state.ext_dc_mgr.is_none() => {
                    state.ext_dc_mgr = Some(registry.bind::<ExtDataControlManagerV1, _, _>(
                        name,
                        version.min(1),
                        qh,
                        (),
                    ));
                }
                _ => {}
            },
            #[cfg(feature = "control")]
            wl_registry::Event::GlobalRemove { name } => {
                if let Some(idx) = state.outputs.iter().position(|o| o.global_name == name) {
                    let removed = state.outputs.remove(idx);
                    if let Some(xdg_out) = removed.xdg_output {
                        xdg_out.destroy();
                    }
                    if removed.output.version() >= 3 {
                        removed.output.release();
                    }
                    if state.bound_output_global == Some(name) {
                        state.bound_output_global = None;
                    }
                }
            }
            _ => {}
        }
    }
}

#[cfg(feature = "control")]
impl Dispatch<WlOutput, u32> for WlrState {
    fn event(
        state: &mut Self,
        _proxy: &WlOutput,
        event: wl_output::Event,
        global_name: &u32,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        let Some(entry) = state
            .outputs
            .iter_mut()
            .find(|o| o.global_name == *global_name)
        else {
            return;
        };

        match event {
            wl_output::Event::Name { name } => {
                entry.meta.name = Some(name);
            }
            wl_output::Event::Geometry { x, y, .. } if !entry.has_logical_pos => {
                entry.meta.x = x;
                entry.meta.y = y;
            }
            wl_output::Event::Mode {
                flags,
                width,
                height,
                ..
            } if !entry.has_logical_size
                && flags
                    .into_result()
                    .is_ok_and(|m| m.contains(wl_output::Mode::Current))
                && width > 0
                && height > 0 =>
            {
                entry.meta.width = width as u32;
                entry.meta.height = height as u32;
            }
            _ => {}
        }
    }
}

#[cfg(feature = "control")]
impl Dispatch<ZxdgOutputV1, u32> for WlrState {
    fn event(
        state: &mut Self,
        _proxy: &ZxdgOutputV1,
        event: zxdg_output_v1::Event,
        global_name: &u32,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        let Some(entry) = state
            .outputs
            .iter_mut()
            .find(|o| o.global_name == *global_name)
        else {
            return;
        };

        match event {
            zxdg_output_v1::Event::LogicalPosition { x, y } => {
                entry.meta.x = x;
                entry.meta.y = y;
                entry.has_logical_pos = true;
            }
            zxdg_output_v1::Event::LogicalSize { width, height } if width > 0 && height > 0 => {
                entry.meta.width = width as u32;
                entry.meta.height = height as u32;
                entry.has_logical_size = true;
            }
            zxdg_output_v1::Event::Name { name } if entry.meta.name.is_none() => {
                entry.meta.name = Some(name);
            }
            _ => {}
        }
    }
}

wayland_client::delegate_noop!(WlrState: ignore WlSeat);
wayland_client::delegate_noop!(WlrState: ignore ZwpVirtualKeyboardManagerV1);
wayland_client::delegate_noop!(WlrState: ignore ZwpVirtualKeyboardV1);
#[cfg(feature = "control")]
wayland_client::delegate_noop!(WlrState: ignore ZwlrVirtualPointerManagerV1);
#[cfg(feature = "control")]
wayland_client::delegate_noop!(WlrState: ignore ZwlrVirtualPointerV1);
#[cfg(feature = "control")]
wayland_client::delegate_noop!(WlrState: ignore ZxdgOutputManagerV1);
wayland_client::delegate_noop!(WlrState: ignore ExtDataControlManagerV1);

impl Dispatch<ExtDataControlDeviceV1, ()> for WlrState {
    fn event(
        state: &mut Self,
        proxy: &ExtDataControlDeviceV1,
        event: ext_data_control_device_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            ext_data_control_device_v1::Event::DataOffer { id } => {
                state.pending_offers.push(PendingOffer {
                    offer: id,
                    mimes: Vec::new(),
                });
            }
            ext_data_control_device_v1::Event::Selection { id } => {
                state.set_selection_ext(id);
            }
            ext_data_control_device_v1::Event::PrimarySelection { id: Some(offer) } => {
                if let Some(idx) = state.pending_offers.iter().position(|p| p.offer == offer) {
                    let discarded = state.pending_offers.swap_remove(idx);
                    discarded.offer.destroy();
                } else {
                    offer.destroy();
                }
            }
            ext_data_control_device_v1::Event::Finished => {
                state.invalidate_clipboard();
                proxy.destroy();
            }
            _ => {}
        }
    }

    wayland_client::event_created_child!(WlrState, ExtDataControlDeviceV1, [
        ext_data_control_device_v1::EVT_DATA_OFFER_OPCODE => (ExtDataControlOfferV1, ()),
    ]);
}

impl Dispatch<ExtDataControlOfferV1, ()> for WlrState {
    fn event(
        state: &mut Self,
        proxy: &ExtDataControlOfferV1,
        event: ext_data_control_offer_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        if let ext_data_control_offer_v1::Event::Offer { mime_type } = event {
            state.record_ext_offer_mime(proxy, mime_type);
        }
    }
}

impl Dispatch<ExtDataControlSourceV1, ()> for WlrState {
    fn event(
        state: &mut Self,
        proxy: &ExtDataControlSourceV1,
        event: ext_data_control_source_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            ext_data_control_source_v1::Event::Send { mime_type, fd } => {
                state.handle_send_request(mime_type, fd);
            }
            ext_data_control_source_v1::Event::Cancelled => {
                if state.active_source.as_ref().is_some_and(|s| s == proxy) {
                    if let Some(src) = state.active_source.take() {
                        src.destroy();
                    }
                    state.owned_text = None;
                } else {
                    proxy.destroy();
                }
            }
            _ => {}
        }
    }
}

fn create_keymap_memfd(keymap_with_nul: &[u8]) -> Result<OwnedFd> {
    let fd = memfd_create(
        c"gehihi-xkb-keymap",
        MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING,
    )
    .context("memfd_create failed for XKB keymap")?;

    let mut file = std::fs::File::from(fd);
    file.write_all(keymap_with_nul)
        .context("failed to write XKB keymap to memfd")?;
    file.seek(SeekFrom::Start(0))
        .context("failed to rewind XKB keymap memfd")?;
    let fd = OwnedFd::from(file);
    let _ = fcntl_add_seals(&fd, SealFlags::SHRINK | SealFlags::SEAL);
    Ok(fd)
}

enum WlrCommand {
    KeyboardKeycode {
        keycode: u32,
        pressed: bool,
        reply: oneshot::Sender<Result<()>>,
    },
    #[cfg(feature = "control")]
    PointerMotionAbsolute {
        point: NormalizedPoint,
        reply: oneshot::Sender<Result<()>>,
    },
    #[cfg(feature = "control")]
    PointerButton {
        button: u32,
        pressed: bool,
        reply: oneshot::Sender<Result<()>>,
    },
    #[cfg(feature = "control")]
    PointerScrollDiscrete {
        direction: ScrollDirection,
        ticks: u32,
        reply: oneshot::Sender<Result<()>>,
    },
    ClipboardGetText {
        timeout: Duration,
        reply: oneshot::Sender<Result<Option<String>>>,
    },
    ClipboardSetText {
        text: String,
        reply: oneshot::Sender<Result<()>>,
    },
    ClipboardClear {
        reply: oneshot::Sender<Result<()>>,
    },
    #[cfg(feature = "control")]
    QueryCaptureCapabilities {
        reply: oneshot::Sender<(bool, Option<String>)>,
    },
    #[cfg(feature = "control")]
    AcquireSnapshotReceiver {
        reply: oneshot::Sender<Result<Arc<PipeWireSnapshotReceiver>>>,
    },
    #[cfg(feature = "control")]
    BindPointerOutput {
        stream_info: PortalStreamInfo,
    },
    #[cfg(feature = "control")]
    BindPointerOutputByName {
        output_name: String,
    },
    #[cfg(feature = "control")]
    InvalidateScreenCast {
        failed_receiver: Arc<PipeWireSnapshotReceiver>,
    },
    Shutdown,
}

fn timestamp_ms(start: Instant) -> u32 {
    start.elapsed().as_millis() as u32
}

struct WlrObjects {
    conn: Connection,
    event_queue: wayland_client::EventQueue<WlrState>,
    state: WlrState,
    #[cfg(feature = "control")]
    seat: WlSeat,
    vk: ZwpVirtualKeyboardV1,
    #[cfg(feature = "control")]
    vp_mgr: Option<ZwlrVirtualPointerManagerV1>,
    #[cfg(feature = "control")]
    vp: Option<ZwlrVirtualPointerV1>,
    dc_mgr: Option<ExtDataControlManagerV1>,
    dc_dev: Option<ExtDataControlDeviceV1>,
}

fn init_wlr_objects(include_control: bool) -> Result<WlrObjects> {
    let conn = Connection::connect_to_env().context("failed to connect to Wayland display")?;
    let display = conn.display();
    let mut event_queue = conn.new_event_queue::<WlrState>();
    let qh = event_queue.handle();

    let mut state = WlrState::new();
    let _registry = display.get_registry(&qh, ());
    event_queue
        .roundtrip(&mut state)
        .context("Wayland initial registry roundtrip failed")?;

    let seat = state
        .seat
        .clone()
        .context("Wayland compositor did not advertise wl_seat")?;
    let vk_mgr = state
        .vk_mgr
        .clone()
        .context("Wayland compositor did not advertise zwp_virtual_keyboard_manager_v1")?;

    #[cfg(feature = "control")]
    let (vp_mgr, vp) = if include_control {
        // Ensure any wl_output registered before zxdg_output_manager_v1 gets an xdg_output.
        state.attach_xdg_outputs(&qh);
        // Roundtrip once after binding globals so wl_output / zxdg_output metadata populate.
        event_queue
            .roundtrip(&mut state)
            .context("Wayland wl_output metadata roundtrip failed")?;

        let (mgr, vp_ver) = state
            .vp_mgr
            .clone()
            .context("Wayland compositor did not advertise zwlr_virtual_pointer_manager_v1")?;
        if vp_ver < 2 {
            bail!(
                "Wayland compositor exposes zwlr_virtual_pointer_manager_v1 v{vp_ver}, but v2 (create_virtual_pointer_with_output) is required"
            );
        }
        let first_output = state
            .outputs
            .first()
            .context("Wayland compositor did not advertise any wl_output")?;
        let pointer = mgr.create_virtual_pointer_with_output(
            Some(&seat),
            Some(&first_output.output),
            &qh,
            (),
        );
        state.bound_output_global = Some(first_output.global_name);
        (Some(mgr), Some(pointer))
    } else {
        (None, None)
    };
    #[cfg(not(feature = "control"))]
    let _ = include_control;

    let (dc_mgr, dc_dev) = if let Some(ext_mgr) = state.ext_dc_mgr.take() {
        let dev = ext_mgr.get_data_device(&seat, &qh, ());
        (Some(ext_mgr), Some(dev))
    } else {
        tracing::warn!(
            "Wayland compositor does not advertise ext-data-control-v1; clipboard operations will fail while keyboard/pointer remain active"
        );
        (None, None)
    };

    let vk = vk_mgr.create_virtual_keyboard(&seat, &qh, ());
    let mut keymap_bytes = build_minimal_xkb_keymap().into_bytes();
    keymap_bytes.push(0);
    let keymap_fd = create_keymap_memfd(&keymap_bytes)?;
    vk.keymap(
        KeymapFormat::XkbV1.into(),
        keymap_fd.as_fd(),
        keymap_bytes.len() as u32,
    );

    // Roundtrip to ensure compositor accepted all created objects cleanly.
    event_queue
        .roundtrip(&mut state)
        .context("Wayland object initialization roundtrip failed")?;

    Ok(WlrObjects {
        conn,
        event_queue,
        state,
        #[cfg(feature = "control")]
        seat,
        vk,
        #[cfg(feature = "control")]
        vp_mgr,
        #[cfg(feature = "control")]
        vp,
        dc_mgr,
        dc_dev,
    })
}

fn flush_ignore_wouldblock(conn: &Connection) -> Result<()> {
    match conn.flush() {
        Ok(()) => Ok(()),
        Err(WaylandError::Io(err)) if err.kind() == ErrorKind::WouldBlock => Ok(()),
        Err(err) => Err(err).context("failed to flush Wayland connection"),
    }
}

async fn run_wlr_loop(
    objs: WlrObjects,
    mut cmd_rx: mpsc::UnboundedReceiver<WlrCommand>,
    #[cfg(feature = "control")] cmd_tx: mpsc::UnboundedSender<WlrCommand>,
    alive: Arc<AtomicBool>,
) -> Result<()> {
    let WlrObjects {
        conn,
        mut event_queue,
        mut state,
        #[cfg(feature = "control")]
        seat,
        vk,
        #[cfg(feature = "control")]
        vp_mgr,
        #[cfg(feature = "control")]
        mut vp,
        dc_mgr,
        dc_dev,
    } = objs;

    let qh = event_queue.handle();
    let owned_fd: OwnedFd = conn
        .as_fd()
        .try_clone_to_owned()
        .context("failed to clone Wayland connection fd")?;
    // `AsyncFd::register` is unsafe; `owned_fd` is a freshly dup'd `OwnedFd`,
    // keeping this module strictly safe (zero `unsafe`).
    #[allow(deprecated)]
    let async_fd = AsyncFd::new(owned_fd).context("failed to wrap Wayland fd in AsyncFd")?;

    let start = Instant::now();
    let mut depressed_mods: u32 = 0;
    #[cfg(feature = "control")]
    let screencast: Arc<tokio::sync::Mutex<Option<WlrScreenCastState>>> =
        Arc::new(tokio::sync::Mutex::new(None));

    let result: Result<()> = loop {
        if let Err(err) = event_queue.dispatch_pending(&mut state) {
            break Err(err).context("Wayland dispatch_pending failed");
        }
        if let Err(err) = flush_ignore_wouldblock(&conn) {
            break Err(err);
        }

        let Some(guard) = conn.prepare_read() else {
            continue;
        };

        tokio::select! {
            cmd = cmd_rx.recv() => {
                // Cancel prepared read before processing command / flushing.
                drop(guard);
                let Some(cmd) = cmd else {
                    break Ok(());
                };
                match cmd {
                    WlrCommand::KeyboardKeycode { keycode, pressed, reply } => {
                        let ts = timestamp_ms(start);
                        vk.key(ts, keycode, if pressed { 1 } else { 0 });
                        let bit = modifier_bit_for_evdev(keycode);
                        if bit != 0 {
                            if pressed {
                                depressed_mods |= bit;
                            } else {
                                depressed_mods &= !bit;
                            }
                            vk.modifiers(depressed_mods, 0, 0, 0);
                        }
                        let res = flush_ignore_wouldblock(&conn);
                        let _ = reply.send(res);
                    }
                    #[cfg(feature = "control")]
                    WlrCommand::PointerMotionAbsolute { point, reply } => {
                        let res = (|| -> Result<()> {
                            if state.bound_output_global.is_none() {
                                let mgr = vp_mgr
                                    .as_ref()
                                    .context("virtual pointer manager not initialized")?;
                                let fallback = state
                                    .outputs
                                    .first()
                                    .context("no active wl_output available for virtual pointer")?;
                                if let Some(old) = vp.take() {
                                    old.destroy();
                                }
                                vp = Some(mgr.create_virtual_pointer_with_output(
                                    Some(&seat),
                                    Some(&fallback.output),
                                    &qh,
                                    (),
                                ));
                                state.bound_output_global = Some(fallback.global_name);
                            }
                            let pointer = vp.as_ref().context("virtual pointer not initialized")?;
                            let (x, y) = normalized_to_wlr_extent(point, WLR_POINTER_EXTENT)?;
                            pointer.motion_absolute(
                                timestamp_ms(start),
                                x,
                                y,
                                WLR_POINTER_EXTENT,
                                WLR_POINTER_EXTENT,
                            );
                            pointer.frame();
                            flush_ignore_wouldblock(&conn)
                        })();
                        let _ = reply.send(res);
                    }
                    #[cfg(feature = "control")]
                    WlrCommand::PointerButton { button, pressed, reply } => {
                        let res = (|| -> Result<()> {
                            let pointer = vp.as_ref().context("virtual pointer not initialized")?;
                            let state_val = if pressed {
                                ButtonState::Pressed
                            } else {
                                ButtonState::Released
                            };
                            pointer.button(timestamp_ms(start), button, state_val);
                            pointer.frame();
                            flush_ignore_wouldblock(&conn)
                        })();
                        let _ = reply.send(res);
                    }
                    #[cfg(feature = "control")]
                    WlrCommand::PointerScrollDiscrete { direction, ticks, reply } => {
                        let res = (|| -> Result<()> {
                            let pointer = vp.as_ref().context("virtual pointer not initialized")?;
                            let (is_horizontal, discrete, value) = scroll_to_wlr_axis(direction, ticks);
                            let axis = if is_horizontal {
                                Axis::HorizontalScroll
                            } else {
                                Axis::VerticalScroll
                            };
                            pointer.axis_source(AxisSource::Wheel);
                            pointer.axis_discrete(timestamp_ms(start), axis, value, discrete);
                            pointer.frame();
                            flush_ignore_wouldblock(&conn)
                        })();
                        let _ = reply.send(res);
                    }
                    WlrCommand::ClipboardGetText { timeout, reply } => {
                        if dc_mgr.is_none() || dc_dev.is_none() {
                            let _ = reply.send(Err(anyhow!("{CLIPBOARD_UNSUPPORTED_MSG}")));
                            continue;
                        }
                        if state.clipboard_finished {
                            let _ = reply.send(Err(anyhow!("{CLIPBOARD_FINISHED_MSG}")));
                            continue;
                        }
                        if let Some(ref owned) = state.owned_text {
                            let _ = reply.send(Ok(Some(owned.clone())));
                            continue;
                        }
                        let Some(ref cur) = state.current_offer else {
                            let _ = reply.send(Ok(None));
                            continue;
                        };
                        let Some(mime) = select_preferred_text_mime(&cur.mimes).map(ToString::to_string) else {
                            let _ = reply.send(Ok(None));
                            continue;
                        };
                        let (rx, tx) = match std::io::pipe() {
                            Ok(pair) => pair,
                            Err(err) => {
                                let _ = reply.send(Err(err).context("failed to create clipboard pipe"));
                                continue;
                            }
                        };
                        let rx_fd: OwnedFd = rx.into();
                        let tx_fd: OwnedFd = tx.into();
                        cur.offer.receive(mime.clone(), tx_fd.as_fd());
                        // Drop write end immediately on our side so peer owns the only writer.
                        let flush_res = flush_ignore_wouldblock(&conn);
                        if let Err(err) = flush_res {
                            let _ = reply.send(Err(err));
                            continue;
                        }
                        tokio::spawn(async move {
                            let res = read_owned_fd_with_timeout(rx_fd, timeout, MAX_CLIPBOARD_BYTES)
                                .await
                                .map(|bytes| Some(decode_clipboard_bytes(&mime, &bytes)));
                            let _ = reply.send(res);
                        });
                    }
                    WlrCommand::ClipboardSetText { text, reply } => {
                        let (Some(mgr), Some(dev)) = (dc_mgr.as_ref(), dc_dev.as_ref()) else {
                            let _ = reply.send(Err(anyhow!("{CLIPBOARD_UNSUPPORTED_MSG}")));
                            continue;
                        };
                        if state.clipboard_finished {
                            let _ = reply.send(Err(anyhow!("{CLIPBOARD_FINISHED_MSG}")));
                            continue;
                        }
                        let src = mgr.create_data_source(&qh, ());
                        for &mime in ADVERTISED_TEXT_MIMES {
                            src.offer(mime.to_string());
                        }
                        state.owned_text = Some(text);
                        dev.set_selection(Some(&src));
                        if let Some(old_src) = state.active_source.replace(src) {
                            old_src.destroy();
                        }
                        let res = flush_ignore_wouldblock(&conn);
                        let _ = reply.send(res);
                    }
                    WlrCommand::ClipboardClear { reply } => {
                        let Some(dev) = dc_dev.as_ref() else {
                            let _ = reply.send(Err(anyhow!("{CLIPBOARD_UNSUPPORTED_MSG}")));
                            continue;
                        };
                        if state.clipboard_finished {
                            let _ = reply.send(Err(anyhow!("{CLIPBOARD_FINISHED_MSG}")));
                            continue;
                        }
                        state.owned_text = None;
                        dev.set_selection(None);
                        if let Some(old_src) = state.active_source.take() {
                            old_src.destroy();
                        }
                        let res = flush_ignore_wouldblock(&conn);
                        let _ = reply.send(res);
                    }
                    #[cfg(feature = "control")]
                    WlrCommand::QueryCaptureCapabilities { reply } => {
                        let _ = reply.send((
                            state.supports_ext_image_copy_capture(),
                            state.bound_output_name(),
                        ));
                    }
                    #[cfg(feature = "control")]
                    WlrCommand::AcquireSnapshotReceiver { reply } => {
                        let sc_slot = Arc::clone(&screencast);
                        let tx_clone = cmd_tx.clone();
                        tokio::spawn(async move {
                            let res = acquire_screencast_receiver(&sc_slot, &tx_clone).await;
                            let _ = reply.send(res);
                        });
                    }
                    #[cfg(feature = "control")]
                    WlrCommand::BindPointerOutput { stream_info } => {
                        let metas: Vec<WlrOutputMeta> =
                            state.outputs.iter().map(|o| o.meta.clone()).collect();
                        if let Some(idx) = select_wlr_output(&metas, &stream_info) {
                            let target = &state.outputs[idx];
                            if state.bound_output_global != Some(target.global_name)
                                && let Some(ref mgr) = vp_mgr
                            {
                                if let Some(old) = vp.take() {
                                    old.destroy();
                                }
                                vp = Some(mgr.create_virtual_pointer_with_output(
                                    Some(&seat),
                                    Some(&target.output),
                                    &qh,
                                    (),
                                ));
                                state.bound_output_global = Some(target.global_name);
                                let _ = flush_ignore_wouldblock(&conn);
                            }
                        }
                    }
                    #[cfg(feature = "control")]
                    WlrCommand::BindPointerOutputByName { output_name } => {
                        if let Some(target) = state
                            .outputs
                            .iter()
                            .find(|o| o.meta.name.as_deref() == Some(output_name.as_str()))
                            && state.bound_output_global != Some(target.global_name)
                            && let Some(ref mgr) = vp_mgr
                        {
                            if let Some(old) = vp.take() {
                                old.destroy();
                            }
                            vp = Some(mgr.create_virtual_pointer_with_output(
                                Some(&seat),
                                Some(&target.output),
                                &qh,
                                (),
                            ));
                            state.bound_output_global = Some(target.global_name);
                            let _ = flush_ignore_wouldblock(&conn);
                        }
                    }
                    #[cfg(feature = "control")]
                    WlrCommand::InvalidateScreenCast { failed_receiver } => {
                        let sc_slot = Arc::clone(&screencast);
                        tokio::spawn(async move {
                            invalidate_screencast_receiver(&sc_slot, &failed_receiver).await;
                        });
                    }
                    WlrCommand::Shutdown => {
                        break Ok(());
                    }
                }
            }
            readable = async_fd.readable() => {
                match readable {
                    Ok(mut ready) => match guard.read() {
                        Ok(_) => {
                            if let Err(err) = event_queue.dispatch_pending(&mut state) {
                                break Err(err).context("Wayland dispatch_pending failed after read");
                            }
                        }
                        Err(WaylandError::Io(err)) if err.kind() == ErrorKind::WouldBlock => {
                            ready.clear_ready();
                        }
                        Err(err) => {
                            break Err(err).context("Wayland socket read failed");
                        }
                    },
                    Err(err) => {
                        drop(guard);
                        break Err(err).context("AsyncFd readability wait failed");
                    }
                }
            }
        }
    };

    if let Some(old) = state.current_offer.take() {
        old.offer.destroy();
    }
    for pending in state.pending_offers.drain(..) {
        pending.offer.destroy();
    }
    if let Some(src) = state.active_source.take() {
        src.destroy();
    }
    vk.destroy();
    #[cfg(feature = "control")]
    {
        if let Some(pointer) = vp {
            pointer.destroy();
        }
        let taken = screencast.lock().await.take();
        if let Some(sc) = taken {
            sc.pw_receiver.stop();
            close_portal_session(&sc.session).await;
        }
    }
    let _ = conn.flush();
    alive.store(false, Ordering::Release);
    result
}

#[cfg(feature = "control")]
struct WlrScreenCastState {
    session: Session<Screencast>,
    pw_receiver: Arc<PipeWireSnapshotReceiver>,
    stream_info: PortalStreamInfo,
}

#[cfg(feature = "control")]
fn take_matching_entry<T, R>(
    slot: &mut Option<T>,
    get_rc: impl FnOnce(&T) -> &Arc<R>,
    target: &Arc<R>,
) -> Option<T> {
    if slot
        .as_ref()
        .is_some_and(|cur| Arc::ptr_eq(get_rc(cur), target))
    {
        slot.take()
    } else {
        None
    }
}

#[cfg(feature = "control")]
async fn acquire_screencast_receiver(
    slot: &tokio::sync::Mutex<Option<WlrScreenCastState>>,
    cmd_tx: &mpsc::UnboundedSender<WlrCommand>,
) -> Result<Arc<PipeWireSnapshotReceiver>> {
    let mut guard = slot.lock().await;
    if let Some(ref sc) = *guard {
        return Ok(Arc::clone(&sc.pw_receiver));
    }
    let sc = connect_wlr_screencast().await?;
    let rx = Arc::clone(&sc.pw_receiver);
    let _ = cmd_tx.send(WlrCommand::BindPointerOutput {
        stream_info: sc.stream_info.clone(),
    });
    *guard = Some(sc);
    Ok(rx)
}

#[cfg(feature = "control")]
async fn invalidate_screencast_receiver(
    slot: &tokio::sync::Mutex<Option<WlrScreenCastState>>,
    failed_receiver: &Arc<PipeWireSnapshotReceiver>,
) {
    let taken = {
        let mut guard = slot.lock().await;
        take_matching_entry(&mut guard, |sc| &sc.pw_receiver, failed_receiver)
    };
    if let Some(sc) = taken {
        sc.pw_receiver.stop();
        close_portal_session(&sc.session).await;
    }
}

#[cfg(feature = "control")]
async fn connect_wlr_screencast() -> Result<WlrScreenCastState> {
    let token_path = restore_token_path(WLR_SCREENCAST_TOKEN_FILE);
    let saved_token = token_path.as_ref().and_then(|p| load_restore_token(p));

    match try_connect_wlr_screencast(saved_token.as_deref()).await {
        Ok(sc) => Ok(sc),
        Err(err) => {
            if saved_token.is_some() && !is_portal_cancelled_error(&err) {
                if let Some(ref path) = token_path {
                    clear_restore_token(path);
                }
                tracing::warn!(
                    error = %err,
                    "wlroots ScreenCast portal handshake with restore token failed; cleared stale token and retrying once"
                );
                return try_connect_wlr_screencast(None).await;
            }
            Err(err)
        }
    }
}

#[cfg(feature = "control")]
async fn try_connect_wlr_screencast(saved_token: Option<&str>) -> Result<WlrScreenCastState> {
    let conn = tokio::time::timeout(HANDSHAKE_TIMEOUT, ashpd::zbus::Connection::session())
        .await
        .context("timed out connecting to D-Bus session bus for ScreenCast")?
        .context("failed to connect to D-Bus session bus for ScreenCast")?;

    let sc = tokio::time::timeout(HANDSHAKE_TIMEOUT, Screencast::with_connection(conn))
        .await
        .context("timed out creating ScreenCast portal proxy")?
        .context("failed to create ScreenCast portal proxy")?;

    let session = tokio::time::timeout(HANDSHAKE_TIMEOUT, sc.create_session(Default::default()))
        .await
        .context("timed out calling ScreenCast.CreateSession")?
        .context("ScreenCast.CreateSession failed")?;

    let init_res: Result<(PipeWireSnapshotReceiver, PortalStreamInfo)> = async {
        let select_sources_req = tokio::time::timeout(
            HANDSHAKE_TIMEOUT,
            sc.select_sources(
                &session,
                SelectSourcesOptions::default()
                    .set_sources(SourceType::MONITOR)
                    .set_multiple(false)
                    .set_cursor_mode(CursorMode::EMBEDDED)
                    .set_persist_mode(PersistMode::ExplicitlyRevoked)
                    .set_restore_token(saved_token),
            ),
        )
        .await
        .context("timed out calling ScreenCast.SelectSources")?
        .context("ScreenCast.SelectSources failed")?;
        select_sources_req
            .response()
            .context("ScreenCast.SelectSources response failed")?;

        let start_req = tokio::time::timeout(
            DEFAULT_PORTAL_START_TIMEOUT,
            sc.start(&session, None, Default::default()),
        )
        .await
        .context("timed out waiting for ScreenCast.Start portal dialog")?
        .context("ScreenCast.Start request failed")?;

        let start_response = start_req
            .response()
            .context("ScreenCast.Start response failed")?;

        if let Some(new_token) = start_response
            .restore_token()
            .filter(|t| !t.trim().is_empty())
            && let Some(path) = restore_token_path(WLR_SCREENCAST_TOKEN_FILE)
            && let Err(err) = save_restore_token(&path, new_token)
        {
            tracing::debug!(error = %err, "failed to persist wlroots ScreenCast restore token");
        }

        let first_stream = start_response
            .streams()
            .first()
            .context("ScreenCast.Start did not return any streams")?;
        let info = PortalStreamInfo {
            node_id: first_stream.pipe_wire_node_id(),
            logical_size: first_stream.size().and_then(|(w, h)| {
                if w > 0 && h > 0 {
                    Some((w as u32, h as u32))
                } else {
                    None
                }
            }),
            position: first_stream.position(),
            mapping_id: first_stream
                .mapping_id()
                .filter(|s| !s.is_empty())
                .map(str::to_string),
        };

        let pw_fd: OwnedFd = tokio::time::timeout(
            HANDSHAKE_TIMEOUT,
            sc.open_pipe_wire_remote(&session, OpenPipeWireRemoteOptions::default()),
        )
        .await
        .context("timed out calling ScreenCast.OpenPipeWireRemote")?
        .context("ScreenCast.OpenPipeWireRemote failed")?;
        let pw_receiver = PipeWireSnapshotReceiver::start(pw_fd, info.node_id)?;
        Ok((pw_receiver, info))
    }
    .await;

    match init_res {
        Ok((pw_receiver, stream_info)) => Ok(WlrScreenCastState {
            session,
            pw_receiver: Arc::new(pw_receiver),
            stream_info,
        }),
        Err(err) => {
            close_portal_session(&session).await;
            Err(err)
        }
    }
}

pub(crate) struct WaylandWlrSession {
    cmd_tx: mpsc::UnboundedSender<WlrCommand>,
    alive: Arc<AtomicBool>,
    worker: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl WaylandWlrSession {
    pub(crate) fn connect() -> Result<Self> {
        Self::connect_with_mode(false)
    }

    #[cfg(feature = "control")]
    pub(crate) fn connect_control() -> Result<Self> {
        Self::connect_with_mode(true)
    }

    fn connect_with_mode(include_control: bool) -> Result<Self> {
        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<Result<()>>(1);
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        #[cfg(feature = "control")]
        let cmd_tx_worker = cmd_tx.clone();
        let alive = Arc::new(AtomicBool::new(true));
        let alive_worker = Arc::clone(&alive);

        let thread_name = if include_control {
            "wayland-wlr-control"
        } else {
            "wayland-wlr-typing"
        };

        let worker = std::thread::Builder::new()
            .name(thread_name.to_string())
            .spawn(move || {
                let objs = match init_wlr_objects(include_control) {
                    Ok(objs) => objs,
                    Err(err) => {
                        alive_worker.store(false, Ordering::Release);
                        let _ = ready_tx.send(Err(err));
                        return;
                    }
                };

                let rt = match Builder::new_current_thread().enable_all().build() {
                    Ok(rt) => rt,
                    Err(err) => {
                        alive_worker.store(false, Ordering::Release);
                        let _ = ready_tx.send(Err(anyhow!("failed to create Tokio runtime: {err}")));
                        return;
                    }
                };

                let _ = ready_tx.send(Ok(()));
                if let Err(err) = rt.block_on(run_wlr_loop(
                    objs,
                    cmd_rx,
                    #[cfg(feature = "control")]
                    cmd_tx_worker,
                    Arc::clone(&alive_worker),
                )) {
                    tracing::warn!(error = %err, "Wayland wlroots event loop terminated with error");
                }
                alive_worker.store(false, Ordering::Release);
            })
            .context("failed to spawn wayland wlroots thread")?;

        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                cmd_tx,
                alive,
                worker: Mutex::new(Some(worker)),
            }),
            Ok(Err(err)) => {
                alive.store(false, Ordering::Release);
                let _ = worker.join();
                Err(err)
            }
            Err(_) => {
                alive.store(false, Ordering::Release);
                let _ = worker.join();
                bail!("Wayland wlroots worker thread terminated during startup");
            }
        }
    }

    pub(crate) fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }

    pub(crate) fn close(&self) {
        if self.alive.swap(false, Ordering::AcqRel) {
            let _ = self.cmd_tx.send(WlrCommand::Shutdown);
        }
        if let Ok(mut guard) = self.worker.lock()
            && let Some(handle) = guard.take()
        {
            let _ = handle.join();
        }
    }

    fn send_key(&self, keycode: i32, pressed: bool) -> Result<()> {
        if !self.is_alive() {
            bail!("Wayland wlroots session is no longer active");
        }
        let (reply_tx, reply_rx) = oneshot::channel();
        self.cmd_tx
            .send(WlrCommand::KeyboardKeycode {
                keycode: keycode as u32,
                pressed,
                reply: reply_tx,
            })
            .map_err(|_| anyhow!("Wayland wlroots session channel closed"))?;
        reply_rx
            .blocking_recv()
            .context("Wayland wlroots session dropped keyboard reply")?
    }

    #[cfg(feature = "control")]
    fn send_pointer_motion(&self, point: NormalizedPoint) -> Result<()> {
        if !self.is_alive() {
            bail!("Wayland wlroots session is no longer active");
        }
        let (reply_tx, reply_rx) = oneshot::channel();
        self.cmd_tx
            .send(WlrCommand::PointerMotionAbsolute {
                point,
                reply: reply_tx,
            })
            .map_err(|_| anyhow!("Wayland wlroots session channel closed"))?;
        reply_rx
            .blocking_recv()
            .context("Wayland wlroots session dropped pointer motion reply")?
    }

    #[cfg(feature = "control")]
    fn send_pointer_button(&self, button: u32, pressed: bool) -> Result<()> {
        if !self.is_alive() {
            bail!("Wayland wlroots session is no longer active");
        }
        let (reply_tx, reply_rx) = oneshot::channel();
        self.cmd_tx
            .send(WlrCommand::PointerButton {
                button,
                pressed,
                reply: reply_tx,
            })
            .map_err(|_| anyhow!("Wayland wlroots session channel closed"))?;
        reply_rx
            .blocking_recv()
            .context("Wayland wlroots session dropped pointer button reply")?
    }

    #[cfg(feature = "control")]
    fn send_pointer_scroll_discrete(
        &self,
        direction: ScrollDirection,
        ticks: u32,
    ) -> Result<()> {
        if !self.is_alive() {
            bail!("Wayland wlroots session is no longer active");
        }
        let (reply_tx, reply_rx) = oneshot::channel();
        self.cmd_tx
            .send(WlrCommand::PointerScrollDiscrete {
                direction,
                ticks,
                reply: reply_tx,
            })
            .map_err(|_| anyhow!("Wayland wlroots session channel closed"))?;
        reply_rx
            .blocking_recv()
            .context("Wayland wlroots session dropped pointer scroll reply")?
    }
}

impl Drop for WaylandWlrSession {
    fn drop(&mut self) {
        self.close();
    }
}

impl ClipboardPort for WaylandWlrSession {
    fn get_text(&self) -> Result<Option<String>> {
        if !self.is_alive() {
            bail!("Wayland wlroots session is no longer active");
        }
        let (reply_tx, reply_rx) = oneshot::channel();
        self.cmd_tx
            .send(WlrCommand::ClipboardGetText {
                timeout: DEFAULT_CLIPBOARD_TIMEOUT,
                reply: reply_tx,
            })
            .map_err(|_| anyhow!("Wayland wlroots session channel closed"))?;
        reply_rx
            .blocking_recv()
            .context("Wayland wlroots session dropped clipboard read reply")?
    }

    fn set_text(&self, text: &str) -> Result<()> {
        if !self.is_alive() {
            bail!("Wayland wlroots session is no longer active");
        }
        let (reply_tx, reply_rx) = oneshot::channel();
        self.cmd_tx
            .send(WlrCommand::ClipboardSetText {
                text: text.to_string(),
                reply: reply_tx,
            })
            .map_err(|_| anyhow!("Wayland wlroots session channel closed"))?;
        reply_rx
            .blocking_recv()
            .context("Wayland wlroots session dropped clipboard write reply")?
    }

    fn clear(&self) -> Result<()> {
        if !self.is_alive() {
            bail!("Wayland wlroots session is no longer active");
        }
        let (reply_tx, reply_rx) = oneshot::channel();
        self.cmd_tx
            .send(WlrCommand::ClipboardClear { reply: reply_tx })
            .map_err(|_| anyhow!("Wayland wlroots session channel closed"))?;
        reply_rx
            .blocking_recv()
            .context("Wayland wlroots session dropped clipboard clear reply")?
    }
}

impl KeyboardPort for WaylandWlrSession {
    fn press_combo(&self, combo: &KeyCombo) -> Result<()> {
        let modifiers: Vec<i32> = combo
            .modifiers
            .iter()
            .map(|&k| key_code_to_evdev(k))
            .collect();
        let key = key_code_to_evdev(combo.key);
        send_key_combo_with(&modifiers, key, KEY_HOLD_DELAY, |keycode, pressed| {
            self.send_key(keycode, pressed)
        })
    }
}

#[cfg(feature = "control")]
impl PointerPort for WaylandWlrSession {
    fn click(
        &self,
        point: NormalizedPoint,
        button: MouseButton,
        double_click: bool,
    ) -> Result<()> {
        let evdev = mouse_button_to_evdev(button) as u32;
        run_click_with(
            point,
            double_click,
            POINTER_SETTLE_DELAY,
            POINTER_HOLD_DELAY,
            DOUBLE_CLICK_GAP,
            |pt| self.send_pointer_motion(pt),
            |pressed| self.send_pointer_button(evdev, pressed),
        )
    }

    fn scroll(
        &self,
        point: Option<NormalizedPoint>,
        direction: ScrollDirection,
        ticks: u32,
    ) -> Result<()> {
        let ticks = validate_scroll_ticks(ticks)?;
        if let Some(pt) = point {
            self.send_pointer_motion(pt)?;
            std::thread::sleep(POINTER_SETTLE_DELAY);
        }
        self.send_pointer_scroll_discrete(direction, ticks)
    }

    fn drag(&self, from: NormalizedPoint, to: NormalizedPoint, button: MouseButton) -> Result<()> {
        let evdev = mouse_button_to_evdev(button) as u32;
        run_drag_with(
            from,
            to,
            DEFAULT_DRAG_STEPS,
            POINTER_SETTLE_DELAY,
            DRAG_STEP_DELAY,
            |pt| self.send_pointer_motion(pt),
            |pressed| self.send_pointer_button(evdev, pressed),
        )
    }
}

#[cfg(feature = "control")]
impl ScreenSnapshotPort for WaylandWlrSession {
    fn capture_snapshot(&self, max_dimension: u32, jpeg_quality: u8) -> Result<ScreenSnapshot> {
        if max_dimension == 0 {
            bail!("max_dimension must be greater than zero");
        }
        if !self.is_alive() {
            bail!("Wayland wlroots session is no longer active");
        }

        let (cap_tx, cap_rx) = oneshot::channel();
        self.cmd_tx
            .send(WlrCommand::QueryCaptureCapabilities { reply: cap_tx })
            .map_err(|_| anyhow!("Wayland wlroots session channel closed"))?;
        let (supports_ext_capture, bound_output_name) = cap_rx
            .blocking_recv()
            .context("Wayland wlroots session dropped capture capability reply")?;

        if supports_ext_capture {
            match wayland_ext_capture::capture_output_snapshot(
                bound_output_name.as_deref(),
                SNAPSHOT_TIMEOUT,
            ) {
                Ok((raw, matched_name)) => {
                    if let Some(name) = matched_name
                        && bound_output_name.as_deref() != Some(name.as_str())
                    {
                        let _ = self
                            .cmd_tx
                            .send(WlrCommand::BindPointerOutputByName { output_name: name });
                    }
                    let encoded = encode_frame_jpeg(&raw, max_dimension, jpeg_quality)?;
                    return Ok(ScreenSnapshot {
                        mime_type: encoded.mime_type,
                        data: encoded.data,
                        width: encoded.width,
                        height: encoded.height,
                        source_width: raw.width,
                        source_height: raw.height,
                    });
                }
                Err(err) => {
                    if err
                        .downcast_ref::<wayland_ext_capture::ExtCaptureUnsupportedError>()
                        .is_some()
                    {
                        tracing::debug!(error = %err, "ext-image-copy-capture-v1 unavailable; falling back to ScreenCast");
                    } else {
                        tracing::warn!(error = %err, "ext-image-copy-capture-v1 snapshot failed; falling back to ScreenCast");
                    }
                }
            }
        }

        let (reply_tx, reply_rx) = oneshot::channel();
        self.cmd_tx
            .send(WlrCommand::AcquireSnapshotReceiver { reply: reply_tx })
            .map_err(|_| anyhow!("Wayland wlroots session channel closed"))?;
        let pw_receiver = reply_rx
            .blocking_recv()
            .context("Wayland wlroots session dropped snapshot receiver reply")??;

        let raw = match pw_receiver.capture_frame(SNAPSHOT_TIMEOUT) {
            Ok(frame) => frame,
            Err(err) => {
                let _ = self.cmd_tx.send(WlrCommand::InvalidateScreenCast {
                    failed_receiver: pw_receiver,
                });
                return Err(err);
            }
        };

        let encoded = encode_frame_jpeg(&raw, max_dimension, jpeg_quality)?;
        Ok(ScreenSnapshot {
            mime_type: encoded.mime_type,
            data: encoded.data,
            width: encoded.width,
            height: encoded.height,
            source_width: raw.width,
            source_height: raw.height,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use platform_ports::KeyCode;

    const ALL_KEY_CODES: &[KeyCode] = &[
        KeyCode::Ctrl,
        KeyCode::Shift,
        KeyCode::Alt,
        KeyCode::Super,
        KeyCode::A,
        KeyCode::B,
        KeyCode::C,
        KeyCode::D,
        KeyCode::E,
        KeyCode::F,
        KeyCode::G,
        KeyCode::H,
        KeyCode::I,
        KeyCode::J,
        KeyCode::K,
        KeyCode::L,
        KeyCode::M,
        KeyCode::N,
        KeyCode::O,
        KeyCode::P,
        KeyCode::Q,
        KeyCode::R,
        KeyCode::S,
        KeyCode::T,
        KeyCode::U,
        KeyCode::V,
        KeyCode::W,
        KeyCode::X,
        KeyCode::Y,
        KeyCode::Z,
        KeyCode::Digit0,
        KeyCode::Digit1,
        KeyCode::Digit2,
        KeyCode::Digit3,
        KeyCode::Digit4,
        KeyCode::Digit5,
        KeyCode::Digit6,
        KeyCode::Digit7,
        KeyCode::Digit8,
        KeyCode::Digit9,
        KeyCode::F1,
        KeyCode::F2,
        KeyCode::F3,
        KeyCode::F4,
        KeyCode::F5,
        KeyCode::F6,
        KeyCode::F7,
        KeyCode::F8,
        KeyCode::F9,
        KeyCode::F10,
        KeyCode::F11,
        KeyCode::F12,
        KeyCode::Enter,
        KeyCode::Tab,
        KeyCode::Escape,
        KeyCode::Backspace,
        KeyCode::Delete,
        KeyCode::Insert,
        KeyCode::Space,
        KeyCode::Home,
        KeyCode::End,
        KeyCode::PageUp,
        KeyCode::PageDown,
        KeyCode::Up,
        KeyCode::Down,
        KeyCode::Left,
        KeyCode::Right,
        KeyCode::Minus,
        KeyCode::Equal,
        KeyCode::LeftBracket,
        KeyCode::RightBracket,
        KeyCode::Backslash,
        KeyCode::Semicolon,
        KeyCode::Apostrophe,
        KeyCode::Grave,
        KeyCode::Comma,
        KeyCode::Period,
        KeyCode::Slash,
        KeyCode::VolumeMute,
        KeyCode::VolumeDown,
        KeyCode::VolumeUp,
        KeyCode::MediaNext,
        KeyCode::MediaPrev,
        KeyCode::MediaStop,
        KeyCode::MediaPlayPause,
        KeyCode::PrintScreen,
        KeyCode::BrightnessDown,
        KeyCode::BrightnessUp,
    ];

    #[test]
    fn select_wayland_backend_matrix() {
        // GNOME / ubuntu:GNOME -> PortalEis even with virtual keyboard
        for de in ["GNOME", "ubuntu:GNOME", "KDE", "plasma:wayland"] {
            let support = WaylandProtocolSupport {
                has_virtual_keyboard: true,
                has_virtual_pointer: true,
                desktop_env: Some(de.to_string()),
                ..WaylandProtocolSupport::default()
            };
            assert_eq!(
                select_wayland_backend(&support, false),
                WaylandBackendKind::PortalEis,
                "desktop_env={de} include_control=false"
            );
            assert_eq!(
                select_wayland_backend(&support, true),
                WaylandBackendKind::PortalEis,
                "desktop_env={de} include_control=true"
            );
        }

        // Hyprland / Sway / Niri with both virtual keyboard and pointer -> Wlr
        for (hypr, sway, niri) in [(true, false, false), (false, true, false), (false, false, true)] {
            let support = WaylandProtocolSupport {
                has_virtual_keyboard: true,
                has_virtual_pointer: true,
                desktop_env: Some("GNOME".to_string()), // explicit wlr env overrides
                has_hyprland_env: hypr,
                has_sway_env: sway,
                has_niri_env: niri,
                ..WaylandProtocolSupport::default()
            };
            assert_eq!(select_wayland_backend(&support, false), WaylandBackendKind::Wlr);
            assert_eq!(select_wayland_backend(&support, true), WaylandBackendKind::Wlr);
        }

        // Hyprland with virtual keyboard only: typing -> Wlr, control -> PortalEis
        let vk_only = WaylandProtocolSupport {
            has_virtual_keyboard: true,
            has_virtual_pointer: false,
            has_hyprland_env: true,
            ..WaylandProtocolSupport::default()
        };
        assert_eq!(select_wayland_backend(&vk_only, false), WaylandBackendKind::Wlr);
        assert_eq!(select_wayland_backend(&vk_only, true), WaylandBackendKind::PortalEis);

        // Generic wlroots compositor (no desktop env) with vk + vp -> Wlr
        let generic_wlr = WaylandProtocolSupport {
            has_virtual_keyboard: true,
            has_virtual_pointer: true,
            ..WaylandProtocolSupport::default()
        };
        assert_eq!(select_wayland_backend(&generic_wlr, false), WaylandBackendKind::Wlr);
        assert_eq!(select_wayland_backend(&generic_wlr, true), WaylandBackendKind::Wlr);

        // Neither vk nor vp -> PortalEis
        let empty = WaylandProtocolSupport::default();
        assert_eq!(select_wayland_backend(&empty, false), WaylandBackendKind::PortalEis);
        assert_eq!(select_wayland_backend(&empty, true), WaylandBackendKind::PortalEis);
    }

    #[test]
    fn modifier_bit_for_evdev_maps_distinct_bits() {
        let ctrl = modifier_bit_for_evdev(29);
        let shift = modifier_bit_for_evdev(42);
        let alt = modifier_bit_for_evdev(56);
        let sup = modifier_bit_for_evdev(125);

        assert_ne!(ctrl, 0);
        assert_ne!(shift, 0);
        assert_ne!(alt, 0);
        assert_ne!(sup, 0);
        assert_eq!(ctrl | shift | alt | sup, (1 << 0) | (1 << 2) | (1 << 3) | (1 << 6));
        assert_eq!(modifier_bit_for_evdev(30), 0); // A
        assert_eq!(modifier_bit_for_evdev(28), 0); // Enter
    }

    #[test]
    fn build_minimal_xkb_keymap_covers_all_88_keycodes_and_modifiers() {
        assert_eq!(ALL_KEY_CODES.len(), 88);
        let keymap = build_minimal_xkb_keymap();
        assert!(!keymap.contains('\0'));

        for &kc in ALL_KEY_CODES {
            let xkb_code = key_code_to_evdev(kc) + 8;
            let needle = format!("= {xkb_code};");
            assert!(
                keymap.contains(&needle),
                "keymap missing XKB keycode {xkb_code} for {kc:?}"
            );
        }

        assert!(keymap.contains("modifier_map Shift   { <LFSH> };"));
        assert!(keymap.contains("modifier_map Control { <LCTL> };"));
        assert!(keymap.contains("modifier_map Mod1    { <LALT> };"));
        assert!(keymap.contains("modifier_map Mod4    { <LWIN> };"));
    }

    #[cfg(feature = "control")]
    #[test]
    fn select_wlr_output_priority_and_fallbacks() {
        let outputs = vec![
            WlrOutputMeta {
                name: Some("DP-1".to_string()),
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
            },
            WlrOutputMeta {
                name: Some("DP-2".to_string()),
                x: 1920,
                y: 0,
                width: 1920,
                height: 1080,
            },
            WlrOutputMeta {
                name: Some("HDMI-A-1".to_string()),
                x: 0,
                y: 1080,
                width: 2560,
                height: 1440,
            },
        ];

        // 1. Exact mapping_id match wins even with identical resolutions
        let by_mid = PortalStreamInfo {
            node_id: 1,
            logical_size: Some((1920, 1080)),
            position: Some((0, 0)),
            mapping_id: Some("DP-2".to_string()),
        };
        assert_eq!(select_wlr_output(&outputs, &by_mid), Some(1));

        // 2. Exact (position, logical_size) match when mapping_id is absent
        let by_pos_size = PortalStreamInfo {
            node_id: 2,
            logical_size: Some((1920, 1080)),
            position: Some((1920, 0)),
            mapping_id: None,
        };
        assert_eq!(select_wlr_output(&outputs, &by_pos_size), Some(1));

        // 3. Position-only match when logical_size does not match
        let by_pos = PortalStreamInfo {
            node_id: 3,
            logical_size: Some((1280, 720)),
            position: Some((1920, 0)),
            mapping_id: None,
        };
        assert_eq!(select_wlr_output(&outputs, &by_pos), Some(1));

        // 4. Size-only match when position is absent
        let by_size = PortalStreamInfo {
            node_id: 4,
            logical_size: Some((2560, 1440)),
            position: None,
            mapping_id: None,
        };
        assert_eq!(select_wlr_output(&outputs, &by_size), Some(2));

        // 5. Fallback to index 0 when nothing matches
        let fallback = PortalStreamInfo {
            node_id: 5,
            logical_size: Some((800, 600)),
            position: Some((9999, 9999)),
            mapping_id: Some("UNKNOWN".to_string()),
        };
        assert_eq!(select_wlr_output(&outputs, &fallback), Some(0));

        // 6. Empty outputs slice -> None
        assert_eq!(select_wlr_output(&[], &fallback), None);
    }

    #[cfg(feature = "control")]
    #[test]
    fn normalized_to_wlr_extent_scales_and_validates() {
        let origin = NormalizedPoint { x: 0.0, y: 0.0 };
        let end = NormalizedPoint { x: 1.0, y: 1.0 };
        let mid = NormalizedPoint { x: 0.5, y: 0.5 };

        assert_eq!(normalized_to_wlr_extent(origin, WLR_POINTER_EXTENT).unwrap(), (0, 0));
        assert_eq!(
            normalized_to_wlr_extent(end, WLR_POINTER_EXTENT).unwrap(),
            (65_535, 65_535)
        );
        assert_eq!(
            normalized_to_wlr_extent(mid, WLR_POINTER_EXTENT).unwrap(),
            (32_768, 32_768)
        );
        assert!(normalized_to_wlr_extent(mid, 0).is_err());
    }

    #[cfg(feature = "control")]
    #[test]
    fn scroll_to_wlr_axis_maps_all_directions() {
        assert_eq!(scroll_to_wlr_axis(ScrollDirection::Up, 3), (false, -3, -45.0));
        assert_eq!(scroll_to_wlr_axis(ScrollDirection::Down, 2), (false, 2, 30.0));
        assert_eq!(scroll_to_wlr_axis(ScrollDirection::Left, 4), (true, -4, -60.0));
        assert_eq!(scroll_to_wlr_axis(ScrollDirection::Right, 1), (true, 1, 15.0));
    }

    #[cfg(feature = "control")]
    #[test]
    fn take_matching_entry_only_invalidates_matching_receiver() {
        let first = Arc::new(1u32);
        let second = Arc::new(2u32);
        let mut slot: Option<Arc<u32>> = Some(Arc::clone(&first));

        // Non-matching receiver leaves the cached entry intact.
        assert!(take_matching_entry(&mut slot, |e| e, &second).is_none());
        assert!(slot.as_ref().is_some_and(|e| Arc::ptr_eq(e, &first)));

        // Matching receiver takes and clears the cached entry.
        let taken = take_matching_entry(&mut slot, |e| e, &first);
        assert!(taken.is_some_and(|e| Arc::ptr_eq(&e, &first)));
        assert!(slot.is_none());

        // Calling again on an empty slot is a clean no-op.
        assert!(take_matching_entry(&mut slot, |e| e, &first).is_none());
    }

    #[test]
    fn create_keymap_memfd_roundtrips_bytes_and_nul() {
        use std::io::Read;

        let mut payload = build_minimal_xkb_keymap().into_bytes();
        payload.push(0);

        let fd = create_keymap_memfd(&payload).expect("memfd creation should succeed");
        let mut file = std::fs::File::from(fd);
        let mut read_back = Vec::new();
        file.read_to_end(&mut read_back)
            .expect("memfd should be readable from offset 0");

        assert_eq!(read_back, payload);
        assert_eq!(read_back.last(), Some(&0));
    }

    #[cfg(feature = "control")]
    #[tokio::test]
    async fn capture_snapshot_validation_and_dead_session_do_not_create_nested_runtime() {
        let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel();
        let session = WaylandWlrSession {
            cmd_tx,
            alive: Arc::new(AtomicBool::new(false)),
            worker: Mutex::new(None),
        };

        assert!(session.capture_snapshot(0, 80).is_err());
        assert!(session.capture_snapshot(1280, 80).is_err());
        // Dropping a dead session inside an active Tokio runtime must not panic.
        drop(session);
    }
}
