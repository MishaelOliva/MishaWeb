//! Renderer-free Start Page 2.0 (matching `desktop/NativeStartPage.cs`).
//!
//! Displayed natively in GPUI whenever the active tab is `misha://start` while
//! keeping WebView2 hidden (`SetIsVisible(false)`) and unspawned until first
//! navigation. Holds an explicit [`BackdropLease`] that drops the decoded
//! night-garden image handle whenever the Start Page is hidden to keep RAM low.

use std::sync::Arc;

use gpui::{
    AnyElement, Context, Entity, Image, ImageFormat, ImageSource, IntoElement, MouseButton,
    ObjectFit, Render, SharedString, Window, div, img, prelude::*, px,
};
use misha_policy::{format_host_for_display, get_search_provider_name};
use misha_ui_theme::{ChromePalette, START_PAGE_MAX_QUICK_LINKS};

use crate::text_input::TextInput;
use crate::titlebar::bunny_logo_image;

const NIGHT_GARDEN_JPG: &[u8] =
    include_bytes!("../../../../shared/assets/bunny-night-garden-v2.jpg");

/// Explicit lease over the decoded Start Page backdrop image so RAM is freed
/// immediately when switching away from `misha://start` to a web tab.
#[derive(Debug, Default)]
pub struct BackdropLease {
    image: Option<Arc<Image>>,
}

impl BackdropLease {
    #[must_use]
    pub const fn new() -> Self {
        Self { image: None }
    }

    /// Ensures the embedded night-garden backdrop is materialized and returns it.
    pub fn acquire(&mut self) -> Arc<Image> {
        Arc::clone(self.image.get_or_insert_with(|| {
            Arc::new(Image::from_bytes(
                ImageFormat::Jpeg,
                NIGHT_GARDEN_JPG.to_vec(),
            ))
        }))
    }

    /// Drops the decoded backdrop handle when the Start Page is hidden.
    pub fn release(&mut self) {
        self.image = None;
    }

    /// Returns `true` when the backdrop texture lease is currently held.
    #[must_use]
    pub fn is_held(&self) -> bool {
        self.image.is_some()
    }
}

/// Quick Link tile displayed on Start Page 2.0 (capped at 6 tiles).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickLinkTile {
    pub title: String,
    pub url: String,
    pub category: String,
}

/// Status chips shown on Start Page 2.0.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartPageStatus {
    pub resource_mode: String,
    pub tabs_label: String,
}

impl Default for StartPageStatus {
    fn default() -> Self {
        Self {
            resource_mode: "Memory saver".to_owned(),
            tabs_label: "1 tab open".to_owned(),
        }
    }
}

/// User actions emitted by Start Page 2.0.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartPageAction {
    Navigate(String),
    OpenQuickLinkInNewTab(String),
    CycleSearchProvider,
    CycleResourceMode,
    ShowTabs,
}

/// Props for rendering Start Page 2.0.
pub struct StartPageProps<'a> {
    pub palette: ChromePalette,
    pub search_input: &'a Entity<TextInput>,
    pub search_provider_id: &'a str,
    pub status: &'a StartPageStatus,
    pub quick_links: &'a [QuickLinkTile],
    pub is_private: bool,
    pub backdrop: Option<Arc<Image>>,
}

/// Standalone GPUI view wrapper for Start Page 2.0 when mounted as an entity.
pub struct StartPageView {
    pub palette: ChromePalette,
    pub search_input: Entity<TextInput>,
    pub search_provider_id: String,
    pub status: StartPageStatus,
    pub quick_links: Vec<QuickLinkTile>,
    pub is_private: bool,
    pub backdrop_lease: BackdropLease,
    pub on_action: Arc<dyn Fn(StartPageAction) + 'static>,
}

impl Render for StartPageView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let backdrop = if self.palette.allow_glass_wash {
            Some(self.backdrop_lease.acquire())
        } else {
            self.backdrop_lease.release();
            None
        };
        let props = StartPageProps {
            palette: self.palette,
            search_input: &self.search_input,
            search_provider_id: &self.search_provider_id,
            status: &self.status,
            quick_links: &self.quick_links,
            is_private: self.is_private,
            backdrop,
        };
        render_start_page(&props, Arc::clone(&self.on_action))
    }
}

