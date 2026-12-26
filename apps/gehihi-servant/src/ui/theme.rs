// Horizontal floating toolbar overlay dimensions
pub const WINDOW_WIDTH: f32 = 510.0;
pub const WINDOW_HEIGHT: f32 = 50.0;
pub const WINDOW_MIN_WIDTH: f32 = 200.0;
pub const WINDOW_MIN_HEIGHT: f32 = 38.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WindowScalePreset {
    #[default]
    Normal,
    Compact,
}

impl WindowScalePreset {
    pub const fn next(self) -> Self {
        match self {
            Self::Normal => Self::Compact,
            Self::Compact => Self::Normal,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Normal => "1x",
            Self::Compact => "0.5x",
        }
    }

    pub const fn is_compact(self) -> bool {
        matches!(self, Self::Compact)
    }

    pub fn window_size_px(self, has_notice: bool, text_input_open: bool) -> (u32, u32) {
        match self {
            Self::Normal => {
                let w = WINDOW_WIDTH.round() as u32;
                let h = WINDOW_HEIGHT.round() as u32
                    + if has_notice { 78 } else { 0 }
                    + if text_input_open { 130 } else { 0 };
                (w, h)
            }
            Self::Compact => {
                let w = if has_notice || text_input_open {
                    280
                } else {
                    220
                };
                let h = 40
                    + if has_notice { 76 } else { 0 }
                    + if text_input_open { 96 } else { 0 };
                (w, h)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_scale_preset_toggles_and_computes_expected_toolbar_sizes() {
        assert_eq!(WindowScalePreset::default(), WindowScalePreset::Normal);
        const {
            assert!(WINDOW_MIN_WIDTH <= 220.0 && WINDOW_MIN_HEIGHT <= 40.0);
        }

        let normal = WindowScalePreset::Normal;
        let compact = normal.next();
        assert_eq!(compact, WindowScalePreset::Compact);
        assert_eq!(compact.next(), WindowScalePreset::Normal);

        assert_eq!(normal.label(), "1x");
        assert_eq!(compact.label(), "0.5x");
        assert!(!normal.is_compact());
        assert!(compact.is_compact());

        assert_eq!(normal.window_size_px(false, false), (510, 50));
        assert_eq!(normal.window_size_px(true, false), (510, 128));
        assert_eq!(normal.window_size_px(false, true), (510, 180));
        assert_eq!(normal.window_size_px(true, true), (510, 258));

        assert_eq!(compact.window_size_px(false, false), (220, 40));
        assert_eq!(compact.window_size_px(true, false), (280, 116));
        assert_eq!(compact.window_size_px(false, true), (280, 136));
        assert_eq!(compact.window_size_px(true, true), (280, 212));
    }
}
