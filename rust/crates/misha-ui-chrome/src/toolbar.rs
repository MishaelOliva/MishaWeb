//! 46 px navigation toolbar (Back/Forward with right-click CDP history hook,
//! Reload/Stop, responsive Home / AdBlock Status / Multi-View toggle buttons,
//! Omnibox with inline ghost autocomplete) and collapsible 38 px Find Bar.

use std::sync::Arc;

use gpui::{AnyElement, Entity, MouseButton, SharedString, div, prelude::*, px};
use misha_layout::MultiViewPreset;
use misha_ui_theme::{ChromePalette, FIND_BAR_PX, TOOLBAR_PX};

use crate::text_input::TextInput;

/// User actions emitted by the toolbar and collapsible Find Bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolbarAction {
    Back,
    Forward,
    ShowBackHistoryMenu { x_px: i32, y_px: i32 },
    ShowForwardHistoryMenu { x_px: i32, y_px: i32 },
    ReloadOrStop,
    Home,
    ToggleReaderMode,
    ShowSiteInfoMenu { x_px: i32, y_px: i32 },
    ToggleZoomPopup { x_px: i32, y_px: i32 },
    ShowDownloads { x_px: i32, y_px: i32 },
    ShowExtensions,
    CycleMultiView,
    ShowMultiViewMenu { x_px: i32, y_px: i32 },
    ShowAppMenu { x_px: i32, y_px: i32 },
    FindPrevious,
    FindNext,
    CloseFindBar,
}

/// Props for rendering the 46 px navigation toolbar.
pub struct ToolbarProps<'a> {
    pub palette: ChromePalette,
    pub omnibox: &'a Entity<TextInput>,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    pub is_loading: bool,
    pub is_reader_mode: bool,
    pub blocked_count: usize,
    pub adblock_enabled: bool,
    pub multi_view_preset: MultiViewPreset,
    pub is_compact: bool,
    pub zoom_factor: f64,
    pub zoom_popup_open: bool,
    pub is_start_page: bool,
}

/// Props for rendering the collapsible 38 px Find-in-Page bar.
pub struct FindBarProps<'a> {
    pub palette: ChromePalette,
    pub find_input: &'a Entity<TextInput>,
    pub active_match: usize,
    pub total_matches: usize,
}

