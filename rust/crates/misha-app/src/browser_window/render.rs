//! Pure `Render for BrowserWindow` implementation, physical content-rect math,
//! active theme resolution, and unit tests.

use super::*;

/// Single-source physical-pixel content pane rectangle computed once from
/// `(window.bounds(), window.scale_factor())` to eliminate fractional-DPI rounding drift.
#[must_use]
pub fn compute_content_physical_rect(
    window_bounds: Bounds<Pixels>,
    scale_factor: f32,
    top_chrome_logical_px: f32,
) -> PhysicalRect {
    let scale = if scale_factor > 0.0 { scale_factor } else { 1.0 };
    let logical_w: f32 = window_bounds.size.width.into();
    let logical_h: f32 = window_bounds.size.height.into();
    let total_w = (logical_w * scale).round().max(1.0) as i32;
    let total_h = (logical_h * scale).round().max(1.0) as i32;
    let top_px = (top_chrome_logical_px * scale).round().max(0.0) as i32;
    let content_h = (total_h - top_px).max(1);
    PhysicalRect::from_origin_size(0, top_px, total_w, content_h)
}


impl Render for BrowserWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.palette;
        let metrics = self.metrics;
        let scale = window.scale_factor();
        let is_fullscreen = window.is_fullscreen();
        let active_id = self.active_tab_id;
        let is_start_page = self
            .active_tab()
            .map(TabRecord::is_start_page)
            .unwrap_or(true);

        let chrome_top = if !is_fullscreen {
            let is_maximized = self.main_hwnd.is_some_and(is_window_maximized);
            let logical_w: f32 = window.bounds().size.width.into();
            let is_compact = logical_w < 680.0;

            let tab_items: Vec<TabStripItem> = self
                .tabs
                .iter()
                .map(|t| TabStripItem {
                    id: t.id,
                    title: t.title.clone(),
                    host_monogram: t.host_monogram.clone(),
                    favicon_key: t.favicon_key.clone(),
                    is_active: t.id == active_id,
                    is_pinned: t.is_pinned,
                    is_loading: t.is_loading,
                    is_audible: t.is_audible,
                    is_muted: t.is_muted,
                    is_sleeping: t.is_sleeping,
                })
                .collect();

            let shimmer_phase = if self.tabs.iter().any(|t| t.is_loading) {
                (self.shimmer_started.elapsed().as_secs_f32() % 1.2) / 1.2
            } else {
                0.0
            };

            let dragging_tab_index = self
                .tab_drag
                .filter(|d| d.is_dragging)
                .map(|d| d.source_index);
            let split_drag_hint = self
                .tab_drag
                .filter(|d| d.is_dragging)
                .and_then(|d| d.split_drop_zone)
                .map(|zone| match (self.multi_view.preset(), zone) {
                    (
                        MultiViewPreset::Single,
                        SplitDropZone::Left | SplitDropZone::TopLeft | SplitDropZone::BottomLeft,
                    ) => "◧ Release for Split Left",
                    (
                        MultiViewPreset::Single,
                        SplitDropZone::Right | SplitDropZone::TopRight | SplitDropZone::BottomRight,
                    ) => "◨ Release for Split Right",
                    (
                        MultiViewPreset::Split,
                        SplitDropZone::Left | SplitDropZone::TopLeft | SplitDropZone::BottomLeft,
                    ) => "◧ Release for Tri Left",
                    (
                        MultiViewPreset::Split,
                        SplitDropZone::Right | SplitDropZone::TopRight,
                    ) => "◳ Release for Tri Top-Right",
                    (MultiViewPreset::Split, SplitDropZone::BottomRight) => {
                        "◲ Release for Tri Bottom-Right"
                    }
                    (
                        MultiViewPreset::Tri | MultiViewPreset::Quad,
                        SplitDropZone::TopLeft | SplitDropZone::Left,
                    ) => "◰ Release for Quad Top-Left",
                    (
                        MultiViewPreset::Tri | MultiViewPreset::Quad,
                        SplitDropZone::TopRight | SplitDropZone::Right,
                    ) => "◳ Release for Quad Top-Right",
                    (MultiViewPreset::Tri | MultiViewPreset::Quad, SplitDropZone::BottomLeft) => {
                        "◱ Release for Quad Bottom-Left"
                    }
                    (MultiViewPreset::Tri | MultiViewPreset::Quad, SplitDropZone::BottomRight) => {
                        "◲ Release for Quad Bottom-Right"
                    }
                });

            let titlebar = render_titlebar(
                &TitleBarProps {
                    palette,
                    metrics,
                    tabs: &tab_items,
                    favicons: &self.favicons,
                    is_maximized,
                    is_private: self.config.is_private,
                    dragging_tab_index,
                    split_drag_hint,
                    loading_shimmer_phase: shimmer_phase,
                },
                Arc::clone(&self.on_tab_strip_action),
            );

            let (can_go_back, can_go_forward, is_loading, is_reader_mode) = self
                .active_tab()
                .map(|t| {
                    (
                        t.can_go_back,
                        t.can_go_forward,
                        t.is_loading,
                        t.is_reader_mode,
                    )
                })
                .unwrap_or((false, false, false, false));

            let toolbar = render_toolbar(
                &ToolbarProps {
                    palette,
                    omnibox: &self.omnibox,
                    can_go_back,
                    can_go_forward,
                    is_loading,
                    is_reader_mode,
                    blocked_count: self.active_blocked_count(),
                    adblock_enabled: self.state.ad_block_enabled,
                    multi_view_preset: self.multi_view.preset(),
                    is_compact,
                    zoom_factor: self.active_tab_zoom_factor(),
                    zoom_popup_open: self.popups.zoom_popup.is_some(),
                    is_start_page,
                },
                Arc::clone(&self.on_toolbar_action),
            );

            Some((titlebar, toolbar))
        } else {
            None
        };

        let find_bar = if self.find_bar_visible {
            Some(render_find_bar(
                &FindBarProps {
                    palette,
                    find_input: &self.find_input,
                    active_match: self.find_active_match,
                    total_matches: self.find_total_matches,
                },
                Arc::clone(&self.on_toolbar_action),
            ))
        } else {
            None
        };

        let content_area = if self.multi_view.is_multi_view_active() {
            self.backdrop_lease.release();
            let host_rect = self.content_host_layout_rect(window);
            let splitter_px = (SPLITTER_THICKNESS_PX * scale).round() as i32;
            let header_px = (PANE_HEADER_HEIGHT_PX * scale).round() as i32;
            let layout = MultiViewLayoutEngine::compute_layout(
                host_rect,
                &self.multi_view,
                splitter_px,
                header_px,
            );
            let pane_props: Vec<PaneHeaderProps> = self
                .multi_view
                .visible_tab_ids()
                .iter()
                .enumerate()
                .map(|(pane_idx, &tid)| {
                    let tab = self.tabs.iter().find(|t| t.id == tid);
                    PaneHeaderProps {
                        pane_index: pane_idx,
                        tab_id: tid,
                        title: tab.map(|t| t.title.to_string()).unwrap_or_else(|| "Tab".to_owned()),
                        is_focused: pane_idx == self.multi_view.focused_pane_index(),
                        is_maximized: self.multi_view.is_focused_pane_maximized()
                            && pane_idx == self.multi_view.focused_pane_index(),
                        is_audible: tab.is_some_and(|t| t.is_audible),
                        is_muted: tab.is_some_and(|t| t.is_muted),
                        status: tab
                            .map(TabRecord::slot_status)
                            .unwrap_or(PaneSlotStatus::Live),
                    }
                })
                .collect();
            let mv_children = render_multiview_overlay_chrome(
                &layout,
                (host_rect.x, host_rect.y),
                scale,
                &pane_props,
                palette,
                Arc::clone(&self.on_multiview_action),
            );
            div()
                .relative()
                .size_full()
                .bg(palette.window)
                .children(mv_children)
                .into_any_element()
        } else if is_start_page {
            let backdrop = if palette.allow_glass_wash {
                Some(self.backdrop_lease.acquire())
            } else {
                self.backdrop_lease.release();
                None
            };
            let resource_label = if self.state.ultra_light_mode_enabled.unwrap_or(false) {
                "Ultra low RAM"
            } else if self.state.memory_saver_enabled {
                "Memory saver"
            } else {
                "Balanced"
            };
            let tab_count = self.tabs.len();
            let status = StartPageStatus {
                resource_mode: resource_label.to_owned(),
                tabs_label: if tab_count == 1 {
                    "1 tab open".to_owned()
                } else {
                    format!("{tab_count} tabs open")
                },
            };
            let quick_links: Vec<QuickLinkTile> = self
                .state
                .bookmarks
                .iter()
                .take(6)
                .map(|b| QuickLinkTile {
                    title: b.title.clone(),
                    url: b.url.clone(),
                    category: "Bookmark".to_owned(),
                })
                .collect();
            render_start_page(
                &StartPageProps {
                    palette,
                    search_input: &self.start_search,
                    search_provider_id: &self.state.search_provider_id,
                    status: &status,
                    quick_links: &quick_links,
                    is_private: self.config.is_private,
                    backdrop,
                },
                Arc::clone(&self.on_start_page_action),
            )
        } else {
            self.backdrop_lease.release();
            div().size_full().bg(palette.window).into_any_element()
        };

        div()
            .id("misha-browser-root")
            .track_focus(&self.focus_handle)
            .flex()
            .flex_col()
            .size_full()
            .bg(palette.window)
            .on_mouse_move(cx.listener(|this, ev: &gpui::MouseMoveEvent, window, cx| {
                if let Some(is_vertical) = this.dragging_splitter {
                    let bounds = window.bounds();
                    let w: f32 = bounds.size.width.into();
                    let h: f32 = bounds.size.height.into();
                    let chrome_top = this
                        .metrics
                        .top_chrome_height_px(this.find_bar_visible, window.is_fullscreen());
                    let content_h = (h - chrome_top).max(1.0);
                    let px_x: f32 = ev.position.x.into();
                    let px_y: f32 = ev.position.y.into();
                    if is_vertical {
                        let ratio = (px_x / w.max(1.0)).clamp(0.2, 0.8);
                        this.set_multiview_ratios(Some(ratio), None, window, cx);
                    } else {
                        let ratio = ((px_y - chrome_top) / content_h).clamp(0.2, 0.8);
                        this.set_multiview_ratios(None, Some(ratio), window, cx);
                    }
                }
            }))
            .on_mouse_up(
                gpui::MouseButton::Left,
                cx.listener(|this, _, _, _| {
                    this.dragging_splitter = None;
                }),
            )
            .on_action(cx.listener(|this, _: &FocusOmnibox, win, cx| {
                this.focus_omnibox_and_select(win, cx);
            }))
            .on_action(cx.listener(|this, _: &NewTabShortcut, win, cx| {
                this.create_new_tab(win, cx);
            }))
            .on_action(cx.listener(|this, _: &CloseTabShortcut, win, cx| {
                this.close_tab(this.active_tab_id, win, cx);
            }))
            .on_action(cx.listener(|this, _: &ReopenClosedTabShortcut, win, cx| {
                this.reopen_closed_tab(win, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenFindBarShortcut, win, cx| {
                this.open_find_bar(win, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenCommandPaletteShortcut, win, cx| {
                this.open_command_palette(win, cx);
            }))
            .on_action(cx.listener(|this, _: &MruNextTabShortcut, win, cx| {
                this.open_or_step_mru_switcher(false, win, cx);
            }))
            .on_action(cx.listener(|this, _: &MruPrevTabShortcut, win, cx| {
                this.open_or_step_mru_switcher(true, win, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleReaderModeShortcut, _, cx| {
                let _ = this.toggle_reader_mode(cx);
            }))
            .on_action(cx.listener(|this, _: &ReloadPageShortcut, win, cx| {
                this.handle_webview_shortcut(BrowserShortcut::ReloadOrStop, win, cx);
            }))
            .on_action(cx.listener(|this, _: &GoBackShortcut, win, cx| {
                this.handle_webview_shortcut(BrowserShortcut::GoBack, win, cx);
            }))
            .on_action(cx.listener(|this, _: &GoForwardShortcut, win, cx| {
                this.handle_webview_shortcut(BrowserShortcut::GoForward, win, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleMaximizePaneShortcut, win, cx| {
                let _ = this.toggle_maximize_focused_pane(win, cx);
            }))
            .on_action(cx.listener(|this, _: &SwapPaneShortcut, win, cx| {
                let _ = this.swap_focused_pane_with_next(win, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenDownloadsShortcut, win, cx| {
                this.open_downloads_manager(win, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenHistoryShortcut, win, cx| {
                this.open_saved_items(SavedItemsTab::History, win, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenBookmarksShortcut, win, cx| {
                this.open_saved_items(SavedItemsTab::Bookmarks, win, cx);
            }))
            .on_action(cx.listener(|this, _: &DismissOrStopShortcut, win, cx| {
                this.handle_webview_shortcut(BrowserShortcut::DismissOrStop, win, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleFullscreenShortcut, win, cx| {
                this.toggle_fullscreen_mode(win, cx);
            }))
            .on_action(cx.listener(|this, _: &ZoomInShortcut, win, cx| {
                this.zoom_in_active_tab(true, win, cx);
            }))
            .on_action(cx.listener(|this, _: &ZoomOutShortcut, win, cx| {
                this.zoom_out_active_tab(true, win, cx);
            }))
            .on_action(cx.listener(|this, _: &ZoomResetShortcut, win, cx| {
                this.reset_zoom_active_tab(true, win, cx);
            }))
            .when_some(chrome_top, |el, (titlebar, toolbar)| {
                el.child(titlebar).child(toolbar)
            })
            .when_some(find_bar, |el, fb| el.child(fb))
            .child(div().flex_1().size_full().child(content_area))
    }
}

pub(super) fn resolve_active_palette(is_private: bool) -> ChromePalette {
    if is_high_contrast_active() {
        resolve_palette_with_system(ThemeMode::HighContrast, read_high_contrast_colors())
    } else if is_private {
        resolve_palette(ThemeMode::IncognitoViolet)
    } else {
        resolve_palette(ThemeMode::LiquidGlassDark)
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, px, size};

    #[test]
    fn content_physical_rect_scales_once_at_100_125_150_dpi() {
        let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(1280.0), px(800.0)));
        assert_eq!(
            compute_content_physical_rect(bounds, 1.0, 79.0),
            PhysicalRect::from_origin_size(0, 79, 1280, 721)
        );
        assert_eq!(
            compute_content_physical_rect(bounds, 1.25, 79.0),
            PhysicalRect::from_origin_size(0, 99, 1600, 901)
        );
        assert_eq!(
            compute_content_physical_rect(bounds, 1.5, 79.0),
            PhysicalRect::from_origin_size(0, 119, 1920, 1081)
        );
    }

    #[test]
    fn content_physical_rect_fullscreen_fills_entire_viewport() {
        let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(1920.0), px(1080.0)));
        assert_eq!(
            compute_content_physical_rect(bounds, 1.0, 0.0),
            PhysicalRect::from_origin_size(0, 0, 1920, 1080)
        );
        assert_eq!(
            compute_content_physical_rect(bounds, 1.25, 0.0),
            PhysicalRect::from_origin_size(0, 0, 2400, 1350)
        );
        assert_eq!(
            compute_content_physical_rect(bounds, 1.5, 38.0),
            PhysicalRect::from_origin_size(0, 57, 2880, 1563)
        );
    }

    #[test]
    fn activity_gated_pump_backs_off_when_idle_and_minimized() {
        assert_eq!(compute_pump_interval_ms(false, true, false, false, false, false), 50);
        assert_eq!(compute_pump_interval_ms(false, false, true, false, false, false), 50);
        assert_eq!(compute_pump_interval_ms(false, false, false, true, false, false), 50);
        assert_eq!(compute_pump_interval_ms(false, false, false, false, true, false), 50);
        assert_eq!(compute_pump_interval_ms(false, false, false, false, false, true), 50);
        assert_eq!(compute_pump_interval_ms(false, false, false, false, false, false), 1_000);
        assert_eq!(compute_pump_interval_ms(true, true, true, true, true, true), 1_500);
    }
}
