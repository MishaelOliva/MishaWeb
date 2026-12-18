//! Management & Utility Surfaces:
//! - [`SiteInfoPopover`] (categorized AdBlock breakdown: Ads/Trackers/Privacy/Scripts/Other + permissions)
//! - [`SavedItemsView`] (`Ctrl+H` History & `Ctrl+Shift+O` Bookmarks with live filter)
//! - [`SessionManagerView`] (save/restore/delete named tab + Multi-View sessions)
//! - [`VoiceAudioSettingsView`] (per-host audio output & microphone policy controls)
//! - [`PermissionPromptQueue`] & [`PermissionPromptView`] (strict FIFO queue with tab-close cleanup)

use std::collections::VecDeque;
use std::sync::Arc;

use gpui::{
    AnyElement, Context, Entity, Focusable, IntoElement, MouseButton, Render, SharedString,
    Subscription, Window, div, prelude::*, px,
};
use misha_state::{BookmarkEntry, HistoryEntry, SavedSessionEntry};
use misha_ui_theme::ChromePalette;
use misha_webview::{HostBlockCounts, PermissionKind};

use crate::text_input::{TextInput, TextInputEvent};

// ============================================================================
// 1. SiteInfoPopover (Categorized AdBlock Breakdown + Per-Host Permissions)
// ============================================================================

/// Per-host permission toggles surfaced in [`SiteInfoPopover`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SitePermissionSummary {
    pub host: String,
    pub adblock_paused: bool,
    pub mic_allowed: bool,
    pub camera_allowed: bool,
    pub notifications_allowed: bool,
}

/// User actions emitted by [`SiteInfoPopover`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SiteInfoAction {
    ToggleAdBlockForHost(String),
    ToggleMicForHost(String),
    ToggleCameraForHost(String),
    ToggleNotificationsForHost(String),
    Close,
}

/// Activating `WindowKind::PopUp` showing categorized AdBlock counts (`Ads`, `Trackers`,
/// `Privacy`, `Scripts`, `Other`) and per-host Mic/Camera/Notification toggles.
pub struct SiteInfoPopover {
    palette: ChromePalette,
    counts: HostBlockCounts,
    summary: SitePermissionSummary,
    on_action: Arc<dyn Fn(SiteInfoAction) + 'static>,
}

impl SiteInfoPopover {
    pub fn new(
        palette: ChromePalette,
        counts: HostBlockCounts,
        summary: SitePermissionSummary,
        on_action: Arc<dyn Fn(SiteInfoAction) + 'static>,
    ) -> Self {
        Self {
            palette,
            counts,
            summary,
            on_action,
        }
    }
    pub fn set_summary(&mut self, summary: SitePermissionSummary, cx: &mut Context<Self>) {
        self.summary = summary;
        cx.notify();
    }
}

impl Render for SiteInfoPopover {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.palette;
        let host = self.summary.host.clone();
        let on_adblock = Arc::clone(&self.on_action);
        let on_mic = Arc::clone(&self.on_action);
        let on_cam = Arc::clone(&self.on_action);
        let on_notif = Arc::clone(&self.on_action);
        let on_close = Arc::clone(&self.on_action);

        let categories = [
            ("Ads", self.counts.ads),
            ("Trackers", self.counts.trackers),
            ("Privacy", self.counts.privacy),
            ("Scripts", self.counts.scripts),
            ("Other", self.counts.other),
        ];