/// Renders the 46 px toolbar.
pub fn render_toolbar(
    props: &ToolbarProps<'_>,
    on_action: Arc<dyn Fn(ToolbarAction) + 'static>,
) -> AnyElement {
    let palette = props.palette;

    let nav_btn = |id: &'static str,
                   glyph: &'static str,
                   enabled: bool,
                   left_action: ToolbarAction,
                   right_action: Option<fn(i32, i32) -> ToolbarAction>| {
        let on_left = Arc::clone(&on_action);
        let on_right = Arc::clone(&on_action);
        let mut el = div()
            .id(id)
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .w(px(30.0))
            .h(px(30.0))
            .rounded(px(7.0))
            .text_size(px(13.5))
            .text_color(if enabled {
                palette.text
            } else {
                palette.muted
            })
            .when(enabled, |s| {
                s.hover(move |h| h.bg(palette.hover))
                    .on_mouse_down(MouseButton::Left, move |_, _, _| {
                        on_left(left_action.clone());
                    })
            })
            .child(glyph);

        if let Some(right_ctor) = right_action {
            el = el.on_mouse_down(MouseButton::Right, move |event, _, _| {
                let x: f32 = event.position.x.into();
                let y: f32 = event.position.y.into();
                on_right(right_ctor(x.round() as i32, y.round() as i32));
            });
        }
        el
    };

    let on_reload = Arc::clone(&on_action);
    let on_home = Arc::clone(&on_action);
    let on_reader = Arc::clone(&on_action);
    let on_site_info = Arc::clone(&on_action);
    let on_zoom = Arc::clone(&on_action);
    let on_downloads = Arc::clone(&on_action);
    let on_extensions = Arc::clone(&on_action);
    let on_multi = Arc::clone(&on_action);
    let on_multi_menu = Arc::clone(&on_action);
    let on_menu = Arc::clone(&on_action);

    let shield_text = if !props.adblock_enabled {
        "Off".to_owned()
    } else if props.blocked_count > 0 {
        format!("{}", props.blocked_count.min(999))
    } else {
        "✓".to_owned()
    };

    div()
        .id("misha-toolbar")
        .flex()
        .items_center()
        .w_full()
        .h(px(TOOLBAR_PX))
        .px(px(8.0))
        .gap(px(5.0))
        .bg(palette.toolbar)
        .border_b_1()
        .border_color(palette.surface_raised)
        .overflow_hidden()
        // Back & Forward (right-click opens CDP history menu)
        .child(nav_btn(
            "tb-back",
            "←",
            props.can_go_back,
            ToolbarAction::Back,
            Some(|x, y| ToolbarAction::ShowBackHistoryMenu { x_px: x, y_px: y }),
        ))
        .child(nav_btn(
            "tb-forward",
            "→",
            props.can_go_forward,
            ToolbarAction::Forward,
            Some(|x, y| ToolbarAction::ShowForwardHistoryMenu { x_px: x, y_px: y }),
        ))
        // Reload / Stop
        .child(
            div()
                .id("tb-reload")
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .w(px(30.0))
                .h(px(30.0))
                .rounded(px(7.0))
                .text_size(px(13.5))
                .text_color(palette.text)
                .hover(move |s| s.bg(palette.hover))
                .on_mouse_down(MouseButton::Left, move |_, _, _| {
                    on_reload(ToolbarAction::ReloadOrStop);
                })
                .child(if props.is_loading { "✕" } else { "↻" }),
        )
        // Home (hidden in very compact widths)
        .when(!props.is_compact, |el| {
            el.child(
                div()
                    .id("tb-home")
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .w(px(30.0))
                    .h(px(30.0))
                    .rounded(px(7.0))
                    .text_size(px(13.0))
                    .text_color(palette.secondary_text)
                    .hover(move |s| s.bg(palette.hover).text_color(palette.text))
                    .on_mouse_down(MouseButton::Left, move |_, _, _| {
                        on_home(ToolbarAction::Home);
                    })
                    .child("⌂"),
            )
        })
        // Omnibox pill container (with inline zoom indicator when page is zoomed or popup open)
        .child({
            let show_zoom = !props.is_start_page
                && ((props.zoom_factor - 1.0).abs() > 0.005 || props.zoom_popup_open);
            let zoom_glyph = if props.zoom_factor >= 1.0 {
                "🔍+"
            } else {
                "🔍−"
            };
            div()
                .id("tb-omnibox")
                .flex()
                .items_center()
                .flex_1()
                .min_w(px(if props.is_compact { 0.0 } else { 120.0 }))
                .h(px(32.0))
                .px(px(12.0))
                .gap(px(8.0))
                .rounded(px(16.0))
                .bg(palette.field)
                .border_1()
                .border_color(palette.border)
                .overflow_hidden()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .flex_1()
                        .min_w(px(0.0))
                        .h_full()
                        .child(props.omnibox.clone()),
                )
                .when(show_zoom, |el| {
                    el.child(
                        div()
                            .id("tb-zoom")
                            .flex()
                            .items_center()
                            .justify_center()
                            .flex_shrink_0()
                            .h(px(24.0))
                            .px(px(6.0))
                            .rounded(px(6.0))
                            .bg(if props.zoom_popup_open {
                                palette.selection
                            } else {
                                palette.field
                            })
                            .text_size(px(11.5))
                            .text_color(if props.zoom_popup_open {
                                palette.accent
                            } else {
                                palette.secondary_text
                            })
                            .hover(move |s| s.bg(palette.hover).text_color(palette.text))
                            .on_mouse_down(MouseButton::Left, move |event, _, _| {
                                let x: f32 = event.position.x.into();
                                let y: f32 = event.position.y.into();
                                on_zoom(ToolbarAction::ToggleZoomPopup {
                                    x_px: x.round() as i32,
                                    y_px: y.round() as i32,
                                });
                            })
                            .child(zoom_glyph),
                    )
                })
        })
        // Reader Mode (F9) button
        .child(
            div()
                .id("tb-reader")
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .px(px(8.0))
                .h(px(28.0))
                .rounded(px(7.0))
                .bg(if props.is_reader_mode {
                    palette.selection
                } else {
                    palette.toolbar
                })
                .text_size(px(11.5))
                .text_color(if props.is_reader_mode {
                    palette.accent
                } else {
                    palette.secondary_text
                })
                .hover(move |s| s.bg(palette.hover).text_color(palette.text))
                .on_mouse_down(MouseButton::Left, move |_, _, _| {
                    on_reader(ToolbarAction::ToggleReaderMode);
                })
                .child("Reader"),
        )
        // AdBlock / Site Info status button
        .child(
            div()
                .id("tb-shield")
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .gap(px(4.0))
                .px(px(8.0))
                .h(px(28.0))
                .rounded(px(7.0))
                .bg(palette.surface)
                .text_size(px(11.0))
                .text_color(if props.adblock_enabled {
                    palette.positive
                } else {
                    palette.muted
                })
                .hover(move |s| s.bg(palette.hover))
                .on_mouse_down(MouseButton::Left, move |event, _, _| {
                    let x: f32 = event.position.x.into();
                    let y: f32 = event.position.y.into();
                    on_site_info(ToolbarAction::ShowSiteInfoMenu {
                        x_px: x.round() as i32,
                        y_px: y.round() as i32,
                    });
                })
                .child("🛡")
                .child(SharedString::from(shield_text)),
        )
        // Downloads button
        .when(!props.is_compact, |el| {
            el.child(
                div()
                    .id("tb-downloads")
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .w(px(28.0))
                    .h(px(28.0))
                    .rounded(px(7.0))
                    .bg(palette.surface)
                    .text_size(px(12.0))
                    .text_color(palette.secondary_text)
                    .hover(move |s| s.bg(palette.hover).text_color(palette.text))
                    .on_mouse_down(MouseButton::Left, move |event, _, _| {
                        let x: f32 = event.position.x.into();
                        let y: f32 = event.position.y.into();
                        on_downloads(ToolbarAction::ShowDownloads {
                            x_px: x.round() as i32,
                            y_px: y.round() as i32,
                        });
                    })
                    .child("↓"),
            )
            .child(
                div()
                    .id("tb-extensions")
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .w(px(28.0))
                    .h(px(28.0))
                    .rounded(px(7.0))
                    .bg(palette.surface)
                    .text_size(px(12.0))
                    .text_color(palette.secondary_text)
                    .hover(move |s| s.bg(palette.hover).text_color(palette.text))
                    .on_mouse_down(MouseButton::Left, move |_, _, _| {
                        on_extensions(ToolbarAction::ShowExtensions);
                    })
                    .child("🧩"),
            )
        })
        // Multi-View toggle button
        .when(!props.is_compact, |el| {
            let pane_count = props.multi_view_preset.pane_count();
            let mv_label = format!("{pane_count}P");
            el.child(
                div()
                    .id("tb-multiview")
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .px(px(8.0))
                    .h(px(28.0))
                    .rounded(px(7.0))
                    .bg(if pane_count > 1 {
                        palette.selection
                    } else {
                        palette.surface
                    })
                    .text_size(px(11.0))
                    .text_color(if pane_count > 1 {
                        palette.accent
                    } else {
                        palette.secondary_text
                    })
                    .hover(move |s| s.bg(palette.hover).text_color(palette.text))
                    .on_mouse_down(MouseButton::Left, move |_, _, _| {
                        on_multi(ToolbarAction::CycleMultiView);
                    })
                    .on_mouse_down(MouseButton::Right, move |event, _, _| {
                        let x: f32 = event.position.x.into();
                        let y: f32 = event.position.y.into();
                        on_multi_menu(ToolbarAction::ShowMultiViewMenu {
                            x_px: x.round() as i32,
                            y_px: y.round() as i32,
                        });
                    })
                    .child(SharedString::from(mv_label)),
            )
        })
        // App menu button ("⋯")
        .child(
            div()
                .id("tb-appmenu")
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .w(px(30.0))
                .h(px(30.0))
                .rounded(px(7.0))
                .text_size(px(15.0))
                .text_color(palette.secondary_text)
                .hover(move |s| s.bg(palette.hover).text_color(palette.text))
                .on_mouse_down(MouseButton::Left, move |event, _, _| {
                    let x: f32 = event.position.x.into();
                    let y: f32 = event.position.y.into();
                    on_menu(ToolbarAction::ShowAppMenu {
                        x_px: x.round() as i32,
                        y_px: y.round() as i32,
                    });
                })
                .child("⋯"),
        )
        .into_any_element()
}

