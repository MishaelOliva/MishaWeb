//! Downloads Toast (`WindowKind::PopUp`, non-activating, hover-paused 5 s auto-hide)
//! and Downloads Manager (`Ctrl+J`) with high-risk executable warning & confirmation.

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, Context, Entity, Focusable, IntoElement, MouseButton, Render, SharedString,
    Subscription, Window, div, prelude::*, px,
};
use misha_policy::is_high_risk_download_extension;
use misha_ui_theme::ChromePalette;
use misha_webview::DownloadState;

use crate::text_input::{TextInput, TextInputEvent};

/// Auto-hide duration (`5000 ms`) for a completed download toast when pointer is not hovering.
pub const DOWNLOAD_TOAST_AUTOHIDE_MS: u64 = 5_000;

/// Single tracked download entry displayed in the toast and Downloads Manager.
#[derive(Debug, Clone, PartialEq)]
pub struct DownloadItem {
    pub id: u64,
    pub file_name: String,
    pub file_path: String,
    pub source_url: String,
    pub state: DownloadState,
    pub bytes_received: u64,
    pub total_bytes: Option<u64>,
    pub bytes_per_sec: f64,
    pub eta_seconds: Option<u64>,
    pub is_high_risk: bool,
    pub high_risk_confirmed: bool,
}

impl DownloadItem {
    /// Creates a new download item, automatically classifying high-risk executables via `misha-policy`.
    #[must_use]
    pub fn new(
        id: u64,
        file_name: impl Into<String>,
        file_path: impl Into<String>,
        source_url: impl Into<String>,
        state: DownloadState,
    ) -> Self {
        let name = file_name.into();
        let path = file_path.into();
        let high_risk = is_high_risk_download_extension(Some(&name))
            || is_high_risk_download_extension(Some(&path));
        Self {
            id,
            file_name: name,
            file_path: path,
            source_url: source_url.into(),
            state,
            bytes_received: 0,
            total_bytes: None,
            bytes_per_sec: 0.0,
            eta_seconds: None,
            is_high_risk: high_risk,
            high_risk_confirmed: false,
        }
    }

    #[must_use]
    pub fn progress_fraction(&self) -> f32 {
        match self.total_bytes {
            Some(total) if total > 0 => (self.bytes_received as f32 / total as f32).clamp(0.0, 1.0),
            _ => {
                if self.state == DownloadState::Completed {
                    1.0
                } else {
                    0.0
                }
            }
        }
    }

    #[must_use]
    pub fn formatted_speed(&self) -> String {
        format_speed(self.bytes_per_sec)
    }

    #[must_use]
    pub fn formatted_eta(&self) -> String {
        match self.eta_seconds {
            Some(secs) if secs >= 3600 => format!("{}h {}m left", secs / 3600, (secs % 3600) / 60),
            Some(secs) if secs >= 60 => format!("{}m {}s left", secs / 60, secs % 60),
            Some(secs) => format!("{secs}s left"),
            None => String::new(),
        }
    }
}

/// Formats bytes/sec into `B/s`, `KB/s`, or `MB/s`.
#[must_use]
pub fn format_speed(bytes_per_sec: f64) -> String {
    if bytes_per_sec >= 1_048_576.0 {
        format!("{:.1} MB/s", bytes_per_sec / 1_048_576.0)
    } else if bytes_per_sec >= 1_024.0 {
        format!("{:.0} KB/s", bytes_per_sec / 1_024.0)
    } else if bytes_per_sec > 0.0 {
        format!("{:.0} B/s", bytes_per_sec)
    } else {
        "0 KB/s".to_owned()
    }
}

/// Hover-pausable countdown state for auto-hiding the completed download toast after 5000 ms.
#[derive(Debug, Clone)]
pub struct ToastAutoHideTimer {
    remaining: Duration,
    last_tick: Option<Instant>,
    paused_by_hover: bool,
    armed: bool,
}

impl Default for ToastAutoHideTimer {
    fn default() -> Self {
        Self::new(Duration::from_millis(DOWNLOAD_TOAST_AUTOHIDE_MS))
    }
}

