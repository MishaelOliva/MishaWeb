//! Centralized popup slot registry with generation-based invalidation
//! to prevent async popup spawn races after close actions.

use std::time::Instant;

use gpui::App;
use misha_ui_chrome::{
    AddressSuggestionPopupView, CommandPaletteView, ContextMenuView, DownloadToastView,
    DownloadsManagerView, ExtensionsManagerView, MruTabSwitcherView, PermissionPromptView,
    SavedItemsView, SessionManagerView, SiteInfoPopover, TabDragPreviewView,
    VoiceAudioSettingsView, ZoomPopupView,
};

use crate::popup_host::{HostedPopup, close_popup_window};

/// Centralized registry for all 13 hosted popup windows and their invalidation generations.
#[derive(Default)]
pub(super) struct PopupRegistry {
    pub(super) generation: u64,
    pub(super) suggestion_gen: u64,
    pub(super) zoom_gen: u64,
    pub(super) tab_drag_preview_gen: u64,
    pub(super) suggestion_popup: Option<HostedPopup<AddressSuggestionPopupView>>,
    pub(super) command_palette: Option<HostedPopup<CommandPaletteView>>,
    pub(super) mru_popup: Option<HostedPopup<MruTabSwitcherView>>,
    pub(super) context_menu: Option<HostedPopup<ContextMenuView>>,
    pub(super) download_toast: Option<HostedPopup<DownloadToastView>>,
    pub(super) downloads_manager: Option<HostedPopup<DownloadsManagerView>>,
    pub(super) extensions_manager: Option<HostedPopup<ExtensionsManagerView>>,
    pub(super) site_info_popover: Option<HostedPopup<SiteInfoPopover>>,
    pub(super) saved_items_popup: Option<HostedPopup<SavedItemsView>>,
    pub(super) session_manager_popup: Option<HostedPopup<SessionManagerView>>,
    pub(super) voice_audio_popup: Option<HostedPopup<VoiceAudioSettingsView>>,
    pub(super) permission_popup: Option<HostedPopup<PermissionPromptView>>,
    pub(super) zoom_popup: Option<HostedPopup<ZoomPopupView>>,
    pub(super) zoom_popup_auto_close_at: Option<Instant>,
    pub(super) tab_drag_preview: Option<HostedPopup<TabDragPreviewView>>,
}

impl PopupRegistry {
    /// Bumps and returns the global popup generation.
    pub(super) fn next_generation(&mut self) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.generation
    }

    /// Bumps and returns the suggestion popup slot generation.
    pub(super) fn next_suggestion_gen(&mut self) -> u64 {
        self.suggestion_gen = self.suggestion_gen.wrapping_add(1);
        self.suggestion_gen
    }

    /// Bumps and returns the zoom popup slot generation.
    pub(super) fn next_zoom_gen(&mut self) -> u64 {
        self.zoom_gen = self.zoom_gen.wrapping_add(1);
        self.zoom_gen
    }

    /// Bumps and returns the tab drag preview popup slot generation.
    pub(super) fn next_tab_drag_preview_gen(&mut self) -> u64 {
        self.tab_drag_preview_gen = self.tab_drag_preview_gen.wrapping_add(1);
        self.tab_drag_preview_gen
    }

    /// Returns `true` if any hosted popup window is currently open.
    pub(super) fn has_any_open(&self) -> bool {
        self.suggestion_popup.is_some()
            || self.command_palette.is_some()
            || self.mru_popup.is_some()
            || self.context_menu.is_some()
            || self.download_toast.is_some()
            || self.downloads_manager.is_some()
            || self.extensions_manager.is_some()
            || self.site_info_popover.is_some()
            || self.saved_items_popup.is_some()
            || self.session_manager_popup.is_some()
            || self.voice_audio_popup.is_some()
            || self.permission_popup.is_some()
            || self.zoom_popup.is_some()
            || self.tab_drag_preview.is_some()
    }

    /// Bumps the global and per-slot generations and closes every open popup window.
    pub(super) fn close_all(&mut self, cx: &mut App) {
        self.next_generation();
        self.next_suggestion_gen();
        self.next_zoom_gen();
        self.next_tab_drag_preview_gen();
        self.zoom_popup_auto_close_at = None;

        if let Some(p) = self.suggestion_popup.take() {
            close_popup_window(p.any_handle(), cx);
        }
        if let Some(p) = self.command_palette.take() {
            close_popup_window(p.any_handle(), cx);
        }
        if let Some(p) = self.mru_popup.take() {
            close_popup_window(p.any_handle(), cx);
        }
        if let Some(p) = self.context_menu.take() {
            close_popup_window(p.any_handle(), cx);
        }
        if let Some(p) = self.download_toast.take() {
            close_popup_window(p.any_handle(), cx);
        }
        if let Some(p) = self.downloads_manager.take() {
            close_popup_window(p.any_handle(), cx);
        }
        if let Some(p) = self.extensions_manager.take() {
            close_popup_window(p.any_handle(), cx);
        }
        if let Some(p) = self.site_info_popover.take() {
            close_popup_window(p.any_handle(), cx);
        }
        if let Some(p) = self.saved_items_popup.take() {
            close_popup_window(p.any_handle(), cx);
        }
        if let Some(p) = self.session_manager_popup.take() {
            close_popup_window(p.any_handle(), cx);
        }
        if let Some(p) = self.voice_audio_popup.take() {
            close_popup_window(p.any_handle(), cx);
        }
        if let Some(p) = self.permission_popup.take() {
            close_popup_window(p.any_handle(), cx);
        }
        if let Some(p) = self.zoom_popup.take() {
            close_popup_window(p.any_handle(), cx);
        }
        if let Some(p) = self.tab_drag_preview.take() {
            close_popup_window(p.any_handle(), cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generations_increment_independently_and_default_empty() {
        let mut reg = PopupRegistry::default();
        assert!(!reg.has_any_open());
        assert_eq!(reg.generation, 0);
        assert_eq!(reg.suggestion_gen, 0);
        assert_eq!(reg.zoom_gen, 0);

        let g1 = reg.next_generation();
        assert_eq!(g1, 1);
        assert_eq!(reg.suggestion_gen, 0);
        assert_eq!(reg.zoom_gen, 0);

        let sg1 = reg.next_suggestion_gen();
        assert_eq!(sg1, 1);
        assert_eq!(reg.generation, 1);
        assert_eq!(reg.zoom_gen, 0);

        let zg1 = reg.next_zoom_gen();
        assert_eq!(zg1, 1);
        assert_eq!(reg.generation, 1);
        assert_eq!(reg.suggestion_gen, 1);
    }
}
