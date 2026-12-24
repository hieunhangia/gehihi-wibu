//! Pure-Rust EIS (`libei`) client for Wayland RemoteDesktop Portal v2 input injection.

use std::collections::HashSet;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use futures_util::StreamExt;
use reis::ei;
use reis::enumflags2::BitFlags;
use reis::event::{DeviceCapability, EiEvent};
use reis::tokio::EiConvertEventStream;

#[cfg(feature = "control")]
use platform_ports::{NormalizedPoint, ScrollDirection};

const EIS_CLIENT_NAME: &str = "gehihi-wibu";

/// Stream metadata returned by `RemoteDesktop.Start` / `ScreenCast.Start`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PortalStreamInfo {
    pub node_id: u32,
    pub logical_size: Option<(u32, u32)>,
    pub position: Option<(i32, i32)>,
    pub mapping_id: Option<String>,
}

/// Accessible input region advertised by an EIS device.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct EisRegion {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub scale: f32,
    pub mapping_id: Option<String>,
}

impl From<&reis::event::Region> for EisRegion {
    fn from(r: &reis::event::Region) -> Self {
        Self {
            x: r.x as i32,
            y: r.y as i32,
            width: r.width,
            height: r.height,
            scale: r.scale,
            mapping_id: r.mapping_id.clone(),
        }
    }
}

/// Discrete scroll value representing one wheel detent in `libei` (`value120`).
#[cfg(feature = "control")]
pub(crate) const EIS_SCROLL_VALUE120: i32 = 120;

/// Select the best matching valid (non-zero) [`EisRegion`] for a ScreenCast stream.
///
/// Priority order:
/// 1. Exact match on non-empty `stream.mapping_id == region.mapping_id`.
/// 2. Exact match on `(stream.position, stream.logical_size) == ((region.x, region.y), (region.width, region.height))`.
/// 3. Exact match on `stream.logical_size == (region.width, region.height)`.
/// 4. Fallback to first region with `width > 0 && height > 0`.
#[cfg_attr(not(feature = "control"), allow(dead_code))]
pub(crate) fn select_eis_region<'a>(
    regions: &'a [EisRegion],
    stream: &PortalStreamInfo,
) -> Option<&'a EisRegion> {
    if let Some(ref stream_mid) = stream.mapping_id
        && !stream_mid.is_empty()
        && let Some(found) = regions.iter().find(|r| {
            r.width > 0
                && r.height > 0
                && r.mapping_id.as_deref() == Some(stream_mid.as_str())
        })
    {
        return Some(found);
    }

    if let (Some((sx, sy)), Some((sw, sh))) = (stream.position, stream.logical_size)
        && let Some(found) = regions
            .iter()
            .find(|r| r.width > 0 && r.height > 0 && r.x == sx && r.y == sy && r.width == sw && r.height == sh)
    {
        return Some(found);
    }

    if let Some((sw, sh)) = stream.logical_size
        && let Some(found) = regions
            .iter()
            .find(|r| r.width > 0 && r.height > 0 && r.width == sw && r.height == sh)
    {
        return Some(found);
    }

    regions.iter().find(|r| r.width > 0 && r.height > 0)
}

#[cfg(feature = "control")]
fn is_exact_region_match(region: &EisRegion, stream: &PortalStreamInfo) -> bool {
    if let Some(ref stream_mid) = stream.mapping_id
        && !stream_mid.is_empty()
        && region.mapping_id.as_deref() == Some(stream_mid.as_str())
    {
        return true;
    }
    if let (Some((sx, sy)), Some((sw, sh))) = (stream.position, stream.logical_size)
        && region.x == sx
        && region.y == sy
        && region.width == sw
        && region.height == sh
    {
        return true;
    }
    if let Some((sw, sh)) = stream.logical_size
        && region.width == sw
        && region.height == sh
    {
        return true;
    }
    false
}

