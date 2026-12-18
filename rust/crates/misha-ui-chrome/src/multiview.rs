//! Multi-View 2.0 GPUI chrome components:
//! - [`PaneHeaderBar`] (`26.0` px height, active accent border, mute/audio badge, maximize/swap/close)
//! - [`SplitterHandle`] (`6.0` px grab-pill, drag ratio updates, double-click reset to `0.5`)
//! - [`SleepingPaneCard`] & [`CrashedPaneCard`] (zero WebView2 HWND while sleeping/crashed)
//! - [`DragDropZoneOverlay`] (non-activating `WindowKind::PopUp` drop targets above live WebView2)

use std::sync::Arc;

use gpui::{
    AnyElement, Context, CursorStyle, IntoElement, MouseButton, Render, SharedString, Window, div,
    prelude::*, px,
};
use misha_layout::{MultiViewComputedLayout, MultiViewSplitterDescriptor, Rect};
use misha_ui_theme::ChromePalette;

/// Canonical logical height of a Multi-View pane header bar (`26.0` px).
pub const PANE_HEADER_HEIGHT_PX: f32 = 26.0;
/// Canonical logical thickness of a Multi-View splitter handle (`6.0` px).
pub const SPLITTER_THICKNESS_PX: f32 = 6.0;

/// Drop-zone region when dragging a tab onto a Multi-View pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DropZoneRegion {
    Left,
    Right,
    Top,
    Bottom,
    CenterReplace,
}

/// Visual state of a single Multi-View pane slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaneSlotStatus {
    Live,
    StartPage,
    Sleeping,
    Crashed { reason: String },
}

/// Props for a single Multi-View pane header bar.
#[derive(Debug, Clone)]
pub struct PaneHeaderProps {
    pub pane_index: usize,
    pub tab_id: i32,
    pub title: String,
    pub is_focused: bool,
    pub is_maximized: bool,
    pub is_audible: bool,
    pub is_muted: bool,
    pub status: PaneSlotStatus,
}

/// User actions emitted by Multi-View chrome controls.
#[derive(Debug, Clone, PartialEq)]
pub enum MultiViewAction {
    FocusPane(usize),
    ToggleMutePane(i32),
    ToggleMaximizePane(usize),
    SwapPaneWithNext(usize),
    ClosePane(usize),
    WakeSleepingPane(i32),
    ReloadCrashedPane(i32),
    StartSplitterDrag { splitter_index: usize, is_vertical: bool },
    ResetSplitterRatio,
}

