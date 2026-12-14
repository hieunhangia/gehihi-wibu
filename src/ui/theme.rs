use iced::border::Radius;
use iced::widget::{button, container};
use iced::{Background, Border, Color, Shadow, Vector};

use crate::session::ui_state::UiStatusTone;
use crate::ui::controller::NoticeKind;

// Portrait floating avatar overlay dimensions
pub const WINDOW_WIDTH: f32 = 260.0;
pub const WINDOW_HEIGHT: f32 = 320.0;
pub const WINDOW_MIN_WIDTH: f32 = 130.0;
pub const WINDOW_MIN_HEIGHT: f32 = 160.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WindowScalePreset {
    Half,
    #[default]
    OneX,
    OnePointThreeX,
    OnePointSixX,
    TwoX,
}

impl WindowScalePreset {
    pub const fn next(self) -> Self {
        match self {
            Self::OneX => Self::OnePointThreeX,
            Self::OnePointThreeX => Self::OnePointSixX,
            Self::OnePointSixX => Self::TwoX,
            Self::TwoX => Self::Half,
            Self::Half => Self::OneX,
        }
    }

    pub const fn factor(self) -> f32 {
        match self {
            Self::Half => 0.5,
            Self::OneX => 1.0,
            Self::OnePointThreeX => 1.3,
            Self::OnePointSixX => 1.6,
            Self::TwoX => 2.0,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Half => "0.5x",
            Self::OneX => "1x",
            Self::OnePointThreeX => "1.3x",
            Self::OnePointSixX => "1.6x",
            Self::TwoX => "2x",
        }
    }

    pub const fn is_compact(self) -> bool {
        matches!(self, Self::Half)
    }

    pub fn window_size(self) -> iced::Size {
        iced::Size::new(
            (WINDOW_WIDTH * self.factor()).round(),
            (WINDOW_HEIGHT * self.factor()).round(),
        )
    }

    pub fn window_size_px(self) -> (u32, u32) {
        let sz = self.window_size();
        (sz.width.max(1.0) as u32, sz.height.max(1.0) as u32)
    }
}

// Warm Porcelain & Emerald Light-Luxury Palette
pub const CANVAS_BG: Color = Color::from_rgb(
    0xFA as f32 / 255.0,
    0xF8 as f32 / 255.0,
    0xF4 as f32 / 255.0,
);
pub const CARD_BG: Color = Color::WHITE;
pub const SUBTLE_BG: Color = Color::from_rgb(
    0xF4 as f32 / 255.0,
    0xF0 as f32 / 255.0,
    0xE8 as f32 / 255.0,
);
pub const BORDER_WARM: Color = Color::from_rgb(
    0xE6 as f32 / 255.0,
    0xDF as f32 / 255.0,
    0xD3 as f32 / 255.0,
);

pub const INK_PRIMARY: Color = Color::from_rgb(
    0x1C as f32 / 255.0,
    0x19 as f32 / 255.0,
    0x17 as f32 / 255.0,
);
pub const INK_SECONDARY: Color = Color::from_rgb(
    0x57 as f32 / 255.0,
    0x53 as f32 / 255.0,
    0x4E as f32 / 255.0,
);
pub const INK_MUTED: Color = Color::from_rgb(
    0x78 as f32 / 255.0,
    0x71 as f32 / 255.0,
    0x6C as f32 / 255.0,
);

// Primary CTA ("Bắt đầu")
pub const PRIMARY_START: Color = Color::from_rgb(
    0x0F as f32 / 255.0,
    0x76 as f32 / 255.0,
    0x6E as f32 / 255.0,
);
pub const PRIMARY_START_HOVER: Color = Color::from_rgb(
    0x11 as f32 / 255.0,
    0x5E as f32 / 255.0,
    0x59 as f32 / 255.0,
);
pub const PRIMARY_START_PRESSED: Color = Color::from_rgb(
    0x13 as f32 / 255.0,
    0x4E as f32 / 255.0,
    0x4A as f32 / 255.0,
);