/// Select the best `(device, region)` pair from a slice of `(resumed, regions, device)`.
///
/// Priority order:
/// 1. First resumed device whose regions contain an exact match for `stream`.
/// 2. First resumed device with any valid non-zero region.
#[cfg_attr(not(feature = "control"), allow(dead_code))]
pub(crate) fn select_best_pointer_region<'a, T>(
    devices: &'a [(bool, &'a [EisRegion], T)],
    stream: Option<&PortalStreamInfo>,
) -> Option<(&'a T, &'a EisRegion)> {
    #[cfg(feature = "control")]
    if let Some(stream_info) = stream {
        for (resumed, regions, dev) in devices {
            if !*resumed {
                continue;
            }
            if let Some(region) = select_eis_region(regions, stream_info)
                && is_exact_region_match(region, stream_info)
            {
                return Some((dev, region));
            }
        }
    }
    #[cfg(not(feature = "control"))]
    let _ = stream;

    for (resumed, regions, dev) in devices {
        if !*resumed {
            continue;
        }
        if let Some(region) = regions.iter().find(|r| r.width > 0 && r.height > 0) {
            return Some((dev, region));
        }
    }

    None
}

/// Intersect desired EIS capabilities with those advertised by a server seat.
///
/// Note: `reis 0.7.1` does not expose `Seat::has_capability` publicly (`// TODO has_capability`),
/// and `Seat::bind_capabilities` internally filters via `capability_map.get(cap)` (mapping
/// unadvertised capabilities to `0`). This helper models the intersection contract for tests.
#[cfg(test)]
fn filter_seat_capabilities(
    desired: BitFlags<DeviceCapability>,
    advertised: BitFlags<DeviceCapability>,
) -> BitFlags<DeviceCapability> {
    desired & advertised
}

/// Maximum byte length of a single `ei_text.utf8` payload (protocol limit: 255 incl. NUL).
const EIS_TEXT_UTF8_MAX_BYTES: usize = 254;

/// Split UTF-8 text into non-empty slices of at most `max_bytes` bytes on char boundaries.
fn chunk_utf8_for_eis(text: &str, max_bytes: usize) -> Vec<&str> {
    if text.is_empty() || max_bytes == 0 {
        return Vec::new();
    }
    let mut chunks = Vec::new();
    let mut start = 0;
    while start < text.len() {
        let remaining = text.len() - start;
        if remaining <= max_bytes {
            chunks.push(&text[start..]);
            break;
        }
        let mut end = start + max_bytes;
        while end > start && !text.is_char_boundary(end) {
            end -= 1;
        }
        if end == start {
            // Single scalar larger than max_bytes; skip safeguard should not happen for 254 bytes.
            let next = text[start..]
                .chars()
                .next()
                .map_or(text.len(), |c| start + c.len_utf8());
            chunks.push(&text[start..next]);
            start = next;
        } else {
            chunks.push(&text[start..end]);
            start = end;
        }
    }
    chunks
}

/// Map a normalized point `(0..=1, 0..=1)` into absolute EIS region coordinates.
#[cfg(feature = "control")]
pub(crate) fn normalized_to_eis_region_coords(
    point: NormalizedPoint,
    region: &EisRegion,
) -> Result<(f32, f32)> {
    if region.width == 0 || region.height == 0 {
        bail!(
            "EIS region dimensions must be non-zero (got {}x{})",
            region.width,
            region.height
        );
    }
    let x = region.x as f64 + point.x * (region.width - 1) as f64;
    let y = region.y as f64 + point.y * (region.height - 1) as f64;
    Ok((x as f32, y as f32))
}

/// Convert a [`ScrollDirection`] and tick count into EIS `scroll_discrete(dx, dy)` values.
#[cfg(feature = "control")]
pub(crate) fn scroll_to_eis_discrete(direction: ScrollDirection, ticks: u32) -> (i32, i32) {
    let delta = ticks as i32 * EIS_SCROLL_VALUE120;
    match direction {
        ScrollDirection::Up => (0, -delta),
        ScrollDirection::Down => (0, delta),
        ScrollDirection::Left => (-delta, 0),
        ScrollDirection::Right => (delta, 0),
    }
}

struct TrackedDevice<I> {
    device: ei::Device,
    iface: I,
    resumed: bool,
    #[cfg_attr(not(feature = "control"), allow(dead_code))]
    regions: Vec<EisRegion>,
}