        let cat_rows: Vec<AnyElement> = categories
            .into_iter()
            .map(|(label, count)| {
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .w_full()
                    .px(px(8.0))
                    .py(px(3.0))
                    .rounded(px(6.0))
                    .bg(palette.surface)
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(palette.secondary_text)
                            .child(label),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(if count > 0 {
                                palette.accent
                            } else {
                                palette.muted
                            })
                            .child(SharedString::from(count.to_string())),
                    )
                    .into_any_element()
            })
            .collect();

        let h_ab = host.clone();
        let h_mic = host.clone();
        let h_cam = host.clone();
        let h_notif = host.clone();

        div()
            .id("misha-site-info-popover")
            .flex()
            .flex_col()
            .size_full()
            .p(px(12.0))
            .gap(px(8.0))
            .bg(palette.chrome)
            .border_1()
            .border_color(palette.accent)
            .rounded(px(12.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(13.5))
                            .text_color(palette.text)
                            .child(SharedString::from(if host.is_empty() {
                                "Site Info".to_owned()
                            } else {
                                host
                            })),
                    )
                    .child(
                        div()
                            .id("site-info-close")
                            .px(px(6.0))
                            .text_size(px(13.0))
                            .text_color(palette.muted)
                            .on_mouse_down(MouseButton::Left, move |_, _, _| {
                                on_close(SiteInfoAction::Close);
                            })
                            .child("×"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px(px(8.0))
                    .py(px(6.0))
                    .rounded(px(8.0))
                    .bg(palette.selection)
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(palette.text)
                            .child(SharedString::from(format!(
                                "Blocked: {}",
                                self.counts.total()
                            ))),
                    )
                    .child(
                        div()
                            .id("site-info-toggle-ab")
                            .px(px(8.0))
                            .py(px(3.0))
                            .rounded(px(6.0))
                            .bg(palette.surface_raised)
                            .text_size(px(11.0))
                            .text_color(if self.summary.adblock_paused {
                                palette.negative
                            } else {
                                palette.positive
                            })
                            .on_mouse_down(MouseButton::Left, move |_, _, _| {
                                on_adblock(SiteInfoAction::ToggleAdBlockForHost(h_ab.clone()));
                            })
                            .child(if self.summary.adblock_paused {
                                "Paused"
                            } else {
                                "Active"
                            }),
                    ),
            )
            .child(div().flex().flex_col().gap(px(4.0)).children(cat_rows))
            // Per-host permissions
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .pt(px(4.0))
                    .child(
                        div()
                            .id("site-perm-mic")
                            .flex_1()
                            .py(px(5.0))
                            .rounded(px(6.0))
                            .bg(if self.summary.mic_allowed {
                                palette.selection
                            } else {
                                palette.surface
                            })
                            .text_size(px(11.0))
                            .text_color(palette.text)
                            .text_center()
                            .on_mouse_down(MouseButton::Left, move |_, _, _| {
                                on_mic(SiteInfoAction::ToggleMicForHost(h_mic.clone()));
                            })
                            .child(if self.summary.mic_allowed {
                                "Mic: On"
                            } else {
                                "Mic: Ask"
                            }),
                    )
                    .child(
                        div()
                            .id("site-perm-cam")
                            .flex_1()
                            .py(px(5.0))
                            .rounded(px(6.0))
                            .bg(if self.summary.camera_allowed {
                                palette.selection
                            } else {
                                palette.surface
                            })
                            .text_size(px(11.0))
                            .text_color(palette.text)
                            .text_center()
                            .on_mouse_down(MouseButton::Left, move |_, _, _| {
                                on_cam(SiteInfoAction::ToggleCameraForHost(h_cam.clone()));
                            })
                            .child(if self.summary.camera_allowed {
                                "Cam: On"
                            } else {
                                "Cam: Ask"
                            }),
                    )
                    .child(
                        div()
                            .id("site-perm-notif")
                            .flex_1()
                            .py(px(5.0))
                            .rounded(px(6.0))
                            .bg(if self.summary.notifications_allowed {
                                palette.selection
                            } else {
                                palette.surface
                            })
                            .text_size(px(11.0))
                            .text_color(palette.text)
                            .text_center()
                            .on_mouse_down(MouseButton::Left, move |_, _, _| {
                                on_notif(SiteInfoAction::ToggleNotificationsForHost(
                                    h_notif.clone(),
                                ));
                            })
                            .child(if self.summary.notifications_allowed {
                                "Alerts: On"
                            } else {
                                "Alerts: Ask"
                            }),
                    ),
            )
    }
}

// ============================================================================
// 2. SavedItemsView (Ctrl+H History & Ctrl+Shift+O Bookmarks)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SavedItemsTab {
    History,
    Bookmarks,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SavedItemsAction {
    OpenInTab(String),
    OpenInSplitPane(String),
    DeleteBookmark(String),
    DeleteHistory(String),
    Close,
}

/// Tabbed History (`Ctrl+H`) & Bookmarks (`Ctrl+Shift+O`) surface with live search filter.
pub struct SavedItemsView {
    palette: ChromePalette,
    active_tab: SavedItemsTab,
    search_input: Entity<TextInput>,
    query: String,
    bookmarks: Vec<BookmarkEntry>,
    history: Vec<HistoryEntry>,
    on_action: Arc<dyn Fn(SavedItemsAction) + 'static>,
    _sub: Subscription,
}

