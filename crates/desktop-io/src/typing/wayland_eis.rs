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
use crate::control::{NormalizedPoint, ScrollDirection};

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
    keyboard: Option<TrackedDevice<ei::Keyboard>>,
    #[cfg(feature = "control")]
    pointer_abs: Option<TrackedDevice<ei::PointerAbsolute>>,
    #[cfg(feature = "control")]
    button: Option<TrackedDevice<ei::Button>>,
    #[cfg(feature = "control")]
    scroll: Option<TrackedDevice<ei::Scroll>>,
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
            keyboard: None,
            #[cfg(feature = "control")]
            pointer_abs: None,
            #[cfg(feature = "control")]
            button: None,
            #[cfg(feature = "control")]
            scroll: None,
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
        let mut caps = BitFlags::from_flag(DeviceCapability::Keyboard);
        #[cfg(not(feature = "control"))]
        let caps = BitFlags::from_flag(DeviceCapability::Keyboard);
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
        let kb_ready = self.keyboard.as_ref().is_some_and(|d| d.resumed);
        if !kb_ready {
            return false;
        }
        #[cfg(feature = "control")]
        if self.want_pointer {
            return self.pointer_abs.as_ref().is_some_and(|d| d.resumed)
                && self.button.as_ref().is_some_and(|d| d.resumed)
                && self.scroll.as_ref().is_some_and(|d| d.resumed);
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
                    self.keyboard = Some(TrackedDevice {
                        device: proto_dev.clone(),
                        iface: kb,
                        resumed: false,
                        regions: regions.clone(),
                    });
                }

                #[cfg(feature = "control")]
                if self.want_pointer {
                    if let Some(ptr) = added.device.interface::<ei::PointerAbsolute>() {
                        self.pointer_abs = Some(TrackedDevice {
                            device: proto_dev.clone(),
                            iface: ptr,
                            resumed: false,
                            regions: regions.clone(),
                        });
                    }
                    if let Some(btn) = added.device.interface::<ei::Button>() {
                        self.button = Some(TrackedDevice {
                            device: proto_dev.clone(),
                            iface: btn,
                            resumed: false,
                            regions: regions.clone(),
                        });
                    }
                    if let Some(scroll) = added.device.interface::<ei::Scroll>() {
                        self.scroll = Some(TrackedDevice {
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
                self.sequence = self.sequence.wrapping_add(1);
                proto_dev.start_emulating(resumed.serial, self.sequence);
                self.flush()?;
                self.emulating_devices.insert(proto_dev.clone());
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
        if let Some(ref mut kb) = self.keyboard
            && kb.device == *proto_dev
        {
            kb.resumed = resumed;
        }
        #[cfg(feature = "control")]
        {
            if let Some(ref mut ptr) = self.pointer_abs
                && ptr.device == *proto_dev
            {
                ptr.resumed = resumed;
            }
            if let Some(ref mut btn) = self.button
                && btn.device == *proto_dev
            {
                btn.resumed = resumed;
            }
            if let Some(ref mut scroll) = self.scroll
                && scroll.device == *proto_dev
            {
                scroll.resumed = resumed;
            }
        }
    }

    fn remove_device(&mut self, proto_dev: &ei::Device) {
        if self
            .keyboard
            .as_ref()
            .is_some_and(|kb| kb.device == *proto_dev)
        {
            self.keyboard = None;
        }
        #[cfg(feature = "control")]
        {
            if self
                .pointer_abs
                .as_ref()
                .is_some_and(|ptr| ptr.device == *proto_dev)
            {
                self.pointer_abs = None;
            }
            if self
                .button
                .as_ref()
                .is_some_and(|btn| btn.device == *proto_dev)
            {
                self.button = None;
            }
            if self
                .scroll
                .as_ref()
                .is_some_and(|s| s.device == *proto_dev)
            {
                self.scroll = None;
            }
        }
    }

    pub(crate) fn send_key(&mut self, evdev_keycode: u32, pressed: bool) -> Result<()> {
        let kb = self
            .keyboard
            .as_ref()
            .context("EIS keyboard device is not available")?;
        if !kb.resumed {
            bail!("EIS keyboard device is currently paused");
        }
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

    #[cfg(feature = "control")]
    pub(crate) fn send_pointer_motion_absolute(&mut self, point: NormalizedPoint) -> Result<()> {
        let ptr = self
            .pointer_abs
            .as_ref()
            .context("EIS pointer_absolute device is not available")?;
        if !ptr.resumed {
            bail!("EIS pointer_absolute device is currently paused");
        }

        let region = match self.stream_info.as_ref() {
            Some(stream) => {
                let selected = select_eis_region(&ptr.regions, stream)
                    .context("EIS pointer device advertised no valid non-zero regions")?;
                if ptr.regions.len() > 1 && !is_exact_region_match(selected, stream) {
                    tracing::warn!(
                        node_id = stream.node_id,
                        region_x = selected.x,
                        region_y = selected.y,
                        region_w = selected.width,
                        region_h = selected.height,
                        "no exact EIS region match for stream; falling back to first valid region"
                    );
                }
                selected
            }
            None => ptr
                .regions
                .iter()
                .find(|r| r.width > 0 && r.height > 0)
                .context("EIS pointer device advertised no valid non-zero regions")?,
        };

        let (x, y) = normalized_to_eis_region_coords(point, region)?;
        let ts = self.timestamp_usec();
        ptr.iface.motion_absolute(x, y);
        ptr.device.frame(self.connection.serial(), ts);
        self.flush()
    }

    #[cfg(feature = "control")]
    pub(crate) fn send_pointer_button(&mut self, evdev_button: u32, pressed: bool) -> Result<()> {
        let btn = self
            .button
            .as_ref()
            .context("EIS button device is not available")?;
        if !btn.resumed {
            bail!("EIS button device is currently paused");
        }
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
            .scroll
            .as_ref()
            .context("EIS scroll device is not available")?;
        if !scroll.resumed {
            bail!("EIS scroll device is currently paused");
        }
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
    fn scroll_to_eis_discrete_all_directions() {
        assert_eq!(scroll_to_eis_discrete(ScrollDirection::Up, 1), (0, -120));
        assert_eq!(scroll_to_eis_discrete(ScrollDirection::Up, 3), (0, -360));
        assert_eq!(scroll_to_eis_discrete(ScrollDirection::Down, 2), (0, 240));
        assert_eq!(scroll_to_eis_discrete(ScrollDirection::Left, 4), (-480, 0));
        assert_eq!(scroll_to_eis_discrete(ScrollDirection::Right, 5), (600, 0));
    }
}
