//! Portable Fluent design tokens. Dimensions are in effective pixels.

use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FluentTheme {
    Light,
    Dark,
}

/// Eight-bit sRGB channels with straight alpha.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgba {
    pub red: u8,
    pub green: u8,
    pub blue: u8,
    pub alpha: u8,
}

impl Rgba {
    const fn from_channels(red: u8, green: u8, blue: u8, alpha: u8) -> Self {
        Self {
            red,
            green,
            blue,
            alpha,
        }
    }

    const fn rgb(red: u8, green: u8, blue: u8) -> Self {
        Self::from_channels(red, green, blue, 255)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    /// Opaque base surface for the window.
    pub surface: Rgba,
    /// Card fill composited over the surface.
    pub card: Rgba,
    pub stroke: Rgba,
    pub text_primary: Rgba,
    pub text_secondary: Rgba,
    pub text_disabled: Rgba,
    /// Fixed blue accent for the selected theme.
    pub accent: Rgba,
    pub text_on_accent: Rgba,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FocusRing {
    pub outer: Rgba,
    pub inner: Rgba,
    pub outer_width_px: u16,
    pub inner_width_px: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CornerRadii {
    pub small_px: u16,
    pub control_px: u16,
    pub overlay_px: u16,
    pub pill_px: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TypeStyle {
    pub size_px: u16,
    pub line_height_px: u16,
    pub weight: u16,
}

impl TypeStyle {
    const fn new(size_px: u16, line_height_px: u16, weight: u16) -> Self {
        Self {
            size_px,
            line_height_px,
            weight,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TypeRamp {
    pub font_family: &'static str,
    pub caption: TypeStyle,
    pub body: TypeStyle,
    pub body_strong: TypeStyle,
    pub body_large: TypeStyle,
    pub body_large_strong: TypeStyle,
    pub subtitle: TypeStyle,
    pub title: TypeStyle,
    pub title_large: TypeStyle,
    pub display: TypeStyle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MotionDurations {
    pub faster: Duration,
    pub fast: Duration,
    pub normal: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FluentTokens {
    pub colors: Palette,
    pub focus_ring: FocusRing,
    pub corners: CornerRadii,
    /// Spacing in effective pixels indexed by the number of 4 px steps.
    pub spacing_px: [u16; 9],
    pub typography: TypeRamp,
    pub motion: MotionDurations,
}

impl FluentTokens {
    /// Select tokens for a theme the caller has already resolved.
    pub const fn for_theme(theme: FluentTheme) -> Self {
        match theme {
            FluentTheme::Light => Self::LIGHT,
            FluentTheme::Dark => Self::DARK,
        }
    }

    /// The opaque `SolidBackgroundFillColorBase` used when Mica is unavailable.
    pub const fn mica_solid_fallback(&self) -> Rgba {
        self.colors.surface
    }

    // Color roles follow WinUI's public theme resources, with a fixed blue accent.
    const LIGHT: Self = Self {
        colors: Palette {
            surface: Rgba::rgb(0xf3, 0xf3, 0xf3),
            card: Rgba::from_channels(255, 255, 255, 0xb3),
            stroke: Rgba::from_channels(0, 0, 0, 0x0f),
            text_primary: Rgba::from_channels(0, 0, 0, 0xe4),
            text_secondary: Rgba::from_channels(0, 0, 0, 0x9e),
            text_disabled: Rgba::from_channels(0, 0, 0, 0x5c),
            accent: Rgba::rgb(0x00, 0x5f, 0xb8),
            text_on_accent: Rgba::rgb(255, 255, 255),
        },
        focus_ring: FocusRing {
            outer: Rgba::from_channels(0, 0, 0, 0xe4),
            inner: Rgba::from_channels(255, 255, 255, 0xb3),
            outer_width_px: 2,
            inner_width_px: 1,
        },
        corners: CornerRadii {
            small_px: 2,
            control_px: 4,
            overlay_px: 8,
            pill_px: 999,
        },
        spacing_px: [0, 4, 8, 12, 16, 20, 24, 28, 32],
        typography: TypeRamp {
            font_family: "Segoe UI Variable",
            caption: TypeStyle::new(12, 16, 400),
            body: TypeStyle::new(14, 20, 400),
            body_strong: TypeStyle::new(14, 20, 600),
            body_large: TypeStyle::new(18, 24, 400),
            body_large_strong: TypeStyle::new(18, 24, 600),
            subtitle: TypeStyle::new(20, 28, 600),
            title: TypeStyle::new(28, 36, 600),
            title_large: TypeStyle::new(40, 52, 600),
            display: TypeStyle::new(68, 92, 600),
        },
        motion: MotionDurations {
            faster: Duration::from_millis(83),
            fast: Duration::from_millis(167),
            normal: Duration::from_millis(250),
        },
    };

    const DARK: Self = Self {
        colors: Palette {
            surface: Rgba::rgb(0x20, 0x20, 0x20),
            card: Rgba::from_channels(255, 255, 255, 0x0d),
            stroke: Rgba::from_channels(0, 0, 0, 0x19),
            text_primary: Rgba::rgb(255, 255, 255),
            text_secondary: Rgba::from_channels(255, 255, 255, 0xc5),
            text_disabled: Rgba::from_channels(255, 255, 255, 0x5d),
            accent: Rgba::rgb(0x60, 0xcd, 0xff),
            text_on_accent: Rgba::rgb(0, 0, 0),
        },
        focus_ring: FocusRing {
            outer: Rgba::rgb(255, 255, 255),
            inner: Rgba::from_channels(0, 0, 0, 0xb3),
            ..Self::LIGHT.focus_ring
        },
        ..Self::LIGHT
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mica_fallback_is_the_opaque_theme_surface() {
        for (theme, shade) in [(FluentTheme::Light, 0xf3), (FluentTheme::Dark, 0x20)] {
            let tokens = FluentTokens::for_theme(theme);
            assert_eq!(tokens.mica_solid_fallback(), Rgba::rgb(shade, shade, shade));
            assert_eq!(tokens.mica_solid_fallback(), tokens.colors.surface);
        }
    }

    #[test]
    fn theme_changes_colors_and_preserves_layout_metrics() {
        let light = FluentTokens::for_theme(FluentTheme::Light);
        let dark = FluentTokens::for_theme(FluentTheme::Dark);

        assert_ne!(light.colors.accent, dark.colors.accent);
        assert_ne!(light.colors.text_on_accent, dark.colors.text_on_accent);
        assert_ne!(light.focus_ring.outer, dark.focus_ring.outer);
        assert_ne!(light.focus_ring.inner, dark.focus_ring.inner);
        assert_eq!(
            light.focus_ring.outer_width_px,
            dark.focus_ring.outer_width_px
        );
        assert_eq!(
            light.focus_ring.inner_width_px,
            dark.focus_ring.inner_width_px
        );
        assert_eq!(light.corners, dark.corners);
        assert_eq!(light.spacing_px, dark.spacing_px);
        assert_eq!(light.typography, dark.typography);
        assert_eq!(light.motion, dark.motion);
    }
}
