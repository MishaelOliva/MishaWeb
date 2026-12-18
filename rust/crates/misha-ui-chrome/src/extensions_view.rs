//! Extensions Manager & Capability Diff approval dialog (parity with
//! `desktop/ExtensionsManagerForm.cs` & `desktop/MainForm.Extensions.cs`).

use std::sync::Arc;

use gpui::{
    AnyElement, Context, Entity, Focusable, IntoElement, MouseButton, Render, SharedString,
    Subscription, Window, div, prelude::*, px,
};
use misha_extensions::{ExtensionUpdateEvaluation, parse_chrome_web_store_extension_id};
use misha_ui_theme::ChromePalette;

use crate::text_input::{TextInput, TextInputEvent};

/// Installed extension row displayed in [`ExtensionsManagerView`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionListEntry {
    pub id: String,
    pub name: String,
    pub version: String,
    pub enabled: bool,
    pub source_badge: String,
    pub permissions_summary: String,
}

/// Pending signed-update capability diff awaiting user approval or rollback.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapabilityDiffPrompt {
    pub extension_id: String,
    pub extension_name: String,
    pub current_version: String,
    pub candidate_version: String,
    pub added_capabilities: Vec<String>,
}

impl CapabilityDiffPrompt {
    /// Constructs a prompt from `misha_extensions::ExtensionUpdateEvaluation` when
    /// the update is newer and introduces new capabilities requiring user approval.
    #[must_use]
    pub fn from_evaluation(
        extension_id: impl Into<String>,
        extension_name: impl Into<String>,
        current_version: impl Into<String>,
        candidate_version: impl Into<String>,
        eval: &ExtensionUpdateEvaluation,
    ) -> Option<Self> {
        if !eval.is_update || eval.added_capabilities.is_empty() {
            return None;
        }
        Some(Self {
            extension_id: extension_id.into(),
            extension_name: extension_name.into(),
            current_version: current_version.into(),
            candidate_version: candidate_version.into(),
            added_capabilities: eval.added_capabilities.clone(),
        })
    }
}

/// User actions emitted by [`ExtensionsManagerView`] and [`CapabilityDiffDialog`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtensionsUiAction {
    ToggleEnabled { id: String, enabled: bool },
    Remove(String),
    Reload(String),
    InstallFromCwsInput(String),
    ImportLocalPackage,
    ApproveUpdate(String),
    RollbackUpdate(String),
    Close,
}

/// Extensions Manager view with Private-mode isolation guard and inline Capability Diff banner.
pub struct ExtensionsManagerView {
    palette: ChromePalette,
    is_private: bool,
    status_banner: Option<String>,
    cws_input: Entity<TextInput>,
    entries: Vec<ExtensionListEntry>,
    pending_diff: Option<CapabilityDiffPrompt>,
    on_action: Arc<dyn Fn(ExtensionsUiAction) + 'static>,
    _sub: Subscription,
}

impl ExtensionsManagerView {
    pub fn new(
        palette: ChromePalette,
        is_private: bool,
        entries: Vec<ExtensionListEntry>,
        pending_diff: Option<CapabilityDiffPrompt>,
        on_action: Arc<dyn Fn(ExtensionsUiAction) + 'static>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let cws_input = cx.new(|cx| {
            TextInput::new(
                "Paste Chrome Web Store URL or 32-char extension ID...",
                palette,
                12.0,
                cx,
            )
        });
        let focus = cws_input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);

        let sub = cx.subscribe(&cws_input, |this: &mut Self, _, ev: &TextInputEvent, cx| {
            match ev {
                TextInputEvent::Submit(raw) => {
                    if this.is_private {
                        this.status_banner = Some(
                            "Extensions cannot be installed or enabled in Private windows."
                                .to_owned(),
                        );
                        cx.notify();
                    } else if let Some(ext_id) =
                        parse_chrome_web_store_extension_id(Some(raw))
                    {
                        this.status_banner = Some(format!("Installing {ext_id}..."));
                        (this.on_action)(ExtensionsUiAction::InstallFromCwsInput(ext_id));
                        cx.notify();
                    } else {
                        this.status_banner =
                            Some("Enter a valid Chrome Web Store URL or 32-character ID.".to_owned());
                        cx.notify();
                    }
                }
                TextInputEvent::Escape => (this.on_action)(ExtensionsUiAction::Close),
                _ => {}
            }
        });

        Self {
            palette,
            is_private,
            status_banner: if is_private {
                Some(
                    "Private mode: extensions are disabled and installation is blocked."
                        .to_owned(),
                )
            } else {
                None
            },
            cws_input,
            entries,
            pending_diff,
            on_action,
            _sub: sub,
        }
    }

    pub fn set_entries(&mut self, entries: Vec<ExtensionListEntry>, cx: &mut Context<Self>) {
        self.entries = entries;
        cx.notify();
    }

    pub fn set_pending_diff(
        &mut self,
        diff: Option<CapabilityDiffPrompt>,
        cx: &mut Context<Self>,
    ) {
        self.pending_diff = diff;
        cx.notify();
    }
}

