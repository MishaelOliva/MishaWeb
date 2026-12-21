//! Tab records, tab switching/closing, 3-tier `misha-tabs` lifecycle sweeps,
//! and Multi-View 2.0 layout operations.

use super::*;

/// Per-tab runtime state. WebView2 controller is lazily spawned only on real web navigation.
pub(super) struct TabRecord {
    pub(super) id: i32,
    pub(super) title: SharedString,
    pub(super) url: String,
    pub(super) host_monogram: SharedString,
    pub(super) is_pinned: bool,
    pub(super) is_loading: bool,
    pub(super) is_audible: bool,
    pub(super) is_muted: bool,
    pub(super) is_sleeping: bool,
    pub(super) crashed_reason: Option<String>,
    pub(super) is_reader_mode: bool,
    pub(super) can_go_back: bool,
    pub(super) can_go_forward: bool,
    pub(super) favicon_key: Option<String>,
    pub(super) last_active_utc_ns: Option<i64>,
    pub(super) consecutive_suspend_failures: u32,
    pub(super) scroll_snapshot: Option<ScrollSnapshot>,
    pub(super) pending_scroll_restore: Option<ScrollSnapshot>,
    pub(super) pending_scroll_capture: Option<(PendingScrollSnapshot, TabLifecycleAction)>,
    pub(super) pending_suspend: Option<PendingTrySuspend>,
    pub(super) zoom_factor: f64,
    pub(super) low_memory_hint: bool,
    pub(super) controller: Option<WinWebViewController>,
}

impl TabRecord {
    pub(super) fn new_start_tab(id: i32) -> Self {
        Self {
            id,
            title: SharedString::from("Start Page"),
            url: START_PAGE_URL.to_owned(),
            host_monogram: SharedString::from("M"),
            is_pinned: false,
            is_loading: false,
            is_audible: false,
            is_muted: false,
            is_sleeping: false,
            crashed_reason: None,
            is_reader_mode: false,
            can_go_back: false,
            can_go_forward: false,
            favicon_key: None,
            last_active_utc_ns: Some(current_utc_ns()),
            consecutive_suspend_failures: 0,
            scroll_snapshot: None,
            pending_scroll_restore: None,
            pending_scroll_capture: None,
            pending_suspend: None,
            zoom_factor: 1.0,
            low_memory_hint: false,
            controller: None,
        }
    }

    pub(super) fn new_restored_tab(
        id: i32,
        url: String,
        title: String,
        is_pinned: bool,
        zoom_factor: f64,
        is_lazy_sleeping: bool,
    ) -> Self {
        if url.eq_ignore_ascii_case(START_PAGE_URL) {
            return Self::new_start_tab(id);
        }
        let display_title = if !title.trim().is_empty() {
            title
        } else {
            let host = format_host_for_display(Some(&url), 32);
            if host.is_empty() {
                "New Tab".to_owned()
            } else {
                host
            }
        };
        let host_monogram = Self::compute_host_monogram(&url);
        let zoom_factor = if zoom_factor.is_finite() {
            zoom_factor.clamp(MINIMUM_SITE_ZOOM, MAXIMUM_SITE_ZOOM)
        } else {
            1.0
        };
        Self {
            id,
            title: SharedString::from(display_title),
            url,
            host_monogram,
            is_pinned,
            is_loading: false,
            is_audible: false,
            is_muted: false,
            is_sleeping: is_lazy_sleeping,
            crashed_reason: None,
            is_reader_mode: false,
            can_go_back: false,
            can_go_forward: false,
            favicon_key: None,
            last_active_utc_ns: Some(current_utc_ns()),
            consecutive_suspend_failures: 0,
            scroll_snapshot: None,
            pending_scroll_restore: None,
            pending_scroll_capture: None,
            pending_suspend: None,
            zoom_factor,
            low_memory_hint: false,
            controller: None,
        }
    }

    pub(super) fn is_start_page(&self) -> bool {
        self.url.eq_ignore_ascii_case(START_PAGE_URL)
    }

    pub(super) fn set_url(&mut self, url: String) {
        self.url = url;
        self.host_monogram = Self::compute_host_monogram(&self.url);
    }

    pub(super) fn compute_host_monogram(url: &str) -> SharedString {
        if url.eq_ignore_ascii_case(START_PAGE_URL) {
            return SharedString::from("M");
        }
        let host = format_host_for_display(Some(url), 32);
        host.chars()
            .next()
            .map(|c| SharedString::from(c.to_ascii_uppercase().to_string()))
            .unwrap_or_else(|| SharedString::from("W"))
    }

    pub(super) fn slot_status(&self) -> PaneSlotStatus {
        if let Some(reason) = self.crashed_reason.as_ref() {
            PaneSlotStatus::Crashed {
                reason: reason.clone(),
            }
        } else if self.is_sleeping {
            PaneSlotStatus::Sleeping
        } else if self.is_start_page() && self.controller.is_none() {
            PaneSlotStatus::StartPage
        } else {
            PaneSlotStatus::Live
        }
    }
}

impl BrowserWindow {
    pub(super) fn active_tab(&self) -> Option<&TabRecord> {
        self.tabs.iter().find(|t| t.id == self.active_tab_id)
    }

    pub(super) fn active_tab_mut(&mut self) -> Option<&mut TabRecord> {
        self.tabs.iter_mut().find(|t| t.id == self.active_tab_id)
    }

    pub(crate) fn live_webview_controller_count(&self) -> usize {
        self.tabs.iter().filter(|t| t.controller.is_some()).count()
    }