impl ToastAutoHideTimer {
    #[must_use]
    pub const fn new(duration: Duration) -> Self {
        Self {
            remaining: duration,
            last_tick: None,
            paused_by_hover: false,
            armed: false,
        }
    }

    /// Arms or resets the 5000 ms countdown at `now`.
    pub fn arm(&mut self, now: Instant) {
        self.remaining = Duration::from_millis(DOWNLOAD_TOAST_AUTOHIDE_MS);
        self.last_tick = Some(now);
        self.armed = true;
    }

    pub fn set_hovered(&mut self, hovered: bool, now: Instant) {
        if self.paused_by_hover == hovered {
            return;
        }
        if !self.paused_by_hover && self.armed {
            self.advance_remaining(now);
        }
        self.paused_by_hover = hovered;
        self.last_tick = Some(now);
    }

    #[must_use]
    pub const fn is_hovered(&self) -> bool {
        self.paused_by_hover
    }

    /// Advances the timer to `now` and returns `true` when the toast should auto-hide.
    pub fn should_hide(&mut self, now: Instant) -> bool {
        if !self.armed || self.paused_by_hover {
            self.last_tick = Some(now);
            return false;
        }
        self.advance_remaining(now);
        self.remaining.is_zero()
    }

    fn advance_remaining(&mut self, now: Instant) {
        if let Some(prev) = self.last_tick {
            let elapsed = now.saturating_duration_since(prev);
            self.remaining = self.remaining.saturating_sub(elapsed);
        }
        self.last_tick = Some(now);
    }
}

/// User actions emitted by [`DownloadToastView`] and [`DownloadsManagerView`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DownloadUiAction {
    OpenFile(u64),
    ShowInFolder(u64),
    Cancel(u64),
    Retry(u64),
    ConfirmHighRisk(u64),
    DismissHighRisk(u64),
    ClearCompleted,
    OpenDownloadsFolder,
    HoverChanged(bool),
    Close,
}

/// Non-activating `WindowKind::PopUp` toast anchored under the toolbar Downloads button.
pub struct DownloadToastView {
    palette: ChromePalette,
    item: DownloadItem,
    on_action: Arc<dyn Fn(DownloadUiAction) + 'static>,
}

impl DownloadToastView {
    pub fn new(
        palette: ChromePalette,
        item: DownloadItem,
        on_action: Arc<dyn Fn(DownloadUiAction) + 'static>,
    ) -> Self {
        Self {
            palette,
            item,
            on_action,
        }
    }

    pub fn update_item(&mut self, item: DownloadItem, cx: &mut Context<Self>) {
        self.item = item;
        cx.notify();
    }
}