impl SavedItemsView {
    pub fn new(
        palette: ChromePalette,
        active_tab: SavedItemsTab,
        bookmarks: Vec<BookmarkEntry>,
        history: Vec<HistoryEntry>,
        on_action: Arc<dyn Fn(SavedItemsAction) + 'static>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search_input =
            cx.new(|cx| TextInput::new("Filter bookmarks or history...", palette, 12.5, cx));
        let focus = search_input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);

        let sub = cx.subscribe(&search_input, |this: &mut Self, _, ev: &TextInputEvent, cx| {
            match ev {
                TextInputEvent::Changed(q) => {
                    this.query = q.to_ascii_lowercase();
                    cx.notify();
                }
                TextInputEvent::Escape => (this.on_action)(SavedItemsAction::Close),
                _ => {}
            }
        });

        Self {
            palette,
            active_tab,
            search_input,
            query: String::new(),
            bookmarks,
            history,
            on_action,
            _sub: sub,
        }
    }
}

impl Render for SavedItemsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.palette;
        let active_tab = self.active_tab;
        let on_close = Arc::clone(&self.on_action);

        let items: Vec<(String, String)> = match active_tab {
            SavedItemsTab::Bookmarks => self
                .bookmarks
                .iter()
                .filter(|b| {
                    self.query.is_empty()
                        || b.title.to_ascii_lowercase().contains(&self.query)
                        || b.url.to_ascii_lowercase().contains(&self.query)
                })
                .take(24)
                .map(|b| (b.title.clone(), b.url.clone()))
                .collect(),
            SavedItemsTab::History => self
                .history
                .iter()
                .filter(|h| {
                    self.query.is_empty()
                        || h.title.to_ascii_lowercase().contains(&self.query)
                        || h.url.to_ascii_lowercase().contains(&self.query)
                })
                .take(24)
                .map(|h| (h.title.clone(), h.url.clone()))
                .collect(),
        };

        let rows: Vec<AnyElement> = items
            .into_iter()
            .enumerate()
            .map(|(idx, (title, url))| {
                let url_open = url.clone();
                let url_split = url.clone();
                let url_del = url.clone();
                let on_open = Arc::clone(&self.on_action);
                let on_split = Arc::clone(&self.on_action);
                let on_del = Arc::clone(&self.on_action);
                div()
                    .id(("saved-row", idx))
                    .flex()
                    .items_center()
                    .justify_between()
                    .w_full()
                    .px(px(10.0))
                    .py(px(6.0))
                    .gap(px(8.0))
                    .rounded(px(7.0))
                    .bg(palette.surface)
                    .hover(move |s| s.bg(palette.hover))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .overflow_hidden()
                            .on_mouse_down(MouseButton::Left, move |_, _, _| {
                                on_open(SavedItemsAction::OpenInTab(url_open.clone()));
                            })
                            .child(
                                div()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_size(px(12.0))
                                    .text_color(palette.text)
                                    .child(SharedString::from(title)),
                            )
                            .child(
                                div()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_size(px(10.5))
                                    .text_color(palette.muted)
                                    .child(SharedString::from(url)),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .id(("saved-split", idx))
                                    .px(px(7.0))
                                    .py(px(3.0))
                                    .rounded(px(5.0))
                                    .bg(palette.surface_raised)
                                    .text_size(px(10.5))
                                    .text_color(palette.accent)
                                    .on_mouse_down(MouseButton::Left, move |_, _, _| {
                                        on_split(SavedItemsAction::OpenInSplitPane(
                                            url_split.clone(),
                                        ));
                                    })
                                    .child("Split"),
                            )
                            .child(
                                div()
                                    .id(("saved-del", idx))
                                    .px(px(7.0))
                                    .py(px(3.0))
                                    .rounded(px(5.0))
                                    .bg(palette.surface_raised)
                                    .text_size(px(10.5))
                                    .text_color(palette.negative)
                                    .on_mouse_down(MouseButton::Left, move |_, _, _| {
                                        if active_tab == SavedItemsTab::Bookmarks {
                                            on_del(SavedItemsAction::DeleteBookmark(
                                                url_del.clone(),
                                            ));
                                        } else {
                                            on_del(SavedItemsAction::DeleteHistory(
                                                url_del.clone(),
                                            ));
                                        }
                                    })
                                    .child("×"),
                            ),
                    )
                    .into_any_element()
            })
            .collect();

        div()
            .id("misha-saved-items")
            .flex()
            .flex_col()
            .size_full()
            .p(px(12.0))
            .gap(px(8.0))
            .bg(palette.chrome)
            .border_1()
            .border_color(palette.accent)
            .rounded(px(12.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .id("saved-tab-history")
                                    .px(px(10.0))
                                    .py(px(4.0))
                                    .rounded(px(6.0))
                                    .bg(if active_tab == SavedItemsTab::History {
                                        palette.selection
                                    } else {
                                        palette.surface
                                    })
                                    .text_size(px(12.0))
                                    .text_color(palette.text)
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            this.active_tab = SavedItemsTab::History;
                                            cx.notify();
                                        }),
                                    )
                                    .child("History"),
                            )
                            .child(
                                div()
                                    .id("saved-tab-bookmarks")
                                    .px(px(10.0))
                                    .py(px(4.0))
                                    .rounded(px(6.0))
                                    .bg(if active_tab == SavedItemsTab::Bookmarks {
                                        palette.selection
                                    } else {
                                        palette.surface
                                    })
                                    .text_size(px(12.0))
                                    .text_color(palette.text)
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            this.active_tab = SavedItemsTab::Bookmarks;
                                            cx.notify();
                                        }),
                                    )
                                    .child("Bookmarks"),
                            ),
                    )
                    .child(
                        div()
                            .id("saved-close")
                            .px(px(6.0))
                            .text_size(px(13.0))
                            .text_color(palette.muted)
                            .on_mouse_down(MouseButton::Left, move |_, _, _| {
                                on_close(SavedItemsAction::Close);
                            })
                            .child("×"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .w_full()
                    .h(px(32.0))
                    .px(px(10.0))
                    .rounded(px(8.0))
                    .bg(palette.field)
                    .border_1()
                    .border_color(palette.border)
                    .child(self.search_input.clone()),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .gap(px(4.0))
                    .overflow_hidden()
                    .children(rows),
            )
    }
}

