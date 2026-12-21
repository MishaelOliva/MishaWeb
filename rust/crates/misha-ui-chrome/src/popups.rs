//! Floating GPUI `WindowKind::PopUp` views:
//! - [`AddressSuggestionPopupView`] (non-activating omnibox dropdown)
//! - [`CommandPaletteView`] (`Ctrl+Shift+P` / `Ctrl+K`)
//! - [`MruTabSwitcherView`] (`Ctrl+Tab`)
//! - [`ContextMenuView`] (app menu, tab context menu, CDP back/forward history, Site Info)

use std::sync::Arc;

use gpui::{
    AnyElement, Context, Entity, FocusHandle, Focusable, IntoElement, KeyDownEvent, MouseButton,
    Render, SharedString, Subscription, Window, div, prelude::*, px,
};
use misha_suggest::{
    AddressSuggestion, AddressSuggestionSource, CommandCandidate, CommandRankingEngine,
    RankedCommand,
};
use misha_tabs::MruSwitcherSnapshot;
use misha_ui_theme::ChromePalette;

use crate::text_input::{TextInput, TextInputEvent};

// ============================================================================
// 1. AddressSuggestionPopupView (non-activating dropdown)
// ============================================================================

/// Actions emitted when the user interacts with [`AddressSuggestionPopupView`].
#[derive(Debug, Clone)]
pub enum AddressSuggestionPopupAction {
    Accept(AddressSuggestion),
    Remove(AddressSuggestion),
}

/// Non-activating GPUI popup view for omnibox & Start Page suggestions.
pub struct AddressSuggestionPopupView {
    palette: ChromePalette,
    suggestions: Vec<AddressSuggestion>,
    selected_index: Option<usize>,
    on_action: Arc<dyn Fn(AddressSuggestionPopupAction) + 'static>,
}

impl AddressSuggestionPopupView {
    pub fn new(
        palette: ChromePalette,
        suggestions: Vec<AddressSuggestion>,
        on_action: Arc<dyn Fn(AddressSuggestionPopupAction) + 'static>,
    ) -> Self {
        Self {
            palette,
            suggestions,
            selected_index: None,
            on_action,
        }
    }

    pub fn set_suggestions(&mut self, suggestions: Vec<AddressSuggestion>, cx: &mut Context<Self>) {
        self.suggestions = suggestions;
        self.selected_index = None;
        cx.notify();
    }

    pub fn set_palette(&mut self, palette: ChromePalette, cx: &mut Context<Self>) {
        self.palette = palette;
        cx.notify();
    }

    pub fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let len = self.suggestions.len();
        if len == 0 {
            self.selected_index = None;
            cx.notify();
            return;
        }
        let next = match self.selected_index {
            None => {
                if delta < 0 {
                    len - 1
                } else {
                    0
                }
            }
            Some(curr) => (curr as isize + delta).rem_euclid(len as isize) as usize,
        };
        self.selected_index = Some(next);
        cx.notify();
    }

    #[must_use]
    pub fn selected_suggestion(&self) -> Option<&AddressSuggestion> {
        self.selected_index.and_then(|i| self.suggestions.get(i))
    }

    #[must_use]
    pub fn preferred_height_px(count: usize) -> f32 {
        (count as f32 * 48.0 + 8.0).clamp(52.0, 420.0)
    }
}

fn source_badge(source: AddressSuggestionSource) -> &'static str {
    match source {
        AddressSuggestionSource::OpenTab => "Tab",
        AddressSuggestionSource::Bookmark => "Bookmark",
        AddressSuggestionSource::History => "History",
        AddressSuggestionSource::Search => "Search",
    }
}

