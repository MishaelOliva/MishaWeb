//! 38 px frameless title bar + horizontal scrollable tab strip with bunny logo,
//! 42 px pinned tabs, bounded favicon LRU cache, loading shimmer, clickable
//! audio-mute pill, tab drag-reorder, middle-click close, and caption buttons.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, OnceLock};

use gpui::{
    AnyElement, Image, ImageFormat, ImageSource, MouseButton, SharedString, WindowControlArea, div,
    img, prelude::*, px,
};
use misha_ui_theme::{ChromeMetrics, ChromePalette, PINNED_TAB_PX};

/// Default bounded capacity for the favicon LRU cache (`128` entries).
pub const DEFAULT_FAVICON_LRU_CAP: usize = 128;

const BUNNY_LOGO_PNG: &[u8] =
    include_bytes!("../../../../shared/assets/mishaweb-bunny-logo-runtime.png");

static BUNNY_LOGO_IMAGE: OnceLock<Arc<Image>> = OnceLock::new();

/// Returns the shared embedded bunny brand icon image.
#[must_use]
pub fn bunny_logo_image() -> Arc<Image> {
    Arc::clone(BUNNY_LOGO_IMAGE.get_or_init(|| {
        Arc::new(Image::from_bytes(ImageFormat::Png, BUNNY_LOGO_PNG.to_vec()))
    }))
}

/// Bounded LRU cache for decoded tab favicon images (default capacity 128).
#[derive(Debug, Clone)]
pub struct FaviconLruCache {
    cap: usize,
    order: VecDeque<String>,
    entries: HashMap<String, Arc<Image>>,
}

impl Default for FaviconLruCache {
    fn default() -> Self {
        Self::new(DEFAULT_FAVICON_LRU_CAP)
    }
}

impl FaviconLruCache {
    #[must_use]
    pub fn new(cap: usize) -> Self {
        Self {
            cap: cap.max(1),
            order: VecDeque::with_capacity(cap.max(1)),
            entries: HashMap::with_capacity(cap.max(1)),
        }
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[must_use]
    pub fn capacity(&self) -> usize {
        self.cap
    }

    /// Inserts or refreshes a favicon image for `key`, evicting the least-recently-used entry
    /// when `len() >= cap`.
    pub fn insert(&mut self, key: String, image: Arc<Image>) {
        if self.entries.contains_key(&key) {
            self.promote(&key);
            self.entries.insert(key, image);
            return;
        }
        while self.entries.len() >= self.cap {
            if let Some(evicted) = self.order.pop_front() {
                self.entries.remove(&evicted);
            } else {
                break;
            }
        }
        self.order.push_back(key.clone());
        self.entries.insert(key, image);
    }

    /// Looks up a favicon by `key` without mutating LRU order (read-only render path).
    #[must_use]
    pub fn peek(&self, key: &str) -> Option<Arc<Image>> {
        self.entries.get(key).cloned()
    }

    /// Looks up a favicon by `key` and marks it most-recently-used.
    pub fn get(&mut self, key: &str) -> Option<Arc<Image>> {
        let image = self.entries.get(key).cloned()?;
        self.promote(key);
        Some(image)
    }

    fn promote(&mut self, key: &str) {
        if let Some(pos) = self.order.iter().position(|k| k == key) {
            self.order.remove(pos);
        }
        self.order.push_back(key.to_owned());
    }
}

/// Visual state for a single tab rendered in the title bar tab strip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabStripItem {
    pub id: i32,
    pub title: SharedString,
    pub host_monogram: SharedString,
    pub favicon_key: Option<String>,
    pub is_active: bool,
    pub is_pinned: bool,
    pub is_loading: bool,
    pub is_audible: bool,
    pub is_muted: bool,
    pub is_sleeping: bool,
}