// ============================================================================
// 3. SessionManagerView (Named Sessions + Multi-View Layout)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionManagerAction {
    SaveCurrentSession(String),
    RestoreSession(String),
    DeleteSession(String),
    Close,
}

/// Named session manager saving/restoring tabs and Multi-View layout via `misha-state`.
pub struct SessionManagerView {
    palette: ChromePalette,
    name_input: Entity<TextInput>,
    sessions: Vec<SavedSessionEntry>,
    on_action: Arc<dyn Fn(SessionManagerAction) + 'static>,
    _sub: Subscription,
}

impl SessionManagerView {
    pub fn new(
        palette: ChromePalette,
        sessions: Vec<SavedSessionEntry>,
        on_action: Arc<dyn Fn(SessionManagerAction) + 'static>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let name_input =
            cx.new(|cx| TextInput::new("Session name (e.g. Work, Research)...", palette, 12.0, cx));
        let focus = name_input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);

        let sub = cx.subscribe(&name_input, |this: &mut Self, _, ev: &TextInputEvent, _| {
            match ev {
                TextInputEvent::Submit(name) if !name.trim().is_empty() => {
                    (this.on_action)(SessionManagerAction::SaveCurrentSession(
                        name.trim().to_owned(),
                    ));
                }
                TextInputEvent::Escape => (this.on_action)(SessionManagerAction::Close),
                _ => {}
            }
        });

        Self {
            palette,
            name_input,
            sessions,
            on_action,
            _sub: sub,
        }
    }
}