/// Renders a single `26.0` px Multi-View [`PaneHeaderBar`].
pub fn render_pane_header(
    props: &PaneHeaderProps,
    bounds_logical: (f32, f32, f32, f32),
    palette: ChromePalette,
    on_action: Arc<dyn Fn(MultiViewAction) + 'static>,
) -> AnyElement {
    let (x, y, w, h) = bounds_logical;
    let pane_index = props.pane_index;
    let tab_id = props.tab_id;
    let is_focused = props.is_focused;

    let on_focus = Arc::clone(&on_action);
    let on_mute = Arc::clone(&on_action);
    let on_max = Arc::clone(&on_action);
    let on_swap = Arc::clone(&on_action);
    let on_close = Arc::clone(&on_action);

    div()
        .id(("mv-pane-hdr", pane_index))
        .absolute()
        .left(px(x))
        .top(px(y))
        .w(px(w))
        .h(px(h))
        .flex()
        .items_center()
        .justify_between()
        .px(px(8.0))
        .gap(px(6.0))
        .bg(if is_focused {
            palette.surface_raised
        } else {
            palette.chrome
        })
        .border_b_1()
        .border_color(if is_focused {
            palette.accent
        } else {
            palette.border
        })
        .on_mouse_down(MouseButton::Left, move |_, _, _| {
            on_focus(MultiViewAction::FocusPane(pane_index));
        })
        .child(
            div()
                .flex()
                .items_center()
                .flex_1()
                .gap(px(6.0))
                .overflow_hidden()
                .child(
                    div()
                        .w(px(6.0))
                        .h(px(6.0))
                        .rounded(px(3.0))
                        .bg(if is_focused {
                            palette.accent
                        } else {
                            palette.muted
                        }),
                )
                .child(
                    div()
                        .flex_1()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_size(px(11.5))
                        .text_color(if is_focused {
                            palette.text
                        } else {
                            palette.secondary_text
                        })
                        .child(SharedString::from(props.title.clone())),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(4.0))
                .when(props.is_audible || props.is_muted, |el| {
                    let glyph = if props.is_muted { "M" } else { "♪" };
                    el.child(
                        div()
                            .id(("mv-mute", pane_index))
                            .flex()
                            .items_center()
                            .justify_center()
                            .px(px(5.0))
                            .h(px(18.0))
                            .rounded(px(6.0))
                            .bg(palette.selection)
                            .text_size(px(10.0))
                            .text_color(if props.is_muted {
                                palette.negative
                            } else {
                                palette.accent
                            })
                            .on_mouse_down(MouseButton::Left, move |_, _, _| {
                                on_mute(MultiViewAction::ToggleMutePane(tab_id));
                            })
                            .child(glyph),
                    )
                })
                .child(
                    div()
                        .id(("mv-swap", pane_index))
                        .flex()
                        .items_center()
                        .justify_center()
                        .w(px(20.0))
                        .h(px(18.0))
                        .rounded(px(4.0))
                        .text_size(px(10.5))
                        .text_color(palette.secondary_text)
                        .hover(move |s| s.bg(palette.hover).text_color(palette.text))
                        .on_mouse_down(MouseButton::Left, move |_, _, _| {
                            on_swap(MultiViewAction::SwapPaneWithNext(pane_index));
                        })
                        .child("⇄"),
                )
                .child(
                    div()
                        .id(("mv-max", pane_index))
                        .flex()
                        .items_center()
                        .justify_center()
                        .w(px(20.0))
                        .h(px(18.0))
                        .rounded(px(4.0))
                        .text_size(px(10.5))
                        .text_color(palette.secondary_text)
                        .hover(move |s| s.bg(palette.hover).text_color(palette.text))
                        .on_mouse_down(MouseButton::Left, move |_, _, _| {
                            on_max(MultiViewAction::ToggleMaximizePane(pane_index));
                        })
                        .child(if props.is_maximized { "❐" } else { "□" }),
                )
                .child(
                    div()
                        .id(("mv-close", pane_index))
                        .flex()
                        .items_center()
                        .justify_center()
                        .w(px(20.0))
                        .h(px(18.0))
                        .rounded(px(4.0))
                        .text_size(px(11.5))
                        .text_color(palette.muted)
                        .hover(move |s| s.bg(palette.brand_coral).text_color(palette.accent_text))
                        .on_mouse_down(MouseButton::Left, move |_, _, _| {
                            on_close(MultiViewAction::ClosePane(pane_index));
                        })
                        .child("×"),
                ),
        )
        .into_any_element()
}

/// Renders a `6.0` px grab-pill [`SplitterHandle`] with pointer drag and double-click reset.
pub fn render_splitter_handle(
    desc: &MultiViewSplitterDescriptor,
    scale_factor: f32,
    palette: ChromePalette,
    on_action: Arc<dyn Fn(MultiViewAction) + 'static>,
) -> AnyElement {
    let inv = if scale_factor > 0.0 {
        1.0 / scale_factor
    } else {
        1.0
    };
    let x = desc.bounds.x as f32 * inv;
    let y = desc.bounds.y as f32 * inv;
    let w = (desc.bounds.width as f32 * inv).max(2.0);
    let h = (desc.bounds.height as f32 * inv).max(2.0);
    let idx = desc.index;
    let is_vertical = desc.is_vertical;

    let (pill_w, pill_h) = if is_vertical {
        (2.0, 28.0)
    } else {
        (28.0, 2.0)
    };

    div()
        .id(("mv-splitter", idx))
        .absolute()
        .left(px(x))
        .top(px(y))
        .w(px(w))
        .h(px(h))
        .flex()
        .items_center()
        .justify_center()
        .bg(palette.window)
        .cursor(if is_vertical {
            CursorStyle::ResizeLeftRight
        } else {
            CursorStyle::ResizeUpDown
        })
        .hover(move |s| s.bg(palette.surface))
        .on_mouse_down(MouseButton::Left, move |event, _, _| {
            if event.click_count >= 2 {
                on_action(MultiViewAction::ResetSplitterRatio);
            } else {
                on_action(MultiViewAction::StartSplitterDrag {
                    splitter_index: idx,
                    is_vertical,
                });
            }
        })
        .child(
            div()
                .w(px(pill_w))
                .h(px(pill_h))
                .rounded(px(2.0))
                .bg(palette.border),
        )
        .into_any_element()
}