// Primary Stop ("Dừng lại" / "Hủy kết nối")
pub const PRIMARY_STOP: Color = Color::from_rgb(
    0xB9 as f32 / 255.0,
    0x1C as f32 / 255.0,
    0x1C as f32 / 255.0,
);
pub const PRIMARY_STOP_HOVER: Color = Color::from_rgb(
    0x99 as f32 / 255.0,
    0x1B as f32 / 255.0,
    0x1B as f32 / 255.0,
);
pub const PRIMARY_STOP_PRESSED: Color = Color::from_rgb(
    0x7F as f32 / 255.0,
    0x1D as f32 / 255.0,
    0x1D as f32 / 255.0,
);

pub const BUTTON_DISABLED_BG: Color = Color::from_rgb(
    0xD6 as f32 / 255.0,
    0xD1 as f32 / 255.0,
    0xC7 as f32 / 255.0,
);
pub const BUTTON_DISABLED_INK: Color = INK_MUTED;

// Mic toggle muted accent
pub const MIC_MUTED_BG: Color = Color::from_rgb(
    0xFE as f32 / 255.0,
    0xF2 as f32 / 255.0,
    0xF2 as f32 / 255.0,
);
pub const MIC_MUTED_HOVER: Color = Color::from_rgb(
    0xFE as f32 / 255.0,
    0xE2 as f32 / 255.0,
    0xE2 as f32 / 255.0,
);
pub const MIC_MUTED_BORDER: Color = Color::from_rgb(
    0xFC as f32 / 255.0,
    0xA5 as f32 / 255.0,
    0xA5 as f32 / 255.0,
);
pub const MIC_MUTED_INK: Color = Color::from_rgb(
    0x99 as f32 / 255.0,
    0x1B as f32 / 255.0,
    0x1B as f32 / 255.0,
);

// Mic toggle active (unmuted)
pub const MIC_ACTIVE_BG: Color = Color::WHITE;
pub const MIC_ACTIVE_HOVER: Color = Color::from_rgb(
    0xF5 as f32 / 255.0,
    0xF0 as f32 / 255.0,
    0xE8 as f32 / 255.0,
);
pub const MIC_ACTIVE_BORDER: Color = Color::from_rgb(
    0xD6 as f32 / 255.0,
    0xCC as f32 / 255.0,
    0xC0 as f32 / 255.0,
);
pub const MIC_ACTIVE_INK: Color = INK_PRIMARY;

// Audio input level track & fill
pub const LEVEL_TRACK: Color = Color::from_rgb(
    0xE5 as f32 / 255.0,
    0xDD as f32 / 255.0,
    0xD0 as f32 / 255.0,
);
pub const LEVEL_FILL: Color = Color::from_rgb(
    0x05 as f32 / 255.0,
    0x96 as f32 / 255.0,
    0x69 as f32 / 255.0,
);

// Screen badge dots
pub const SCREEN_ON_DOT: Color = Color::from_rgb(
    0x05 as f32 / 255.0,
    0x96 as f32 / 255.0,
    0x69 as f32 / 255.0,
);
pub const SCREEN_OFF_DOT: Color = Color::from_rgb(
    0xD9 as f32 / 255.0,
    0x77 as f32 / 255.0,
    0x06 as f32 / 255.0,
);
pub const SCREEN_IDLE_DOT: Color = INK_MUTED;