/// Async pure-Rust `libei` sender client backed by `reis`.
pub(crate) struct EisClient {
    connection: reis::event::Connection,
    events: EiConvertEventStream,
    want_pointer: bool,
    #[cfg_attr(not(feature = "control"), allow(dead_code))]
    stream_info: Option<PortalStreamInfo>,
    sequence: u32,
    start: Instant,
    emulating_devices: HashSet<ei::Device>,
    keyboards: Vec<TrackedDevice<ei::Keyboard>>,
    texts: Vec<TrackedDevice<ei::Text>>,
    #[cfg(feature = "control")]
    pointer_abs: Vec<TrackedDevice<ei::PointerAbsolute>>,
    #[cfg(feature = "control")]
    buttons: Vec<TrackedDevice<ei::Button>>,
    #[cfg(feature = "control")]
    scrolls: Vec<TrackedDevice<ei::Scroll>>,
}

impl EisClient {
    /// Wrap a `RemoteDesktop.ConnectToEIS` file descriptor, complete the EIS handshake,
    /// bind required seat capabilities, and wait until required devices are resumed.
    pub(crate) async fn connect(
        fd: OwnedFd,
        want_pointer: bool,
        stream_info: Option<PortalStreamInfo>,
        timeout: Duration,
    ) -> Result<Self> {
        let unix_stream = UnixStream::from(fd);
        let context = ei::Context::new(unix_stream).context("failed to initialize EIS context")?;

        let (connection, events) = tokio::time::timeout(
            timeout,
            context.handshake_tokio(EIS_CLIENT_NAME, ei::handshake::ContextType::Sender),
        )
        .await
        .context("timed out during EIS handshake")?
        .context("EIS handshake failed")?;

        let mut client = Self {
            connection,
            events,
            want_pointer,
            stream_info,
            sequence: 0,
            start: Instant::now(),
            emulating_devices: HashSet::new(),
            keyboards: Vec::new(),
            texts: Vec::new(),
            #[cfg(feature = "control")]
            pointer_abs: Vec::new(),
            #[cfg(feature = "control")]
            buttons: Vec::new(),
            #[cfg(feature = "control")]
            scrolls: Vec::new(),
        };

        tokio::time::timeout(timeout, async {
            while !client.has_required_devices() {
                client.next_event_and_handle().await?;
            }
            Ok::<(), anyhow::Error>(())
        })
        .await
        .context("timed out waiting for required EIS devices to become resumed")??;

        Ok(client)
    }

    fn desired_capabilities(&self) -> BitFlags<DeviceCapability> {
        #[cfg(feature = "control")]
        let mut caps = DeviceCapability::Keyboard | DeviceCapability::Text;
        #[cfg(not(feature = "control"))]
        let caps = DeviceCapability::Keyboard | DeviceCapability::Text;
        #[cfg(feature = "control")]
        if self.want_pointer {
            caps |= DeviceCapability::PointerAbsolute;
            caps |= DeviceCapability::Button;
            caps |= DeviceCapability::Scroll;
        }
        #[cfg(not(feature = "control"))]
        let _ = self.want_pointer;
        caps
    }

    fn has_required_devices(&self) -> bool {
        let kb_ready = self.keyboards.iter().any(|d| d.resumed);
        if !kb_ready {
            return false;
        }
        #[cfg(feature = "control")]
        if self.want_pointer {
            return self.pointer_abs.iter().any(|d| d.resumed)
                && self.buttons.iter().any(|d| d.resumed)
                && self.scrolls.iter().any(|d| d.resumed);
        }
        true
    }

    fn timestamp_usec(&self) -> u64 {
        self.start.elapsed().as_micros() as u64
    }

    fn flush(&self) -> Result<()> {
        self.connection
            .flush()
            .map_err(|err| anyhow!("failed to flush EIS socket: {err}"))
    }

    /// Wait for the next EIS event from the server and update internal device state.
    pub(crate) async fn next_event_and_handle(&mut self) -> Result<()> {
        let Some(item) = self.events.next().await else {
            bail!("EIS connection closed (EOF)");
        };
        let event = item.context("EIS event stream error")?;
        self.handle_event(event)
    }