    pub(super) fn sync_open_tabs_to_state(&mut self) -> bool {
        if self.config.is_private
            || self.config.self_test_url.is_some()
            || self.config.self_test_phase4_url.is_some()
        {
            return false;
        }

        let mut pinned_entries: Vec<(i32, String)> = Vec::new();
        let mut unpinned_entries: Vec<(i32, String)> = Vec::new();
        for tab in &self.tabs {
            if tab.is_pinned && !tab.is_start_page() {
                pinned_entries.push((tab.id, tab.url.clone()));
            } else {
                unpinned_entries.push((tab.id, tab.url.clone()));
            }
        }
        let pinned_open_tab_count = i32::try_from(pinned_entries.len()).unwrap_or(i32::MAX);
        pinned_entries.extend(unpinned_entries);
        let ordered = pinned_entries;

        let open_tabs: Vec<String> = ordered.iter().map(|(_, url)| url.clone()).collect();
        let active_tab_index = ordered
            .iter()
            .position(|(id, _)| *id == self.active_tab_id)
            .and_then(|idx| i32::try_from(idx).ok());

        let multi_view_layout = if self.multi_view.is_multi_view_active() {
            let pane_tab_indices: Vec<i32> = self
                .multi_view
                .visible_tab_ids()
                .iter()
                .filter_map(|tab_id| {
                    ordered
                        .iter()
                        .position(|(id, _)| id == tab_id)
                        .and_then(|idx| i32::try_from(idx).ok())
                })
                .collect();
            if pane_tab_indices.len() >= 2 {
                let preset_name = match pane_tab_indices.len() {
                    2 => "Split",
                    3 => "Tri",
                    _ => "Quad",
                };
                Some(SavedMultiViewLayout::new(
                    preset_name,
                    pane_tab_indices,
                    i32::try_from(self.multi_view.focused_pane_index()).unwrap_or(0),
                    self.multi_view.horizontal_split_ratio(),
                    self.multi_view.vertical_split_ratio(),
                ))
            } else {
                None
            }
        } else {
            None
        };

        if self.state.open_tabs == open_tabs
            && self.state.active_tab_index == active_tab_index
            && self.state.pinned_open_tab_count == pinned_open_tab_count
            && self.state.multi_view_layout == multi_view_layout
        {
            return false;
        }

        self.state.open_tabs = open_tabs;
        self.state.active_tab_index = active_tab_index;
        self.state.pinned_open_tab_count = pinned_open_tab_count;
        self.state.multi_view_layout = multi_view_layout;
        self.state_revision += 1;
        true
    }

    pub(super) fn persist_open_tabs_state(&mut self) {
        if self.sync_open_tabs_to_state()
            && let Some(store) = self.state_store.as_ref()
            && let Ok(store) = store.lock()
        {
            let _ = store.queue_save(self.state.clone());
        }
    }

    pub(crate) fn navigate_active_tab(
        &mut self,
        raw_input: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_suggestion_popup(cx);
        let provider = self.state.search_provider_id.as_str();
        let resolved = resolve_address_with_provider(raw_input, Some(provider));
        let Some(target_url) = resolved.url else {
            return;
        };
        if target_url.is_empty() {
            return;
        }

        if target_url.eq_ignore_ascii_case(START_PAGE_URL) {
            if let Some(tab) = self.active_tab_mut() {
                tab.set_url(START_PAGE_URL.to_owned());
                tab.title = SharedString::from("Start Page");
                tab.is_loading = false;
                tab.is_reader_mode = false;
                tab.crashed_reason = None;
                if let Some(ctrl) = tab.controller.as_mut() {
                    let _ = ctrl.set_visible(false);
                }
            }
            self.omnibox.update(cx, |o, cx| o.set_text("", cx));
            self.persist_open_tabs_state();
            cx.notify();
            return;
        }

        self.backdrop_lease.release();

        if self.main_hwnd.is_none() {
            return;
        }

        let active_id = self.active_tab_id;
        let needs_controller = self.active_tab().is_some_and(|t| t.controller.is_none());

        let reduce_motion = self.state.reduce_website_motion_enabled;
        let adblock_enabled = self.state.ad_block_enabled;
        let exception_hosts = self.state.ad_block_exception_hosts.clone();
        if let Some(tab) = self.active_tab_mut() {
            tab.set_url(target_url.clone());
            tab.is_loading = true;
            tab.is_sleeping = false;
            tab.crashed_reason = None;
            tab.is_reader_mode = false;
            if let Some(ctrl) = tab.controller.as_mut() {
                let _ = ctrl.begin_sync_document_start_scripts(
                    Some(&target_url),
                    reduce_motion,
                    adblock_enabled,
                    None,
                    &exception_hosts,
                    &[],
                );
                let _ = ctrl.navigate(&target_url);
            }
        }

        if needs_controller {
            if self.webview_env.is_none() && self.pending_webview_env.is_none() {
                match WinWebViewEnvironment::begin_create_default(&self.config.user_data_folder) {
                    Ok(pending_env) => {
                        self.pending_webview_env = Some(pending_env);
                    }
                    Err(err) => {
                        let msg = format!("WebView2 environment start failed: {err}");
                        let _ = self.config.diagnostics_log.write_entry("webview2", &msg);
                        #[cfg(debug_assertions)]
                        eprintln!("[misha-app] {msg}");
                        if let Some(tab) = self.active_tab_mut() {
                            tab.is_loading = false;
                            tab.crashed_reason = Some(format!("WebView2 init failed: {err}"));
                        }
                        cx.notify();
                        return;
                    }
                }
            }
            if let Some((_, url_slot)) = self
                .pending_navigations
                .iter_mut()
                .find(|(id, _)| *id == active_id)
            {
                *url_slot = target_url.clone();
            } else {
                self.pending_navigations
                    .push((active_id, target_url.clone()));
            }
            // Start controller immediately if environment is already ready (still non-blocking).
            let _ = self.poll_pending_webview_creations(window, cx);
        }

        let _ = self.sync_all_pane_bounds(window);
        self.omnibox.update(cx, |o, cx| o.set_text(target_url, cx));
        self.persist_open_tabs_state();
        cx.notify();
    }