/// User actions emitted by the title bar & tab strip.
#[derive(Debug, Clone, PartialEq)]
pub enum TabStripAction {
    ActivateTab(i32),
    CloseTab(i32),
    ToggleMuteTab(i32),
    BeginDragTab {
        tab_id: i32,
        index: usize,
        x_px: f32,
        y_px: f32,
    },
    ContextMenuTab { tab_id: i32, x_px: i32, y_px: i32 },
    ReorderTab { from_index: usize, to_index: usize },
    NewTab,
    MinimizeWindow,
    ToggleMaximizeWindow,
    CloseWindow,
}

/// Props for rendering the 38 px frameless title bar and tab strip.
pub struct TitleBarProps<'a> {
    pub palette: ChromePalette,
    pub metrics: ChromeMetrics,
    pub tabs: &'a [TabStripItem],
    pub favicons: &'a FaviconLruCache,
    pub is_maximized: bool,
    pub is_private: bool,
    pub dragging_tab_index: Option<usize>,
    /// Optional status pill shown in the titlebar while dragging a tab outside the strip.
    pub split_drag_hint: Option<&'a str>,
    /// Shimmer phase in `[0.0, 1.0]` used only when a tab has `is_loading == true`.
    pub loading_shimmer_phase: f32,
}

/// Returns the logical `(x, y, width, height)` of the interactive tab strip (including the `+`
/// button) given the window width and open tabs, so Win32 `WM_NCHITTEST` can return `HTCLIENT`
/// at `y = 0` instead of GPUI's `HTTOP` resize border.
#[must_use]
pub fn tab_strip_logical_rect(
    window_width_px: f32,
    metrics: ChromeMetrics,
    tabs: &[TabStripItem],
    is_private: bool,
) -> (f32, f32, f32, f32) {
    let brand_w = if is_private { 86.0 } else { 34.0 };
    let new_btn_w = 30.0; // ml(4) + w(26)
    let drag_spacer_min = 32.0;
    let caption_w = metrics.caption_button_width_px * 3.0;
    let available_for_tabs = (window_width_px - brand_w - new_btn_w - drag_spacer_min - caption_w).max(0.0);
    let desired_tabs_w = tabs.iter().enumerate().fold(0.0_f32, |acc, (idx, tab)| {
        let gap = if idx > 0 { 3.0 } else { 0.0 };
        let w = if tab.is_pinned {
            metrics.pinned_tab_px
        } else {
            metrics.normal_tab_max_px
        };
        acc + gap + w
    });
    let width = desired_tabs_w.min(available_for_tabs) + new_btn_w;
    (brand_w, 0.0, width, metrics.titlebar_px)
}

/// Returns the logical `(x, y, width, height)` of the Maximize/Restore caption button
/// given the window's logical width, for Windows 11 Snap Layouts `WM_NCHITTEST -> HTMAXBUTTON`.
#[must_use]
pub fn maximize_button_logical_rect(window_width_px: f32, metrics: ChromeMetrics) -> (f32, f32, f32, f32) {
    let btn_w = metrics.caption_button_width_px;
    let x = (window_width_px - btn_w * 2.0).max(0.0);
    (x, 0.0, btn_w, metrics.titlebar_px)
}