    fn handle_event(&mut self, event: EiEvent) -> Result<()> {
        match event {
            EiEvent::SeatAdded(added) => {
                added.seat.bind_capabilities(self.desired_capabilities());
                self.flush()?;
            }
            EiEvent::DeviceAdded(added) => {
                let proto_dev = added.device.device().clone();
                let regions: Vec<EisRegion> =
                    added.device.regions().iter().map(EisRegion::from).collect();

                if let Some(kb) = added.device.interface::<ei::Keyboard>() {
                    self.keyboards.push(TrackedDevice {
                        device: proto_dev.clone(),
                        iface: kb,
                        resumed: false,
                        regions: regions.clone(),
                    });
                }

                if let Some(text) = added.device.interface::<ei::Text>() {
                    self.texts.push(TrackedDevice {
                        device: proto_dev.clone(),
                        iface: text,
                        resumed: false,
                        regions: regions.clone(),
                    });
                }

                #[cfg(feature = "control")]
                if self.want_pointer {
                    if let Some(ptr) = added.device.interface::<ei::PointerAbsolute>() {
                        self.pointer_abs.push(TrackedDevice {
                            device: proto_dev.clone(),
                            iface: ptr,
                            resumed: false,
                            regions: regions.clone(),
                        });
                    }
                    if let Some(btn) = added.device.interface::<ei::Button>() {
                        self.buttons.push(TrackedDevice {
                            device: proto_dev.clone(),
                            iface: btn,
                            resumed: false,
                            regions: regions.clone(),
                        });
                    }
                    if let Some(scroll) = added.device.interface::<ei::Scroll>() {
                        self.scrolls.push(TrackedDevice {
                            device: proto_dev,
                            iface: scroll,
                            resumed: false,
                            regions,
                        });
                    }
                }
            }
            EiEvent::DeviceResumed(resumed) => {
                let proto_dev = resumed.device.device().clone();
                if self.emulating_devices.insert(proto_dev.clone()) {
                    self.sequence = self.sequence.wrapping_add(1);
                    proto_dev.start_emulating(resumed.serial, self.sequence);
                    self.flush()?;
                }
                self.set_device_resumed(&proto_dev, true);
            }
            EiEvent::DevicePaused(paused) => {
                let proto_dev = paused.device.device().clone();
                self.emulating_devices.remove(&proto_dev);
                self.set_device_resumed(&proto_dev, false);
            }
            EiEvent::DeviceRemoved(removed) => {
                let proto_dev = removed.device.device().clone();
                self.emulating_devices.remove(&proto_dev);
                self.remove_device(&proto_dev);
            }
            EiEvent::Disconnected(disc) => {
                let detail = disc.explanation.as_deref().unwrap_or("no explanation");
                bail!("EIS server disconnected: {:?} ({detail})", disc.reason);
            }
            EiEvent::SeatRemoved(_)
            | EiEvent::KeyboardModifiers(_)
            | EiEvent::Frame(_)
            | EiEvent::DeviceStartEmulating(_)
            | EiEvent::DeviceStopEmulating(_)
            | EiEvent::PointerMotion(_)
            | EiEvent::PointerMotionAbsolute(_)
            | EiEvent::Button(_)
            | EiEvent::ScrollDelta(_)
            | EiEvent::ScrollStop(_)
            | EiEvent::ScrollCancel(_)
            | EiEvent::ScrollDiscrete(_)
            | EiEvent::KeyboardKey(_)
            | EiEvent::TouchDown(_)
            | EiEvent::TouchUp(_)
            | EiEvent::TouchMotion(_)
            | EiEvent::TouchCancel(_)
            | EiEvent::TextKeysym(_)
            | EiEvent::TextUtf8(_) => {}
        }
        Ok(())
    }

    fn set_device_resumed(&mut self, proto_dev: &ei::Device, resumed: bool) {
        for kb in &mut self.keyboards {
            if kb.device == *proto_dev {
                kb.resumed = resumed;
            }
        }
        for t in &mut self.texts {
            if t.device == *proto_dev {
                t.resumed = resumed;
            }
        }
        #[cfg(feature = "control")]
        {
            for ptr in &mut self.pointer_abs {
                if ptr.device == *proto_dev {
                    ptr.resumed = resumed;
                }
            }
            for btn in &mut self.buttons {
                if btn.device == *proto_dev {
                    btn.resumed = resumed;
                }
            }
            for scroll in &mut self.scrolls {
                if scroll.device == *proto_dev {
                    scroll.resumed = resumed;
                }
            }
        }
    }