impl Render for SessionManagerView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.palette;
        let current_name = self.name_input.read(cx).text().trim().to_owned();
        let on_save = Arc::clone(&self.on_action);
        let on_close = Arc::clone(&self.on_action);

        let rows: Vec<AnyElement> = self
            .sessions
            .iter()
            .enumerate()
            .map(|(idx, sess)| {
                let name_restore = sess.name.clone();
                let name_del = sess.name.clone();
                let on_restore = Arc::clone(&self.on_action);
                let on_del = Arc::clone(&self.on_action);
                div()
                    .id(("sess-row", idx))
                    .flex()
                    .items_center()
                    .justify_between()
                    .w_full()
                    .px(px(10.0))
                    .py(px(8.0))
                    .rounded(px(8.0))
                    .bg(palette.surface)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(palette.text)
                                    .child(SharedString::from(sess.name.clone())),
                            )
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(palette.muted)
                                    .child(SharedString::from(format!(
                                        "{} tabs",
                                        sess.tabs.len()
                                    ))),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .id(("sess-restore", idx))
                                    .px(px(8.0))
                                    .py(px(4.0))
                                    .rounded(px(6.0))
                                    .bg(palette.accent)
                                    .text_size(px(11.0))
                                    .text_color(palette.accent_text)
                                    .on_mouse_down(MouseButton::Left, move |_, _, _| {
                                        on_restore(SessionManagerAction::RestoreSession(
                                            name_restore.clone(),
                                        ));
                                    })
                                    .child("Restore"),
                            )
                            .child(
                                div()
                                    .id(("sess-del", idx))
                                    .px(px(8.0))
                                    .py(px(4.0))
                                    .rounded(px(6.0))
                                    .bg(palette.surface_raised)
                                    .text_size(px(11.0))
                                    .text_color(palette.negative)
                                    .on_mouse_down(MouseButton::Left, move |_, _, _| {
                                        on_del(SessionManagerAction::DeleteSession(
                                            name_del.clone(),
                                        ));
                                    })
                                    .child("Delete"),
                            ),
                    )
                    .into_any_element()
            })
            .collect();

        div()
            .id("misha-session-manager")
            .flex()
            .flex_col()
            .size_full()
            .p(px(12.0))
            .gap(px(10.0))
            .bg(palette.chrome)
            .border_1()
            .border_color(palette.accent)
            .rounded(px(12.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(14.0))
                            .text_color(palette.text)
                            .child("Session Manager"),
                    )
                    .child(
                        div()
                            .id("sess-close")
                            .px(px(6.0))
                            .text_size(px(13.0))
                            .text_color(palette.muted)
                            .on_mouse_down(MouseButton::Left, move |_, _, _| {
                                on_close(SessionManagerAction::Close);
                            })
                            .child("×"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .flex_1()
                            .h(px(32.0))
                            .px(px(10.0))
                            .rounded(px(8.0))
                            .bg(palette.field)
                            .border_1()
                            .border_color(palette.border)
                            .child(self.name_input.clone()),
                    )
                    .child(
                        div()
                            .id("sess-save-btn")
                            .px(px(12.0))
                            .py(px(6.0))
                            .rounded(px(8.0))
                            .bg(palette.accent)
                            .text_size(px(11.5))
                            .text_color(palette.accent_text)
                            .on_mouse_down(MouseButton::Left, move |_, _, _| {
                                if !current_name.is_empty() {
                                    on_save(SessionManagerAction::SaveCurrentSession(
                                        current_name.clone(),
                                    ));
                                }
                            })
                            .child("Save"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .gap(px(6.0))
                    .overflow_hidden()
                    .children(rows),
            )
    }
}

// ============================================================================
// 4. VoiceAudioSettingsView (Per-Host Audio & Microphone Policies)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VoiceAudioAction {
    ToggleHostMuted(String),
    ToggleHostMicrophone(String),
    Close,
}

/// Per-host audio output & microphone policy view backed by `misha-policy` / `misha-state`.
pub struct VoiceAudioSettingsView {
    palette: ChromePalette,
    active_host: String,
    is_muted: bool,
    mic_allowed: bool,
    on_action: Arc<dyn Fn(VoiceAudioAction) + 'static>,
}

impl VoiceAudioSettingsView {
    pub fn new(
        palette: ChromePalette,
        active_host: impl Into<String>,
        is_muted: bool,
        mic_allowed: bool,
        on_action: Arc<dyn Fn(VoiceAudioAction) + 'static>,
    ) -> Self {
        Self {
            palette,
            active_host: active_host.into(),
            is_muted,
            mic_allowed,
            on_action,
        }
    }
}

