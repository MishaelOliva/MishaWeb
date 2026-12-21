//! Reusable GPUI 0.3.0 browser chrome views, text input, Start Page 2.0,
//! Multi-View 2.0 chrome, Downloads, Extensions Manager, utility dialogs, and
//! floating popup views. Zero direct WebView2 (`misha-webview-win`) or Win32 dependencies.

#![forbid(unsafe_code)]

pub mod dialogs;
pub mod downloads;
pub mod extensions_view;
pub mod multiview;
pub mod popups;
pub mod start_page;
pub mod text_input;
pub mod titlebar;
pub mod toolbar;

pub use dialogs::{
    PermissionPromptDecision, PermissionPromptQueue, PermissionPromptView, QueuedPermissionPrompt,
    SavedItemsAction, SavedItemsTab, SavedItemsView, SessionManagerAction, SessionManagerView,
    SiteInfoAction, SiteInfoPopover, SitePermissionSummary, VoiceAudioAction,
    VoiceAudioSettingsView,
};
pub use downloads::{
    DOWNLOAD_TOAST_AUTOHIDE_MS, DownloadItem, DownloadToastView, DownloadUiAction,
    DownloadsManagerView, ToastAutoHideTimer, format_speed,
};
pub use extensions_view::{
    CapabilityDiffPrompt, ExtensionListEntry, ExtensionsManagerView, ExtensionsUiAction,
};
pub use multiview::{
    DragDropZoneOverlay, DropZoneRegion, MultiViewAction, PANE_HEADER_HEIGHT_PX, PaneHeaderProps,
    PaneSlotStatus, SPLITTER_THICKNESS_PX, classify_drop_zone, physical_rect_to_logical_local,
    render_crashed_pane_card, render_multiview_overlay_chrome, render_pane_header,
    render_sleeping_pane_card, render_splitter_handle,
};
pub use popups::{
    AddressSuggestionPopupAction, AddressSuggestionPopupView, CommandPaletteAction,
    CommandPaletteView, ContextMenuAction, ContextMenuItem, ContextMenuKind, ContextMenuView,
    MruTabSwitcherAction, MruTabSwitcherView, TabDragPreviewView, ZoomPopupAction, ZoomPopupView,
};
pub use start_page::{
    BackdropLease, QuickLinkTile, StartPageAction, StartPageProps, StartPageStatus, StartPageView,
    render_start_page,
};
pub use text_input::{
    TextInput, TextInputEvent, register_text_input_keybindings, text_input_actions,
};
pub use titlebar::{
    DEFAULT_FAVICON_LRU_CAP, FaviconLruCache, TabStripAction, TabStripItem, TitleBarProps,
    maximize_button_logical_rect, render_titlebar, tab_strip_logical_rect,
};
pub use toolbar::{FindBarProps, ToolbarAction, ToolbarProps, render_find_bar, render_toolbar};

/// Registers all GPUI keybindings owned by `misha-ui-chrome`.
pub fn register_chrome_keybindings(cx: &mut gpui::App) {
    text_input::register_text_input_keybindings(cx);
}