    pub(super) fn activate_tab(&mut self, tab_id: i32, window: &mut Window, cx: &mut Context<Self>) {
        self.pending_history_menu = None;
        self.close_suggestion_popup(cx);
        self.close_zoom_popup(cx);
        if !self.tabs.iter().any(|t| t.id == tab_id) {
            return;
        }
        let prev_active_id = self.active_tab_id;
        let now_ns = current_utc_ns();
        if prev_active_id != tab_id
            && let Some(prev) = self.tabs.iter_mut().find(|t| t.id == prev_active_id)
        {
            prev.last_active_utc_ns = Some(now_ns);
        }

        self.active_tab_id = tab_id;
        self.mru_model.observe_activation(tab_id);

        if let Some(pane_idx) = self.multi_view.index_of_tab(tab_id) {
            self.multi_view.focus_pane(pane_idx);
        } else if !self.multi_view.is_multi_view_active() {
            self.multi_view.set_single(tab_id);
        } else {
            let focused = self.multi_view.focused_pane_index();
            self.multi_view.assign_tab_to_pane(focused, tab_id);
        }

        // Wake sleeping/discarded tab, restore NORMAL memory target, and update last-active timestamp.
        let mut wake_recreate_url: Option<String> = None;
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
            tab.last_active_utc_ns = Some(now_ns);
            tab.pending_scroll_capture = None;
            if tab.pending_suspend.is_some() {
                tab.is_sleeping = false;
                if let Some(ctrl) = tab.controller.as_mut() {
                    let _ = ctrl.set_visible(true);
                }
            }
            if tab.low_memory_hint {
                tab.low_memory_hint = false;
            }
            if let Some(ctrl) = tab.controller.as_mut() {
                let _ = ctrl.set_low_memory_usage_target(false);
            }
            if tab.is_sleeping {
                tab.is_sleeping = false;
                tab.consecutive_suspend_failures = 0;
                if let Some(ctrl) = tab.controller.as_mut() {
                    let _ = ctrl.resume();
                    if let Some(snap) = tab.scroll_snapshot.take() {
                        let _ = ctrl.restore_scroll_snapshot(snap);
                    }
                } else if !tab.is_start_page() {
                    tab.pending_scroll_restore = tab.scroll_snapshot.take();
                    tab.is_loading = true;
                    wake_recreate_url = Some(tab.url.clone());
                }
            }
        }

        if let Some(url) = wake_recreate_url {
            self.ensure_controller_for_tab(tab_id, &url, window, cx);
        }

        self.apply_memory_targets();

        let active_is_start = self.active_tab().is_some_and(TabRecord::is_start_page);
        let active_url = self
            .active_tab()
            .map(|t| t.url.clone())
            .unwrap_or_else(|| START_PAGE_URL.to_owned());

