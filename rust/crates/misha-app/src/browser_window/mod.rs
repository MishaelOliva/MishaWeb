//! Root GPUI [`BrowserWindow`] entity wiring all MishaWeb crates:
//! `misha-state`, `misha-suggest`, `misha-adblock`, `misha-tabs`, `misha-layout`,
//! `misha-extensions`, `misha-webview`, `misha-webview-win`, `misha-ui-theme`,
//! `misha-ui-chrome`, `popup_host`, `window_win32`, and `phase4_selftest`.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui::{
    App, Bounds, Context, Entity, FocusHandle, Focusable, IntoElement, KeyBinding, Pixels, Render,
    SharedString, Subscription, Window, actions, div, prelude::*,
};
use misha_adblock::{AdBlockEngine, COMPILED_SNAPSHOT_FILE_NAME, CompiledSnapshot};
use misha_extensions::{ExtensionStore, parse_chrome_web_store_extension_id};
use misha_layout::{MultiViewLayoutEngine, MultiViewPreset, MultiViewState, Rect};
use misha_platform_win::RotatingLog;
use misha_policy::{
    AVAILABLE_SEARCH_PROVIDERS, MAXIMUM_SITE_ZOOM, MAXIMUM_SITE_ZOOM_ENTRIES, MINIMUM_SITE_ZOOM,
    START_PAGE_URL, SitePreferencePolicy, SiteZoomEntry, format_host_for_display,
    resolve_address_with_provider,
};
use misha_state::{
    AddressSuggestionUsage, BookmarkEntry, BrowserState, BrowserStateStore, ClosedTabEntry,
    HistoryEntry, MAXIMUM_RECENTLY_CLOSED, MAXIMUM_SUGGESTION_USAGE_ENTRIES, SavedMultiViewLayout,
    SavedSessionEntry, SavedSessionTab, SavedWindowPlacement,
};
use misha_suggest::{
    AddressSuggestion, AddressSuggestionMatch, AddressSuggestionSource, CommandCandidate,
    CommandSource, DEFAULT_RESULT_LIMIT, OpenTabCandidate, SearchSuggestionService,
    SuggestionIndexCache, SystemClock, get_smart_autocomplete_host, get_suggestions_with_index,
    merge_with_live_search,
};
use misha_tabs::{
    MruSwitcherSnapshot, MruTabModel, TabLifecycleAction, TabLifecycleMode, TabLifecycleSnapshot,
    plan_sweep, resolve_mode, should_use_low_memory_target,
};
use misha_ui_chrome::{
    AddressSuggestionPopupAction, AddressSuggestionPopupView, BackdropLease, CapabilityDiffPrompt,
    CommandPaletteAction, CommandPaletteView, ContextMenuAction, ContextMenuItem, ContextMenuView,
    DownloadItem, DownloadToastView, DownloadUiAction, DownloadsManagerView, ExtensionListEntry,
    ExtensionsManagerView, ExtensionsUiAction, FaviconLruCache, FindBarProps, MruTabSwitcherAction,
    MruTabSwitcherView, MultiViewAction, PANE_HEADER_HEIGHT_PX, PaneHeaderProps, PaneSlotStatus,
    PermissionPromptDecision, PermissionPromptQueue, PermissionPromptView, QuickLinkTile,
    SPLITTER_THICKNESS_PX, SavedItemsAction, SavedItemsTab, SavedItemsView, SessionManagerAction,
    SessionManagerView, SiteInfoAction, SiteInfoPopover, SitePermissionSummary, StartPageAction,
    StartPageProps, StartPageStatus, TabDragPreviewView, TabStripAction, TabStripItem, TextInput,
    TextInputEvent,
    TitleBarProps, ToastAutoHideTimer, ToolbarAction, ToolbarProps, VoiceAudioAction,
    VoiceAudioSettingsView, ZoomPopupAction, ZoomPopupView, maximize_button_logical_rect,
    render_find_bar, render_multiview_overlay_chrome, render_start_page, render_titlebar,
    render_toolbar, tab_strip_logical_rect,
};
use misha_ui_theme::{
    ChromeMetrics, ChromePalette, ThemeMode, resolve_palette, resolve_palette_with_system,
};
use misha_webview::{
    BoundsUpdate, BrowserShortcut, DownloadEvent, DownloadState, FindInPageOptions,
    HostBlockCounts, PhysicalRect, READER_MODE_TOGGLE_SCRIPT, WebViewController, WebViewEvent,
    WebViewProfileMode, map_virtual_key_to_shortcut,
};
use misha_webview_win::{
    PendingExtensionList, PendingNavigationHistory, PendingNewWindowRequest, PendingScrollSnapshot,
    PendingTrySuspend, PendingWebViewController, PendingWebViewEnvironment, ScrollSnapshot,
    WinWebViewController, WinWebViewEnvironment,
};
use windows::Win32::Foundation::HWND;