/// Renders the 38 px frameless title bar + tab strip.
pub fn render_titlebar(
    props: &TitleBarProps<'_>,
    on_action: Arc<dyn Fn(TabStripAction) + 'static>,
) -> AnyElement {
    let palette = props.palette;
    let metrics = props.metrics;

    let mut tab_elements: Vec<AnyElement> = Vec::with_capacity(props.tabs.len());
    for (idx, tab) in props.tabs.iter().enumerate() {
        let tab_id = tab.id;
        let is_active = tab.is_active;
        let is_pinned = tab.is_pinned;
        let is_dragging = props.dragging_tab_index == Some(idx);

        let bg = if is_active {
            palette.toolbar
        } else if is_dragging {
            palette.surface_raised
        } else {
            palette.chrome
        };
        let border_color = if is_active {
            palette.accent
        } else {
            palette.border
        };

        let on_activate = Arc::clone(&on_action);
        let on_middle_close = Arc::clone(&on_action);
        let on_context = Arc::clone(&on_action);
        let on_close_btn = Arc::clone(&on_action);
        let on_mute_btn = Arc::clone(&on_action);

        let mut tab_div = div()
            .id(("tab-item", tab_id as usize))
            .flex()
            .items_center()
            .h_full()
            .px(px(if is_pinned { 8.0 } else { 10.0 }))
            .gap(px(6.0))
            .rounded_t(px(8.0))
            .bg(bg)
            .border_t_1()
            .border_l_1()
            .border_r_1()
            .border_color(if is_active {
                border_color
            } else {
                palette.chrome
            })
            .hover(move |s| {
                if is_active {
                    s
                } else {
                    s.bg(palette.hover)
                }
            })
            .on_mouse_down(MouseButton::Left, move |event, _, _| {
                let x_px: f32 = event.position.x.into();
                let y_px: f32 = event.position.y.into();
                on_activate(TabStripAction::BeginDragTab {
                    tab_id,
                    index: idx,
                    x_px,
                    y_px,
                });
            })
            .on_mouse_down(MouseButton::Middle, move |_, _, _| {
                on_middle_close(TabStripAction::CloseTab(tab_id));
            })
            .on_mouse_down(MouseButton::Right, move |event, _, _| {
                let x_px: f32 = event.position.x.into();
                let y_px: f32 = event.position.y.into();
                on_context(TabStripAction::ContextMenuTab {
                    tab_id,
                    x_px: x_px.round() as i32,
                    y_px: y_px.round() as i32,
                });
            });

        tab_div = if is_pinned {
            tab_div.w(px(PINNED_TAB_PX)).flex_shrink_0().justify_center()
        } else {
            tab_div
                .min_w(px(36.0))
                .max_w(px(metrics.normal_tab_max_px))
                .flex_1()
                .overflow_hidden()
        };

        // Favicon or monogram badge (with loading shimmer highlight when active)
        let favicon_elem: AnyElement = if let Some(key) = tab.favicon_key.as_deref()
            && let Some(image) = props.favicons.peek(key)
        {
            img(ImageSource::Image(image))
                .w(px(14.0))
                .h(px(14.0))
                .rounded(px(3.0))
                .into_any_element()
        } else {
            let badge_bg = if tab.is_loading {
                palette.accent
            } else if tab.is_sleeping {
                palette.surface
            } else {
                palette.surface_raised
            };
            div()
                .flex()
                .items_center()
                .justify_center()
                .w(px(16.0))
                .h(px(16.0))
                .rounded(px(4.0))
                .bg(badge_bg)
                .text_size(px(9.5))
                .text_color(if tab.is_loading {
                    palette.accent_text
                } else {
                    palette.secondary_text
                })
                .child(tab.host_monogram.clone())
                .into_any_element()
        };
        tab_div = tab_div.child(favicon_elem);

        if !is_pinned {
            let title_color = if tab.is_sleeping {
                palette.muted
            } else if is_active {
                palette.text
            } else {
                palette.secondary_text
            };

            tab_div = tab_div.child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_size(px(12.0))
                    .text_color(title_color)
                    .child(tab.title.clone()),
            );

            // Clickable audio / mute pill
            if tab.is_audible || tab.is_muted {
                let label = if tab.is_muted { "M" } else { "♪" };
                tab_div = tab_div.child(
                    div()
                        .id(("tab-audio", tab_id as usize))
                        .flex()
                        .items_center()
                        .justify_center()
                        .px(px(5.0))
                        .h(px(16.0))
                        .rounded(px(8.0))
                        .bg(if tab.is_muted {
                            palette.surface_raised
                        } else {
                            palette.selection
                        })
                        .text_size(px(10.0))
                        .text_color(if tab.is_muted {
                            palette.negative
                        } else {
                            palette.accent
                        })
                        .on_mouse_down(MouseButton::Left, move |_, _, _| {
                            on_mute_btn(TabStripAction::ToggleMuteTab(tab_id));
                        })
                        .child(label),
                );
            }

            // Close tab button
            tab_div = tab_div.child(
                div()
                    .id(("tab-close", tab_id as usize))
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(18.0))
                    .h(px(18.0))
                    .rounded(px(4.0))
                    .text_size(px(11.0))
                    .text_color(palette.muted)
                    .hover(move |s| s.bg(palette.pressed).text_color(palette.text))
                    .on_mouse_down(MouseButton::Left, move |_, _, _| {
                        on_close_btn(TabStripAction::CloseTab(tab_id));
                    })
                    .child("×"),
            );
        }

        // Loading shimmer indicator bar (only rendered while tab is actively loading)
        if tab.is_loading {
            let shimmer_w = 18.0 + (props.loading_shimmer_phase.clamp(0.0, 1.0) * 42.0);
            tab_div = tab_div.child(
                div()
                    .w(px(shimmer_w.min(48.0)))
                    .h(px(2.0))
                    .rounded(px(1.0))
                    .bg(palette.accent),
            );
        }

        tab_elements.push(tab_div.into_any_element());
    }

    let on_new_tab = Arc::clone(&on_action);

    div()
        .id("misha-titlebar")
        .flex()
        .items_center()
        .w_full()
        .h(px(metrics.titlebar_px))
        .pt(px(0.0))
        .pb(px(0.0))
        .bg(palette.chrome)
        .pl(px(8.0))
        .overflow_hidden()
        // Brand bunny icon + optional Private badge (non-interactive drag target)
        .child(
            div()
                .id("titlebar-brand-drag")
                .flex()
                .items_center()
                .h_full()
                .w(px(if props.is_private { 78.0 } else { 26.0 }))
                .gap(px(6.0))
                .pr(px(8.0))
                .flex_shrink_0()
                .overflow_hidden()
                .window_control_area(WindowControlArea::Drag)
                .child(
                    img(ImageSource::Image(bunny_logo_image()))
                        .w(px(18.0))
                        .h(px(18.0)),
                )
                .when(props.is_private, |el| {
                    el.child(
                        div()
                            .px(px(6.0))
                            .py(px(1.0))
                            .rounded(px(4.0))
                            .bg(palette.selection)
                            .text_size(px(10.0))
                            .text_color(palette.lavender)
                            .child("Private"),
                    )
                }),
        )
        // Horizontal tab strip flush with the top edge so throwing the cursor to y=0 hits tabs.
        // Hugs its tabs when few are open and shrinks gracefully so the trailing
        // drag spacer never collapses below 32 px.
        .child(
            div()
                .flex()
                .items_end()
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .h_full()
                .pt(px(0.0))
                .pb(px(0.0))
                .gap(px(3.0))
                .overflow_hidden()
                .children(tab_elements),
        )
        // New Tab ("+") button pinned outside the tab strip so it never vanishes on overflow
        .child(
            div()
                .id("tab-new-btn")
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .w(px(26.0))
                .h(px(24.0))
                .ml(px(4.0))
                .rounded(px(6.0))
                .text_size(px(15.0))
                .text_color(palette.secondary_text)
                .hover(move |s| s.bg(palette.hover).text_color(palette.text))
                .on_mouse_down(MouseButton::Left, move |_, _, _| {
                    on_new_tab(TabStripAction::NewTab);
                })
                .child("+"),
        )
        // Flexible frameless titlebar drag spacer (fills empty space, clamps at 32 px floor)
        .child(
            div()
                .id("titlebar-drag-spacer")
                .flex()
                .items_center()
                .justify_center()
                .flex_1()
                .min_w(px(32.0))
                .h_full()
                .window_control_area(WindowControlArea::Drag)
                .when_some(props.split_drag_hint, |el, hint| {
                    el.child(
                        div()
                            .px(px(10.0))
                            .py(px(3.0))
                            .rounded(px(999.0))
                            .bg(palette.accent)
                            .text_size(px(11.0))
                            .text_color(palette.accent_text)
                            .whitespace_nowrap()
                            .child(hint.to_owned()),
                    )
                }),
        )
        // Caption buttons (Minimize, Maximize/Restore, Close).
        // Handled natively via GPUI Win32 `WindowControlArea` non-client dispatch
        // (WM_NCHITTEST -> HTMINBUTTON / HTMAXBUTTON / HTCLOSE) so Maximize never
        // double-toggles and Windows 11 Snap Layouts flyout works on hover.
        .child(
            div()
                .flex()
                .items_center()
                .flex_shrink_0()
                .h_full()
                .child(
                    div()
                        .id("caption-min")
                        .flex()
                        .items_center()
                        .justify_center()
                        .w(px(metrics.caption_button_width_px))
                        .h_full()
                        .window_control_area(WindowControlArea::Min)
                        .text_size(px(12.0))
                        .text_color(palette.secondary_text)
                        .hover(move |s| s.bg(palette.hover).text_color(palette.text))
                        .child("—"),
                )
                .child(
                    div()
                        .id("caption-max")
                        .flex()
                        .items_center()
                        .justify_center()
                        .w(px(metrics.caption_button_width_px))
                        .h_full()
                        .window_control_area(WindowControlArea::Max)
                        .text_size(px(12.0))
                        .text_color(palette.secondary_text)
                        .hover(move |s| s.bg(palette.hover).text_color(palette.text))
                        .child(if props.is_maximized { "❐" } else { "□" }),
                )
                .child(
                    div()
                        .id("caption-close")
                        .flex()
                        .items_center()
                        .justify_center()
                        .w(px(metrics.caption_button_width_px))
                        .h_full()
                        .window_control_area(WindowControlArea::Close)
                        .text_size(px(14.0))
                        .text_color(palette.secondary_text)
                        .hover(move |s| s.bg(palette.brand_coral).text_color(palette.accent_text))
                        .child("×"),
                ),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dummy_img(seed: u8) -> Arc<Image> {
        Arc::new(Image::from_bytes(ImageFormat::Png, vec![seed; 8]))
    }

    #[test]
    fn favicon_lru_evicts_oldest_and_respects_cap_128() {
        let mut cache = FaviconLruCache::default();
        assert_eq!(cache.capacity(), 128);
        for i in 0..140u16 {
            cache.insert(format!("host-{i}"), dummy_img((i & 0xFF) as u8));
        }
        assert_eq!(cache.len(), 128);
        assert!(cache.peek("host-0").is_none());
        assert!(cache.peek("host-11").is_none());
        assert!(cache.peek("host-12").is_some());
        assert!(cache.peek("host-139").is_some());

        // Touching host-12 promotes it so host-13 is evicted next.
        assert!(cache.get("host-12").is_some());
        cache.insert("host-999".to_owned(), dummy_img(99));
        assert!(cache.peek("host-12").is_some());
        assert!(cache.peek("host-13").is_none());
    }

    #[test]
    fn maximize_button_logical_rect_matches_caption_geometry() {
        let metrics = ChromeMetrics::default();
        let (x, y, w, h) = maximize_button_logical_rect(1280.0, metrics);
        assert_eq!(x, 1280.0 - 88.0);
        assert_eq!(y, 0.0);
        assert_eq!(w, 44.0);
        assert_eq!(h, 38.0);
    }

    #[test]
    fn tab_strip_logical_rect_covers_top_edge_and_respects_drag_spacer() {
        let metrics = ChromeMetrics::default();
        let two_tabs = vec![
            TabStripItem {
                id: 1,
                title: "One".into(),
                host_monogram: "O".into(),
                favicon_key: None,
                is_active: true,
                is_pinned: false,
                is_loading: false,
                is_audible: false,
                is_muted: false,
                is_sleeping: false,
            },
            TabStripItem {
                id: 2,
                title: "Two".into(),
                host_monogram: "T".into(),
                favicon_key: None,
                is_active: false,
                is_pinned: true,
                is_loading: false,
                is_audible: false,
                is_muted: false,
                is_sleeping: false,
            },
        ];
        let (x, y, w, h) = tab_strip_logical_rect(1280.0, metrics, &two_tabs, false);
        assert_eq!(x, 34.0);
        assert_eq!(y, 0.0);
        assert_eq!(w, 204.0 + 3.0 + 42.0 + 30.0);
        assert_eq!(h, 38.0);
    }
}