    fn remove_device(&mut self, proto_dev: &ei::Device) {
        self.keyboards.retain(|kb| kb.device != *proto_dev);
        self.texts.retain(|t| t.device != *proto_dev);
        #[cfg(feature = "control")]
        {
            self.pointer_abs.retain(|ptr| ptr.device != *proto_dev);
            self.buttons.retain(|btn| btn.device != *proto_dev);
            self.scrolls.retain(|s| s.device != *proto_dev);
        }
    }

    pub(crate) fn send_key(&mut self, evdev_keycode: u32, pressed: bool) -> Result<()> {
        let kb = self
            .keyboards
            .iter()
            .find(|d| d.resumed)
            .context("EIS keyboard device is not available or resumed")?;
        let state = if pressed {
            ei::keyboard::KeyState::Press
        } else {
            ei::keyboard::KeyState::Released
        };
        let ts = self.timestamp_usec();
        kb.iface.key(evdev_keycode, state);
        kb.device.frame(self.connection.serial(), ts);
        self.flush()
    }

    /// Inject UTF-8 text via `ei_text.utf8` if a resumed `ei::Text` device is available.
    ///
    /// Returns `Ok(true)` if the text was sent, or `Ok(false)` if no resumed `ei::Text`
    /// device is advertised by the compositor (caller should fall back to clipboard paste).
    pub(crate) fn send_text_utf8(&mut self, text: &str) -> Result<bool> {
        let Some(text_dev) = self.texts.iter().find(|d| d.resumed) else {
            return Ok(false);
        };
        let chunks = chunk_utf8_for_eis(text, EIS_TEXT_UTF8_MAX_BYTES);
        if chunks.is_empty() {
            return Ok(true);
        }
        let serial = self.connection.serial();
        for chunk in chunks {
            let ts = self.timestamp_usec();
            text_dev.iface.utf8(chunk);
            text_dev.device.frame(serial, ts);
        }
        self.flush()?;
        Ok(true)
    }

    #[cfg(feature = "control")]
    pub(crate) fn send_pointer_motion_absolute(&mut self, point: NormalizedPoint) -> Result<()> {
        let candidates: Vec<(bool, &[EisRegion], &TrackedDevice<ei::PointerAbsolute>)> = self
            .pointer_abs
            .iter()
            .map(|d| (d.resumed, d.regions.as_slice(), d))
            .collect();

        let (ptr, region) = select_best_pointer_region(&candidates, self.stream_info.as_ref())
            .context("EIS pointer_absolute device is not available with any valid non-zero regions")?;

        if let Some(stream) = self.stream_info.as_ref()
            && !is_exact_region_match(region, stream)
            && (candidates.len() > 1 || ptr.regions.len() > 1)
        {
            tracing::warn!(
                node_id = stream.node_id,
                region_x = region.x,
                region_y = region.y,
                region_w = region.width,
                region_h = region.height,
                "no exact EIS region match for stream; falling back to first valid region"
            );
        }

        let (x, y) = normalized_to_eis_region_coords(point, region)?;
        let ts = self.timestamp_usec();
        ptr.iface.motion_absolute(x, y);
        ptr.device.frame(self.connection.serial(), ts);
        self.flush()
    }

    #[cfg(feature = "control")]
    pub(crate) fn send_pointer_button(&mut self, evdev_button: u32, pressed: bool) -> Result<()> {
        let btn = self
            .buttons
            .iter()
            .find(|d| d.resumed)
            .context("EIS button device is not available or resumed")?;
        let state = if pressed {
            ei::button::ButtonState::Press
        } else {
            ei::button::ButtonState::Released
        };
        let ts = self.timestamp_usec();
        btn.iface.button(evdev_button, state);
        btn.device.frame(self.connection.serial(), ts);
        self.flush()
    }

    #[cfg(feature = "control")]
    pub(crate) fn send_pointer_scroll_discrete(
        &mut self,
        direction: ScrollDirection,
        ticks: u32,
    ) -> Result<()> {
        let scroll = self
            .scrolls
            .iter()
            .find(|d| d.resumed)
            .context("EIS scroll device is not available or resumed")?;
        let (dx, dy) = scroll_to_eis_discrete(direction, ticks);
        let ts = self.timestamp_usec();
        scroll.iface.scroll_discrete(dx, dy);
        scroll.device.frame(self.connection.serial(), ts);
        self.flush()
    }