use crate::phase4_selftest::run_phase4_self_test;
use crate::popup_host::{
    close_popup_window, open_activating_popup, open_non_activating_popup,
    reposition_non_activating_popup, set_popup_click_through,
};
use crate::window_win32::{
    WindowSubclassState, capture_window_placement, client_origin_screen_px, cursor_client_pos,
    focus_main_window, get_foreground_hwnd, hwnd_from_window, install_window_subclass,
    is_ctrl_key_down, is_high_contrast_active, is_left_mouse_button_down, is_window_maximized,
    is_window_minimized, query_system_memory_status, read_high_contrast_colors,
    sample_screen_pixel_rgb,
};
use crate::winhttp::WinHttpSuggestFetcher;

actions!(
    misha_browser,
    [
        FocusOmnibox,
        NewTabShortcut,
        CloseTabShortcut,
        ReopenClosedTabShortcut,
        OpenFindBarShortcut,
        OpenCommandPaletteShortcut,
        MruNextTabShortcut,
        MruPrevTabShortcut,
        ToggleReaderModeShortcut,
        ReloadPageShortcut,
        GoBackShortcut,
        GoForwardShortcut,
        ToggleMaximizePaneShortcut,
        SwapPaneShortcut,
        OpenDownloadsShortcut,
        OpenHistoryShortcut,
        OpenBookmarksShortcut,
        DismissOrStopShortcut,
        ToggleFullscreenShortcut,
        ZoomInShortcut,
        ZoomOutShortcut,
        ZoomResetShortcut,
    ]
);

/// Registers top-level browser shortcuts in GPUI.
pub fn register_browser_keybindings(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-l", FocusOmnibox, None),
        KeyBinding::new("ctrl-t", NewTabShortcut, None),
        KeyBinding::new("ctrl-w", CloseTabShortcut, None),
        KeyBinding::new("ctrl-shift-t", ReopenClosedTabShortcut, None),
        KeyBinding::new("ctrl-f", OpenFindBarShortcut, None),
        KeyBinding::new("ctrl-shift-p", OpenCommandPaletteShortcut, None),
        KeyBinding::new("ctrl-k", OpenCommandPaletteShortcut, None),
        KeyBinding::new("ctrl-tab", MruNextTabShortcut, None),
        KeyBinding::new("ctrl-shift-tab", MruPrevTabShortcut, None),
        KeyBinding::new("f9", ToggleReaderModeShortcut, None),
        KeyBinding::new("f5", ReloadPageShortcut, None),
        KeyBinding::new("ctrl-r", ReloadPageShortcut, None),
        KeyBinding::new("alt-left", GoBackShortcut, None),
        KeyBinding::new("alt-right", GoForwardShortcut, None),
        KeyBinding::new("ctrl-alt-z", ToggleMaximizePaneShortcut, None),
        KeyBinding::new("ctrl-alt-s", SwapPaneShortcut, None),
        KeyBinding::new("ctrl-j", OpenDownloadsShortcut, None),
        KeyBinding::new("ctrl-h", OpenHistoryShortcut, None),
        KeyBinding::new("ctrl-shift-o", OpenBookmarksShortcut, None),
        KeyBinding::new("escape", DismissOrStopShortcut, None),
        KeyBinding::new("f11", ToggleFullscreenShortcut, None),
        KeyBinding::new("ctrl-=", ZoomInShortcut, None),
        KeyBinding::new("ctrl-+", ZoomInShortcut, None),
        KeyBinding::new("ctrl-shift-=", ZoomInShortcut, None),
        KeyBinding::new("ctrl--", ZoomOutShortcut, None),
        KeyBinding::new("ctrl-0", ZoomResetShortcut, None),
    ]);
}