impl Render for VoiceAudioSettingsView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.palette;
        let host_mute = self.active_host.clone();
        let host_mic = self.active_host.clone();
        let on_mute = Arc::clone(&self.on_action);
        let on_mic = Arc::clone(&self.on_action);
        let on_close = Arc::clone(&self.on_action);

        div()
            .id("misha-voice-audio-settings")
            .flex()
            .flex_col()
            .size_full()
            .p(px(12.0))
            .gap(px(10.0))
            .bg(palette.chrome)
            .border_1()
            .border_color(palette.accent)
            .rounded(px(12.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(14.0))
                            .text_color(palette.text)
                            .child("Voice & Audio Settings"),
                    )
                    .child(
                        div()
                            .id("va-close")
                            .px(px(6.0))
                            .text_size(px(13.0))
                            .text_color(palette.muted)
                            .on_mouse_down(MouseButton::Left, move |_, _, _| {
                                on_close(VoiceAudioAction::Close);
                            })
                            .child("×"),
                    ),
            )
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(palette.muted)
                    .child(SharedString::from(format!(
                        "Active site: {}",
                        if self.active_host.is_empty() {
                            "(none)"
                        } else {
                            &self.active_host
                        }
                    ))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .p(px(10.0))
                    .rounded(px(8.0))
                    .bg(palette.surface)
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(palette.text)
                            .child("Site Audio Output"),
                    )
                    .child(
                        div()
                            .id("va-toggle-mute")
                            .px(px(10.0))
                            .py(px(4.0))
                            .rounded(px(6.0))
                            .bg(palette.selection)
                            .text_size(px(11.0))
                            .text_color(if self.is_muted {
                                palette.negative
                            } else {
                                palette.positive
                            })
                            .on_mouse_down(MouseButton::Left, move |_, _, _| {
                                on_mute(VoiceAudioAction::ToggleHostMuted(host_mute.clone()));
                            })
                            .child(if self.is_muted { "Muted" } else { "Allowed" }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .p(px(10.0))
                    .rounded(px(8.0))
                    .bg(palette.surface)
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(palette.text)
                            .child("Microphone Access"),
                    )
                    .child(
                        div()
                            .id("va-toggle-mic")
                            .px(px(10.0))
                            .py(px(4.0))
                            .rounded(px(6.0))
                            .bg(palette.selection)
                            .text_size(px(11.0))
                            .text_color(if self.mic_allowed {
                                palette.positive
                            } else {
                                palette.secondary_text
                            })
                            .on_mouse_down(MouseButton::Left, move |_, _, _| {
                                on_mic(VoiceAudioAction::ToggleHostMicrophone(host_mic.clone()));
                            })
                            .child(if self.mic_allowed {
                                "Allowed"
                            } else {
                                "Ask / Block"
                            }),
                    ),
            )
    }
}

// ============================================================================
// 5. PermissionPromptQueue (Strict FIFO + Tab-Close Cleanup)
// ============================================================================

/// Single queued WebView2 permission request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueuedPermissionPrompt {
    pub prompt_id: u64,
    pub tab_id: i32,
    pub origin: String,
    pub kind: PermissionKind,
}

/// User decision for the active permission prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionPromptDecision {
    Allow,
    AllowOnce,
    Block,
}

/// Strict FIFO queue for concurrent WebView2 permission requests across Multi-View panes.
#[derive(Debug, Default)]
pub struct PermissionPromptQueue {
    next_id: u64,
    queue: VecDeque<QueuedPermissionPrompt>,
}

impl PermissionPromptQueue {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            next_id: 1,
            queue: VecDeque::new(),
        }
    }

    /// Enqueues a permission request and returns its assigned `prompt_id`.
    pub fn enqueue(&mut self, tab_id: i32, origin: impl Into<String>, kind: PermissionKind) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.queue.push_back(QueuedPermissionPrompt {
            prompt_id: id,
            tab_id,
            origin: origin.into(),
            kind,
        });
        id
    }

    /// Returns the front (currently active) prompt, if any.
    #[must_use]
    pub fn current(&self) -> Option<&QueuedPermissionPrompt> {
        self.queue.front()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.queue.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    /// Resolves and removes the front prompt (if its `prompt_id` matches).
    pub fn resolve_front(&mut self, prompt_id: u64) -> Option<QueuedPermissionPrompt> {
        if self.queue.front().is_some_and(|p| p.prompt_id == prompt_id) {
            self.queue.pop_front()
        } else {
            None
        }
    }

    /// Removes all queued prompts belonging to `tab_id` when a tab or pane closes.
    /// Returns `true` if the front (currently displayed) prompt was cancelled.
    pub fn cancel_for_tab(&mut self, tab_id: i32) -> bool {
        let front_cancelled = self.queue.front().is_some_and(|p| p.tab_id == tab_id);
        self.queue.retain(|p| p.tab_id != tab_id);
        front_cancelled
    }
}

