//! OS-independent pointer control and on-demand screen snapshot port traits and DTOs.

use anyhow::{Result, bail};
use bytes::Bytes;

pub const DEFAULT_VLM_MAX_DIMENSION: u32 = 1280;
pub const DEFAULT_VLM_JPEG_QUALITY: u8 = 85;
pub const MAX_SCROLL_TICKS: u32 = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MouseButton {
    #[default]
    Left,
    Right,
    Middle,
}

impl MouseButton {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "left" => Some(Self::Left),
            "right" => Some(Self::Right),
            "middle" => Some(Self::Middle),
            _ => None,
        }
    }

    pub fn canonical_name(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::Middle => "middle",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollDirection {
    Up,
    Down,
    Left,
    Right,
}

impl ScrollDirection {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "up" => Some(Self::Up),
            "down" => Some(Self::Down),
            "left" => Some(Self::Left),
            "right" => Some(Self::Right),
            _ => None,
        }
    }

    pub fn canonical_name(self) -> &'static str {
        match self {
            Self::Up => "up",
            Self::Down => "down",
            Self::Left => "left",
            Self::Right => "right",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NormalizedPoint {
    pub x: f64,
    pub y: f64,
}

impl NormalizedPoint {
    pub fn new(x: f64, y: f64) -> Result<Self> {
        if !x.is_finite() || !y.is_finite() {
            bail!("normalized coordinates must be finite (got x={x}, y={y})");
        }
        if !(0.0..=1.0).contains(&x) || !(0.0..=1.0).contains(&y) {
            bail!("normalized coordinates must be within 0.0..=1.0 (got x={x}, y={y})");
        }
        Ok(Self { x, y })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenSnapshot {
    pub mime_type: &'static str,
    pub data: Bytes,
    pub width: u32,
    pub height: u32,
    pub source_width: u32,
    pub source_height: u32,
}

pub fn validate_scroll_ticks(ticks: u32) -> Result<u32> {
    if !(1..=MAX_SCROLL_TICKS).contains(&ticks) {
        bail!("scroll ticks must be in 1..={MAX_SCROLL_TICKS} (got {ticks})");
    }
    Ok(ticks)
}

pub trait PointerPort: Send + Sync {
    fn click(&self, point: NormalizedPoint, button: MouseButton, double_click: bool) -> Result<()>;
    fn scroll(
        &self,
        point: Option<NormalizedPoint>,
        direction: ScrollDirection,
        ticks: u32,
    ) -> Result<()>;
    fn drag(&self, from: NormalizedPoint, to: NormalizedPoint, button: MouseButton) -> Result<()>;
}

pub trait ScreenSnapshotPort: Send + Sync {
    fn capture_snapshot(&self, max_dimension: u32, jpeg_quality: u8) -> Result<ScreenSnapshot>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mouse_button_parse_and_canonical() {
        assert_eq!(MouseButton::parse("left"), Some(MouseButton::Left));
        assert_eq!(MouseButton::parse(" RIGHT "), Some(MouseButton::Right));
        assert_eq!(MouseButton::parse("Middle"), Some(MouseButton::Middle));
        assert_eq!(MouseButton::parse("extra"), None);
        assert_eq!(MouseButton::parse(""), None);

        assert_eq!(MouseButton::Left.canonical_name(), "left");
        assert_eq!(MouseButton::Right.canonical_name(), "right");
        assert_eq!(MouseButton::Middle.canonical_name(), "middle");
    }

    #[test]
    fn scroll_direction_parse_and_canonical() {
        assert_eq!(ScrollDirection::parse("up"), Some(ScrollDirection::Up));
        assert_eq!(
            ScrollDirection::parse(" Down "),
            Some(ScrollDirection::Down)
        );
        assert_eq!(ScrollDirection::parse("LEFT"), Some(ScrollDirection::Left));
        assert_eq!(
            ScrollDirection::parse("right"),
            Some(ScrollDirection::Right)
        );
        assert_eq!(ScrollDirection::parse("diagonal"), None);

        assert_eq!(ScrollDirection::Up.canonical_name(), "up");
        assert_eq!(ScrollDirection::Down.canonical_name(), "down");
        assert_eq!(ScrollDirection::Left.canonical_name(), "left");
        assert_eq!(ScrollDirection::Right.canonical_name(), "right");
    }

    #[test]
    fn normalized_point_bounds_and_nan() {
        assert_eq!(
            NormalizedPoint::new(0.0, 0.0).unwrap(),
            NormalizedPoint { x: 0.0, y: 0.0 }
        );
        assert_eq!(
            NormalizedPoint::new(1.0, 1.0).unwrap(),
            NormalizedPoint { x: 1.0, y: 1.0 }
        );
        assert!(NormalizedPoint::new(-0.01, 0.5).is_err());
        assert!(NormalizedPoint::new(0.5, 1.01).is_err());
        assert!(NormalizedPoint::new(f64::NAN, 0.5).is_err());
        assert!(NormalizedPoint::new(0.5, f64::INFINITY).is_err());
        assert!(NormalizedPoint::new(f64::NEG_INFINITY, 0.5).is_err());
    }

    #[test]
    fn validate_scroll_ticks_bounds() {
        assert!(validate_scroll_ticks(0).is_err());
        assert_eq!(validate_scroll_ticks(1).unwrap(), 1);
        assert_eq!(validate_scroll_ticks(MAX_SCROLL_TICKS).unwrap(), 20);
        assert!(validate_scroll_ticks(MAX_SCROLL_TICKS + 1).is_err());
    }
}