mod actions;
mod popup_registry;
mod popups;
mod render;
mod selftest_p3;
mod tabs;
mod wake;
mod webview_bridge;

pub use render::compute_content_physical_rect;
pub use wake::{IpcWakeSlot, compute_pump_interval_ms};

use popup_registry::PopupRegistry;
use tabs::TabRecord;
use wake::{ActionQueue, DeferredUiAction, UiWakeSignal};
use webview_bridge::{load_adblock_engine, spawn_background_filter_sync};
use render::resolve_active_palette;

/// Launch options passed into [`BrowserWindow::new`].
#[derive(Clone)]
pub struct BrowserLaunchConfig {
    pub app_folder: PathBuf,
    pub user_data_folder: PathBuf,
    pub initial_url: Option<String>,
    pub initial_placement: Option<SavedWindowPlacement>,
    pub is_private: bool,
    pub self_test_url: Option<String>,
    pub self_test_phase4_url: Option<String>,
    pub pending_ipc_navigations: Arc<Mutex<VecDeque<Option<String>>>>,
    pub ipc_wake_slot: IpcWakeSlot,
    pub diagnostics_log: Arc<RotatingLog>,
    pub preloaded_store: Option<Arc<Mutex<BrowserStateStore>>>,
    pub preloaded_state: Arc<Mutex<Option<BrowserState>>>,
}


#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SplitDropZone {
    Left,
    Right,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct TabDragState {
    pub(super) tab_id: i32,
    pub(super) source_index: usize,
    pub(super) start_x: f32,
    pub(super) start_y: f32,
    pub(super) is_dragging: bool,
    pub(super) split_drop_zone: Option<SplitDropZone>,
    pub(super) preview_x: f32,
    pub(super) preview_y: f32,
    pub(super) preview_spawned: bool,
    pub(super) reordered: bool,
    pub(super) start_lbutton_up_seq: u64,
    pub(super) pressed_at: Instant,
}

pub(super) struct PendingTabController {
    pub(super) tab_id: i32,
    pub(super) target_url: String,
    pub(super) pending_ctrl: PendingWebViewController,
    pub(super) new_window_request: Option<PendingNewWindowRequest>,
}