impl Render for ExtensionsManagerView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.palette;
        let is_private = self.is_private;
        let on_import = Arc::clone(&self.on_action);
        let on_close = Arc::clone(&self.on_action);

        let rows: Vec<AnyElement> = self
            .entries
            .iter()
            .enumerate()
            .map(|(idx, ext)| {
                let id_toggle = ext.id.clone();
                let id_reload = ext.id.clone();
                let id_rm = ext.id.clone();
                let next_enabled = !ext.enabled;
                let on_toggle = Arc::clone(&self.on_action);
                let on_reload = Arc::clone(&self.on_action);
                let on_rm = Arc::clone(&self.on_action);

                div()
                    .id(("ext-row", idx))
                    .flex()
                    .items_center()
                    .justify_between()
                    .w_full()
                    .p(px(10.0))
                    .gap(px(8.0))
                    .rounded(px(8.0))
                    .bg(palette.surface)
                    .border_1()
                    .border_color(palette.surface_raised)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .overflow_hidden()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .text_size(px(12.5))
                                            .text_color(palette.text)
                                            .child(SharedString::from(ext.name.clone())),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(10.5))
                                            .text_color(palette.muted)
                                            .child(SharedString::from(format!("v{}", ext.version))),
                                    )
                                    .child(
                                        div()
                                            .px(px(6.0))
                                            .py(px(1.0))
                                            .rounded(px(4.0))
                                            .bg(palette.selection)
                                            .text_size(px(9.5))
                                            .text_color(palette.accent)
                                            .child(SharedString::from(ext.source_badge.clone())),
                                    ),
                            )
                            .child(
                                div()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_size(px(10.5))
                                    .text_color(palette.secondary_text)
                                    .child(SharedString::from(ext.permissions_summary.clone())),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .id(("ext-toggle", idx))
                                    .px(px(8.0))
                                    .py(px(4.0))
                                    .rounded(px(6.0))
                                    .bg(if ext.enabled && !is_private {
                                        palette.selection
                                    } else {
                                        palette.surface_raised
                                    })
                                    .text_size(px(11.0))
                                    .text_color(if ext.enabled && !is_private {
                                        palette.positive
                                    } else {
                                        palette.muted
                                    })
                                    .when(!is_private, |el| {
                                        el.on_mouse_down(MouseButton::Left, move |_, _, _| {
                                            on_toggle(ExtensionsUiAction::ToggleEnabled {
                                                id: id_toggle.clone(),
                                                enabled: next_enabled,
                                            });
                                        })
                                    })
                                    .child(if ext.enabled && !is_private {
                                        "On"
                                    } else {
                                        "Off"
                                    }),
                            )
                            .child(
                                div()
                                    .id(("ext-reload", idx))
                                    .px(px(8.0))
                                    .py(px(4.0))
                                    .rounded(px(6.0))
                                    .bg(palette.surface_raised)
                                    .text_size(px(11.0))
                                    .text_color(palette.secondary_text)
                                    .when(!is_private, |el| {
                                        el.on_mouse_down(MouseButton::Left, move |_, _, _| {
                                            on_reload(ExtensionsUiAction::Reload(
                                                id_reload.clone(),
                                            ));
                                        })
                                    })
                                    .child("Update"),
                            )
                            .child(
                                div()
                                    .id(("ext-rm", idx))
                                    .px(px(8.0))
                                    .py(px(4.0))
                                    .rounded(px(6.0))
                                    .bg(palette.surface_raised)
                                    .text_size(px(11.0))
                                    .text_color(palette.negative)
                                    .when(!is_private, |el| {
                                        el.on_mouse_down(MouseButton::Left, move |_, _, _| {
                                            on_rm(ExtensionsUiAction::Remove(id_rm.clone()));
                                        })
                                    })
                                    .child("Remove"),
                            ),
                    )
                    .into_any_element()
            })
            .collect();

        let diff_banner = self.pending_diff.as_ref().map(|diff| {
            let id_approve = diff.extension_id.clone();
            let id_rollback = diff.extension_id.clone();
            let on_approve = Arc::clone(&self.on_action);
            let on_rollback = Arc::clone(&self.on_action);
            let perms = diff.added_capabilities.join(", ");

            div()
                .flex()
                .flex_col()
                .w_full()
                .p(px(10.0))
                .gap(px(6.0))
                .rounded(px(8.0))
                .bg(palette.selection)
                .border_1()
                .border_color(palette.accent)
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(palette.text)
                        .child(SharedString::from(format!(
                            "Permission update for {} ({} → {})",
                            diff.extension_name, diff.current_version, diff.candidate_version
                        ))),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(palette.secondary_text)
                        .child(SharedString::from(format!("Newly requested: {perms}"))),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .id("ext-diff-approve")
                                .px(px(10.0))
                                .py(px(4.0))
                                .rounded(px(6.0))
                                .bg(palette.accent)
                                .text_size(px(11.0))
                                .text_color(palette.accent_text)
                                .on_mouse_down(MouseButton::Left, move |_, _, _| {
                                    on_approve(ExtensionsUiAction::ApproveUpdate(
                                        id_approve.clone(),
                                    ));
                                })
                                .child("Approve Update"),
                        )
                        .child(
                            div()
                                .id("ext-diff-rollback")
                                .px(px(10.0))
                                .py(px(4.0))
                                .rounded(px(6.0))
                                .bg(palette.surface_raised)
                                .text_size(px(11.0))
                                .text_color(palette.text)
                                .on_mouse_down(MouseButton::Left, move |_, _, _| {
                                    on_rollback(ExtensionsUiAction::RollbackUpdate(
                                        id_rollback.clone(),
                                    ));
                                })
                                .child("Keep Current / Rollback"),
                        ),
                )
        });

        let cws_text = self.cws_input.read(cx).text().to_owned();
        let on_install_btn = Arc::clone(&self.on_action);

        div()
            .id("misha-extensions-manager")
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
                            .child("Extensions Manager"),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .id("ext-import-btn")
                                    .px(px(10.0))
                                    .py(px(4.0))
                                    .rounded(px(6.0))
                                    .bg(palette.surface)
                                    .text_size(px(11.0))
                                    .text_color(if is_private {
                                        palette.muted
                                    } else {
                                        palette.secondary_text
                                    })
                                    .when(!is_private, |el| {
                                        el.hover(move |s| {
                                            s.bg(palette.hover).text_color(palette.text)
                                        })
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            move |_, _, _| {
                                                on_import(ExtensionsUiAction::ImportLocalPackage);
                                            },
                                        )
                                    })
                                    .child("Import CRX / ZIP / Folder"),
                            )
                            .child(
                                div()
                                    .id("ext-close")
                                    .px(px(6.0))
                                    .text_size(px(13.0))
                                    .text_color(palette.muted)
                                    .hover(move |s| s.text_color(palette.text))
                                    .on_mouse_down(MouseButton::Left, move |_, _, _| {
                                        on_close(ExtensionsUiAction::Close);
                                    })
                                    .child("×"),
                            ),
                    ),
            )
            .when_some(self.status_banner.clone(), |el, banner| {
                el.child(
                    div()
                        .px(px(10.0))
                        .py(px(6.0))
                        .rounded(px(6.0))
                        .bg(palette.surface)
                        .text_size(px(11.0))
                        .text_color(if is_private {
                            palette.lavender
                        } else {
                            palette.secondary_text
                        })
                        .child(SharedString::from(banner)),
                )
            })
            .when_some(diff_banner, |el, banner| el.child(banner))
            // CWS URL / ID input row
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
                            .child(self.cws_input.clone()),
                    )
                    .child(
                        div()
                            .id("ext-cws-install")
                            .px(px(12.0))
                            .py(px(6.0))
                            .rounded(px(8.0))
                            .bg(if is_private {
                                palette.surface
                            } else {
                                palette.accent
                            })
                            .text_size(px(11.5))
                            .text_color(if is_private {
                                palette.muted
                            } else {
                                palette.accent_text
                            })
                            .when(!is_private, |el| {
                                el.on_mouse_down(MouseButton::Left, move |_, _, _| {
                                    if let Some(ext_id) =
                                        parse_chrome_web_store_extension_id(Some(&cws_text))
                                    {
                                        on_install_btn(ExtensionsUiAction::InstallFromCwsInput(
                                            ext_id,
                                        ));
                                    }
                                })
                            })
                            .child("Install"),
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