impl Render for DownloadToastView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.palette;
        let item = &self.item;
        let id = item.id;
        let on_hover = Arc::clone(&self.on_action);
        let on_open = Arc::clone(&self.on_action);
        let on_folder = Arc::clone(&self.on_action);
        let on_cancel = Arc::clone(&self.on_action);
        let on_retry = Arc::clone(&self.on_action);
        let on_confirm = Arc::clone(&self.on_action);
        let on_dismiss = Arc::clone(&self.on_action);
        let on_close = Arc::clone(&self.on_action);

        let needs_risk_confirm = item.is_high_risk && !item.high_risk_confirmed;
        let progress_pct = (item.progress_fraction() * 100.0).round();
        let subtitle = match item.state {
            DownloadState::InProgress => {
                let eta = item.formatted_eta();
                if eta.is_empty() {
                    format!("{} • {:.0}%", item.formatted_speed(), progress_pct)
                } else {
                    format!("{} • {eta}", item.formatted_speed())
                }
            }
            DownloadState::Completed => "Download complete".to_owned(),
            DownloadState::Paused => "Paused".to_owned(),
            DownloadState::Interrupted => "Download interrupted".to_owned(),
        };

        div()
            .id("misha-download-toast")
            .flex()
            .flex_col()
            .size_full()
            .p(px(12.0))
            .gap(px(8.0))
            .bg(palette.chrome)
            .border_1()
            .border_color(if needs_risk_confirm {
                palette.negative
            } else {
                palette.accent
            })
            .rounded(px(12.0))
            .on_hover(move |hovered, _, _| {
                on_hover(DownloadUiAction::HoverChanged(*hovered));
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex_1()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_size(px(12.5))
                            .text_color(palette.text)
                            .child(SharedString::from(item.file_name.clone())),
                    )
                    .child(
                        div()
                            .id("dl-toast-close")
                            .px(px(6.0))
                            .text_size(px(12.0))
                            .text_color(palette.muted)
                            .hover(move |s| s.text_color(palette.text))
                            .on_mouse_down(MouseButton::Left, move |_, _, _| {
                                on_close(DownloadUiAction::Close);
                            })
                            .child("×"),
                    ),
            )
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(if needs_risk_confirm {
                        palette.negative
                    } else {
                        palette.secondary_text
                    })
                    .child(SharedString::from(if needs_risk_confirm {
                        "High-risk executable — confirm before opening".to_owned()
                    } else {
                        subtitle
                    })),
            )
            // Progress bar
            .child(
                div()
                    .w_full()
                    .h(px(4.0))
                    .rounded(px(2.0))
                    .bg(palette.surface)
                    .child(
                        div()
                            .w(gpui::relative(item.progress_fraction()))
                            .h_full()
                            .rounded(px(2.0))
                            .bg(if needs_risk_confirm {
                                palette.negative
                            } else if item.state == DownloadState::Completed {
                                palette.positive
                            } else {
                                palette.accent
                            }),
                    ),
            )
            // Action buttons
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .when(needs_risk_confirm, |el| {
                        el.child(
                            div()
                                .id("dl-keep-risk")
                                .px(px(10.0))
                                .py(px(4.0))
                                .rounded(px(6.0))
                                .bg(palette.negative)
                                .text_size(px(11.0))
                                .text_color(palette.accent_text)
                                .on_mouse_down(MouseButton::Left, move |_, _, _| {
                                    on_confirm(DownloadUiAction::ConfirmHighRisk(id));
                                })
                                .child("Keep Anyway"),
                        )
                        .child(
                            div()
                                .id("dl-discard-risk")
                                .px(px(10.0))
                                .py(px(4.0))
                                .rounded(px(6.0))
                                .bg(palette.surface_raised)
                                .text_size(px(11.0))
                                .text_color(palette.text)
                                .on_mouse_down(MouseButton::Left, move |_, _, _| {
                                    on_dismiss(DownloadUiAction::DismissHighRisk(id));
                                })
                                .child("Discard"),
                        )
                    })
                    .when(!needs_risk_confirm && item.state == DownloadState::Completed, |el| {
                        el.child(
                            div()
                                .id("dl-open")
                                .px(px(10.0))
                                .py(px(4.0))
                                .rounded(px(6.0))
                                .bg(palette.accent)
                                .text_size(px(11.0))
                                .text_color(palette.accent_text)
                                .on_mouse_down(MouseButton::Left, move |_, _, _| {
                                    on_open(DownloadUiAction::OpenFile(id));
                                })
                                .child("Open File"),
                        )
                        .child(
                            div()
                                .id("dl-folder")
                                .px(px(10.0))
                                .py(px(4.0))
                                .rounded(px(6.0))
                                .bg(palette.surface_raised)
                                .text_size(px(11.0))
                                .text_color(palette.text)
                                .on_mouse_down(MouseButton::Left, move |_, _, _| {
                                    on_folder(DownloadUiAction::ShowInFolder(id));
                                })
                                .child("Show in Folder"),
                        )
                    })
                    .when(!needs_risk_confirm && item.state == DownloadState::InProgress, |el| {
                        el.child(
                            div()
                                .id("dl-cancel")
                                .px(px(10.0))
                                .py(px(4.0))
                                .rounded(px(6.0))
                                .bg(palette.surface_raised)
                                .text_size(px(11.0))
                                .text_color(palette.text)
                                .on_mouse_down(MouseButton::Left, move |_, _, _| {
                                    on_cancel(DownloadUiAction::Cancel(id));
                                })
                                .child("Cancel"),
                        )
                    })
                    .when(!needs_risk_confirm && item.state == DownloadState::Interrupted, |el| {
                        el.child(
                            div()
                                .id("dl-retry")
                                .px(px(10.0))
                                .py(px(4.0))
                                .rounded(px(6.0))
                                .bg(palette.accent)
                                .text_size(px(11.0))
                                .text_color(palette.accent_text)
                                .on_mouse_down(MouseButton::Left, move |_, _, _| {
                                    on_retry(DownloadUiAction::Retry(id));
                                })
                                .child("Retry"),
                        )
                    }),
            )
    }
}

