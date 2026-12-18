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
                let _ = ctrl.sync_document_start_scripts(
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
                        eprintln!("[misha-app] WebView2 environment start failed: {err}");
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
        cx.notify();
    }

    pub(super) fn activate_tab(&mut self, tab_id: i32, window: &mut Window, cx: &mut Context<Self>) {
        self.close_suggestion_popup(cx);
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

        // Wake sleeping/discarded tab and update last-active timestamp.
        let mut wake_recreate_url: Option<String> = None;
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
            tab.last_active_utc_ns = Some(now_ns);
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
        cx.notify();
    }

    fn ensure_controller_for_tab(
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
                    eprintln!("[misha-app] WebView2 environment start failed: {err}");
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
            let _ = ctrl.set_low_memory_usage_target(low);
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
        let mru_order = self.mru_model.order();
        let has_active_download = self.downloads.iter().any(|d| !d.state.is_terminal());

        let snapshots: Vec<TabLifecycleSnapshot> = self
            .tabs
            .iter()
            .map(|tab| {
                let is_initializing = self.pending_controllers.iter().any(|(id, _, _)| *id == tab.id)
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
            match decision.action {
                TabLifecycleAction::Suspend => {
                    if let Some(ctrl) = tab.controller.as_mut() {
                        if tab.scroll_snapshot.is_none() {
                            tab.scroll_snapshot = ctrl.capture_scroll_snapshot().ok();
                        }
                        let _ = ctrl.set_visible(false);
                        match ctrl.try_suspend() {
                            Ok(true) => {
                                tab.is_sleeping = true;
                                tab.consecutive_suspend_failures = 0;
                                changed = true;
                            }
                            Ok(false) | Err(_) => {
                                tab.consecutive_suspend_failures =
                                    tab.consecutive_suspend_failures.saturating_add(1);
                                let _ = ctrl.set_low_memory_usage_target(true);
                            }
                        }
                    }
                }
                TabLifecycleAction::Discard => {
                    if let Some(mut ctrl) = tab.controller.take() {
                        if tab.scroll_snapshot.is_none() {
                            tab.scroll_snapshot = ctrl.capture_scroll_snapshot().ok();
                        }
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

    pub(crate) fn create_new_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_suggestion_popup(cx);
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        self.tabs.push(TabRecord::new_start_tab(id));
        self.activate_tab(id, window, cx);
    }

    pub(super) fn close_tab(&mut self, tab_id: i32, window: &mut Window, cx: &mut Context<Self>) {
        self.close_suggestion_popup(cx);
        // Cancel any queued permission prompts for the closing tab and advance FIFO queue.
        if self.permission_queue.cancel_for_tab(tab_id) {
            self.refresh_permission_prompt_popup(window, cx);
        }

        if let Some(pos) = self.tabs.iter().position(|t| t.id == tab_id) {
            let mut removed = self.tabs.remove(pos);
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
        }
    }

    // --- Multi-View 2.0 operations ---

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
        cx.notify();
    }

    pub(crate) fn reset_multiview_ratios(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.multi_view.reset_ratios();
        let _ = self.sync_all_pane_bounds(window);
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
            cx.notify();
        }
        swapped
    }
}

pub(super) fn current_utc_ns() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos().min(i64::MAX as u128) as i64)
        .unwrap_or(0)
}