/// Renders a clean placeholder card for a Start Page tab assigned to a Multi-View pane.
/// Clicking anywhere on the card focuses the pane so the user can immediately type a URL.
pub fn render_start_page_pane_card(
    pane_index: usize,
    tab_id: i32,
    is_focused: bool,
    bounds_logical: (f32, f32, f32, f32),
    palette: ChromePalette,
    on_action: Arc<dyn Fn(MultiViewAction) + 'static>,
) -> AnyElement {
    let (x, y, w, h) = bounds_logical;
    div()
        .id(("mv-start-card", tab_id as usize))
        .absolute()
        .left(px(x))
        .top(px(y))
        .w(px(w))
        .h(px(h))
        .flex()
        .items_center()
        .justify_center()
        .bg(palette.window)
        .on_mouse_down(MouseButton::Left, move |_, _, _| {
            on_action(MultiViewAction::FocusPane(pane_index));
        })
        .child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(8.0))
                .px(px(22.0))
                .py(px(18.0))
                .rounded(px(14.0))
                .bg(palette.surface)
                .border_1()
                .border_color(if is_focused {
                    palette.accent
                } else {
                    palette.border
                })
                .child(
                    div()
                        .text_size(px(14.0))
                        .text_color(palette.text)
                        .child("New Tab"),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(palette.secondary_text)
                        .child("Click pane & enter URL in address bar"),
                ),
        )
        .into_any_element()
}

/// Renders a compact Liquid Glass [`SleepingPaneCard`] inside a sleeping pane slot.
pub fn render_sleeping_pane_card(
    tab_id: i32,
    title: &str,
    bounds_logical: (f32, f32, f32, f32),
    palette: ChromePalette,
    on_action: Arc<dyn Fn(MultiViewAction) + 'static>,
) -> AnyElement {
    let (x, y, w, h) = bounds_logical;
    div()
        .id(("mv-sleep-card", tab_id as usize))
        .absolute()
        .left(px(x))
        .top(px(y))
        .w(px(w))
        .h(px(h))
        .flex()
        .items_center()
        .justify_center()
        .bg(palette.window)
        .child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(10.0))
                .p(px(20.0))
                .rounded(px(14.0))
                .bg(palette.surface)
                .border_1()
                .border_color(palette.border)
                .child(
                    div()
                        .text_size(px(14.0))
                        .text_color(palette.text)
                        .child(SharedString::from(format!("Sleeping: {title}"))),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(palette.muted)
                        .child("Tab memory was freed while inactive."),
                )
                .child(
                    div()
                        .id(("mv-wake-btn", tab_id as usize))
                        .px(px(14.0))
                        .py(px(6.0))
                        .rounded(px(8.0))
                        .bg(palette.accent)
                        .text_size(px(12.0))
                        .text_color(palette.accent_text)
                        .hover(move |s| s.bg(palette.accent_hover))
                        .on_mouse_down(MouseButton::Left, move |_, _, _| {
                            on_action(MultiViewAction::WakeSleepingPane(tab_id));
                        })
                        .child("Wake Tab"),
                ),
        )
        .into_any_element()
}