        if active_is_start {
            self.omnibox.update(cx, |o, cx| o.set_text("", cx));
        } else {
            self.backdrop_lease.release();
            self.omnibox.update(cx, |o, cx| o.set_text(active_url, cx));
        }
        let _ = self.sync_all_pane_bounds(window);
        self.persist_open_tabs_state();
        cx.notify();
    }

    pub(super) fn ensure_controller_for_tab(
        &mut self,
        tab_id: i32,
        target_url: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.main_hwnd.is_none() {
            return;
        }
        if self.webview_env.is_none() && self.pending_webview_env.is_none() {
            match WinWebViewEnvironment::begin_create_default(&self.config.user_data_folder) {
                Ok(pending_env) => {
                    self.pending_webview_env = Some(pending_env);
                }
                Err(err) => {
                    let msg = format!("WebView2 environment start failed: {err}");
                    let _ = self.config.diagnostics_log.write_entry("webview2", &msg);
                    #[cfg(debug_assertions)]
                    eprintln!("[misha-app] {msg}");
                    if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
                        tab.is_loading = false;
                        tab.crashed_reason = Some(format!("WebView2 init failed: {err}"));
                    }
                    return;
                }
            }
        }
        if let Some((_, url_slot)) = self
            .pending_navigations
            .iter_mut()
            .find(|(id, _)| *id == tab_id)
        {
            *url_slot = target_url.to_owned();
        } else {
            self.pending_navigations
                .push((tab_id, target_url.to_owned()));
        }
        let _ = self.poll_pending_webview_creations(window, cx);
    }

    fn apply_memory_targets(&mut self) {
        let mode = resolve_mode(
            self.state.memory_saver_enabled,
            self.state.ultra_light_mode_enabled.unwrap_or(false),
        );
        let visible_ids: Vec<i32> = self.multi_view.visible_tab_ids().to_vec();
        let has_active_download = self.downloads.iter().any(|d| !d.state.is_terminal());
        for tab in &mut self.tabs {
            let Some(ctrl) = tab.controller.as_mut() else {
                continue;
            };
            let is_foreground = tab.id == self.active_tab_id || visible_ids.contains(&tab.id);
            let requires_bg = tab.is_audible || tab.is_pinned || has_active_download;
            let low = should_use_low_memory_target(
                mode,
                is_foreground,
                requires_bg,
                tab.consecutive_suspend_failures,
            );
            if is_foreground {
                tab.low_memory_hint = false;
                let _ = ctrl.set_low_memory_usage_target(false);
            } else {
                tab.low_memory_hint = low;
                let _ = ctrl.set_low_memory_usage_target(low);
            }
        }
    }

    pub(super) fn run_tab_lifecycle_sweep(&mut self) -> bool {
        if self.config.self_test_url.is_some() || self.config.self_test_phase4_url.is_some() {
            return false;
        }
        if self.last_lifecycle_sweep.elapsed() < Duration::from_secs(20) {
            return false;
        }
        self.last_lifecycle_sweep = Instant::now();

        let mode = resolve_mode(
            self.state.memory_saver_enabled,
            self.state.ultra_light_mode_enabled.unwrap_or(false),
        );
        if mode == TabLifecycleMode::Off {
            return false;
        }

        let now_utc_ns = current_utc_ns();
        let visible_ids: Vec<i32> = self.multi_view.visible_tab_ids().to_vec();

        // Proactive background low-memory target: after 60 s inactive, hint LOW once
        // for any live, non-visible, non-audible, non-pinned, non-sleeping tab.
        for tab in &mut self.tabs {
            let is_visible = tab.id == self.active_tab_id || visible_ids.contains(&tab.id);
            if is_visible {
                if tab.low_memory_hint {
                    tab.low_memory_hint = false;
                    if let Some(ctrl) = tab.controller.as_mut() {
                        let _ = ctrl.set_low_memory_usage_target(false);
                    }
                }
                continue;
            }
            let inactive_secs = tab
                .last_active_utc_ns
                .map(|last| (now_utc_ns.saturating_sub(last)) / 1_000_000_000)
                .unwrap_or(0);
            if should_apply_proactive_low_memory_hint(
                is_visible,
                tab.is_audible,
                tab.is_pinned,
                tab.is_sleeping,
                tab.low_memory_hint,
                inactive_secs,
            ) && let Some(ctrl) = tab.controller.as_mut()
            {
                let _ = ctrl.set_low_memory_usage_target(true);
                tab.low_memory_hint = true;
            }
        }

        let mru_order = self.mru_model.order();
        let has_active_download = self.downloads.iter().any(|d| !d.state.is_terminal());

        let snapshots: Vec<TabLifecycleSnapshot> = self
            .tabs
            .iter()
            .map(|tab| {
                let is_initializing = self.pending_controllers.iter().any(|p| p.tab_id == tab.id)
                    || self.pending_navigations.iter().any(|(id, _)| *id == tab.id);
                let protected_resident_rank = mru_order
                    .iter()
                    .position(|&id| id == tab.id)
                    .map(|idx| idx as i32)
                    .unwrap_or(-1);
                TabLifecycleSnapshot {
                    id: tab.id,
                    last_active_utc_ns: tab.last_active_utc_ns,
                    is_active: tab.id == self.active_tab_id,
                    is_closed: false,
                    is_loading: tab.is_loading,
                    is_initializing,
                    is_audible: tab.is_audible,
                    has_active_download,
                    has_core: tab.controller.is_some(),
                    is_suspended: tab.is_sleeping && tab.controller.is_some(),
                    keep_awake: tab.is_pinned,
                    protected_resident_rank,
                    is_visible_in_pane: visible_ids.contains(&tab.id),
                }
            })
            .collect();

        let mem = query_system_memory_status();
        let decisions = plan_sweep(
            &snapshots,
            mode,
            now_utc_ns,
            mem.memory_load_percent,
            mem.is_valid,
            mem.total_physical_bytes,
            mem.logical_processor_count,
            4,
        );
        if decisions.is_empty() {
            return false;
        }

        let mut changed = false;
        for decision in decisions {
            let Some(tab) = self.tabs.iter_mut().find(|t| t.id == decision.id) else {
                continue;
            };
            if tab.pending_scroll_capture.is_some() || tab.pending_suspend.is_some() {
                continue;
            }
            match decision.action {
                TabLifecycleAction::Suspend => {
                    if let Some(ctrl) = tab.controller.as_mut() {
                        if tab.scroll_snapshot.is_none()
                            && let Ok(pending) = ctrl.begin_capture_scroll_snapshot()
                        {
                            tab.pending_scroll_capture =
                                Some((pending, TabLifecycleAction::Suspend));
                            changed = true;
                            continue;
                        }
                        let _ = ctrl.set_visible(false);
                        match ctrl.begin_try_suspend() {
                            Ok(pending) => {
                                tab.pending_suspend = Some(pending);
                                changed = true;
                            }
                            Err(_) => {
                                tab.consecutive_suspend_failures =
                                    tab.consecutive_suspend_failures.saturating_add(1);
                                let _ = ctrl.set_low_memory_usage_target(true);
                            }
                        }
                    }
                }
                TabLifecycleAction::Discard => {
                    if let Some(ctrl) = tab.controller.as_mut()
                        && tab.scroll_snapshot.is_none()
                        && let Ok(pending) = ctrl.begin_capture_scroll_snapshot()
                    {
                        tab.pending_scroll_capture = Some((pending, TabLifecycleAction::Discard));
                        changed = true;
                        continue;
                    }
                    if let Some(mut ctrl) = tab.controller.take() {
                        let _ = ctrl.set_visible(false);
                        self.deferred_disposal.push(ctrl);
                        tab.is_sleeping = true;
                        tab.consecutive_suspend_failures = 0;
                        changed = true;
                    }
                }
            }
        }
        changed
    }

    pub(super) fn poll_pending_tab_lifecycle(&mut self) -> bool {
        let visible_ids: Vec<i32> = self.multi_view.visible_tab_ids().to_vec();
        let active_id = self.active_tab_id;
        let mut changed = false;

        for tab in &mut self.tabs {
            let is_still_inactive = tab.id != active_id && !visible_ids.contains(&tab.id);

            if let Some((mut pending, action)) = tab.pending_scroll_capture.take() {
                if let Some(res) = pending.try_complete() {
                    if let Ok(snap) = res {
                        tab.scroll_snapshot = Some(snap);
                    }
                    changed = true;
                    if is_still_inactive {
                        match action {
                            TabLifecycleAction::Suspend => {
                                if let Some(ctrl) = tab.controller.as_mut() {
                                    let _ = ctrl.set_visible(false);
                                    match ctrl.begin_try_suspend() {
                                        Ok(pending_suspend) => {
                                            tab.pending_suspend = Some(pending_suspend);
                                        }
                                        Err(_) => {
                                            tab.consecutive_suspend_failures =
                                                tab.consecutive_suspend_failures.saturating_add(1);
                                            let _ = ctrl.set_low_memory_usage_target(true);
                                        }
                                    }
                                }
                            }
                            TabLifecycleAction::Discard => {
                                if let Some(mut ctrl) = tab.controller.take() {
                                    let _ = ctrl.set_visible(false);
                                    self.deferred_disposal.push(ctrl);
                                    tab.is_sleeping = true;
                                    tab.consecutive_suspend_failures = 0;
                                }
                            }
                        }
                    }
                } else {
                    tab.pending_scroll_capture = Some((pending, action));
                }
            }

            if let Some(mut pending) = tab.pending_suspend.take() {
                if let Some(res) = pending.try_complete() {
                    changed = true;
                    if !is_still_inactive {
                        if let Some(ctrl) = tab.controller.as_mut() {
                            let _ = ctrl.resume();
                            let _ = ctrl.set_visible(true);
                        }
                        tab.is_sleeping = false;
                        tab.consecutive_suspend_failures = 0;
                    } else {
                        match res {
                            Ok(true) => {
                                tab.is_sleeping = true;
                                tab.consecutive_suspend_failures = 0;
                            }
                            Ok(false) | Err(_) => {
                                tab.consecutive_suspend_failures =
                                    tab.consecutive_suspend_failures.saturating_add(1);
                                if let Some(ctrl) = tab.controller.as_mut() {
                                    let _ = ctrl.set_low_memory_usage_target(true);
                                }
                            }
                        }
                    }
                } else {
                    tab.pending_suspend = Some(pending);
                }
            }
        }
        changed
    }

    pub(crate) fn create_new_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_suggestion_popup(cx);
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        self.tabs.push(TabRecord::new_start_tab(id));
        self.activate_tab(id, window, cx);
        self.focus_omnibox_and_select(window, cx);
        self.persist_open_tabs_state();
    }

    pub(super) fn close_tab(&mut self, tab_id: i32, window: &mut Window, cx: &mut Context<Self>) {
        self.pending_history_menu = None;
        self.close_suggestion_popup(cx);
        self.pending_controllers.retain(|p| p.tab_id != tab_id);
        self.pending_navigations.retain(|(id, _)| *id != tab_id);
        // Cancel any queued permission prompts for the closing tab and advance FIFO queue.
        if self.permission_queue.cancel_for_tab(tab_id) {
            self.refresh_permission_prompt_popup(window, cx);
        }

        if let Some(pos) = self.tabs.iter().position(|t| t.id == tab_id) {
            let mut removed = self.tabs.remove(pos);
            if !self.config.is_private
                && self.config.self_test_url.is_none()
                && self.config.self_test_phase4_url.is_none()
                && !removed.is_start_page()
            {
                self.state.recently_closed.insert(
                    0,
                    ClosedTabEntry::new(
                        removed.title.to_string(),
                        removed.url.clone(),
                        jiff::Timestamp::now(),
                    ),
                );
                self.state.recently_closed.truncate(MAXIMUM_RECENTLY_CLOSED);
                self.state_revision += 1;
                if let Some(store) = self.state_store.as_ref()
                    && let Ok(store) = store.lock()
                {
                    let _ = store.queue_save(self.state.clone());
                }
            }
            if let Some(mut ctrl) = removed.controller.take() {
                // Hide immediately on frame 1 and defer COM Close() off the click hot-path.
                let _ = ctrl.set_visible(false);
                self.deferred_disposal.push(ctrl);
                (self.wake_ui)();
            }
            self.mru_model.remove(&tab_id);
            let remaining_ids: Vec<i32> = self.tabs.iter().map(|t| t.id).collect();
            let replacement = remaining_ids.first().copied();
            self.multi_view.handle_tab_closed(tab_id, replacement);

            if self.tabs.is_empty() {
                let id = self.next_tab_id;
                self.next_tab_id += 1;
                self.tabs.push(TabRecord::new_start_tab(id));
                self.multi_view.set_single(id);
                self.activate_tab(id, window, cx);
            } else if self.active_tab_id == tab_id {
                let next_id = self.tabs[pos.min(self.tabs.len() - 1)].id;
                self.activate_tab(next_id, window, cx);
            } else {
                let _ = self.sync_all_pane_bounds(window);
                cx.notify();
            }
            self.persist_open_tabs_state();
        }
    }

    pub(super) fn reopen_closed_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.recently_closed.is_empty() {
            return;
        }
        let entry = self.state.recently_closed.remove(0);
        self.state_revision += 1;
        if let Some(store) = self.state_store.as_ref()
            && let Ok(store) = store.lock()
        {
            let _ = store.queue_save(self.state.clone());
        }
        self.create_new_tab(window, cx);
        if !entry.url.trim().is_empty() {
            self.navigate_active_tab(&entry.url, window, cx);
        }
    }

    pub(super) fn active_tab_zoom_factor(&self) -> f64 {
        self.active_tab()
            .filter(|t| !t.is_start_page())
            .map(|t| t.zoom_factor)
            .unwrap_or(1.0)
    }

    pub(super) fn persist_zoom_for_url(&mut self, url: &str, factor: f64) {
        if self.config.is_private
            || self.config.self_test_url.is_some()
            || self.config.self_test_phase4_url.is_some()
        {
            return;
        }
        if upsert_site_zoom(&mut self.state.site_zoom, url, factor) {
            self.state_revision += 1;
            if let Some(store) = self.state_store.as_ref()
                && let Ok(store) = store.lock() {
                let _ = store.queue_save(self.state.clone());
            }
        }
    }

    pub(super) fn apply_zoom_for_active_tab(
        &mut self,
        new_factor: f64,
        show_popup: bool,
        auto_dismiss: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(url) = self
            .active_tab()
            .filter(|t| !t.is_start_page())
            .map(|t| t.url.clone())
        else {
            return;
        };

        let clamped = new_factor.clamp(MINIMUM_SITE_ZOOM, MAXIMUM_SITE_ZOOM);
        let factor = if (clamped - 1.0).abs() <= 0.005 {
            1.0
        } else {
            clamped
        };

        if let Some(tab) = self.active_tab_mut() {
            tab.zoom_factor = factor;
            if let Some(ctrl) = tab.controller.as_mut() {
                let _ = ctrl.set_zoom_factor(factor);
            }
        }

        self.persist_zoom_for_url(&url, factor);

        if show_popup {
            self.open_or_update_zoom_popup(None, auto_dismiss, window, cx);
        } else if let Some(hosted) = self.popups.zoom_popup.as_ref() {
            let _ = hosted.handle.update(cx, |view, _win, cx| {
                view.update_zoom(factor, cx);
            });
        }
        cx.notify();
    }

    pub(super) fn zoom_in_active_tab(
        &mut self,
        auto_dismiss: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let next = next_zoom_in(self.active_tab_zoom_factor());
        self.apply_zoom_for_active_tab(next, true, auto_dismiss, window, cx);
    }

    pub(super) fn zoom_out_active_tab(
        &mut self,
        auto_dismiss: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let next = next_zoom_out(self.active_tab_zoom_factor());
        self.apply_zoom_for_active_tab(next, true, auto_dismiss, window, cx);
    }

    pub(super) fn reset_zoom_active_tab(
        &mut self,
        auto_dismiss: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.apply_zoom_for_active_tab(1.0, true, auto_dismiss, window, cx);
    }

    // --- Multi-View 2.0 operations ---

    /// Ensures at least `target.pane_count()` tabs exist by creating renderer-free Start Page tabs
    /// as needed without displacing the user's currently active tab.
    pub(super) fn ensure_tabs_for_preset(&mut self, target: MultiViewPreset) {
        let needed = target.pane_count();
        while self.tabs.len() < needed {
            let id = self.next_tab_id;
            self.next_tab_id += 1;
            self.tabs.push(TabRecord::new_start_tab(id));
            if self.active_tab_id == 0 {
                self.active_tab_id = id;
                self.mru_model.observe_activation(id);
            }
        }
    }

    /// Auto-creates any missing Start Page tabs for `target`, keeps `active_tab_id` in Pane 1,
    /// and applies the Multi-View preset cleanly.
    pub(super) fn apply_multiview_preset_ensuring_tabs(
        &mut self,
        target: MultiViewPreset,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ensure_tabs_for_preset(target);
        let all_ids: Vec<i32> = self.tabs.iter().map(|t| t.id).collect();
        let ordered = ordered_tab_ids_for_preset(&all_ids, self.active_tab_id);
        self.apply_multiview_preset(target, &ordered, window, cx);
    }

    pub(super) fn reorder_dragged_tab_to_cursor_x(
        &mut self,
        tab_id: i32,
        cursor_x_logical: f32,
        window_width_logical: f32,
    ) -> Option<usize> {
        let current_idx = self.tabs.iter().position(|t| t.id == tab_id)?;
        if self.tabs.len() <= 1 {
            return None;
        }
        let brand_w = if self.config.is_private { 86.0 } else { 34.0 };
        let new_btn_w = 30.0;
        let drag_spacer_min = 32.0;
        let caption_w = self.metrics.caption_button_width_px * 3.0;
        let available =
            (window_width_logical - brand_w - new_btn_w - drag_spacer_min - caption_w).max(0.0);
        let pinned_count = self.tabs.iter().filter(|t| t.is_pinned).count();
        let unpinned_count = self.tabs.len() - pinned_count;
        let total_gaps = (self.tabs.len().saturating_sub(1) as f32) * 3.0;
        let pinned_total = pinned_count as f32 * self.metrics.pinned_tab_px;
        let unpinned_w = if unpinned_count > 0 {
            ((available - pinned_total - total_gaps).max(0.0) / unpinned_count as f32)
                .clamp(36.0, self.metrics.normal_tab_max_px)
        } else {
            self.metrics.normal_tab_max_px
        };

        let mut x = brand_w;
        let mut target_idx = self.tabs.len() - 1;
        for (idx, tab) in self.tabs.iter().enumerate() {
            let w = if tab.is_pinned {
                self.metrics.pinned_tab_px
            } else {
                unpinned_w
            };
            if cursor_x_logical < x + w * 0.5 {
                target_idx = idx;
                break;
            }
            x += w + 3.0;
        }

        target_idx = if self.tabs[current_idx].is_pinned {
            target_idx.min(pinned_count.saturating_sub(1))
        } else {
            target_idx.clamp(pinned_count, self.tabs.len() - 1)
        };

        if target_idx == current_idx {
            return None;
        }
        let tab = self.tabs.remove(current_idx);
        self.tabs.insert(target_idx, tab);
        Some(target_idx)
    }

    fn pick_filler_tab(&mut self, exclude: &[i32]) -> i32 {
        self.mru_model
            .order()
            .iter()
            .copied()
            .find(|id| !exclude.contains(id) && self.tabs.iter().any(|t| t.id == *id))
            .or_else(|| {
                self.tabs
                    .iter()
                    .find(|t| !exclude.contains(&t.id))
                    .map(|t| t.id)
            })
            .unwrap_or_else(|| {
                let id = self.next_tab_id;
                self.next_tab_id += 1;
                self.tabs.push(TabRecord::new_start_tab(id));
                id
            })
    }

    pub(super) fn complete_tab_drag_to_split(
        &mut self,
        tab_id: i32,
        zone: SplitDropZone,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.tabs.iter().any(|t| t.id == tab_id) {
            return;
        }
        let existing: Vec<i32> = self
            .multi_view
            .visible_tab_ids()
            .iter()
            .copied()
            .filter(|&id| id > 0 && self.tabs.iter().any(|t| t.id == id))
            .collect();
        let others: Vec<i32> = existing.iter().copied().filter(|&id| id != tab_id).collect();

        let (target_preset, ordered, focus_idx) = match self.multi_view.preset() {
            MultiViewPreset::Single => {
                let o0 = others
                    .first()
                    .copied()
                    .unwrap_or_else(|| self.pick_filler_tab(&[tab_id]));
                let (ord, focus) = match zone {
                    SplitDropZone::Left | SplitDropZone::TopLeft | SplitDropZone::BottomLeft => {
                        (vec![tab_id, o0], 0)
                    }
                    SplitDropZone::Right | SplitDropZone::TopRight | SplitDropZone::BottomRight => {
                        (vec![o0, tab_id], 1)
                    }
                };
                (MultiViewPreset::Split, ord, focus)
            }
            MultiViewPreset::Split => {
                let o0 = others
                    .first()
                    .copied()
                    .unwrap_or_else(|| self.pick_filler_tab(&[tab_id]));
                let o1 = others
                    .get(1)
                    .copied()
                    .filter(|&id| id != o0)
                    .unwrap_or_else(|| self.pick_filler_tab(&[tab_id, o0]));
                let (ord, focus) = match zone {
                    SplitDropZone::Left | SplitDropZone::TopLeft | SplitDropZone::BottomLeft => {
                        (vec![tab_id, o0, o1], 0)
                    }
                    SplitDropZone::TopRight | SplitDropZone::Right => (vec![o0, tab_id, o1], 1),
                    SplitDropZone::BottomRight => (vec![o0, o1, tab_id], 2),
                };
                (MultiViewPreset::Tri, ord, focus)
            }
            MultiViewPreset::Tri => {
                let o0 = others
                    .first()
                    .copied()
                    .unwrap_or_else(|| self.pick_filler_tab(&[tab_id]));
                let o1 = others
                    .get(1)
                    .copied()
                    .filter(|&id| id != o0)
                    .unwrap_or_else(|| self.pick_filler_tab(&[tab_id, o0]));
                let o2 = others
                    .get(2)
                    .copied()
                    .filter(|&id| id != o0 && id != o1)
                    .unwrap_or_else(|| self.pick_filler_tab(&[tab_id, o0, o1]));
                let (ord, focus) = match zone {
                    SplitDropZone::TopLeft | SplitDropZone::Left => (vec![tab_id, o0, o1, o2], 0),
                    SplitDropZone::TopRight | SplitDropZone::Right => (vec![o0, tab_id, o1, o2], 1),
                    SplitDropZone::BottomLeft => (vec![o0, o1, tab_id, o2], 2),
                    SplitDropZone::BottomRight => (vec![o0, o1, o2, tab_id], 3),
                };
                (MultiViewPreset::Quad, ord, focus)
            }
            MultiViewPreset::Quad => {
                let mut slots = existing;
                while slots.len() < 4 {
                    let next = self.pick_filler_tab(&slots);
                    slots.push(next);
                }
                slots.truncate(4);
                let target_slot = match zone {
                    SplitDropZone::TopLeft | SplitDropZone::Left => 0,
                    SplitDropZone::TopRight | SplitDropZone::Right => 1,
                    SplitDropZone::BottomLeft => 2,
                    SplitDropZone::BottomRight => 3,
                };
                if let Some(old_slot) = slots.iter().position(|&id| id == tab_id) {
                    slots.swap(old_slot, target_slot);
                } else {
                    slots[target_slot] = tab_id;
                }
                (MultiViewPreset::Quad, slots, target_slot)
            }
        };

        self.multi_view.apply_preset(target_preset, &ordered);
        self.multi_view.focus_pane(focus_idx);

        let mut to_recreate: Vec<(i32, String)> = Vec::new();
        for tid in &ordered {
            if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == *tid)
                && tab.is_sleeping
            {
                tab.is_sleeping = false;
                tab.consecutive_suspend_failures = 0;
                if let Some(ctrl) = tab.controller.as_mut() {
                    let _ = ctrl.resume();
                    if let Some(snap) = tab.scroll_snapshot.take() {
                        let _ = ctrl.restore_scroll_snapshot(snap);
                    }
                } else if !tab.is_start_page() {
                    tab.pending_scroll_restore = tab.scroll_snapshot.take();
                    tab.is_loading = true;
                    to_recreate.push((*tid, tab.url.clone()));
                }
            }
        }
        for (tid, url) in to_recreate {
            self.ensure_controller_for_tab(tid, &url, window, cx);
        }

        self.activate_tab(tab_id, window, cx);
        let _ = self.sync_all_pane_bounds(window);
        self.persist_open_tabs_state();
        cx.notify();
    }

    pub(crate) fn apply_multiview_preset(
        &mut self,
        preset: MultiViewPreset,
        ordered_tab_ids: &[i32],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.multi_view.apply_preset(preset, ordered_tab_ids);
        let focused_id = self.multi_view.focused_tab_id();
        if focused_id > 0 {
            self.active_tab_id = focused_id;
        }
        let _ = self.sync_all_pane_bounds(window);
        self.persist_open_tabs_state();
        cx.notify();
    }

    pub(crate) fn set_multiview_ratios(
        &mut self,
        horizontal: Option<f32>,
        vertical: Option<f32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.multi_view.set_split_ratios(horizontal, vertical);
        let _ = self.sync_all_pane_bounds(window);
        self.persist_open_tabs_state();
        cx.notify();
    }

    pub(crate) fn reset_multiview_ratios(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.multi_view.reset_ratios();
        let _ = self.sync_all_pane_bounds(window);
        self.persist_open_tabs_state();
        cx.notify();
    }

    pub(crate) fn toggle_maximize_focused_pane(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let _ = self.multi_view.toggle_focused_pane_maximized();
        let now_max = self.multi_view.is_focused_pane_maximized();
        let _ = self.sync_all_pane_bounds(window);
        self.persist_open_tabs_state();
        cx.notify();
        now_max
    }

    pub(crate) fn swap_focused_pane_with_next(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let swapped = self.multi_view.swap_focused_pane_with_next();
        if swapped {
            let _ = self.sync_all_pane_bounds(window);
            self.persist_open_tabs_state();
            cx.notify();
        }
        swapped
    }
}