/// Renders Start Page 2.0 inside the content area (renderer-free, zero WebView2).
pub fn render_start_page(
    props: &StartPageProps<'_>,
    on_action: Arc<dyn Fn(StartPageAction) + 'static>,
) -> AnyElement {
    let palette = props.palette;
    let provider_name = get_search_provider_name(Some(props.search_provider_id));

    let on_provider = Arc::clone(&on_action);
    let on_resource = Arc::clone(&on_action);
    let on_tabs = Arc::clone(&on_action);

    let tiles: Vec<AnyElement> = props
        .quick_links
        .iter()
        .take(START_PAGE_MAX_QUICK_LINKS)
        .enumerate()
        .map(|(idx, tile)| {
            let url = tile.url.clone();
            let url_mid = tile.url.clone();
            let on_click = Arc::clone(&on_action);
            let on_mid = Arc::clone(&on_action);
            let host = format_host_for_display(Some(&tile.url), 40);
            let monogram = host
                .chars()
                .next()
                .map(|c| c.to_ascii_uppercase().to_string())
                .unwrap_or_else(|| "★".to_owned());

            div()
                .id(("sp-quick-link", idx))
                .flex()
                .flex_col()
                .justify_between()
                .w(px(192.0))
                .h(px(74.0))
                .p(px(10.0))
                .rounded(px(12.0))
                .bg(palette.surface)
                .border_1()
                .border_color(palette.border)
                .hover(move |s| s.bg(palette.hover).border_color(palette.accent))
                .on_mouse_down(MouseButton::Left, move |_, _, _| {
                    on_click(StartPageAction::Navigate(url.clone()));
                })
                .on_mouse_down(MouseButton::Middle, move |_, _, _| {
                    on_mid(StartPageAction::OpenQuickLinkInNewTab(url_mid.clone()));
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_center()
                                .w(px(24.0))
                                .h(px(24.0))
                                .rounded(px(6.0))
                                .bg(palette.selection)
                                .text_size(px(12.0))
                                .text_color(palette.accent)
                                .child(SharedString::from(monogram)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_size(px(12.5))
                                .text_color(palette.text)
                                .child(SharedString::from(tile.title.clone())),
                        ),
                )
                .child(
                    div()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_size(px(10.5))
                        .text_color(palette.muted)
                        .child(SharedString::from(host)),
                )
                .into_any_element()
        })
        .collect();

    let title = if props.is_private {
        "MishaWeb Private"
    } else {
        "MishaWeb"
    };
    let tagline = if props.is_private {
        "Private browsing — history, cookies, and site data clear when the last private window closes."
    } else {
        "Lean, private browsing with built-in adblocking"
    };

    div()
        .id("misha-start-page")
        .relative()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .size_full()
        .bg(palette.window)
        .overflow_hidden()
        // Optional night-garden backdrop image (released when Start Page is hidden)
        .when_some(props.backdrop.clone(), |el, backdrop| {
            el.child(
                img(ImageSource::Image(backdrop))
                    .absolute()
                    .inset_0()
                    .size_full()
                    .object_fit(ObjectFit::Cover),
            )
        })
        // Foreground centered column
        .child(
            div()
                .relative()
                .flex()
                .flex_col()
                .items_center()
                .w(px(640.0))
                .max_w_full()
                .px(px(20.0))
                .gap(px(14.0))
                // Bunny badge
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .w(px(64.0))
                        .h(px(64.0))
                        .rounded(px(20.0))
                        .bg(palette.chrome)
                        .border_1()
                        .border_color(palette.accent)
                        .child(
                            img(ImageSource::Image(bunny_logo_image()))
                                .w(px(44.0))
                                .h(px(44.0)),
                        ),
                )
                // Brand title + tagline
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(4.0))
                        .child(
                            div()
                                .text_size(px(28.0))
                                .text_color(palette.text)
                                .child(title),
                        )
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(palette.secondary_text)
                                .child(tagline),
                        ),
                )
                // Smart Search Bar surface
                .child(
                    div()
                        .flex()
                        .items_center()
                        .w_full()
                        .h(px(48.0))
                        .px(px(12.0))
                        .gap(px(10.0))
                        .rounded(px(14.0))
                        .bg(palette.chrome)
                        .border_1()
                        .border_color(palette.border)
                        .child(
                            div()
                                .text_size(px(14.0))
                                .text_color(palette.accent)
                                .child("⌕"),
                        )
                        .child(
                            div()
                                .flex_1()
                                .flex()
                                .items_center()
                                .child(props.search_input.clone()),
                        )
                        .child(
                            div()
                                .id("sp-provider-pill")
                                .flex()
                                .items_center()
                                .px(px(10.0))
                                .h(px(28.0))
                                .rounded(px(8.0))
                                .bg(palette.surface)
                                .text_size(px(11.0))
                                .text_color(palette.secondary_text)
                                .hover(move |s| s.bg(palette.hover).text_color(palette.text))
                                .on_mouse_down(MouseButton::Left, move |_, _, _| {
                                    on_provider(StartPageAction::CycleSearchProvider);
                                })
                                .child(SharedString::from(provider_name.to_owned())),
                        ),
                )
                // Status chips (Resource Mode + Tabs)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .child(
                            div()
                                .id("sp-chip-resource")
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .px(px(12.0))
                                .py(px(6.0))
                                .rounded(px(10.0))
                                .bg(palette.surface)
                                .border_1()
                                .border_color(palette.border)
                                .text_size(px(11.5))
                                .text_color(palette.secondary_text)
                                .hover(move |s| s.bg(palette.hover).text_color(palette.text))
                                .on_mouse_down(MouseButton::Left, move |_, _, _| {
                                    on_resource(StartPageAction::CycleResourceMode);
                                })
                                .child(SharedString::from(props.status.resource_mode.clone())),
                        )
                        .child(
                            div()
                                .id("sp-chip-tabs")
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .px(px(12.0))
                                .py(px(6.0))
                                .rounded(px(10.0))
                                .bg(palette.surface)
                                .border_1()
                                .border_color(palette.border)
                                .text_size(px(11.5))
                                .text_color(palette.secondary_text)
                                .hover(move |s| s.bg(palette.hover).text_color(palette.text))
                                .on_mouse_down(MouseButton::Left, move |_, _, _| {
                                    on_tabs(StartPageAction::ShowTabs);
                                })
                                .child(SharedString::from(props.status.tabs_label.clone())),
                        ),
                )
                // Quick Links grid (up to 6 tiles)
                .when(!tiles.is_empty(), |el| {
                    el.child(
                        div()
                            .flex()
                            .flex_col()
                            .w_full()
                            .gap(px(8.0))
                            .pt(px(6.0))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(palette.secondary_text)
                                    .child("Quick links"),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap(px(10.0))
                                    .children(tiles),
                            ),
                    )
                }),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backdrop_lease_acquires_and_releases_cleanly() {
        let mut lease = BackdropLease::new();
        assert!(!lease.is_held());
        let img1 = lease.acquire();
        assert!(lease.is_held());
        assert!(!img1.bytes.is_empty());
        let img2 = lease.acquire();
        assert!(Arc::ptr_eq(&img1, &img2));
        lease.release();
        assert!(!lease.is_held());
    }
}