/// Root GPUI entity for a MishaWeb browser window.
pub struct BrowserWindow {
    focus_handle: FocusHandle,
    main_hwnd: Option<HWND>,
    subclass_state: Arc<Mutex<WindowSubclassState>>,
    config: BrowserLaunchConfig,
    palette: ChromePalette,
    metrics: ChromeMetrics,
    state_store: Option<Arc<Mutex<BrowserStateStore>>>,
    state: BrowserState,
    state_revision: u64,
    suggestion_cache: SuggestionIndexCache,
    adblock_engine: Arc<AdBlockEngine>,
    extension_store: Option<ExtensionStore>,
    extensions_list: Vec<ExtensionListEntry>,
    pending_extension_diff: Option<CapabilityDiffPrompt>,
    webview_env: Option<WinWebViewEnvironment>,
    pending_webview_env: Option<PendingWebViewEnvironment>,
    pending_prewarm_controller: Option<PendingWebViewController>,
    pending_history_menu: Option<(PendingNavigationHistory, i32, i32)>,
    pending_extension_list: Option<PendingExtensionList>,
    pending_controllers: Vec<PendingTabController>,
    pending_navigations: Vec<(i32, String)>,
    tabs: Vec<TabRecord>,
    active_tab_id: i32,
    next_tab_id: i32,
    mru_model: MruTabModel<i32>,
    favicons: FaviconLruCache,
    backdrop_lease: BackdropLease,
    multi_view: MultiViewState,
    dragging_splitter: Option<bool>,
    tab_drag: Option<TabDragState>,
    downloads: Vec<DownloadItem>,
    toast_timer: ToastAutoHideTimer,
    permission_queue: PermissionPromptQueue,
    deferred_disposal: Vec<WinWebViewController>,
    find_bar_visible: bool,
    find_active_match: usize,
    find_total_matches: usize,
    omnibox: Entity<TextInput>,
    omnibox_ghost_dismissed: bool,
    start_search: Entity<TextInput>,
    find_input: Entity<TextInput>,
    popups: PopupRegistry,
    mru_snapshot: Option<MruSwitcherSnapshot<i32>>,
    action_queue: Arc<ActionQueue>,
    on_tab_strip_action: Arc<dyn Fn(TabStripAction)>,
    on_toolbar_action: Arc<dyn Fn(ToolbarAction)>,
    on_start_page_action: Arc<dyn Fn(StartPageAction)>,
    on_multiview_action: Arc<dyn Fn(MultiViewAction)>,
    wake_ui: Arc<dyn Fn() + Send + Sync>,
    shimmer_started: Instant,
    last_lifecycle_sweep: Instant,
    last_nav_completed_at: Option<Instant>,
    search_suggest: Arc<SearchSuggestionService<WinHttpSuggestFetcher, SystemClock>>,
    suggest_query_generation: u64,
    restore_maximized_after_fullscreen: bool,
    last_saved_placement: Option<SavedWindowPlacement>,
    last_content_rect: Option<PhysicalRect>,
    _subs: Vec<Subscription>,
}