const fn rgb8(r: u8, g: u8, b: u8) -> Color {
    Color::from_rgb(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StatusPalette {
    pub bg: Color,
    pub border: Color,
    pub dot: Color,
    pub text: Color,
}

/// Maps a semantic [`UiStatusTone`] to a high-contrast Warm Porcelain status palette.
pub fn status_palette(tone: UiStatusTone) -> StatusPalette {
    match tone {
        UiStatusTone::Idle => StatusPalette {
            bg: rgb8(0xF3, 0xEF, 0xE7),
            border: rgb8(0xDE, 0xD6, 0xC8),
            dot: rgb8(0x9C, 0x94, 0x88),
            text: rgb8(0x44, 0x40, 0x3C),
        },
        UiStatusTone::Connecting => StatusPalette {
            bg: rgb8(0xFE, 0xF6, 0xE4),
            border: rgb8(0xF3, 0xD5, 0x9B),
            dot: rgb8(0xD9, 0x77, 0x06),
            text: rgb8(0x92, 0x40, 0x0E),
        },
        UiStatusTone::Listening => StatusPalette {
            bg: rgb8(0xEC, 0xFD, 0xF5),
            border: rgb8(0xA7, 0xF3, 0xD0),
            dot: rgb8(0x05, 0x96, 0x69),
            text: rgb8(0x06, 0x5F, 0x46),
        },
        UiStatusTone::Speaking => StatusPalette {
            bg: rgb8(0xEF, 0xF6, 0xFF),
            border: rgb8(0xBF, 0xDB, 0xFE),
            dot: rgb8(0x25, 0x63, 0xEB),
            text: rgb8(0x1E, 0x40, 0xAF),
        },
        UiStatusTone::Busy => StatusPalette {
            bg: rgb8(0xFF, 0xFB, 0xEB),
            border: rgb8(0xFD, 0xE6, 0x8A),
            dot: rgb8(0xB4, 0x53, 0x09),
            text: rgb8(0x92, 0x40, 0x0E),
        },
        UiStatusTone::Muted => StatusPalette {
            bg: rgb8(0xF5, 0xF3, 0xF0),
            border: rgb8(0xD6, 0xD1, 0xC7),
            dot: rgb8(0x78, 0x71, 0x6C),
            text: rgb8(0x44, 0x40, 0x3C),
        },
        UiStatusTone::Stopping => StatusPalette {
            bg: rgb8(0xF3, 0xF4, 0xF6),
            border: rgb8(0xD1, 0xD5, 0xDB),
            dot: rgb8(0x6B, 0x72, 0x80),
            text: rgb8(0x37, 0x41, 0x51),
        },
    }
}

pub fn canvas_style(_theme: &iced::Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(CANVAS_BG)),
        text_color: Some(INK_PRIMARY),
        ..Default::default()
    }
}

pub fn card_style(_theme: &iced::Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(CARD_BG)),
        text_color: Some(INK_PRIMARY),
        border: Border {
            color: BORDER_WARM,
            width: 1.0,
            radius: Radius::from(12.0),
        },
        shadow: Shadow {
            color: Color::from_rgba(0.11, 0.10, 0.09, 0.06),
            offset: Vector::new(0.0, 1.0),
            blur_radius: 6.0,
        },
        ..Default::default()
    }
}

pub fn status_card_style(tone: UiStatusTone) -> impl Fn(&iced::Theme) -> container::Style {
    let palette = status_palette(tone);
    move |_theme: &iced::Theme| container::Style {
        background: Some(Background::Color(palette.bg)),
        text_color: Some(palette.text),
        border: Border {
            color: palette.border,
            width: 1.0,
            radius: Radius::from(10.0),
        },
        ..Default::default()
    }
}

pub fn dot_style(color: Color) -> impl Fn(&iced::Theme) -> container::Style {
    move |_theme: &iced::Theme| container::Style {
        background: Some(Background::Color(color)),
        border: Border {
            radius: Radius::from(999.0),
            ..Default::default()
        },
        ..Default::default()
    }
}

pub fn subtitle_box_style(_theme: &iced::Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(SUBTLE_BG)),
        text_color: Some(INK_PRIMARY),
        border: Border {
            color: BORDER_WARM,
            width: 1.0,
            radius: Radius::from(10.0),
        },
        ..Default::default()
    }
}

pub fn screen_badge_style(_theme: &iced::Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(SUBTLE_BG)),
        text_color: Some(INK_SECONDARY),
        border: Border {
            color: BORDER_WARM,
            width: 1.0,
            radius: Radius::from(999.0),
        },
        ..Default::default()
    }
}