/// Standard Chrome/Brave zoom step ladder (`25%`..=`300%`).
pub(super) const ZOOM_STEPS: &[f64] = &[
    0.25, 0.33, 0.50, 0.67, 0.75, 0.80, 0.90, 1.00, 1.10, 1.25, 1.40, 1.50, 1.75, 2.00, 2.50, 3.00,
];

/// Returns the next zoom step strictly greater than `current + 0.005`, clamped to `MAXIMUM_SITE_ZOOM`.
#[must_use]
pub(super) fn next_zoom_in(current: f64) -> f64 {
    ZOOM_STEPS
        .iter()
        .copied()
        .find(|&step| step > current + 0.005)
        .unwrap_or(MAXIMUM_SITE_ZOOM)
        .clamp(MINIMUM_SITE_ZOOM, MAXIMUM_SITE_ZOOM)
}

/// Returns the previous zoom step strictly less than `current - 0.005`, clamped to `MINIMUM_SITE_ZOOM`.
#[must_use]
pub(super) fn next_zoom_out(current: f64) -> f64 {
    ZOOM_STEPS
        .iter()
        .rev()
        .copied()
        .find(|&step| step < current - 0.005)
        .unwrap_or(MINIMUM_SITE_ZOOM)
        .clamp(MINIMUM_SITE_ZOOM, MAXIMUM_SITE_ZOOM)
}

