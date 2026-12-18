//! Canonical logical-pixel dimensions for MishaWeb GPUI chrome surfaces.

/// Frameless title bar + tab strip height in logical pixels.
pub const TITLEBAR_PX: f32 = 33.0;
/// Primary navigation toolbar height in logical pixels.
pub const TOOLBAR_PX: f32 = 46.0;
/// Combined top chrome height (`TITLEBAR_PX + TOOLBAR_PX = 79.0`).
pub const CHROME_TOP_PX: f32 = TITLEBAR_PX + TOOLBAR_PX;
/// Width of an icon-only pinned tab in logical pixels.
pub const PINNED_TAB_PX: f32 = 42.0;
/// Height of the collapsible Find-in-Page bar in logical pixels.
pub const FIND_BAR_PX: f32 = 38.0;
/// Maximum number of Quick Links rendered on Start Page 2.0.
pub const START_PAGE_MAX_QUICK_LINKS: usize = 6;

/// Aggregated logical chrome layout metrics.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChromeMetrics {
    pub titlebar_px: f32,
    pub toolbar_px: f32,
    pub chrome_top_px: f32,
    pub pinned_tab_px: f32,
    pub normal_tab_min_px: f32,
    pub normal_tab_max_px: f32,
    pub caption_button_width_px: f32,
    pub find_bar_px: f32,
    pub start_page_max_quick_links: usize,
}

impl Default for ChromeMetrics {
    fn default() -> Self {
        Self {
            titlebar_px: TITLEBAR_PX,
            toolbar_px: TOOLBAR_PX,
            chrome_top_px: CHROME_TOP_PX,
            pinned_tab_px: PINNED_TAB_PX,
            normal_tab_min_px: 108.0,
            normal_tab_max_px: 204.0,
            caption_button_width_px: 44.0,
            find_bar_px: FIND_BAR_PX,
            start_page_max_quick_links: START_PAGE_MAX_QUICK_LINKS,
        }
    }
}

impl ChromeMetrics {
    /// Total logical height occupied by top chrome (title bar + toolbar + optional find bar).
    #[must_use]
    pub const fn top_chrome_height_px(self, find_bar_visible: bool, fullscreen: bool) -> f32 {
        if fullscreen {
            if find_bar_visible {
                self.find_bar_px
            } else {
                0.0
            }
        } else if find_bar_visible {
            self.chrome_top_px + self.find_bar_px
        } else {
            self.chrome_top_px
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chrome_metrics_top_height_matches_spec() {
        let m = ChromeMetrics::default();
        assert_eq!(m.titlebar_px, 33.0);
        assert_eq!(m.toolbar_px, 46.0);
        assert_eq!(m.chrome_top_px, 79.0);
        assert_eq!(m.pinned_tab_px, 42.0);
        assert_eq!(m.find_bar_px, 38.0);
        assert_eq!(m.start_page_max_quick_links, 6);
        assert_eq!(m.top_chrome_height_px(false, false), 79.0);
        assert_eq!(m.top_chrome_height_px(true, false), 117.0);
        assert_eq!(m.top_chrome_height_px(false, true), 0.0);
        assert_eq!(m.top_chrome_height_px(true, true), 38.0);
    }
}