/// Renders a compact Liquid Glass [`CrashedPaneCard`] when a pane's renderer exits.
pub fn render_crashed_pane_card(
    tab_id: i32,
    title: &str,
    reason: &str,
    bounds_logical: (f32, f32, f32, f32),
    palette: ChromePalette,
    on_action: Arc<dyn Fn(MultiViewAction) + 'static>,
) -> AnyElement {
    let (x, y, w, h) = bounds_logical;
    div()
        .id(("mv-crash-card", tab_id as usize))
        .absolute()
        .left(px(x))
        .top(px(y))
        .w(px(w))
        .h(px(h))
        .flex()
        .items_center()
        .justify_center()
        .bg(palette.window)
        .child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(10.0))
                .p(px(20.0))
                .rounded(px(14.0))
                .bg(palette.surface)
                .border_1()
                .border_color(palette.negative)
                .child(
                    div()
                        .text_size(px(14.0))
                        .text_color(palette.negative)
                        .child(SharedString::from(format!("Page crashed: {title}"))),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(palette.secondary_text)
                        .child(SharedString::from(reason.to_owned())),
                )
                .child(
                    div()
                        .id(("mv-reload-btn", tab_id as usize))
                        .px(px(14.0))
                        .py(px(6.0))
                        .rounded(px(8.0))
                        .bg(palette.accent)
                        .text_size(px(12.0))
                        .text_color(palette.accent_text)
                        .hover(move |s| s.bg(palette.accent_hover))
                        .on_mouse_down(MouseButton::Left, move |_, _, _| {
                            on_action(MultiViewAction::ReloadCrashedPane(tab_id));
                        })
                        .child("Reload Page"),
                ),
        )
        .into_any_element()
}

/// Converts a physical `misha_layout::Rect` relative to `host_origin_px` into logical `(x, y, w, h)`.
#[must_use]
pub fn physical_rect_to_logical_local(
    rect: Rect,
    host_origin_px: (i32, i32),
    scale_factor: f32,
) -> (f32, f32, f32, f32) {
    let inv = if scale_factor > 0.0 {
        1.0 / scale_factor
    } else {
        1.0
    };
    (
        (rect.x - host_origin_px.0) as f32 * inv,
        (rect.y - host_origin_px.1) as f32 * inv,
        rect.width.max(0) as f32 * inv,
        rect.height.max(0) as f32 * inv,
    )
}

/// Renders all Multi-View pane headers, splitters, and sleeping/crashed cards from a single
/// physical-pixel [`MultiViewComputedLayout`].
pub fn render_multiview_overlay_chrome(
    layout: &MultiViewComputedLayout,
    host_origin_px: (i32, i32),
    scale_factor: f32,
    panes: &[PaneHeaderProps],
    palette: ChromePalette,
    on_action: Arc<dyn Fn(MultiViewAction) + 'static>,
) -> Vec<AnyElement> {
    let mut elements = Vec::with_capacity(panes.len() * 2 + layout.splitters.len());

    for (idx, pane) in panes.iter().enumerate() {
        if let Some(&hdr_rect) = layout.header_bounds.get(idx)
            && !hdr_rect.is_empty()
        {
            let logical = physical_rect_to_logical_local(hdr_rect, host_origin_px, scale_factor);
            elements.push(render_pane_header(
                pane,
                logical,
                palette,
                Arc::clone(&on_action),
            ));
        }

        if let Some(&content_rect) = layout.content_bounds.get(idx)
            && !content_rect.is_empty()
        {
            let logical =
                physical_rect_to_logical_local(content_rect, host_origin_px, scale_factor);
            match &pane.status {
                PaneSlotStatus::Live => {}
                PaneSlotStatus::StartPage => {
                    elements.push(render_start_page_pane_card(
                        pane.pane_index,
                        pane.tab_id,
                        pane.is_focused,
                        logical,
                        palette,
                        Arc::clone(&on_action),
                    ));
                }
                PaneSlotStatus::Sleeping => {
                    elements.push(render_sleeping_pane_card(
                        pane.tab_id,
                        &pane.title,
                        logical,
                        palette,
                        Arc::clone(&on_action),
                    ));
                }
                PaneSlotStatus::Crashed { reason } => {
                    elements.push(render_crashed_pane_card(
                        pane.tab_id,
                        &pane.title,
                        reason,
                        logical,
                        palette,
                        Arc::clone(&on_action),
                    ));
                }
            }
        }
    }

    for splitter in &layout.splitters {
        let mut local_desc = *splitter;
        local_desc.bounds = Rect::new(
            splitter.bounds.x - host_origin_px.0,
            splitter.bounds.y - host_origin_px.1,
            splitter.bounds.width,
            splitter.bounds.height,
        );
        elements.push(render_splitter_handle(
            &local_desc,
            scale_factor,
            palette,
            Arc::clone(&on_action),
        ));
    }

    elements
}