/// Full searchable Downloads Manager (`Ctrl+J`).
pub struct DownloadsManagerView {
    palette: ChromePalette,
    search_input: Entity<TextInput>,
    query: String,
    items: Vec<DownloadItem>,
    on_action: Arc<dyn Fn(DownloadUiAction) + 'static>,
    _sub: Subscription,
}

impl DownloadsManagerView {
    pub fn new(
        palette: ChromePalette,
        items: Vec<DownloadItem>,
        on_action: Arc<dyn Fn(DownloadUiAction) + 'static>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search_input = cx.new(|cx| TextInput::new("Search downloads...", palette, 12.5, cx));
        let focus = search_input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);

        let sub = cx.subscribe(&search_input, |this: &mut Self, _, ev: &TextInputEvent, cx| {
            match ev {
                TextInputEvent::Changed(q) => {
                    this.query = q.to_ascii_lowercase();
                    cx.notify();
                }
                TextInputEvent::Escape => (this.on_action)(DownloadUiAction::Close),
                _ => {}
            }
        });

        Self {
            palette,
            search_input,
            query: String::new(),
            items,
            on_action,
            _sub: sub,
        }
    }

    pub fn set_items(&mut self, items: Vec<DownloadItem>, cx: &mut Context<Self>) {
        self.items = items;
        cx.notify();
    }
}