/// Upserts or removes (when snapped to `1.0`) a per-host zoom entry in `entries`,
/// enforcing `MAXIMUM_SITE_ZOOM_ENTRIES`. Returns `true` if `entries` changed.
pub(super) fn upsert_site_zoom(entries: &mut Vec<SiteZoomEntry>, url: &str, factor: f64) -> bool {
    let Some(host) = SitePreferencePolicy::get_host(Some(url)) else {
        return false;
    };
    let clamped = factor.clamp(MINIMUM_SITE_ZOOM, MAXIMUM_SITE_ZOOM);
    let is_default = (clamped - 1.0).abs() <= 0.005;

    if let Some(pos) = entries
        .iter()
        .position(|e| e.host.eq_ignore_ascii_case(&host))
    {
        if is_default {
            entries.remove(pos);
            return true;
        }
        if (entries[pos].zoom_factor - clamped).abs() <= 0.0005 {
            return false;
        }
        entries[pos].zoom_factor = clamped;
        return true;
    }

    if is_default {
        return false;
    }

    entries.push(SiteZoomEntry {
        host,
        zoom_factor: clamped,
    });
    while entries.len() > MAXIMUM_SITE_ZOOM_ENTRIES {
        entries.remove(0);
    }
    true
}

/// Returns `true` when it is safe and beneficial to lazily pre-warm 1 standby WebView2 controller.
#[must_use]
pub(super) fn should_prewarm_standby_controller(
    is_private: bool,
    is_self_test: bool,
    live_controllers: usize,
    prewarmed_count: usize,
    memory_load_percent: u32,
    memory_valid: bool,
    elapsed_since_nav_ms: Option<u64>,
) -> bool {
    !is_private
        && !is_self_test
        && live_controllers >= 1
        && prewarmed_count == 0
        && (!memory_valid || memory_load_percent < 80)
        && elapsed_since_nav_ms.is_some_and(|ms| ms >= 2_000)
}