impl Render for AddressSuggestionPopupView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.palette;
        let rows: Vec<AnyElement> = self
            .suggestions
            .iter()
            .enumerate()
            .map(|(idx, item)| {
                let is_selected = self.selected_index == Some(idx);
                let accept_item = item.clone();
                let remove_item = item.clone();
                let on_accept = Arc::clone(&self.on_action);
                let on_remove = Arc::clone(&self.on_action);
                let can_remove = item.source == AddressSuggestionSource::History;

                div()
                    .id(("sugg-row", idx))
                    .flex()
                    .items_center()
                    .justify_between()
                    .w_full()
                    .h(px(46.0))
                    .px(px(12.0))
                    .gap(px(10.0))
                    .rounded(px(8.0))
                    .bg(if is_selected {
                        palette.selection
                    } else {
                        palette.chrome
                    })
                    .hover(move |s| {
                        if is_selected {
                            s
                        } else {
                            s.bg(palette.hover)
                        }
                    })
                    .on_mouse_down(MouseButton::Left, move |_, _, _| {
                        on_accept(AddressSuggestionPopupAction::Accept(accept_item.clone()));
                    })
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .overflow_hidden()
                            .child(
                                div()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_size(px(12.5))
                                    .text_color(palette.text)
                                    .child(SharedString::from(item.title.clone())),
                            )
                            .child(
                                div()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_size(px(11.0))
                                    .text_color(palette.muted)
                                    .child(SharedString::from(item.detail.clone())),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .px(px(6.0))
                                    .py(px(2.0))
                                    .rounded(px(6.0))
                                    .bg(palette.surface_raised)
                                    .text_size(px(10.0))
                                    .text_color(if is_selected {
                                        palette.accent
                                    } else {
                                        palette.secondary_text
                                    })
                                    .child(source_badge(item.source)),
                            )
                            .when(can_remove, |el| {
                                el.child(
                                    div()
                                        .id(("sugg-rm", idx))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .w(px(20.0))
                                        .h(px(20.0))
                                        .rounded(px(4.0))
                                        .text_size(px(11.0))
                                        .text_color(palette.muted)
                                        .hover(move |s| {
                                            s.bg(palette.pressed).text_color(palette.text)
                                        })
                                        .on_mouse_down(MouseButton::Left, move |_, _, _| {
                                            on_remove(AddressSuggestionPopupAction::Remove(
                                                remove_item.clone(),
                                            ));
                                        })
                                        .child("×"),
                                )
                            }),
                    )
                    .into_any_element()
            })
            .collect();

        div()
            .id("misha-suggestion-popup")
            .flex()
            .flex_col()
            .size_full()
            .p(px(4.0))
            .bg(palette.chrome)
            .border_1()
            .border_color(palette.accent)
            .rounded(px(10.0))
            .children(rows)
    }
}

// ============================================================================
// 2. CommandPaletteView (Ctrl+Shift+P / Ctrl+K)
// ============================================================================

/// Actions emitted by [`CommandPaletteView`].
#[derive(Debug, Clone)]
pub enum CommandPaletteAction {
    Execute(CommandCandidate),
    Dismiss,
}

/// Floating Command Palette backed by `misha_suggest::CommandRankingEngine`.
pub struct CommandPaletteView {
    palette: ChromePalette,
    input: Entity<TextInput>,
    candidates: Vec<CommandCandidate>,
    ranked: Vec<RankedCommand>,
    selected_index: usize,
    on_action: Arc<dyn Fn(CommandPaletteAction) + 'static>,
    _sub: Subscription,
}

impl CommandPaletteView {
    pub fn new(
        palette: ChromePalette,
        candidates: Vec<CommandCandidate>,
        on_action: Arc<dyn Fn(CommandPaletteAction) + 'static>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| TextInput::new("Type a command or search tabs...", palette, 13.5, cx));
        let focus = input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);

        let sub = cx.subscribe(&input, |this: &mut Self, _, event: &TextInputEvent, cx| match event {
            TextInputEvent::Changed(query) => {
                this.ranked = CommandRankingEngine::rank(
                    &this.candidates,
                    Some(query.as_str()),
                    CommandRankingEngine::MAXIMUM_ROWS,
                );
                this.selected_index = 0;
                cx.notify();
            }
            TextInputEvent::MoveUp => {
                if !this.ranked.is_empty() {
                    this.selected_index =
                        (this.selected_index + this.ranked.len() - 1) % this.ranked.len();
                    cx.notify();
                }
            }
            TextInputEvent::MoveDown => {
                if !this.ranked.is_empty() {
                    this.selected_index = (this.selected_index + 1) % this.ranked.len();
                    cx.notify();
                }
            }
            TextInputEvent::Submit(_) => {
                if let Some(item) = this.ranked.get(this.selected_index) {
                    (this.on_action)(CommandPaletteAction::Execute(item.candidate.clone()));
                } else {
                    (this.on_action)(CommandPaletteAction::Dismiss);
                }
            }
            TextInputEvent::Escape => {
                (this.on_action)(CommandPaletteAction::Dismiss);
            }
            TextInputEvent::TabAcceptGhost | TextInputEvent::GhostDismissed => {}
        });