/// Non-activating `WindowKind::PopUp` view rendering the Liquid Glass drag-to-pane drop zone.
pub struct DragDropZoneOverlay {
    palette: ChromePalette,
    region: DropZoneRegion,
    label: String,
}

impl DragDropZoneOverlay {
    pub fn new(palette: ChromePalette, region: DropZoneRegion, label: impl Into<String>) -> Self {
        Self {
            palette,
            region,
            label: label.into(),
        }
    }

    pub fn set_region(
        &mut self,
        region: DropZoneRegion,
        label: impl Into<String>,
        cx: &mut Context<Self>,
    ) {
        self.region = region;
        self.label = label.into();
        cx.notify();
    }
}

impl Render for DragDropZoneOverlay {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.palette;
        let zone_name = match self.region {
            DropZoneRegion::Left => "Split Left",
            DropZoneRegion::Right => "Split Right",
            DropZoneRegion::Top => "Split Top",
            DropZoneRegion::Bottom => "Split Bottom",
            DropZoneRegion::CenterReplace => "Replace Pane",
        };
        div()
            .id("misha-drop-zone-overlay")
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .size_full()
            .gap(px(6.0))
            .bg(palette.selection)
            .border_2()
            .border_color(palette.accent)
            .rounded(px(12.0))
            .child(
                div()
                    .text_size(px(15.0))
                    .text_color(palette.text)
                    .child(zone_name),
            )
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(palette.secondary_text)
                    .child(SharedString::from(self.label.clone())),
            )
    }
}

/// Classifies a pointer offset `(norm_x, norm_y)` in `[0.0, 1.0]` within a pane into a [`DropZoneRegion`].
#[must_use]
pub fn classify_drop_zone(norm_x: f32, norm_y: f32) -> DropZoneRegion {
    if norm_x < 0.25 {
        DropZoneRegion::Left
    } else if norm_x > 0.75 {
        DropZoneRegion::Right
    } else if norm_y < 0.25 {
        DropZoneRegion::Top
    } else if norm_y > 0.75 {
        DropZoneRegion::Bottom
    } else {
        DropZoneRegion::CenterReplace
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drop_zone_classification_covers_all_five_regions() {
        assert_eq!(classify_drop_zone(0.1, 0.5), DropZoneRegion::Left);
        assert_eq!(classify_drop_zone(0.9, 0.5), DropZoneRegion::Right);
        assert_eq!(classify_drop_zone(0.5, 0.1), DropZoneRegion::Top);
        assert_eq!(classify_drop_zone(0.5, 0.9), DropZoneRegion::Bottom);
        assert_eq!(classify_drop_zone(0.5, 0.5), DropZoneRegion::CenterReplace);
    }

    #[test]
    fn physical_to_logical_local_scales_cleanly() {
        let r = Rect::new(100, 200, 500, 400);
        let (x, y, w, h) = physical_rect_to_logical_local(r, (0, 100), 1.25);
        assert!((x - 80.0).abs() < 0.01);
        assert!((y - 80.0).abs() < 0.01);
        assert!((w - 400.0).abs() < 0.01);
        assert!((h - 320.0).abs() < 0.01);
    }
}