/// Activating `WindowKind::PopUp` rendering the front item of [`PermissionPromptQueue`].
pub struct PermissionPromptView {
    palette: ChromePalette,
    prompt: QueuedPermissionPrompt,
    queued_count: usize,
    on_decision: Arc<dyn Fn(u64, PermissionPromptDecision) + 'static>,
}

impl PermissionPromptView {
    pub fn new(
        palette: ChromePalette,
        prompt: QueuedPermissionPrompt,
        queued_count: usize,
        on_decision: Arc<dyn Fn(u64, PermissionPromptDecision) + 'static>,
    ) -> Self {
        Self {
            palette,
            prompt,
            queued_count,
            on_decision,
        }
    }
}

impl Render for PermissionPromptView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.palette;
        let id = self.prompt.prompt_id;
        let on_allow = Arc::clone(&self.on_decision);
        let on_once = Arc::clone(&self.on_decision);
        let on_block = Arc::clone(&self.on_decision);

        let kind_label = format!("{:?}", self.prompt.kind);
        let queue_badge = if self.queued_count > 1 {
            format!("1 of {}", self.queued_count)
        } else {
            String::new()
        };

        div()
            .id("misha-permission-prompt")
            .flex()
            .flex_col()
            .size_full()
            .p(px(12.0))
            .gap(px(8.0))
            .bg(palette.chrome)
            .border_1()
            .border_color(palette.accent)
            .rounded(px(12.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(palette.text)
                            .child(SharedString::from(format!(
                                "{} wants to use {kind_label}",
                                self.prompt.origin
                            ))),
                    )
                    .when(!queue_badge.is_empty(), |el| {
                        el.child(
                            div()
                                .px(px(6.0))
                                .py(px(1.0))
                                .rounded(px(4.0))
                                .bg(palette.surface_raised)
                                .text_size(px(10.0))
                                .text_color(palette.accent)
                                .child(SharedString::from(queue_badge)),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .id("perm-allow")
                            .px(px(10.0))
                            .py(px(5.0))
                            .rounded(px(6.0))
                            .bg(palette.accent)
                            .text_size(px(11.5))
                            .text_color(palette.accent_text)
                            .on_mouse_down(MouseButton::Left, move |_, _, _| {
                                on_allow(id, PermissionPromptDecision::Allow);
                            })
                            .child("Allow"),
                    )
                    .child(
                        div()
                            .id("perm-once")
                            .px(px(10.0))
                            .py(px(5.0))
                            .rounded(px(6.0))
                            .bg(palette.surface_raised)
                            .text_size(px(11.5))
                            .text_color(palette.text)
                            .on_mouse_down(MouseButton::Left, move |_, _, _| {
                                on_once(id, PermissionPromptDecision::AllowOnce);
                            })
                            .child("Allow Once"),
                    )
                    .child(
                        div()
                            .id("perm-block")
                            .px(px(10.0))
                            .py(px(5.0))
                            .rounded(px(6.0))
                            .bg(palette.surface)
                            .text_size(px(11.5))
                            .text_color(palette.negative)
                            .on_mouse_down(MouseButton::Left, move |_, _, _| {
                                on_block(id, PermissionPromptDecision::Block);
                            })
                            .child("Block"),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permission_queue_is_strict_fifo_and_advances_on_tab_close() {
        let mut q = PermissionPromptQueue::new();
        let p1 = q.enqueue(10, "https://a.example", PermissionKind::Microphone);
        let p2 = q.enqueue(20, "https://b.example", PermissionKind::Camera);
        assert_eq!(q.len(), 2);
        assert_eq!(q.current().map(|p| p.prompt_id), Some(p1));

        // Closing tab 10 cancels p1 and advances cleanly to p2.
        assert!(q.cancel_for_tab(10));
        assert_eq!(q.len(), 1);
        assert_eq!(q.current().map(|p| p.prompt_id), Some(p2));

        // Resolving p2 empties the queue.
        assert!(q.resolve_front(p2).is_some());
        assert!(q.is_empty());
    }
}