        let ranked =
            CommandRankingEngine::rank(&candidates, None, CommandRankingEngine::MAXIMUM_ROWS);
        Self {
            palette,
            input,
            candidates,
            ranked,
            selected_index: 0,
            on_action,
            _sub: sub,
        }
    }
}

impl Render for CommandPaletteView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.palette;
        let rows: Vec<AnyElement> = self
            .ranked
            .iter()
            .enumerate()
            .map(|(idx, item)| {
                let selected = idx == self.selected_index;
                let cand = item.candidate.clone();
                let on_exec = Arc::clone(&self.on_action);
                div()
                    .id(("cmd-row", idx))
                    .flex()
                    .items_center()
                    .justify_between()
                    .w_full()
                    .h(px(36.0))
                    .px(px(12.0))
                    .rounded(px(7.0))
                    .bg(if selected {
                        palette.selection
                    } else {
                        palette.chrome
                    })
                    .hover(move |s| if selected { s } else { s.bg(palette.hover) })
                    .on_mouse_down(MouseButton::Left, move |_, _, _| {
                        on_exec(CommandPaletteAction::Execute(cand.clone()));
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(palette.text)
                                    .child(SharedString::from(item.candidate.title.clone())),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(palette.muted)
                                    .child(SharedString::from(item.candidate.detail.clone())),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(palette.accent)
                            .child(SharedString::from(item.candidate.shortcut.clone())),
                    )
                    .into_any_element()
            })
            .collect();

        div()
            .id("misha-command-palette")
            .flex()
            .flex_col()
            .size_full()
            .p(px(10.0))
            .gap(px(8.0))
            .bg(palette.chrome)
            .border_1()
            .border_color(palette.accent)
            .rounded(px(12.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .w_full()
                    .h(px(36.0))
                    .px(px(10.0))
                    .rounded(px(8.0))
                    .bg(palette.field)
                    .border_1()
                    .border_color(palette.border)
                    .child(self.input.clone()),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .gap(px(2.0))
                    .overflow_hidden()
                    .children(rows),
            )
    }
}

// ============================================================================
// 3. MruTabSwitcherView (Ctrl+Tab)
// ============================================================================

/// Actions emitted by [`MruTabSwitcherView`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MruTabSwitcherAction {
    CommitTab(i32),
    Step { reverse: bool },
    Cancel,
}

/// Floating `Ctrl+Tab` MRU switcher backed by `misha_tabs::MruSwitcherSnapshot`.
pub struct MruTabSwitcherView {
    focus_handle: FocusHandle,
    palette: ChromePalette,
    snapshot: MruSwitcherSnapshot<i32>,
    titles: Vec<(i32, String)>,
    on_action: Arc<dyn Fn(MruTabSwitcherAction) + 'static>,
}

impl Focusable for MruTabSwitcherView {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl MruTabSwitcherView {
    pub fn new(
        palette: ChromePalette,
        snapshot: MruSwitcherSnapshot<i32>,
        titles: Vec<(i32, String)>,
        on_action: Arc<dyn Fn(MruTabSwitcherAction) + 'static>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);
        Self {
            focus_handle,
            palette,
            snapshot,
            titles,
            on_action,
        }
    }

    pub fn update_snapshot(&mut self, snapshot: MruSwitcherSnapshot<i32>, cx: &mut Context<Self>) {
        self.snapshot = snapshot;
        cx.notify();
    }