/// Returns `true` when an inactive background tab should proactively receive the `LOW`
/// WebView2 memory target (`>= 60 s` inactive, live, non-visible, non-audible, non-pinned).
#[must_use]
pub(super) const fn should_apply_proactive_low_memory_hint(
    is_visible: bool,
    is_audible: bool,
    is_pinned: bool,
    is_sleeping: bool,
    low_memory_hint: bool,
    inactive_secs: i64,
) -> bool {
    !is_visible
        && !is_audible
        && !is_pinned
        && !is_sleeping
        && !low_memory_hint
        && inactive_secs >= 60
}

pub(super) fn ordered_tab_ids_for_preset(tab_ids: &[i32], active_tab_id: i32) -> Vec<i32> {
    let mut ordered = Vec::with_capacity(tab_ids.len());
    if tab_ids.contains(&active_tab_id) {
        ordered.push(active_tab_id);
    }
    for &id in tab_ids {
        if id != active_tab_id {
            ordered.push(id);
        }
    }
    ordered
}

pub(super) fn current_utc_ns() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos().min(i64::MAX as u128) as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multiview_cycle_auto_creates_tabs_and_preserves_active_tab_in_pane_one() {
        let mut tabs = vec![10];
        let mut next_id = 11;
        let active_id = 10;
        let mut mv = MultiViewState::default();
        mv.set_single(active_id);

        let cycle = [
            (MultiViewPreset::Split, 2usize),
            (MultiViewPreset::Tri, 3usize),
            (MultiViewPreset::Quad, 4usize),
            (MultiViewPreset::Single, 1usize),
        ];

        for (target, expected_panes) in cycle {
            while tabs.len() < target.pane_count() {
                tabs.push(next_id);
                next_id += 1;
            }
            let ordered = ordered_tab_ids_for_preset(&tabs, active_id);
            assert_eq!(ordered[0], active_id);
            mv.apply_preset(target, &ordered);
            assert_eq!(mv.preset(), target);
            assert_eq!(mv.visible_tab_ids().len(), expected_panes);
            assert_eq!(mv.visible_tab_ids()[0], active_id);
        }
    }

    #[test]
    fn zoom_ladder_steps_cleanly_across_boundaries_and_intermediate_values() {
        assert!((next_zoom_in(0.25) - 0.33).abs() < 1e-6);
        assert!((next_zoom_in(1.0) - 1.10).abs() < 1e-6);
        assert!((next_zoom_in(1.40) - 1.50).abs() < 1e-6);
        assert!((next_zoom_in(3.0) - 3.0).abs() < 1e-6);
        // Intermediate value from Ctrl+Wheel (e.g. 1.17 -> 1.25)
        assert!((next_zoom_in(1.17) - 1.25).abs() < 1e-6);

        assert!((next_zoom_out(3.0) - 2.50).abs() < 1e-6);
        assert!((next_zoom_out(1.40) - 1.25).abs() < 1e-6);
        assert!((next_zoom_out(1.0) - 0.90).abs() < 1e-6);
        assert!((next_zoom_out(0.25) - 0.25).abs() < 1e-6);
        // Intermediate value from Ctrl+Wheel (e.g. 1.17 -> 1.10)
        assert!((next_zoom_out(1.17) - 1.10).abs() < 1e-6);
    }

    #[test]
    fn site_zoom_upsert_reset_removal_and_cap() {
        let mut entries: Vec<SiteZoomEntry> = Vec::new();
        assert!(upsert_site_zoom(&mut entries, "https://example.com/page", 1.40));
        assert_eq!(entries.len(), 1);
        assert!((SitePreferencePolicy::get_zoom(&entries, Some("https://example.com/other")) - 1.40).abs() < 1e-6);

        // Updating same host replaces in-place
        assert!(upsert_site_zoom(&mut entries, "https://EXAMPLE.COM/x", 1.75));
        assert_eq!(entries.len(), 1);
        assert!((entries[0].zoom_factor - 1.75).abs() < 1e-6);

        // Resetting to 100% removes entry
        assert!(upsert_site_zoom(&mut entries, "https://example.com/", 1.0));
        assert!(entries.is_empty());
        assert!(!upsert_site_zoom(&mut entries, "https://example.com/", 1.0));

        // Enforces MAXIMUM_SITE_ZOOM_ENTRIES cap
        for i in 0..(MAXIMUM_SITE_ZOOM_ENTRIES + 5) {
            upsert_site_zoom(&mut entries, &format!("https://site{i}.example/"), 1.25);
        }
        assert_eq!(entries.len(), MAXIMUM_SITE_ZOOM_ENTRIES);
    }

    #[test]
    fn standby_prewarm_and_proactive_low_memory_guards_behave_safely() {
        // Cold Start Page (0 live controllers) must NEVER pre-warm.
        assert!(!should_prewarm_standby_controller(
            false,
            false,
            0,
            0,
            40,
            true,
            Some(5_000)
        ));
        // Private mode and self-tests must NEVER pre-warm.
        assert!(!should_prewarm_standby_controller(
            true,
            false,
            1,
            0,
            40,
            true,
            Some(5_000)
        ));
        assert!(!should_prewarm_standby_controller(
            false,
            true,
            1,
            0,
            40,
            true,
            Some(5_000)
        ));
        // High memory pressure (>= 80%) or already pre-warmed or < 2s since nav -> skip.
        assert!(!should_prewarm_standby_controller(
            false,
            false,
            1,
            0,
            85,
            true,
            Some(5_000)
        ));
        assert!(!should_prewarm_standby_controller(
            false,
            false,
            1,
            1,
            40,
            true,
            Some(5_000)
        ));
        assert!(!should_prewarm_standby_controller(
            false,
            false,
            1,
            0,
            40,
            true,
            Some(500)
        ));
        // Eligible: >= 1 live controller, 0 prewarmed, < 80% RAM, >= 2s idle after nav.
        assert!(should_prewarm_standby_controller(
            false,
            false,
            1,
            0,
            55,
            true,
            Some(2_000)
        ));

        // Proactive low-memory hint requires >= 60s inactive and no protection flags.
        assert!(should_apply_proactive_low_memory_hint(
            false, false, false, false, false, 60
        ));
        assert!(!should_apply_proactive_low_memory_hint(
            false, false, false, false, false, 59
        ));
        assert!(!should_apply_proactive_low_memory_hint(
            true, false, false, false, false, 120
        ));
        assert!(!should_apply_proactive_low_memory_hint(
            false, true, false, false, false, 120
        ));
        assert!(!should_apply_proactive_low_memory_hint(
            false, false, true, false, false, 120
        ));
        assert!(!should_apply_proactive_low_memory_hint(
            false, false, false, false, true, 120
        ));
    }
}

