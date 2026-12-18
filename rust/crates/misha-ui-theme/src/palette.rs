//! Exact color palette parity with `desktop/NativeUiTheme.cs`, including
//! Liquid Glass Dark, Incognito Violet, and Windows High Contrast overrides.

use gpui::{Hsla, Rgba, rgba};

/// Active visual theme mode for a browser window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ThemeMode {
    /// Standard MishaWeb Liquid Glass dark palette.
    #[default]
    LiquidGlassDark,
    /// Private/Incognito violet palette with Lavender (`#D887FF`) accent.
    IncognitoViolet,
    /// Windows High Contrast mode (zero translucent glass washes).
    HighContrast,
}

/// System high-contrast colors supplied by the OS (`GetSysColor`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HighContrastColors {
    pub window_bg: u32,
    pub window_text: u32,
    pub highlight_bg: u32,
    pub highlight_text: u32,
    pub gray_text: u32,
    pub btn_face: u32,
    pub btn_text: u32,
}

impl Default for HighContrastColors {
    fn default() -> Self {
        // High-contrast dark fallback (black background, white text, bright cyan/yellow accent).
        Self {
            window_bg: 0x0000_00FF,
            window_text: 0xFFFF_FFFF,
            highlight_bg: 0x1AEB_FFFF,
            highlight_text: 0x0000_00FF,
            gray_text: 0x3FF2_3FFF,
            btn_face: 0x0000_00FF,
            btn_text: 0xFFFF_FFFF,
        }
    }
}

/// Complete semantic color palette for all MishaWeb GPUI chrome and popup surfaces.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChromePalette {
    pub mode: ThemeMode,
    pub brand_wine: Hsla,
    pub brand_coral: Hsla,
    pub window: Hsla,
    pub chrome: Hsla,
    pub toolbar: Hsla,
    pub field: Hsla,
    pub surface: Hsla,
    pub surface_raised: Hsla,
    pub hover: Hsla,
    pub pressed: Hsla,
    pub border: Hsla,
    pub text: Hsla,
    pub secondary_text: Hsla,
    pub muted: Hsla,
    pub selection: Hsla,
    pub accent: Hsla,
    pub accent_hover: Hsla,
    pub accent_pressed: Hsla,
    pub accent_text: Hsla,
    pub focus: Hsla,
    pub lavender: Hsla,
    pub positive: Hsla,
    pub negative: Hsla,
    /// Whether translucent glass washes are permitted (`false` in High Contrast).
    pub allow_glass_wash: bool,
}

/// Helper converting an `0xRRGGBBAA` hex value into a GPUI `Hsla` color.
#[inline]
#[must_use]
pub fn hex_rgba(hex: u32) -> Hsla {
    rgba(hex).into()
}

/// Linearly blends two `Rgba` colors by `t` in `[0.0, 1.0]`.
#[inline]
#[must_use]
pub fn blend_rgba(from: Rgba, to: Rgba, t: f32) -> Rgba {
    let t = t.clamp(0.0, 1.0);
    Rgba {
        r: from.r + (to.r - from.r) * t,
        g: from.g + (to.g - from.g) * t,
        b: from.b + (to.b - from.b) * t,
        a: from.a + (to.a - from.a) * t,
    }
}

/// Resolves the canonical `ChromePalette` for `mode` using default High Contrast colors.
#[must_use]
pub fn resolve_palette(mode: ThemeMode) -> ChromePalette {
    resolve_palette_with_system(mode, HighContrastColors::default())
}

/// Resolves the canonical `ChromePalette` for `mode`, applying `system_hc` when
/// `mode == ThemeMode::HighContrast`.
#[must_use]
pub fn resolve_palette_with_system(
    mode: ThemeMode,
    system_hc: HighContrastColors,
) -> ChromePalette {
    match mode {
        ThemeMode::LiquidGlassDark => liquid_glass_dark(),
        ThemeMode::IncognitoViolet => incognito_violet(),
        ThemeMode::HighContrast => high_contrast(system_hc),
    }
}

/// Exact Liquid Glass Dark palette matching `desktop/NativeUiTheme.cs`.
#[must_use]
pub fn liquid_glass_dark() -> ChromePalette {
    ChromePalette {
        mode: ThemeMode::LiquidGlassDark,
        brand_wine: hex_rgba(0x4407_33FF),
        brand_coral: hex_rgba(0xF66B_7AFF),
        window: hex_rgba(0x180B_16FF),
        chrome: hex_rgba(0x250F_20FF),
        toolbar: hex_rgba(0x2B12_26FF),
        field: hex_rgba(0x170B_16FF),
        surface: hex_rgba(0x3519_2FFF),
        surface_raised: hex_rgba(0x4220_3AFF),
        hover: hex_rgba(0x4F29_44FF),
        pressed: hex_rgba(0x5D2F_4DFF),
        border: hex_rgba(0x965D_7EFF),
        text: hex_rgba(0xFFF6_F9FF),
        secondary_text: hex_rgba(0xEDD7_E1FF),
        muted: hex_rgba(0xCDA8_B8FF),
        selection: hex_rgba(0x5B28_4AFF),
        accent: hex_rgba(0xFF78_AEFF),
        accent_hover: hex_rgba(0xFF9B_C3FF),
        accent_pressed: hex_rgba(0xDF5B_94FF),
        accent_text: hex_rgba(0x2B08_18FF),
        focus: hex_rgba(0xFFB3_D0FF),
        lavender: hex_rgba(0xD887_FFFF),
        positive: hex_rgba(0x84E6_BFFF),
        negative: hex_rgba(0xFF9D_AAFF),
        allow_glass_wash: true,
    }
}

