//! MishaWeb Liquid Glass dark, Incognito violet, and Windows High Contrast
//! theme tokens, motion curves, and canonical logical chrome metrics.
//!
//! Pure Rust + `gpui` color/geometry tokens — zero Win32 dependencies.

#![forbid(unsafe_code)]

pub mod metrics;
pub mod motion;
pub mod palette;

pub use metrics::{
    CHROME_TOP_PX, FIND_BAR_PX, PINNED_TAB_PX, START_PAGE_MAX_QUICK_LINKS, TITLEBAR_PX, TOOLBAR_PX,
    ChromeMetrics,
};
pub use motion::{HOVER_TRANSITION_MS, HoverTransition, MotionTokens, ease_out_cubic};
pub use palette::{
    ChromePalette, HighContrastColors, ThemeMode, blend_rgba, resolve_palette,
    resolve_palette_with_system,
};