    fn title_for(&self, id: i32) -> String {
        self.titles
            .iter()
            .find(|(tid, _)| *tid == id)
            .map(|(_, t)| t.clone())
            .unwrap_or_else(|| format!("Tab {id}"))
    }
}

impl Render for MruTabSwitcherView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.palette;
        let selected_tab_id = self.snapshot.selected().copied();

        let rows: Vec<AnyElement> = self
            .snapshot
            .items()
            .iter()
            .enumerate()
            .map(|(idx, &tab_id)| {
                let is_selected = selected_tab_id == Some(tab_id);
                let title = self.title_for(tab_id);
                let on_click = Arc::clone(&self.on_action);
                div()
                    .id(("mru-row", idx))
                    .flex()
                    .items_center()
                    .w_full()
                    .h(px(34.0))
                    .px(px(12.0))
                    .rounded(px(7.0))
                    .bg(if is_selected {
                        palette.selection
                    } else {
                        palette.chrome
                    })
                    .border_1()
                    .border_color(if is_selected {
                        palette.accent
                    } else {
                        palette.chrome
                    })
                    .on_mouse_down(MouseButton::Left, move |_, _, _| {
                        on_click(MruTabSwitcherAction::CommitTab(tab_id));
                    })
                    .child(
                        div()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_size(px(12.5))
                            .text_color(palette.text)
                            .child(SharedString::from(title)),
                    )
                    .into_any_element()
            })
            .collect();

        div()
            .id("misha-mru-switcher")
            .track_focus(&self.focus_handle)
            .flex()
            .flex_col()
            .size_full()
            .p(px(10.0))
            .gap(px(4.0))
            .bg(palette.chrome)
            .border_1()
            .border_color(palette.accent)
            .rounded(px(12.0))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, _| {
                if event.keystroke.key == "escape" {
                    (this.on_action)(MruTabSwitcherAction::Cancel);
                } else if event.keystroke.key == "tab" {
                    (this.on_action)(MruTabSwitcherAction::Step {
                        reverse: event.keystroke.modifiers.shift,
                    });
                } else if event.keystroke.key == "enter"
                    && let Some(&id) = this.snapshot.selected()
                {
                    (this.on_action)(MruTabSwitcherAction::CommitTab(id));
                }
            }))
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(palette.muted)
                    .pb(px(4.0))
                    .child("Switch Tab (release Ctrl to open)"),
            )
            .children(rows)
    }
}

// ============================================================================
// 4. ContextMenuView (App menu, Tab menu, CDP History menu, Site Info popup)
// ============================================================================

/// Kind of floating context/dropdown menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextMenuKind {
    AppMenu,
    TabMenu,
    HistoryMenu,
    SiteInfo,
}

/// Single entry inside [`ContextMenuView`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextMenuItem {
    pub id: String,
    pub label: String,
    pub shortcut: Option<String>,
    pub enabled: bool,
    pub is_separator: bool,
}

/// Actions emitted by [`ContextMenuView`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContextMenuAction {
    Select(String),
    Dismiss,
}

/// Generic Liquid Glass floating menu view for app menu, tab menu, history, and Site Info.
pub struct ContextMenuView {
    focus_handle: FocusHandle,
    palette: ChromePalette,
    header: Option<String>,
    items: Vec<ContextMenuItem>,
    on_action: Arc<dyn Fn(ContextMenuAction) + 'static>,
}

impl Focusable for ContextMenuView {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl ContextMenuView {
    pub fn new(
        palette: ChromePalette,
        header: Option<String>,
        items: Vec<ContextMenuItem>,
        on_action: Arc<dyn Fn(ContextMenuAction) + 'static>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);
        Self {
            focus_handle,
            palette,
            header,
            items,
            on_action,
        }
    }