/// Renders the collapsible 38 px Find-in-Page bar (`Ctrl+F`).
pub fn render_find_bar(
    props: &FindBarProps<'_>,
    on_action: Arc<dyn Fn(ToolbarAction) + 'static>,
) -> AnyElement {
    let palette = props.palette;
    let on_prev = Arc::clone(&on_action);
    let on_next = Arc::clone(&on_action);
    let on_close = Arc::clone(&on_action);

    let counter = if props.total_matches == 0 {
        "0 / 0".to_owned()
    } else {
        format!("{} / {}", props.active_match, props.total_matches)
    };

    div()
        .id("misha-find-bar")
        .flex()
        .items_center()
        .w_full()
        .h(px(FIND_BAR_PX))
        .px(px(12.0))
        .gap(px(8.0))
        .bg(palette.surface)
        .border_b_1()
        .border_color(palette.border)
        .child(
            div()
                .text_size(px(11.5))
                .text_color(palette.secondary_text)
                .child("Find:"),
        )
        .child(
            div()
                .flex()
                .items_center()
                .w(px(280.0))
                .h(px(26.0))
                .px(px(10.0))
                .rounded(px(6.0))
                .bg(palette.field)
                .border_1()
                .border_color(palette.border)
                .child(props.find_input.clone()),
        )
        .child(
            div()
                .text_size(px(11.5))
                .text_color(palette.muted)
                .min_w(px(46.0))
                .child(SharedString::from(counter)),
        )
        .child(
            div()
                .id("find-prev")
                .flex()
                .items_center()
                .justify_center()
                .w(px(26.0))
                .h(px(26.0))
                .rounded(px(5.0))
                .text_size(px(12.0))
                .text_color(palette.text)
                .hover(move |s| s.bg(palette.hover))
                .on_mouse_down(MouseButton::Left, move |_, _, _| {
                    on_prev(ToolbarAction::FindPrevious);
                })
                .child("↑"),
        )
        .child(
            div()
                .id("find-next")
                .flex()
                .items_center()
                .justify_center()
                .w(px(26.0))
                .h(px(26.0))
                .rounded(px(5.0))
                .text_size(px(12.0))
                .text_color(palette.text)
                .hover(move |s| s.bg(palette.hover))
                .on_mouse_down(MouseButton::Left, move |_, _, _| {
                    on_next(ToolbarAction::FindNext);
                })
                .child("↓"),
        )
        .child(div().flex_1())
        .child(
            div()
                .id("find-close")
                .flex()
                .items_center()
                .justify_center()
                .w(px(26.0))
                .h(px(26.0))
                .rounded(px(5.0))
                .text_size(px(13.0))
                .text_color(palette.muted)
                .hover(move |s| s.bg(palette.hover).text_color(palette.text))
                .on_mouse_down(MouseButton::Left, move |_, _, _| {
                    on_close(ToolbarAction::CloseFindBar);
                })
                .child("×"),
        )
        .into_any_element()
}