/// Incognito Violet palette (`#180B19` base, Lavender `#D887FF` accent).
#[must_use]
pub fn incognito_violet() -> ChromePalette {
    ChromePalette {
        mode: ThemeMode::IncognitoViolet,
        brand_wine: hex_rgba(0x360C_44FF),
        brand_coral: hex_rgba(0xD887_FFFF),
        window: hex_rgba(0x180B_19FF),
        chrome: hex_rgba(0x2411_2BFF),
        toolbar: hex_rgba(0x2B15_34FF),
        field: hex_rgba(0x170B_1BFF),
        surface: hex_rgba(0x341B_40FF),
        surface_raised: hex_rgba(0x4223_50FF),
        hover: hex_rgba(0x4F2B_60FF),
        pressed: hex_rgba(0x5E34_72FF),
        border: hex_rgba(0x9C6D_B8FF),
        text: hex_rgba(0xFAF4_FFFF),
        secondary_text: hex_rgba(0xE6D5_F2FF),
        muted: hex_rgba(0xC2A6_D6FF),
        selection: hex_rgba(0x5A2E_73FF),
        accent: hex_rgba(0xD887_FFFF),
        accent_hover: hex_rgba(0xE4A8_FFFF),
        accent_pressed: hex_rgba(0xBA68_E6FF),
        accent_text: hex_rgba(0x2108_2EFF),
        focus: hex_rgba(0xE8BA_FFFF),
        lavender: hex_rgba(0xD887_FFFF),
        positive: hex_rgba(0x84E6_BFFF),
        negative: hex_rgba(0xFF9D_AAFF),
        allow_glass_wash: true,
    }
}

/// Windows High Contrast palette with zero translucent glass washes.
#[must_use]
pub fn high_contrast(hc: HighContrastColors) -> ChromePalette {
    let bg = hex_rgba(hc.window_bg);
    let fg = hex_rgba(hc.window_text);
    let hi = hex_rgba(hc.highlight_bg);
    let hi_fg = hex_rgba(hc.highlight_text);
    let muted = hex_rgba(hc.gray_text);
    let btn = hex_rgba(hc.btn_face);
    let btn_fg = hex_rgba(hc.btn_text);

    ChromePalette {
        mode: ThemeMode::HighContrast,
        brand_wine: bg,
        brand_coral: hi,
        window: bg,
        chrome: bg,
        toolbar: bg,
        field: bg,
        surface: btn,
        surface_raised: btn,
        hover: hi,
        pressed: hi,
        border: fg,
        text: fg,
        secondary_text: fg,
        muted,
        selection: hi,
        accent: hi,
        accent_hover: hi,
        accent_pressed: hi,
        accent_text: hi_fg,
        focus: hi,
        lavender: hi,
        positive: btn_fg,
        negative: hi,
        allow_glass_wash: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn to_rgb8(color: Hsla) -> (u8, u8, u8) {
        let c: Rgba = color.into();
        (
            (c.r * 255.0).round() as u8,
            (c.g * 255.0).round() as u8,
            (c.b * 255.0).round() as u8,
        )
    }

    #[test]
    fn liquid_glass_dark_matches_native_ui_theme_exact_rgb() {
        let p = resolve_palette(ThemeMode::LiquidGlassDark);
        assert_eq!(to_rgb8(p.brand_wine), (68, 7, 51));
        assert_eq!(to_rgb8(p.brand_coral), (246, 107, 122));
        assert_eq!(to_rgb8(p.window), (24, 11, 22));
        assert_eq!(to_rgb8(p.chrome), (37, 15, 32));
        assert_eq!(to_rgb8(p.toolbar), (43, 18, 38));
        assert_eq!(to_rgb8(p.field), (23, 11, 22));
        assert_eq!(to_rgb8(p.surface), (53, 25, 47));
        assert_eq!(to_rgb8(p.surface_raised), (66, 32, 58));
        assert_eq!(to_rgb8(p.accent), (255, 120, 174));
        assert_eq!(to_rgb8(p.lavender), (216, 135, 255));
        assert_eq!(to_rgb8(p.text), (255, 246, 249));
        assert!(p.allow_glass_wash);
    }

    #[test]
    fn incognito_violet_uses_lavender_accent() {
        let p = resolve_palette(ThemeMode::IncognitoViolet);
        assert_eq!(to_rgb8(p.window), (24, 11, 25));
        assert_eq!(to_rgb8(p.accent), (216, 135, 255));
        assert_eq!(p.mode, ThemeMode::IncognitoViolet);
        assert!(p.allow_glass_wash);
    }

    #[test]
    fn high_contrast_disables_glass_wash_and_maps_system_colors() {
        let custom = HighContrastColors {
            window_bg: 0x0000_00FF,
            window_text: 0xFFFF_FFFF,
            highlight_bg: 0xFFFF_00FF,
            highlight_text: 0x0000_00FF,
            gray_text: 0x00FF_00FF,
            btn_face: 0x1010_10FF,
            btn_text: 0xFFFF_FFFF,
        };
        let p = resolve_palette_with_system(ThemeMode::HighContrast, custom);
        assert!(!p.allow_glass_wash);
        assert_eq!(to_rgb8(p.window), (0, 0, 0));
        assert_eq!(to_rgb8(p.text), (255, 255, 255));
        assert_eq!(to_rgb8(p.accent), (255, 255, 0));
        assert_eq!(to_rgb8(p.accent_text), (0, 0, 0));
    }
}