    #[must_use]
    pub fn preferred_height_px(&self) -> f32 {
        let header_h = if self.header.is_some() { 28.0 } else { 0.0 };
        let items_h: f32 = self
            .items
            .iter()
            .map(|i| if i.is_separator { 9.0 } else { 30.0 })
            .sum();
        (header_h + items_h + 12.0).clamp(48.0, 560.0)
    }
}

impl Render for ContextMenuView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.palette;
        let rows: Vec<AnyElement> = self
            .items
            .iter()
            .enumerate()
            .map(|(idx, item)| {
                if item.is_separator {
                    return div()
                        .w_full()
                        .h(px(1.0))
                        .my(px(4.0))
                        .bg(palette.surface_raised)
                        .into_any_element();
                }
                let id = item.id.clone();
                let enabled = item.enabled;
                let on_select = Arc::clone(&self.on_action);
                div()
                    .id(("menu-item", idx))
                    .flex()
                    .items_center()
                    .justify_between()
                    .w_full()
                    .h(px(30.0))
                    .px(px(10.0))
                    .rounded(px(6.0))
                    .text_size(px(12.0))
                    .text_color(if enabled { palette.text } else { palette.muted })
                    .when(enabled, |el| {
                        el.hover(move |s| s.bg(palette.hover))
                            .on_mouse_down(MouseButton::Left, move |_, _, _| {
                                on_select(ContextMenuAction::Select(id.clone()));
                            })
                    })
                    .child(SharedString::from(item.label.clone()))
                    .when_some(item.shortcut.clone(), |el, sc| {
                        el.child(
                            div()
                                .text_size(px(10.5))
                                .text_color(palette.muted)
                                .child(SharedString::from(sc)),
                        )
                    })
                    .into_any_element()
            })
            .collect();

        div()
            .id("misha-context-menu")
            .track_focus(&self.focus_handle)
            .flex()
            .flex_col()
            .size_full()
            .p(px(6.0))
            .bg(palette.chrome)
            .border_1()
            .border_color(palette.border)
            .rounded(px(10.0))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, _| {
                if event.keystroke.key == "escape" {
                    (this.on_action)(ContextMenuAction::Dismiss);
                }
            }))
            .when_some(self.header.clone(), |el, hdr| {
                el.child(
                    div()
                        .px(px(10.0))
                        .py(px(4.0))
                        .text_size(px(11.0))
                        .text_color(palette.accent)
                        .child(SharedString::from(hdr)),
                )
            })
            .children(rows)
    }
}

/// User actions emitted by the floating Chrome/Brave-style [`ZoomPopupView`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZoomPopupAction {
    ZoomOut,
    ZoomIn,
    Reset,
    Close,
}

/// Compact floating zoom popover bubble (`140%   −   +   Reset`) hosted in a
/// non-activating `WindowKind::PopUp` above WebView2.
pub struct ZoomPopupView {
    palette: ChromePalette,
    zoom_factor: f64,
    on_action: Arc<dyn Fn(ZoomPopupAction) + 'static>,
}

impl ZoomPopupView {
    pub fn new(
        palette: ChromePalette,
        zoom_factor: f64,
        on_action: Arc<dyn Fn(ZoomPopupAction) + 'static>,
    ) -> Self {
        Self {
            palette,
            zoom_factor,
            on_action,
        }
    }

    /// Updates the displayed zoom percentage in-place without recreating the popup window.
    pub fn update_zoom(&mut self, zoom_factor: f64, cx: &mut Context<Self>) {
        self.zoom_factor = zoom_factor;
        cx.notify();
    }
}