pub fn level_track_style(_theme: &iced::Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(LEVEL_TRACK)),
        border: Border {
            radius: Radius::from(999.0),
            ..Default::default()
        },
        ..Default::default()
    }
}

pub fn level_fill_style(_theme: &iced::Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(LEVEL_FILL)),
        border: Border {
            radius: Radius::from(999.0),
            ..Default::default()
        },
        ..Default::default()
    }
}

pub fn notice_style(kind: NoticeKind) -> impl Fn(&iced::Theme) -> container::Style {
    let (bg, border, ink) = match kind {
        NoticeKind::Warning => (rgb8(0xFE, 0xF6, 0xE4), rgb8(0xF2, 0xD0, 0x8B), rgb8(0x78, 0x35, 0x0F)),
        NoticeKind::Error => (rgb8(0xFE, 0xF2, 0xF2), rgb8(0xFE, 0xCA, 0xCA), rgb8(0x99, 0x1B, 0x1B)),
        NoticeKind::Info => (rgb8(0xEF, 0xF6, 0xFF), rgb8(0xBF, 0xDB, 0xFE), rgb8(0x1E, 0x3A, 0x8A)),
    };
    move |_theme: &iced::Theme| container::Style {
        background: Some(Background::Color(bg)),
        text_color: Some(ink),
        border: Border {
            color: border,
            width: 1.0,
            radius: Radius::from(9.0),
        },
        ..Default::default()
    }
}

pub fn primary_button_style(is_stop: bool) -> impl Fn(&iced::Theme, button::Status) -> button::Style {
    move |_theme: &iced::Theme, status: button::Status| {
        let (base, hover, pressed) = if is_stop {
            (PRIMARY_STOP, PRIMARY_STOP_HOVER, PRIMARY_STOP_PRESSED)
        } else {
            (PRIMARY_START, PRIMARY_START_HOVER, PRIMARY_START_PRESSED)
        };

        let (bg, text_color) = match status {
            button::Status::Active => (base, Color::WHITE),
            button::Status::Hovered => (hover, Color::WHITE),
            button::Status::Pressed => (pressed, Color::WHITE),
            button::Status::Disabled => (BUTTON_DISABLED_BG, BUTTON_DISABLED_INK),
        };

        button::Style {
            background: Some(Background::Color(bg)),
            text_color,
            border: Border {
                radius: Radius::from(10.0),
                ..Default::default()
            },
            ..Default::default()
        }
    }
}

pub fn mic_button_style(muted: bool) -> impl Fn(&iced::Theme, button::Status) -> button::Style {
    move |_theme: &iced::Theme, status: button::Status| {
        let (base_bg, hover_bg, border_color, ink) = if muted {
            (MIC_MUTED_BG, MIC_MUTED_HOVER, MIC_MUTED_BORDER, MIC_MUTED_INK)
        } else {
            (MIC_ACTIVE_BG, MIC_ACTIVE_HOVER, MIC_ACTIVE_BORDER, MIC_ACTIVE_INK)
        };

        let (bg, text_color, b_color) = match status {
            button::Status::Active => (base_bg, ink, border_color),
            button::Status::Hovered | button::Status::Pressed => (hover_bg, ink, border_color),
            button::Status::Disabled => (BUTTON_DISABLED_BG, BUTTON_DISABLED_INK, BORDER_WARM),
        };

        button::Style {
            background: Some(Background::Color(bg)),
            text_color,
            border: Border {
                color: b_color,
                width: 1.0,
                radius: Radius::from(10.0),
            },
            ..Default::default()
        }
    }
}

pub fn dismiss_button_style(
    _theme: &iced::Theme,
    status: button::Status,
) -> button::Style {
    let bg = match status {
        button::Status::Hovered | button::Status::Pressed => Color::from_rgba(0.0, 0.0, 0.0, 0.06),
        _ => Color::TRANSPARENT,
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: INK_SECONDARY,
        border: Border {
            radius: Radius::from(6.0),
            ..Default::default()
        },
        ..Default::default()
    }
}

