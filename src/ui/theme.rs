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

    pub fn window_size_px(self) -> (u32, u32) {
        let w = (WINDOW_WIDTH * self.factor()).round().max(1.0) as u32;
        let h = (WINDOW_HEIGHT * self.factor()).round().max(1.0) as u32;
        (w, h)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