impl Render for ZoomPopupView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.palette;
        let pct = (self.zoom_factor * 100.0).round() as i32;
        let can_zoom_out = self.zoom_factor > 0.25 + 0.005;
        let can_zoom_in = self.zoom_factor < 3.0 - 0.005;

        let on_out = Arc::clone(&self.on_action);
        let on_in = Arc::clone(&self.on_action);
        let on_reset = Arc::clone(&self.on_action);

        div()
            .id("zoom-popup-root")
            .w_full()
            .h_full()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .px(px(14.0))
            .gap(px(10.0))
            .rounded(px(12.0))
            .bg(palette.chrome)
            .border_1()
            .border_color(palette.border)
            .child(
                div()
                    .flex_shrink_0()
                    .min_w(px(46.0))
                    .text_size(px(13.0))
                    .text_color(palette.text)
                    .child(SharedString::from(format!("{pct}%"))),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(4.0))
                    .child(
                        div()
                            .id("zoom-popup-out")
                            .flex()
                            .flex_shrink_0()
                            .items_center()
                            .justify_center()
                            .w(px(28.0))
                            .h(px(28.0))
                            .rounded(px(6.0))
                            .text_size(px(15.0))
                            .text_color(if can_zoom_out {
                                palette.text
                            } else {
                                palette.muted
                            })
                            .when(can_zoom_out, |el| {
                                el.hover(move |s| s.bg(palette.hover)).on_mouse_down(
                                    MouseButton::Left,
                                    move |_, _, _| {
                                        on_out(ZoomPopupAction::ZoomOut);
                                    },
                                )
                            })
                            .child("−"),
                    )
                    .child(
                        div()
                            .id("zoom-popup-in")
                            .flex()
                            .flex_shrink_0()
                            .items_center()
                            .justify_center()
                            .w(px(28.0))
                            .h(px(28.0))
                            .rounded(px(6.0))
                            .text_size(px(15.0))
                            .text_color(if can_zoom_in {
                                palette.text
                            } else {
                                palette.muted
                            })
                            .when(can_zoom_in, |el| {
                                el.hover(move |s| s.bg(palette.hover)).on_mouse_down(
                                    MouseButton::Left,
                                    move |_, _, _| {
                                        on_in(ZoomPopupAction::ZoomIn);
                                    },
                                )
                            })
                            .child("+"),
                    ),
            )
            .child(
                div()
                    .id("zoom-popup-reset")
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .justify_center()
                    .px(px(14.0))
                    .h(px(30.0))
                    .rounded(px(15.0))
                    .border_1()
                    .border_color(palette.accent)
                    .text_size(px(12.0))
                    .text_color(palette.accent)
                    .hover(move |s| s.bg(palette.selection))
                    .on_mouse_down(MouseButton::Left, move |_, _, _| {
                        on_reset(ZoomPopupAction::Reset);
                    })
                    .child("Reset"),
            )
    }
}

/// Non-activating, click-through floating pill that follows the cursor during a tab drag.
pub struct TabDragPreviewView {
    palette: ChromePalette,
    monogram: SharedString,
    title: SharedString,
    drop_hint: Option<SharedString>,
    is_detached: bool,
}

impl TabDragPreviewView {
    pub const WIDTH_PX: f32 = 236.0;
    pub const HEIGHT_PX: f32 = 40.0;

    #[must_use]
    pub fn new(palette: ChromePalette, monogram: SharedString, title: SharedString) -> Self {
        Self {
            palette,
            monogram,
            title,
            drop_hint: None,
            is_detached: false,
        }
    }

    pub fn update_state(
        &mut self,
        drop_hint: Option<SharedString>,
        is_detached: bool,
        cx: &mut Context<Self>,
    ) {
        if self.drop_hint != drop_hint || self.is_detached != is_detached {
            self.drop_hint = drop_hint;
            self.is_detached = is_detached;
            cx.notify();
        }
    }
}

impl Render for TabDragPreviewView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .size_full()
            .px(px(10.0))
            .rounded(px(10.0))
            .bg(self.palette.surface_raised)
            .when(self.is_detached, |el| el.border_2().border_color(self.palette.accent))
            .when(!self.is_detached, |el| el.border_1().border_color(self.palette.border))
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .w(px(18.0))
                    .h(px(18.0))
                    .rounded(px(4.0))
                    .bg(self.palette.accent)
                    .text_size(px(10.0))
                    .text_color(self.palette.accent_text)
                    .child(self.monogram.clone()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_size(px(12.0))
                    .text_color(self.palette.text)
                    .child(self.title.clone()),
            )
            .when_some(self.drop_hint.clone(), |el, hint| {
                el.child(
                    div()
                        .flex_shrink_0()
                        .px(px(6.0))
                        .py(px(2.0))
                        .rounded(px(6.0))
                        .bg(self.palette.accent)
                        .text_size(px(10.0))
                        .text_color(self.palette.accent_text)
                        .whitespace_nowrap()
                        .child(hint),
                )
            })
    }
}