impl Focusable for BrowserWindow {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl BrowserWindow {
    pub fn new(
        config: BrowserLaunchConfig,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        let main_hwnd = hwnd_from_window(window);
        let subclass_state = Arc::new(Mutex::new(WindowSubclassState::default()));
        if let Some(hwnd) = main_hwnd {
            let _ = install_window_subclass(hwnd, Arc::clone(&subclass_state));
        }

        let palette = resolve_active_palette(config.is_private);
        let metrics = ChromeMetrics::default();

        let (state_store, state) = if config.is_private {
            (None, BrowserState::default())
        } else if let Some(shared_store) = config.preloaded_store.clone() {
            let loaded = config
                .preloaded_state
                .lock()
                .ok()
                .and_then(|mut g| g.take())
                .unwrap_or_default();
            (Some(shared_store), loaded)
        } else {
            let mut store = BrowserStateStore::new(&config.app_folder).ok();
            let loaded = store
                .as_mut()
                .map(BrowserStateStore::load)
                .unwrap_or_default();
            (store.map(|s| Arc::new(Mutex::new(s))), loaded)
        };

        let suggestion_cache = SuggestionIndexCache::build_with_revision(&state, 1);
        let adblock_engine = load_adblock_engine(&config.app_folder);
        let extension_store = if config.is_private {
            None
        } else {
            Some(ExtensionStore::new(config.app_folder.join("Extensions")))
        };

        let omnibox = cx.new(|cx| {
            TextInput::new("Search or enter web address", palette, 13.0, cx)
                .with_select_all_on_focus_click(true)
        });
        let start_search = cx.new(|cx| {
            TextInput::new("Search the web or enter an address", palette, 13.5, cx)
        });
        let find_input = cx.new(|cx| TextInput::new("Find in page...", palette, 12.5, cx));

        let mut subs = vec![
            cx.subscribe_in(&omnibox, window, Self::on_omnibox_event),
            cx.subscribe_in(&start_search, window, Self::on_start_search_event),
            cx.subscribe_in(&find_input, window, Self::on_find_input_event),
        ];

        let allow_session_restore = !config.is_private
            && config.self_test_url.is_none()
            && config.self_test_phase4_url.is_none();
        let restored_any_tabs = allow_session_restore && !state.open_tabs.is_empty();

        let (tabs, active_tab_id, next_tab_id, mru_model, multi_view) = if restored_any_tabs {
            let pinned_count = state.pinned_open_tab_count.max(0) as usize;
            let mut restored_tabs: Vec<TabRecord> = Vec::with_capacity(state.open_tabs.len());
            for (idx, url) in state.open_tabs.iter().enumerate() {
                let tab_id = i32::try_from(idx + 1).unwrap_or(i32::MAX);
                let title = state
                    .history
                    .iter()
                    .find(|h| h.url.eq_ignore_ascii_case(url) && !h.title.trim().is_empty())
                    .map(|h| h.title.clone())
                    .or_else(|| {
                        state
                            .bookmarks
                            .iter()
                            .find(|b| b.url.eq_ignore_ascii_case(url) && !b.title.trim().is_empty())
                            .map(|b| b.title.clone())
                    })
                    .unwrap_or_default();
                let zoom = SitePreferencePolicy::get_zoom(&state.site_zoom, Some(url));
                let is_pinned = idx < pinned_count && !url.eq_ignore_ascii_case(START_PAGE_URL);
                restored_tabs.push(TabRecord::new_restored_tab(
                    tab_id,
                    url.clone(),
                    title,
                    is_pinned,
                    zoom,
                    true,
                ));
            }

            let next_id = i32::try_from(restored_tabs.len().saturating_add(1)).unwrap_or(i32::MAX);
            let active_idx = state
                .active_tab_index
                .and_then(|i| usize::try_from(i).ok())
                .filter(|&i| i < restored_tabs.len())
                .unwrap_or(0);
            let mut resolved_active_id = restored_tabs[active_idx].id;

            let mut mv = MultiViewState::new();
            mv.set_single(resolved_active_id);
            if let Some(saved_mv) = state.multi_view_layout.as_ref()
                && saved_mv.pane_tab_indices.len() >= 2
            {
                let pane_ids: Vec<i32> = saved_mv
                    .pane_tab_indices
                    .iter()
                    .filter_map(|&idx| usize::try_from(idx).ok())
                    .filter_map(|idx| restored_tabs.get(idx).map(|t| t.id))
                    .collect();
                if pane_ids.len() >= 2
                    && let Some(preset) = MultiViewPreset::from_pane_count(pane_ids.len())
                {
                    mv.apply_preset(preset, &pane_ids);
                    mv.focus_pane(saved_mv.focused_pane_index.max(0) as usize);
                    mv.set_split_ratios(
                        Some(saved_mv.horizontal_ratio),
                        Some(saved_mv.vertical_ratio),
                    );
                    let focused_id = mv.focused_tab_id();
                    if restored_tabs.iter().any(|t| t.id == focused_id) {
                        resolved_active_id = focused_id;
                    }
                }
            }

            let mut mru = MruTabModel::new();
            for tab in &restored_tabs {
                if tab.id != resolved_active_id {
                    mru.observe_activation(tab.id);
                }
            }
            mru.observe_activation(resolved_active_id);

            let visible_ids: Vec<i32> = mv.visible_tab_ids().to_vec();
            for tab in &mut restored_tabs {
                if visible_ids.contains(&tab.id) {
                    tab.is_sleeping = false;
                }
            }

            (restored_tabs, resolved_active_id, next_id, mru, mv)
        } else {
            let first_tab = TabRecord::new_start_tab(1);
            let mut mru = MruTabModel::new();
            mru.observe_activation(1);
            let mut mv = MultiViewState::new();
            mv.set_single(1);
            (vec![first_tab], 1, 2, mru, mv)
        };

        let wake_signal = UiWakeSignal::new();
        let wake_ui: Arc<dyn Fn() + Send + Sync> = {
            let sig = Arc::clone(&wake_signal);
            Arc::new(move || sig.notify())
        };
        if let Ok(mut slot) = config.ipc_wake_slot.lock() {
            *slot = Some(Arc::clone(&wake_ui));
        }
        if let Ok(mut guard) = subclass_state.lock() {
            guard.set_wake_ui(Some(Arc::clone(&wake_ui)));
        }

        // Event-driven foreground wakeup loop: sleeps at 0% CPU until `wake_signal.notify()`
        // fires from any UI button, WebView2 COM callback, or Named Pipe IPC thread.
        cx.spawn_in(window, async move |weak, cx| {
            loop {
                wake_signal.wait().await;
                let alive = weak
                    .update_in(cx, |this, window, cx| {
                        this.drain_ipc_navigations(window, cx);
                        this.tick_runtime(window, cx);
                        if !this.action_queue.is_empty() {
                            this.tick_runtime(window, cx);
                        }
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        })
        .detach();

        let omnibox_focus = omnibox.read(cx).focus_handle(cx);
        subs.push(cx.on_blur(&omnibox_focus, window, |this, _, cx| {
            this.close_suggestion_popup(cx);
        }));

        let action_queue = Arc::new(ActionQueue::new(Arc::clone(&wake_ui)));

        let on_tab_strip_action: Arc<dyn Fn(TabStripAction)> = {
            let q = Arc::clone(&action_queue);
            Arc::new(move |act| {
                if let Ok(mut guard) = q.lock() {
                    guard.push(DeferredUiAction::TabStrip(act));
                }
            })
        };
        let on_toolbar_action: Arc<dyn Fn(ToolbarAction)> = {
            let q = Arc::clone(&action_queue);
            Arc::new(move |act| {
                if let Ok(mut guard) = q.lock() {
                    guard.push(DeferredUiAction::Toolbar(act));
                }
            })
        };
        let on_start_page_action: Arc<dyn Fn(StartPageAction)> = {
            let q = Arc::clone(&action_queue);
            Arc::new(move |act| {
                if let Ok(mut guard) = q.lock() {
                    guard.push(DeferredUiAction::StartPage(act));
                }
            })
        };
        let on_multiview_action: Arc<dyn Fn(MultiViewAction)> = {
            let q = Arc::clone(&action_queue);
            Arc::new(move |act| {
                if let Ok(mut guard) = q.lock() {
                    guard.push(DeferredUiAction::MultiView(act));
                }
            })
        };

        let mut this = Self {
            focus_handle,
            main_hwnd,
            subclass_state,
            config: config.clone(),
            palette,
            metrics,
            state_store,
            state,
            state_revision: 1,
            suggestion_cache,
            adblock_engine,
            extension_store,
            extensions_list: Vec::new(),
            pending_extension_diff: None,
            webview_env: None,
            pending_webview_env: None,
            pending_prewarm_controller: None,
            pending_history_menu: None,
            pending_extension_list: None,
            pending_controllers: Vec::new(),
            pending_navigations: Vec::new(),
            tabs,
            active_tab_id,
            next_tab_id,
            mru_model,
            favicons: FaviconLruCache::default(),
            backdrop_lease: BackdropLease::new(),
            multi_view,
            dragging_splitter: None,
            tab_drag: None,
            downloads: Vec::new(),
            toast_timer: ToastAutoHideTimer::default(),
            permission_queue: PermissionPromptQueue::new(),
            deferred_disposal: Vec::new(),
            find_bar_visible: false,
            find_active_match: 0,
            find_total_matches: 0,
            omnibox,
            omnibox_ghost_dismissed: false,
            start_search,
            find_input,
            popups: PopupRegistry::default(),
            mru_snapshot: None,
            action_queue,
            on_tab_strip_action,
            on_toolbar_action,
            on_start_page_action,
            on_multiview_action,
            wake_ui,
            shimmer_started: Instant::now(),
            last_lifecycle_sweep: Instant::now(),
            last_nav_completed_at: None,
            search_suggest: Arc::new(SearchSuggestionService::new(WinHttpSuggestFetcher)),
            suggest_query_generation: 0,
            restore_maximized_after_fullscreen: config
                .initial_placement
                .as_ref()
                .is_some_and(|p| p.restore_maximized_after_full_screen),
            last_saved_placement: config.initial_placement.clone(),
            last_content_rect: None,
            _subs: subs,
        };

        let _ = this.sync_all_pane_bounds(window);

        cx.observe_window_bounds(window, |this, window, cx| {
            let _ = this.sync_all_pane_bounds(window);
            this.capture_and_store_window_placement(window);
            cx.notify();
        })
        .detach();

        cx.observe_window_activation(window, |this, window, cx| {
            if !window.is_window_active()
                && let Some(p) = this.popups.context_menu.take()
            {
                close_popup_window(p.any_handle(), cx);
            }
        })
        .detach();

        let close_weak = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            let _ = close_weak.update(cx, |this, cx| {
                this.flush_state_on_close(window, cx);
            });
            true
        });

        if restored_any_tabs {
            let to_wake: Vec<(i32, String)> = {
                let visible_ids: Vec<i32> = this.multi_view.visible_tab_ids().to_vec();
                this.tabs
                    .iter()
                    .filter(|t| {
                        (t.id == this.active_tab_id || visible_ids.contains(&t.id))
                            && !t.is_start_page()
                    })
                    .map(|t| (t.id, t.url.clone()))
                    .collect()
            };
            for (tab_id, url) in to_wake {
                if let Some(tab) = this.tabs.iter_mut().find(|t| t.id == tab_id) {
                    tab.is_loading = true;
                }
                this.ensure_controller_for_tab(tab_id, &url, window, cx);
            }
            let active_is_start = this.active_tab().is_some_and(TabRecord::is_start_page);
            if active_is_start {
                this.omnibox.update(cx, |o, cx| o.set_text("", cx));
            } else {
                this.backdrop_lease.release();
                let active_url = this
                    .active_tab()
                    .map(|t| t.url.clone())
                    .unwrap_or_default();
                this.omnibox.update(cx, |o, cx| o.set_text(active_url, cx));
            }
        }

        if let Some(url) = config.initial_url.clone()
            && config.self_test_url.is_none()
            && config.self_test_phase4_url.is_none()
        {
            if restored_any_tabs {
                this.create_new_tab(window, cx);
            }
            this.navigate_active_tab(&url, window, cx);
        }

        // Background filter list sync (`misha-filters-net`) skipped during offline self-tests.
        if config.self_test_url.is_none() && config.self_test_phase4_url.is_none() {
            spawn_background_filter_sync(
                config.app_folder.join("AdBlockCache"),
                Arc::clone(&this.action_queue),
                Arc::clone(&this.wake_ui),
            );
        }

        // Activity-gated runtime pump:
        // 50 ms only while loading/downloading/dragging/MRU/toast; backs off to 1000 ms idle
        // and 1500 ms when minimized (`IsIconic`) for near-0% idle CPU and EcoQoS compliance.
        cx.spawn_in(window, async move |weak, cx| {
            loop {
                let next_ms = weak
                    .update_in(cx, |this, window, cx| {
                        this.drain_ipc_navigations(window, cx);
                        this.tick_runtime(window, cx);
                        this.current_pump_interval_ms()
                    })
                    .unwrap_or(0);
                if next_ms == 0 {
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(next_ms))
                    .await;
            }
        })
        .detach();

        if let Some(test_url) = config.self_test_url.clone() {
            cx.spawn_in(window, async move |weak, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(300))
                    .await;
                // 1. Verify Start Page renderer-free + trigger real Start Page search submit
                let started = weak
                    .update_in(cx, |this, window, cx| {
                        this.start_search.update(cx, |input, cx| {
                            input.set_text(&test_url, cx);
                        });
                        this.navigate_active_tab(&test_url, window, cx);
                        true
                    })
                    .unwrap_or(false);
                if !started {
                    return;
                }
                // Wait up to 8s for non-blocking WebView2 env + controller + NavigationCompleted
                let deadline = Instant::now() + Duration::from_secs(8);
                while Instant::now() < deadline {
                    cx.background_executor()
                        .timer(Duration::from_millis(50))
                        .await;
                    let ready = weak
                        .update_in(cx, |this, window, cx| {
                            this.poll_pending_webview_creations(window, cx);
                            this.live_webview_controller_count() >= 1
                                && !this.has_pending_webviews()
                                && this.active_tab().is_some_and(|t| !t.is_loading)
                                && this.active_blocked_count() >= 1
                        })
                        .unwrap_or(true);
                    if ready {
                        break;
                    }
                }
                // Measure event-driven UI dispatch latency while pump is in 1000 ms idle mode:
                // NewTab -> ActivateTab(1) -> CloseTab(2) must complete in < 50 ms (zero 1s timer stall).
                let dispatch_t0 = Instant::now();
                let _ = weak.update_in(cx, |this, _, _| {
                    if let Ok(mut q) = this.action_queue.lock() {
                        q.push(DeferredUiAction::TabStrip(TabStripAction::NewTab));
                    }
                });
                while dispatch_t0.elapsed() < Duration::from_millis(250) {
                    cx.background_executor()
                        .timer(Duration::from_millis(2))
                        .await;
                    let created = weak
                        .update_in(cx, |this, _, _| this.tabs.len() == 2)
                        .unwrap_or(true);
                    if created {
                        break;
                    }
                }
                let _ = weak.update_in(cx, |this, _, _| {
                    let second_id = this.tabs.last().map(|t| t.id).unwrap_or(2);
                    if let Ok(mut q) = this.action_queue.lock() {
                        q.push(DeferredUiAction::TabStrip(TabStripAction::ActivateTab(1)));
                        q.push(DeferredUiAction::TabStrip(TabStripAction::CloseTab(second_id)));
                    }
                });
                while dispatch_t0.elapsed() < Duration::from_millis(250) {
                    cx.background_executor()
                        .timer(Duration::from_millis(2))
                        .await;
                    let closed = weak
                        .update_in(cx, |this, _, _| {
                            this.tabs.len() == 1 && this.popups.suggestion_popup.is_none()
                        })
                        .unwrap_or(true);
                    if closed {
                        break;
                    }
                }
                let dispatch_elapsed_ms = dispatch_t0.elapsed().as_millis();
                println!("PHASE3_UI_DISPATCH_LATENCY_MS={dispatch_elapsed_ms}");
                assert!(
                    dispatch_elapsed_ms < 50,
                    "Event-driven UI dispatch took {dispatch_elapsed_ms} ms (expected < 50 ms)"
                );

                let _ = weak.update_in(cx, |this, window, cx| {
                    this.run_self_test_phase3(&test_url, window, cx);
                });
            })
            .detach();
        } else if let Some(test_url) = config.self_test_phase4_url.clone() {
            cx.spawn_in(window, async move |weak, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(300))
                    .await;
                let _ = weak.update_in(cx, |this, window, cx| {
                    this.navigate_active_tab(&test_url, window, cx);
                    for idx in 2..=4 {
                        this.create_new_tab(window, cx);
                        let url = format!("{test_url}/?pane={idx}");
                        this.navigate_active_tab(&url, window, cx);
                    }
                });
                let deadline = Instant::now() + Duration::from_secs(10);
                while Instant::now() < deadline {
                    cx.background_executor()
                        .timer(Duration::from_millis(50))
                        .await;
                    let ready = weak
                        .update_in(cx, |this, window, cx| {
                            this.poll_pending_webview_creations(window, cx);
                            this.live_webview_controller_count() == 4
                                && !this.has_pending_webviews()
                        })
                        .unwrap_or(true);
                    if ready {
                        break;
                    }
                }
                let _ = weak.update_in(cx, |this, window, cx| {
                    run_phase4_self_test(this, &test_url, window, cx);
                });
            })
            .detach();
        }

        this
    }
}