    pub(crate) fn shutdown(&mut self) {
        let serial = self.connection.serial();
        for dev in self.emulating_devices.drain() {
            dev.stop_emulating(serial);
        }
        let _ = self.connection.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_region(
        x: i32,
        y: i32,
        width: u32,
        height: u32,
        mapping_id: Option<&str>,
    ) -> EisRegion {
        EisRegion {
            x,
            y,
            width,
            height,
            scale: 1.0,
            mapping_id: mapping_id.map(ToString::to_string),
        }
    }

    #[test]
    fn select_eis_region_matches_mapping_id_then_fallbacks() {
        let r_left = make_region(-1920, 0, 1920, 1080, Some("DP-2"));
        let r_right = make_region(0, 0, 1920, 1080, Some("DP-1"));
        let regions = vec![r_left.clone(), r_right.clone()];

        // 1. Exact mapping_id match even when sizes are identical
        let stream_mid = PortalStreamInfo {
            node_id: 10,
            logical_size: Some((1920, 1080)),
            position: Some((0, 0)),
            mapping_id: Some("DP-1".to_string()),
        };
        assert_eq!(select_eis_region(&regions, &stream_mid), Some(&r_right));

        // 2. Position + size match when mapping_id is absent
        let stream_pos = PortalStreamInfo {
            node_id: 11,
            logical_size: Some((1920, 1080)),
            position: Some((0, 0)),
            mapping_id: None,
        };
        assert_eq!(select_eis_region(&regions, &stream_pos), Some(&r_right));

        // 3. Logical size match when position is absent
        let r_4k = make_region(0, 0, 3840, 2160, None);
        let regions_mixed = vec![r_left.clone(), r_4k.clone()];
        let stream_size = PortalStreamInfo {
            node_id: 12,
            logical_size: Some((3840, 2160)),
            position: None,
            mapping_id: None,
        };
        assert_eq!(select_eis_region(&regions_mixed, &stream_size), Some(&r_4k));

        // 4. First valid non-zero fallback when nothing matches
        let r_zero = make_region(0, 0, 0, 0, Some("BAD"));
        let regions_with_zero = vec![r_zero, r_left.clone()];
        let stream_unknown = PortalStreamInfo {
            node_id: 13,
            logical_size: Some((1280, 720)),
            position: Some((50, 50)),
            mapping_id: Some("MISSING".to_string()),
        };
        assert_eq!(
            select_eis_region(&regions_with_zero, &stream_unknown),
            Some(&r_left)
        );

        // 5. Empty or all-zero regions -> None
        assert_eq!(select_eis_region(&[], &stream_unknown), None);
        assert_eq!(
            select_eis_region(&[make_region(0, 0, 0, 1080, Some("DP-1"))], &stream_mid),
            None
        );
    }

    #[cfg(feature = "control")]
    #[test]
    fn normalized_to_eis_region_coords_handles_offsets_edges_and_zero() {
        let p0 = NormalizedPoint::new(0.0, 0.0).unwrap();
        let p1 = NormalizedPoint::new(1.0, 1.0).unwrap();
        let pm = NormalizedPoint::new(0.5, 0.5).unwrap();

        let single = make_region(0, 0, 1920, 1080, None);
        assert_eq!(
            normalized_to_eis_region_coords(p0, &single).unwrap(),
            (0.0, 0.0)
        );
        assert_eq!(
            normalized_to_eis_region_coords(p1, &single).unwrap(),
            (1919.0, 1079.0)
        );

        let left = make_region(-1920, 0, 1920, 1080, Some("DP-2"));
        assert_eq!(
            normalized_to_eis_region_coords(p0, &left).unwrap(),
            (-1920.0, 0.0)
        );
        assert_eq!(
            normalized_to_eis_region_coords(p1, &left).unwrap(),
            (-1.0, 1079.0)
        );

        let shifted = make_region(100, -200, 101, 201, None);
        assert_eq!(
            normalized_to_eis_region_coords(pm, &shifted).unwrap(),
            (150.0, -100.0)
        );

        let zero_w = make_region(0, 0, 0, 1080, None);
        let zero_h = make_region(0, 0, 1920, 0, None);
        assert!(normalized_to_eis_region_coords(p0, &zero_w).is_err());
        assert!(normalized_to_eis_region_coords(p0, &zero_h).is_err());
    }

    #[cfg(feature = "control")]
    #[test]
    fn select_best_pointer_region_prefers_resumed_exact_match_then_fallback() {
        let r_other = make_region(0, 0, 1280, 720, Some("DP-9"));
        let r_target = make_region(1920, 0, 1920, 1080, Some("DP-1"));
        let r_zero = make_region(0, 0, 0, 0, Some("DP-1"));

        let stream = PortalStreamInfo {
            node_id: 42,
            logical_size: Some((1920, 1080)),
            position: Some((1920, 0)),
            mapping_id: Some("DP-1".to_string()),
        };

        let s_other = [r_other.clone()];
        let s_target = [r_target.clone()];
        let s_zero = [r_zero];

        // Paused exact match must be skipped in favor of resumed exact match
        let devices = vec![
            (false, s_target.as_slice(), "paused-exact"),
            (true, s_other.as_slice(), "resumed-other"),
            (true, s_target.as_slice(), "resumed-exact"),
        ];
        assert_eq!(
            select_best_pointer_region(&devices, Some(&stream)),
            Some((&"resumed-exact", &r_target))
        );

        // No resumed exact match -> fallback to first resumed device with non-zero region
        let fallback_devices = vec![
            (false, s_target.as_slice(), "paused-exact"),
            (true, s_zero.as_slice(), "resumed-zero"),
            (true, s_other.as_slice(), "resumed-other"),
        ];
        assert_eq!(
            select_best_pointer_region(&fallback_devices, Some(&stream)),
            Some((&"resumed-other", &r_other))
        );

        // All paused or empty -> None
        let paused_only = vec![(false, s_target.as_slice(), "paused-exact")];
        assert_eq!(select_best_pointer_region(&paused_only, Some(&stream)), None);
        assert_eq!(
            select_best_pointer_region::<&str>(&[], Some(&stream)),
            None
        );
    }

    #[test]
    fn filter_seat_capabilities_omits_unadvertised_text() {
        let desired = DeviceCapability::Keyboard
            | DeviceCapability::Text
            | DeviceCapability::PointerAbsolute
            | DeviceCapability::Button
            | DeviceCapability::Scroll;
        let advertised_no_text = DeviceCapability::Keyboard
            | DeviceCapability::PointerAbsolute
            | DeviceCapability::Button
            | DeviceCapability::Scroll;
        let bound = filter_seat_capabilities(desired, advertised_no_text);
        assert!(bound.contains(DeviceCapability::Keyboard));
        assert!(bound.contains(DeviceCapability::PointerAbsolute));
        assert!(bound.contains(DeviceCapability::Button));
        assert!(bound.contains(DeviceCapability::Scroll));
        assert!(!bound.contains(DeviceCapability::Text));

        let bound_with_text = filter_seat_capabilities(desired, desired);
        assert!(bound_with_text.contains(DeviceCapability::Text));
    }

    #[test]
    fn chunk_utf8_for_eis_respects_boundaries_and_limit() {
        assert!(chunk_utf8_for_eis("", 254).is_empty());
        assert_eq!(chunk_utf8_for_eis("hello", 254), vec!["hello"]);

        let vn = "Xin chào Việt Nam! 😊".repeat(30);
        let chunks = chunk_utf8_for_eis(&vn, 254);
        assert!(chunks.len() > 1);
        for c in &chunks {
            assert!(!c.is_empty());
            assert!(c.len() <= 254);
        }
        assert_eq!(chunks.concat(), vn);
    }

    #[cfg(feature = "control")]
    #[test]
    fn scroll_to_eis_discrete_all_directions() {
        assert_eq!(scroll_to_eis_discrete(ScrollDirection::Up, 1), (0, -120));
        assert_eq!(scroll_to_eis_discrete(ScrollDirection::Up, 3), (0, -360));
        assert_eq!(scroll_to_eis_discrete(ScrollDirection::Down, 2), (0, 240));
        assert_eq!(scroll_to_eis_discrete(ScrollDirection::Left, 4), (-480, 0));
        assert_eq!(scroll_to_eis_discrete(ScrollDirection::Right, 5), (600, 0));
    }
}