impl Render for DownloadsManagerView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.palette;
        let on_clear = Arc::clone(&self.on_action);
        let on_dir = Arc::clone(&self.on_action);
        let on_close = Arc::clone(&self.on_action);

        let rows: Vec<AnyElement> = self
            .items
            .iter()
            .filter(|i| {
                self.query.is_empty()
                    || i.file_name.to_ascii_lowercase().contains(&self.query)
                    || i.source_url.to_ascii_lowercase().contains(&self.query)
            })
            .enumerate()
            .map(|(idx, item)| {
                let id = item.id;
                let on_open = Arc::clone(&self.on_action);
                let on_folder = Arc::clone(&self.on_action);
                let on_confirm = Arc::clone(&self.on_action);
                let needs_confirm = item.is_high_risk && !item.high_risk_confirmed;
                div()
                    .id(("dl-mgr-row", idx))
                    .flex()
                    .items_center()
                    .justify_between()
                    .w_full()
                    .p(px(10.0))
                    .gap(px(8.0))
                    .rounded(px(8.0))
                    .bg(palette.surface)
                    .border_1()
                    .border_color(if needs_confirm {
                        palette.negative
                    } else {
                        palette.surface_raised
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
                                    .child(SharedString::from(item.file_name.clone())),
                            )
                            .child(
                                div()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_size(px(10.5))
                                    .text_color(if needs_confirm {
                                        palette.negative
                                    } else {
                                        palette.muted
                                    })
                                    .child(SharedString::from(if needs_confirm {
                                        "Blocked high-risk executable — confirmation required"
                                            .to_owned()
                                    } else {
                                        item.source_url.clone()
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .when(needs_confirm, |el| {
                                el.child(
                                    div()
                                        .id(("dl-mgr-confirm", idx))
                                        .px(px(8.0))
                                        .py(px(4.0))
                                        .rounded(px(6.0))
                                        .bg(palette.negative)
                                        .text_size(px(11.0))
                                        .text_color(palette.accent_text)
                                        .on_mouse_down(MouseButton::Left, move |_, _, _| {
                                            on_confirm(DownloadUiAction::ConfirmHighRisk(id));
                                        })
                                        .child("Allow"),
                                )
                            })
                            .when(!needs_confirm, |el| {
                                el.child(
                                    div()
                                        .id(("dl-mgr-open", idx))
                                        .px(px(8.0))
                                        .py(px(4.0))
                                        .rounded(px(6.0))
                                        .bg(palette.surface_raised)
                                        .text_size(px(11.0))
                                        .text_color(palette.text)
                                        .on_mouse_down(MouseButton::Left, move |_, _, _| {
                                            on_open(DownloadUiAction::OpenFile(id));
                                        })
                                        .child("Open"),
                                )
                                .child(
                                    div()
                                        .id(("dl-mgr-dir", idx))
                                        .px(px(8.0))
                                        .py(px(4.0))
                                        .rounded(px(6.0))
                                        .bg(palette.surface_raised)
                                        .text_size(px(11.0))
                                        .text_color(palette.secondary_text)
                                        .on_mouse_down(MouseButton::Left, move |_, _, _| {
                                            on_folder(DownloadUiAction::ShowInFolder(id));
                                        })
                                        .child("Folder"),
                                )
                            }),
                    )
                    .into_any_element()
            })
            .collect();

        div()
            .id("misha-downloads-manager")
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
                            .text_size(px(14.5))
                            .text_color(palette.text)
                            .child("Downloads"),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .id("dl-mgr-open-folder")
                                    .px(px(8.0))
                                    .py(px(4.0))
                                    .rounded(px(6.0))
                                    .bg(palette.surface)
                                    .text_size(px(11.0))
                                    .text_color(palette.secondary_text)
                                    .hover(move |s| s.bg(palette.hover).text_color(palette.text))
                                    .on_mouse_down(MouseButton::Left, move |_, _, _| {
                                        on_dir(DownloadUiAction::OpenDownloadsFolder);
                                    })
                                    .child("Open Folder"),
                            )
                            .child(
                                div()
                                    .id("dl-mgr-clear")
                                    .px(px(8.0))
                                    .py(px(4.0))
                                    .rounded(px(6.0))
                                    .bg(palette.surface)
                                    .text_size(px(11.0))
                                    .text_color(palette.secondary_text)
                                    .hover(move |s| s.bg(palette.hover).text_color(palette.text))
                                    .on_mouse_down(MouseButton::Left, move |_, _, _| {
                                        on_clear(DownloadUiAction::ClearCompleted);
                                    })
                                    .child("Clear Completed"),
                            )
                            .child(
                                div()
                                    .id("dl-mgr-close")
                                    .px(px(6.0))
                                    .text_size(px(13.0))
                                    .text_color(palette.muted)
                                    .hover(move |s| s.text_color(palette.text))
                                    .on_mouse_down(MouseButton::Left, move |_, _, _| {
                                        on_close(DownloadUiAction::Close);
                                    })
                                    .child("×"),
                            ),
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
                    .gap(px(6.0))
                    .overflow_hidden()
                    .children(rows),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn high_risk_executable_detection_and_toast_hover_pause_work() {
        let exe = DownloadItem::new(
            1,
            "installer.exe",
            "C:\\Downloads\\installer.exe",
            "https://example.com/installer.exe",
            DownloadState::Completed,
        );
        assert!(exe.is_high_risk);
        assert!(!exe.high_risk_confirmed);

        let pdf = DownloadItem::new(
            2,
            "report.pdf",
            "C:\\Downloads\\report.pdf",
            "https://example.com/report.pdf",
            DownloadState::Completed,
        );
        assert!(!pdf.is_high_risk);

        let mut timer = ToastAutoHideTimer::default();
        let t0 = Instant::now();
        timer.arm(t0);
        assert!(!timer.should_hide(t0 + Duration::from_millis(2500)));
        // Hover pauses countdown
        timer.set_hovered(true, t0 + Duration::from_millis(3000));
        assert!(!timer.should_hide(t0 + Duration::from_millis(9000)));
        // Unhover resumes remaining 2000 ms
        timer.set_hovered(false, t0 + Duration::from_millis(9000));
        assert!(!timer.should_hide(t0 + Duration::from_millis(10500)));
        assert!(timer.should_hide(t0 + Duration::from_millis(11100)));
    }
}