pub fn transparent_container_style(_theme: &iced::Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(Color::TRANSPARENT)),
        ..Default::default()
    }
}

pub fn floating_pill_style(_theme: &iced::Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(Color::from_rgba(0.11, 0.10, 0.13, 0.78))),
        text_color: Some(Color::WHITE),
        border: Border {
            color: Color::from_rgba(1.0, 1.0, 1.0, 0.16),
            width: 1.0,
            radius: Radius::from(999.0),
        },
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, 0.25),
            offset: Vector::new(0.0, 2.0),
            blur_radius: 8.0,
        },
        ..Default::default()
    }
}

pub fn floating_icon_button_style(
    _theme: &iced::Theme,
    status: button::Status,
) -> button::Style {
    let bg = match status {
        button::Status::Hovered => Color::from_rgba(1.0, 1.0, 1.0, 0.16),
        button::Status::Pressed => Color::from_rgba(1.0, 1.0, 1.0, 0.26),
        button::Status::Disabled => Color::from_rgba(1.0, 1.0, 1.0, 0.04),
        button::Status::Active => Color::TRANSPARENT,
    };
    let text_color = match status {
        button::Status::Disabled => Color::from_rgba(1.0, 1.0, 1.0, 0.40),
        _ => Color::WHITE,
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color,
        border: Border {
            radius: Radius::from(999.0),
            ..Default::default()
        },
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_palette_returns_distinct_palettes_for_all_tones() {
        let tones = [
            UiStatusTone::Idle,
            UiStatusTone::Connecting,
            UiStatusTone::Listening,
            UiStatusTone::Speaking,
            UiStatusTone::Busy,
            UiStatusTone::Muted,
            UiStatusTone::Stopping,
        ];

        let palettes: Vec<StatusPalette> = tones.iter().copied().map(status_palette).collect();
        for (i, a) in palettes.iter().enumerate() {
            assert_ne!(a.bg, a.text);
            assert_ne!(a.bg, a.dot);
            for (j, b) in palettes.iter().enumerate() {
                if i != j {
                    assert_ne!(a, b, "tones {:?} and {:?} should have distinct palettes", tones[i], tones[j]);
                }
            }
        }
    }

    #[test]
    fn window_scale_preset_cycles_and_computes_expected_sizes() {
        assert_eq!(WindowScalePreset::default(), WindowScalePreset::OneX);
        const { assert!(WINDOW_MIN_WIDTH <= 130.0 && WINDOW_MIN_HEIGHT <= 160.0); }

        let one = WindowScalePreset::OneX;
        let one_three = one.next();
        let one_six = one_three.next();
        let two = one_six.next();
        let half = two.next();
        let wrapped = half.next();

        assert_eq!(one_three, WindowScalePreset::OnePointThreeX);
        assert_eq!(one_six, WindowScalePreset::OnePointSixX);
        assert_eq!(two, WindowScalePreset::TwoX);
        assert_eq!(half, WindowScalePreset::Half);
        assert_eq!(wrapped, WindowScalePreset::OneX);

        assert_eq!(one.label(), "1x");
        assert_eq!(one_three.label(), "1.3x");
        assert_eq!(one_six.label(), "1.6x");
        assert_eq!(two.label(), "2x");
        assert_eq!(half.label(), "0.5x");

        assert!(!one.is_compact());
        assert!(!one_three.is_compact());
        assert!(!one_six.is_compact());
        assert!(!two.is_compact());
        assert!(half.is_compact());

        assert_eq!(one.window_size_px(), (260, 320));
        assert_eq!(one_three.window_size_px(), (338, 416));
        assert_eq!(one_six.window_size_px(), (416, 512));
        assert_eq!(two.window_size_px(), (520, 640));
        assert_eq!(half.window_size_px(), (130, 160));
    }
}
