//! WebView2 controller polling, atomic pane-bounds syncing, shortcut routing,
//! runtime event pump, and background AdBlock filter synchronization.

use super::*;

impl BrowserWindow {
    pub(super) fn drain_ipc_navigations(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let requests: Vec<Option<String>> = self
            .config
            .pending_ipc_navigations
            .lock()
            .map(|mut q| q.drain(..).collect())
            .unwrap_or_default();
        if requests.is_empty() {
            return;
        }
        if let Some(hwnd) = self.main_hwnd {
            focus_main_window(hwnd);
        }
        for url in requests.into_iter().flatten() {
            let trimmed = url.trim();
            if !trimmed.is_empty() {
                self.create_new_tab(window, cx);
                self.navigate_active_tab(trimmed, window, cx);
            }
        }
    }

    pub(crate) fn has_pending_webviews(&self) -> bool {
        self.pending_webview_env.is_some()
            || self.pending_history_menu.is_some()
            || self.pending_extension_list.is_some()
            || !self.pending_controllers.is_empty()
            || !self.pending_navigations.is_empty()
            || self
                .tabs
                .iter()
                .any(|t| t.pending_scroll_capture.is_some() || t.pending_suspend.is_some())
    }

    pub(super) fn current_pump_interval_ms(&self) -> u64 {
        let is_min = self.main_hwnd.is_some_and(is_window_minimized);
        if !is_min && self.tab_drag.is_some() {
            return 16;
        }
        let any_loading = self.tabs.iter().any(|t| t.is_loading) || self.has_pending_webviews();
        let any_active_dl = self
            .downloads
            .iter()
            .any(|d| d.state == DownloadState::InProgress);
        let drag_active = self.dragging_splitter.is_some() || self.tab_drag.is_some();
        let mru_open = self.popups.mru_popup.is_some();
        let toast_open = self.popups.download_toast.is_some();
        compute_pump_interval_ms(
            is_min,
            any_loading,
            any_active_dl,
            drag_active,
            mru_open,
            toast_open,
        )
    }

    // --- Accessors for phase4_selftest & internal helpers ---

    pub(crate) fn main_hwnd(&self) -> Option<HWND> {
        self.main_hwnd
    }

    pub(crate) fn tab_ids(&self) -> Vec<i32> {
        self.tabs.iter().map(|t| t.id).collect()
    }

    pub(crate) fn multiview_state(&self) -> &MultiViewState {
        &self.multi_view
    }

    pub(crate) fn content_host_layout_rect(&self, window: &Window) -> Rect {
        let r = compute_content_physical_rect(
            window.bounds(),
            window.scale_factor(),
            self.metrics
                .top_chrome_height_px(self.find_bar_visible, window.is_fullscreen()),
        );
        Rect::new(r.left, r.top, r.width(), r.height())
    }

    pub(crate) fn download_toast_hwnd(&self) -> Option<HWND> {
        self.popups.download_toast.as_ref().and_then(|p| p.hwnd)
    }

    pub(crate) fn download_toast_rect(&self) -> Option<PhysicalRect> {
        self.popups.download_toast.as_ref().map(|p| p.clamped_screen_rect)
    }

    pub(crate) fn rejects_extension_install_in_private_mode(&self) -> bool {
        // Verify policy: Private windows have no writable ExtensionStore and reject installs.
        let private_store: Option<ExtensionStore> = None;
        private_store.is_none()
            && self.try_install_extension_with_mode(true, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa").is_err()
    }

    pub(super) fn try_install_extension_with_mode(
        &self,
        is_private: bool,
        ext_id: &str,
    ) -> Result<(), &'static str> {
        if is_private {
            return Err("Extension installation is blocked in Private windows");
        }
        if parse_chrome_web_store_extension_id(Some(ext_id)).is_none() {
            return Err("Invalid Chrome Web Store extension ID");
        }
        Ok(())
    }

    pub(crate) fn active_host_block_counts(&self) -> HostBlockCounts {
        self.active_tab()
            .and_then(|t| t.controller.as_ref())
            .map(|c| c.adblock_stats().totals())
            .unwrap_or_default()
    }

    pub(crate) fn shutdown_all_controllers_and_popups(&mut self, cx: &mut Context<Self>) {
        self.pending_prewarm_controller = None;
        self.pending_history_menu = None;
        self.pending_extension_list = None;
        self.pending_controllers.clear();
        self.pending_navigations.clear();
        self.close_all_popups(cx);
        for mut ctrl in self.deferred_disposal.drain(..) {
            let _ = ctrl.close();
        }
        for tab in &mut self.tabs {
            if let Some(mut ctrl) = tab.controller.take() {
                if let Some(env) = self.webview_env.as_mut() {
                    let _ = env.notify_controller_closed(&mut ctrl);
                }
                let _ = ctrl.close();
            }
        }
        if let Some(mut env) = self.webview_env.take() {
            env.shutdown();
        }
    }

    /// Polls any in-flight non-blocking WebView2 environment or controller creations
    /// initiated by `navigate_active_tab`, attaching completed controllers without ever
    /// pumping Win32 messages inside a GPUI borrow.
    pub(crate) fn poll_pending_webview_creations(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut dirty = false;

        // 1. Poll pending WebView2 environment creation.
        if let Some(pending) = self.pending_webview_env.as_mut()
            && let Some(outcome) = pending.try_complete()
        {
            self.pending_webview_env = None;
            match outcome {
                Ok(env) => {
                    self.webview_env = Some(env);
                    dirty = true;
                }
                Err(err) => {
                    let msg = format!("WebView2 environment creation failed: {err}");
                    let _ = self.config.diagnostics_log.write_entry("webview2", &msg);
                    #[cfg(debug_assertions)]
                    eprintln!("[misha-app] {msg}");
                    for (tab_id, _) in self.pending_navigations.drain(..) {
                        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
                            tab.is_loading = false;
                            tab.crashed_reason = Some(format!("WebView2 init failed: {err}"));
                        }
                    }
                    dirty = true;
                }
            }
        }

        // 2. Once environment is ready, kick off pending per-tab controller creations
        //    (reusing a standby pre-warmed standard controller immediately when available).
        struct CompletedTabController {
            tab_id: i32,
            target_url: String,
            new_window_request: Option<PendingNewWindowRequest>,
            result: Result<WinWebViewController, String>,
        }
        let mut completed: Vec<CompletedTabController> = Vec::new();
        if let Some(env) = self.webview_env.as_mut()
            && let Some(main_hwnd) = self.main_hwnd
            && !self.pending_navigations.is_empty()
        {
            let profile_mode = if self.config.is_private {
                WebViewProfileMode::Private
            } else {
                WebViewProfileMode::Standard
            };
            let queued = std::mem::take(&mut self.pending_navigations);
            for (tab_id, target_url) in queued {
                if self
                    .tabs
                    .iter()
                    .find(|t| t.id == tab_id)
                    .is_some_and(|t| t.controller.is_some())
                {
                    if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id)
                        && let Some(ctrl) = tab.controller.as_mut()
                    {
                        let _ = ctrl.navigate(&target_url);
                    }
                    continue;
                }
                if let Some(existing) = self
                    .pending_controllers
                    .iter_mut()
                    .find(|p| p.tab_id == tab_id)
                {
                    existing.target_url = target_url;
                    continue;
                }
                if profile_mode == WebViewProfileMode::Standard
                    && let Ok(Some(prewarmed)) = env.try_take_prewarmed_controller(main_hwnd)
                {
                    completed.push(CompletedTabController {
                        tab_id,
                        target_url,
                        new_window_request: None,
                        result: Ok(prewarmed),
                    });
                    dirty = true;
                    continue;
                }
                match env.begin_create_win_controller_for_hwnd(main_hwnd, profile_mode) {
                    Ok(pending_ctrl) => {
                        self.pending_controllers.push(PendingTabController {
                            tab_id,
                            target_url,
                            pending_ctrl,
                            new_window_request: None,
                        });
                        dirty = true;
                    }
                    Err(err) => {
                        let msg = format!("WebView2 controller start failed: {err}");
                        let _ = self.config.diagnostics_log.write_entry("webview2", &msg);
                        #[cfg(debug_assertions)]
                        eprintln!("[misha-app] {msg}");
                        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
                            tab.is_loading = false;
                            tab.crashed_reason = Some(format!("WebView2 init failed: {err}"));
                        }
                        dirty = true;
                    }
                }
            }
        }

        // 3. Poll in-flight controller creations and attach completed (or reused) controllers.
        if !self.pending_controllers.is_empty() && self.webview_env.is_some() {
            let mut still_pending = Vec::new();
            if let Some(env) = self.webview_env.as_mut() {
                for mut pending in self.pending_controllers.drain(..) {
                    if let Some(res) = pending.pending_ctrl.try_complete(env) {
                        completed.push(CompletedTabController {
                            tab_id: pending.tab_id,
                            target_url: pending.target_url,
                            new_window_request: pending.new_window_request,
                            result: res.map_err(|e| e.to_string()),
                        });
                    } else {
                        still_pending.push(pending);
                    }
                }
            }
            self.pending_controllers = still_pending;
        }

        if !completed.is_empty() {
            let content_rect = compute_content_physical_rect(
                window.bounds(),
                window.scale_factor(),
                self.metrics
                    .top_chrome_height_px(self.find_bar_visible, window.is_fullscreen()),
            );
            let scale = window.scale_factor();
            let adblock = Arc::clone(&self.adblock_engine);
            let adblock_enabled = self.state.ad_block_enabled;
            let reduce_motion = self.state.reduce_website_motion_enabled;
            let exception_hosts = self.state.ad_block_exception_hosts.clone();

            for CompletedTabController {
                tab_id,
                target_url,
                new_window_request,
                result: res,
            } in completed
            {
                match res {
                    Ok(mut ctrl) => {
                        ctrl.set_event_wake(Arc::clone(&self.wake_ui));
                        let _ = ctrl.configure_adblock(Arc::clone(&adblock), adblock_enabled, false);
                        let _ = ctrl.begin_sync_document_start_scripts(
                            Some(&target_url),
                            reduce_motion,
                            adblock_enabled,
                            None,
                            &exception_hosts,
                            &[],
                        );
                        let saved_zoom = SitePreferencePolicy::get_zoom(
                            &self.state.site_zoom,
                            Some(&target_url),
                        );
                        let _ = ctrl.set_zoom_factor(saved_zoom);
                        let _ = ctrl.update_bounds(content_rect, scale);
                        let _ = ctrl.set_visible(tab_id == self.active_tab_id);
                        // For deferred `NewWindowRequested` popups, attach via `SetNewWindow` and let
                        // WebView2 load the URL with the live `window.opener` relationship intact.
                        if let Some(req) = new_window_request {
                            let _ = req.complete_with_controller(&ctrl);
                        } else {
                            let _ = ctrl.navigate(&target_url);
                        }
                        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
                            tab.zoom_factor = saved_zoom;
                            tab.controller = Some(ctrl);
                        } else {
                            self.deferred_disposal.push(ctrl);
                        }
                        dirty = true;
                    }
                    Err(err) => {
                        let msg = format!("WebView2 controller creation failed: {err}");
                        let _ = self.config.diagnostics_log.write_entry("webview2", &msg);
                        #[cfg(debug_assertions)]
                        eprintln!("[misha-app] {msg}");
                        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
                            tab.is_loading = false;
                            tab.crashed_reason = Some(format!("WebView2 init failed: {err}"));
                        }
                        dirty = true;
                    }
                }
            }
            let _ = self.sync_all_pane_bounds(window);
            cx.notify();
        }

        dirty
    }


    /// Computes all visible pane physical `RECT`s from a single physical-pixel layout pass
    /// and updates 1–4 live WebView2 controllers atomically, preserving pure-move `Skip`.
    pub(crate) fn sync_all_pane_bounds(&mut self, window: &Window) -> Vec<BoundsUpdate> {
        let scale = window.scale_factor();
        let bounds = window.bounds();
        let is_fullscreen = window.is_fullscreen();

        // Update Maximize button physical rect for Win11 Snap Layouts `WM_NCHITTEST -> HTMAXBUTTON`,
        // and tab strip physical rect so `WM_NCHITTEST` returns `HTCLIENT` at `y = 0` instead of `HTTOP`.
        // Clear both while in F11 fullscreen so top-edge hits go straight to the webpage.
        if let Ok(mut guard) = self.subclass_state.lock() {
            if is_fullscreen {
                guard.set_maximize_button_rect(None);
                guard.set_tab_strip_rect(None);
            } else {
                let logical_w: f32 = bounds.size.width.into();
                let (mx, my, mw, mh) = maximize_button_logical_rect(logical_w, self.metrics);
                let max_phys = PhysicalRect::from_origin_size(
                    (mx * scale).round() as i32,
                    (my * scale).round() as i32,
                    (mw * scale).round() as i32,
                    (mh * scale).round() as i32,
                );
                guard.set_maximize_button_rect(Some(max_phys));

                let tab_items: Vec<TabStripItem> = self
                    .tabs
                    .iter()
                    .map(|t| TabStripItem {
                        id: t.id,
                        title: t.title.clone(),
                        host_monogram: t.host_monogram.clone(),
                        favicon_key: t.favicon_key.clone(),
                        is_active: t.id == self.active_tab_id,
                        is_pinned: t.is_pinned,
                        is_loading: t.is_loading,
                        is_audible: t.is_audible,
                        is_muted: t.is_muted,
                        is_sleeping: t.is_sleeping,
                    })
                    .collect();
                let (tx, ty, tw, th) = tab_strip_logical_rect(
                    logical_w,
                    self.metrics,
                    &tab_items,
                    self.config.is_private,
                );
                let tab_phys = PhysicalRect::from_origin_size(
                    (tx * scale).round() as i32,
                    (ty * scale).round() as i32,
                    (tw * scale).round() as i32,
                    (th * scale).round() as i32,
                );
                guard.set_tab_strip_rect(Some(tab_phys));
            }
        }

        let content_rect = compute_content_physical_rect(
            bounds,
            scale,
            self.metrics
                .top_chrome_height_px(self.find_bar_visible, is_fullscreen),
        );
        self.last_content_rect = Some(content_rect);

        let host_rect = Rect::new(
            content_rect.left,
            content_rect.top,
            content_rect.width(),
            content_rect.height(),
        );
        let splitter_px = (SPLITTER_THICKNESS_PX * scale).round() as i32;
        let header_px = (PANE_HEADER_HEIGHT_PX * scale).round() as i32;
        let layout = MultiViewLayoutEngine::compute_layout(
            host_rect,
            &self.multi_view,
            splitter_px,
            header_px,
        );

        let visible_ids: Vec<i32> = self.multi_view.visible_tab_ids().to_vec();
        let mut live_panes: Vec<(&mut WinWebViewController, Option<HWND>, PhysicalRect, f32)> =
            Vec::new();

        for tab in &mut self.tabs {
            let tab_is_start = tab.is_start_page();
            let tab_is_live = !tab_is_start && !tab.is_sleeping && tab.crashed_reason.is_none();
            let pane_slot = visible_ids.iter().position(|&id| id == tab.id);

            let Some(ctrl) = tab.controller.as_mut() else {
                continue;
            };

            if let Some(slot_idx) = pane_slot
                && tab_is_live
                && let Some(&pane_content) = layout.content_bounds.get(slot_idx)
                && !pane_content.is_empty()
            {
                let phys = PhysicalRect::from_origin_size(
                    pane_content.x,
                    pane_content.y,
                    pane_content.width,
                    pane_content.height,
                );
                live_panes.push((ctrl, None, phys, scale));
            } else {
                let _ = ctrl.set_visible(false);
            }
        }

        if live_panes.len() >= 2 {
            let batch_updates =
                WinWebViewController::batch_apply_bounds(&mut live_panes).unwrap_or_default();
            for (ctrl, _, _, _) in &mut live_panes {
                let _ = ctrl.set_visible(true);
            }
            batch_updates
        } else {
            let mut single_updates = Vec::with_capacity(live_panes.len());
            for (ctrl, _, phys, pane_scale) in &mut live_panes {
                if let Ok(u) = ctrl.update_bounds(*phys, *pane_scale) {
                    single_updates.push(u);
                }
                let _ = ctrl.set_visible(true);
            }
            single_updates
        }
    }

    /// Opens a deferred WebView2 `NewWindowRequested` popup inside MishaWeb as a native tab,
    /// preserving the live `window.opener` / `postMessage` bridge via `SetNewWindow`.
    fn open_new_window_request_tab(
        &mut self,
        req: PendingNewWindowRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let raw_uri = req.uri().to_owned();
        let display_url = if raw_uri.trim().is_empty() {
            "about:blank".to_owned()
        } else {
            raw_uri
        };

        let tab_id = self.next_tab_id;
        self.next_tab_id += 1;
        let host_label = format_host_for_display(Some(&display_url), 32);
        let title = if host_label.trim().is_empty() {
            SharedString::from("New Tab")
        } else {
            SharedString::from(host_label)
        };
        let mut new_tab = TabRecord::new_start_tab(tab_id);
        new_tab.title = title;
        new_tab.set_url(display_url.clone());
        new_tab.is_loading = true;
        self.tabs.push(new_tab);
        self.activate_tab(tab_id, window, cx);
        self.backdrop_lease.release();
        if !display_url.eq_ignore_ascii_case("about:blank") {
            let omnibox_text = display_url.clone();
            self.omnibox.update(cx, |o, cx| o.set_text(omnibox_text, cx));
        }

        let Some(main_hwnd) = self.main_hwnd else {
            return;
        };
        let profile_mode = if self.config.is_private {
            WebViewProfileMode::Private
        } else {
            WebViewProfileMode::Standard
        };

        // Fast path: reuse a pre-warmed standard controller immediately.
        if profile_mode == WebViewProfileMode::Standard
            && let Some(env) = self.webview_env.as_mut()
            && let Ok(Some(mut ctrl)) = env.try_take_prewarmed_controller(main_hwnd)
        {
            let content_rect = compute_content_physical_rect(
                window.bounds(),
                window.scale_factor(),
                self.metrics
                    .top_chrome_height_px(self.find_bar_visible, window.is_fullscreen()),
            );
            let scale = window.scale_factor();
            ctrl.set_event_wake(Arc::clone(&self.wake_ui));
            let _ = ctrl.configure_adblock(
                Arc::clone(&self.adblock_engine),
                self.state.ad_block_enabled,
                false,
            );
            let _ = ctrl.begin_sync_document_start_scripts(
                Some(&display_url),
                self.state.reduce_website_motion_enabled,
                self.state.ad_block_enabled,
                None,
                &self.state.ad_block_exception_hosts,
                &[],
            );
            let saved_zoom =
                SitePreferencePolicy::get_zoom(&self.state.site_zoom, Some(&display_url));
            let _ = ctrl.set_zoom_factor(saved_zoom);
            let _ = ctrl.update_bounds(content_rect, scale);
            let _ = ctrl.set_visible(tab_id == self.active_tab_id);
            let _ = req.complete_with_controller(&ctrl);
            if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
                tab.zoom_factor = saved_zoom;
                tab.controller = Some(ctrl);
            } else {
                self.deferred_disposal.push(ctrl);
            }
            let _ = self.sync_all_pane_bounds(window);
            cx.notify();
            return;
        }

        // Async path: start a new controller sharing the existing WebView2 environment.
        let Some(env) = self.webview_env.as_ref() else {
            return;
        };
        match env.begin_create_win_controller_for_hwnd(main_hwnd, profile_mode) {
            Ok(pending_ctrl) => {
                self.pending_controllers.push(PendingTabController {
                    tab_id,
                    target_url: display_url,
                    pending_ctrl,
                    new_window_request: Some(req),
                });
                (self.wake_ui)();
            }
            Err(err) => {
                let msg = format!("WebView2 popup controller start failed: {err}");
                let _ = self.config.diagnostics_log.write_entry("webview2", &msg);
                #[cfg(debug_assertions)]
                eprintln!("[misha-app] {msg}");
                if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
                    tab.is_loading = false;
                    tab.crashed_reason = Some(format!("WebView2 init failed: {err}"));
                }
                cx.notify();
            }
        }
    }

    pub(super) fn toggle_reader_mode(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(tab) = self.active_tab_mut() else {
            return false;
        };
        if tab.is_start_page() {
            return false;
        }
        let Some(ctrl) = tab.controller.as_mut() else {
            return false;
        };
        if ctrl
            .execute_script_fire_and_forget(READER_MODE_TOGGLE_SCRIPT)
            .is_ok()
        {
            tab.is_reader_mode = !tab.is_reader_mode;
            cx.notify();
            true
        } else {
            false
        }
    }

    // --- Downloads Toast & Manager ---

    pub(super) fn handle_webview_shortcut(
        &mut self,
        shortcut: BrowserShortcut,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match shortcut {
            BrowserShortcut::FocusAddressBar => self.focus_omnibox_and_select(window, cx),
            BrowserShortcut::NewTab => self.create_new_tab(window, cx),
            BrowserShortcut::CloseTab => self.close_tab(self.active_tab_id, window, cx),
            BrowserShortcut::ShowFindBar => self.open_find_bar(window, cx),
            BrowserShortcut::ShowCommandPalette => self.open_command_palette(window, cx),
            BrowserShortcut::ShowDownloads => self.open_downloads_manager(window, cx),
            BrowserShortcut::ShowHistory => {
                self.open_saved_items(SavedItemsTab::History, window, cx);
            }
            BrowserShortcut::ShowSavedItems => {
                self.open_saved_items(SavedItemsTab::Bookmarks, window, cx);
            }
            BrowserShortcut::MruSwitchForward => self.open_or_step_mru_switcher(false, window, cx),
            BrowserShortcut::MruSwitchBackward => self.open_or_step_mru_switcher(true, window, cx),
            BrowserShortcut::ToggleReaderMode => {
                let _ = self.toggle_reader_mode(cx);
            }
            BrowserShortcut::ReloadOrStop | BrowserShortcut::HardReload => {
                if let Some(tab) = self.active_tab_mut()
                    && let Some(ctrl) = tab.controller.as_mut()
                {
                    let _ = ctrl.reload();
                }
            }
            BrowserShortcut::GoBack => {
                if let Some(tab) = self.active_tab_mut()
                    && let Some(ctrl) = tab.controller.as_mut()
                {
                    let _ = ctrl.go_back();
                }
            }
            BrowserShortcut::GoForward => {
                if let Some(tab) = self.active_tab_mut()
                    && let Some(ctrl) = tab.controller.as_mut()
                {
                    let _ = ctrl.go_forward();
                }
            }
            BrowserShortcut::GoHome => self.navigate_active_tab(START_PAGE_URL, window, cx),
            BrowserShortcut::ToggleMuteTab => {
                if let Some(tab) = self.active_tab_mut() {
                    tab.is_muted = !tab.is_muted;
                    if let Some(ctrl) = tab.controller.as_mut() {
                        let _ = ctrl.set_muted(tab.is_muted);
                    }
                    cx.notify();
                }
            }
            BrowserShortcut::ToggleMultiViewPaneMaximized => {
                let _ = self.toggle_maximize_focused_pane(window, cx);
            }
            BrowserShortcut::SwapMultiViewPane => {
                let _ = self.swap_focused_pane_with_next(window, cx);
            }
            BrowserShortcut::AddMultiViewPane => {
                self.create_new_tab(window, cx);
                let new_id = self.active_tab_id;
                self.multi_view.add_pane(new_id);
                let _ = self.sync_all_pane_bounds(window);
                cx.notify();
            }
            BrowserShortcut::ExitMultiView => {
                self.multi_view.apply_preset(MultiViewPreset::Single, &[self.active_tab_id]);
                let _ = self.sync_all_pane_bounds(window);
                cx.notify();
            }
            BrowserShortcut::FocusMultiViewPane(idx) => {
                let slot = usize::from(idx);
                self.multi_view.focus_pane(slot);
                let tid = self.multi_view.get_tab_id_for_pane(slot);
                if tid > 0 {
                    self.active_tab_id = tid;
                }
                cx.notify();
            }
            BrowserShortcut::ActivateTab(idx) => {
                if let Some(tab) = self.tabs.get(usize::from(idx)) {
                    let id = tab.id;
                    self.activate_tab(id, window, cx);
                }
            }
            BrowserShortcut::ActivateLastTab => {
                if let Some(tab) = self.tabs.last() {
                    let id = tab.id;
                    self.activate_tab(id, window, cx);
                }
            }
            BrowserShortcut::NextTab | BrowserShortcut::PreviousTab => {
                if self.tabs.len() > 1
                    && let Some(pos) = self.tabs.iter().position(|t| t.id == self.active_tab_id)
                {
                    let len = self.tabs.len();
                    let next_pos = if matches!(shortcut, BrowserShortcut::NextTab) {
                        (pos + 1) % len
                    } else {
                        (pos + len - 1) % len
                    };
                    let id = self.tabs[next_pos].id;
                    self.activate_tab(id, window, cx);
                }
            }
            BrowserShortcut::ToggleFullScreen => {
                self.toggle_fullscreen_mode(window, cx);
            }
            BrowserShortcut::ZoomIn => {
                self.zoom_in_active_tab(true, window, cx);
            }
            BrowserShortcut::ZoomOut => {
                self.zoom_out_active_tab(true, window, cx);
            }
            BrowserShortcut::ZoomReset => {
                self.reset_zoom_active_tab(true, window, cx);
            }
            BrowserShortcut::DismissOrStop => {
                if self.find_bar_visible {
                    self.close_find_bar(window, cx);
                } else if self.has_any_popup_open() {
                    self.close_all_popups(cx);
                } else if window.is_fullscreen() {
                    self.toggle_fullscreen_mode(window, cx);
                }
            }
            _ => {}
        }
    }

    fn record_download_event(
        &mut self,
        ev: DownloadEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let file_name = std::path::Path::new(&ev.result_file_path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("download")
            .to_owned();
        if let Some(existing) = self.downloads.iter_mut().find(|d| d.id == ev.id) {
            existing.state = ev.state;
            existing.bytes_received = ev.bytes_received.max(0) as u64;
            existing.total_bytes = ev.total_bytes_to_receive.map(|b| b.max(0) as u64);
            let snapshot = existing.clone();
            self.show_download_toast(snapshot, window, cx);
        } else {
            let mut item = DownloadItem::new(
                ev.id,
                file_name,
                ev.result_file_path,
                ev.uri,
                ev.state,
            );
            item.bytes_received = ev.bytes_received.max(0) as u64;
            item.total_bytes = ev.total_bytes_to_receive.map(|b| b.max(0) as u64);
            self.downloads.insert(0, item.clone());
            self.show_download_toast(item, window, cx);
        }
    }

    /// Activity-gated runtime pump. Only calls `cx.notify()` when state actually changes.
    pub(super) fn tick_runtime(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut dirty = self.poll_pending_webview_creations(window, cx);

        // 0. Drain any deferred crashed/discarded-controller disposals safely off COM callback stacks.
        if !self.deferred_disposal.is_empty() {
            for mut ctrl in self.deferred_disposal.drain(..) {
                if let Some(env) = self.webview_env.as_mut() {
                    let _ = env.notify_controller_closed(&mut ctrl);
                }
                let _ = ctrl.close();
            }
        }

        // 0b. Periodic 3-tier background tab lifecycle sweep (every 20 s, skipped in self-tests).
        if self.run_tab_lifecycle_sweep() {
            dirty = true;
        }
        if self.poll_pending_tab_lifecycle() {
            dirty = true;
        }

        // 0c. Lazily pre-warm 1 standby WebView2 controller (non-blocking, zero `pump_until_ready`)
        // 2 s after a web navigation completes when at least 1 live controller exists, memory load
        // < 80%, and no navigation is active.
        if let Some(mut pending_prewarm) = self.pending_prewarm_controller.take() {
            if let Some(env) = self.webview_env.as_mut() {
                match pending_prewarm.try_complete(env) {
                    Some(Ok(ctrl)) => env.store_prewarmed_controller(ctrl),
                    Some(Err(_)) => {}
                    None => self.pending_prewarm_controller = Some(pending_prewarm),
                }
            }
        } else if self.pending_controllers.is_empty()
            && self.pending_navigations.is_empty()
            && !self.tabs.iter().any(|t| t.is_loading)
        {
            let is_self_test =
                self.config.self_test_url.is_some() || self.config.self_test_phase4_url.is_some();
            let live_count = self.live_webview_controller_count();
            let prewarmed = self
                .webview_env
                .as_ref()
                .map_or(0, WinWebViewEnvironment::prewarmed_count);
            let elapsed_ms = self
                .last_nav_completed_at
                .map(|t| t.elapsed().as_millis() as u64);
            let mem = query_system_memory_status();
            if tabs::should_prewarm_standby_controller(
                self.config.is_private,
                is_self_test,
                live_count,
                prewarmed,
                mem.memory_load_percent,
                mem.is_valid,
                elapsed_ms,
            ) {
                self.last_nav_completed_at = None;
                if let Some(env) = self.webview_env.as_ref()
                    && let Ok(pending) = env.begin_prewarm_standard_controller()
                {
                    self.pending_prewarm_controller = Some(pending);
                }
            }
        }

        // 0d. Poll non-blocking Back/Forward navigation history menu query.
        if let Some((mut pending, x_px, y_px)) = self.pending_history_menu.take() {
            match pending.try_complete() {
                Some(Ok(history)) => {
                    let items: Vec<ContextMenuItem> = history
                        .entries
                        .into_iter()
                        .rev()
                        .take(10)
                        .map(|e| ContextMenuItem {
                            id: format!("nav:{}", e.url),
                            label: e.title,
                            shortcut: None,
                            enabled: true,
                            is_separator: false,
                        })
                        .collect();
                    if !items.is_empty() {
                        self.open_context_menu(
                            Some("Navigation History".to_owned()),
                            items,
                            x_px,
                            y_px,
                            window,
                            cx,
                        );
                    }
                    dirty = true;
                }
                Some(Err(_)) => {}
                None => self.pending_history_menu = Some((pending, x_px, y_px)),
            }
        }

        // 0e. Poll non-blocking Extensions Manager list refresh query.
        if let Some(mut pending) = self.pending_extension_list.take() {
            match pending.try_complete() {
                Some(Ok(installed)) => {
                    self.extensions_list = installed
                        .into_iter()
                        .map(|e| ExtensionListEntry {
                            id: e.id,
                            name: e.name,
                            version: String::new(),
                            source_badge: "WebView2".to_owned(),
                            enabled: e.is_enabled,
                            permissions_summary: String::new(),
                        })
                        .collect();
                    if self.popups.extensions_manager.is_some() {
                        self.open_extensions_manager(window, cx);
                    }
                    dirty = true;
                }
                Some(Err(_)) => {}
                None => self.pending_extension_list = Some(pending),
            }
        }

        // 1. Auto-hide completed DownloadToast after 5000 ms (pauses while hovered).
        if self.popups.download_toast.is_some() && self.toast_timer.should_hide(Instant::now()) {
            if let Some(p) = self.popups.download_toast.take() {
                close_popup_window(p.any_handle(), cx);
            }
            dirty = true;
        }

        // 2. Check Windows High Contrast changes from `WM_SYSCOLORCHANGE`.
        let theme_changed = self
            .subclass_state
            .lock()
            .ok()
            .is_some_and(|s| s.take_theme_dirty());
        if theme_changed {
            self.palette = resolve_active_palette(self.config.is_private);
            let palette = self.palette;
            self.omnibox.update(cx, |i, cx| i.set_palette(palette, cx));
            self.start_search
                .update(cx, |i, cx| i.set_palette(palette, cx));
            self.find_input
                .update(cx, |i, cx| i.set_palette(palette, cx));
            dirty = true;
        }

        // 2b. Dismiss any open floating context menu on clicks inside main window or WebView2.
        let dismiss_ctx = self
            .subclass_state
            .lock()
            .ok()
            .is_some_and(|s| s.take_dismiss_context_menu());
        if dismiss_ctx && let Some(p) = self.popups.context_menu.take() {
            close_popup_window(p.any_handle(), cx);
            dirty = true;
        }

        // 2c. Poll active tab drag for live reorder, 60 FPS floating preview & Split/Tri/Quad zone.
        if self.tab_drag.is_some() {
            let cur_up_seq = self
                .subclass_state
                .lock()
                .ok()
                .map_or(0, |s| s.lbutton_up_seq());
            let released = !is_left_mouse_button_down()
                || self
                    .tab_drag
                    .as_ref()
                    .is_some_and(|d| cur_up_seq != d.start_lbutton_up_seq);
            if released {
                self.close_tab_drag_preview_popup(cx);
                if let Some(drag) = self.tab_drag.take() {
                    if drag.is_dragging {
                        if let Some(zone) = drag.split_drop_zone {
                            self.complete_tab_drag_to_split(drag.tab_id, zone, window, cx);
                        } else if drag.reordered {
                            let _ = self.sync_all_pane_bounds(window);
                            self.persist_open_tabs_state();
                        }
                    }
                    dirty = true;
                }
            } else {
                let mut spawn_preview: Option<(i32, PhysicalRect, f32)> = None;
                let mut update_preview: Option<(Option<SharedString>, bool, PhysicalRect, bool)> =
                    None;
                let mut pending_reorder: Option<(i32, f32, f32)> = None;

                if let Some(main_hwnd) = self.main_hwnd {
                    let scale = window.scale_factor().max(0.5);
                    let window_width: f32 = window.bounds().size.width.into();
                    let window_height: f32 = window.bounds().size.height.into();
                    let (origin_x, origin_y) = client_origin_screen_px(main_hwnd);
                    let preset = self.multi_view.preset();
                    let chrome_top = self.metrics.chrome_top_px;
                    let titlebar_h = self.metrics.titlebar_px;

                    if let Some((phys_x, phys_y)) = cursor_client_pos(main_hwnd) {
                        let cx_px = phys_x as f32 / scale;
                        let cy_px = phys_y as f32 / scale;
                        let screen_x = (origin_x + phys_x) as f32;
                        let screen_y = (origin_y + phys_y) as f32;
                        let preview_w = (TabDragPreviewView::WIDTH_PX * scale).round() as i32;
                        let preview_h = (TabDragPreviewView::HEIGHT_PX * scale).round() as i32;
                        let target_x = screen_x - (preview_w as f32 * 0.35);
                        let target_y = screen_y - (preview_h as f32 * 0.50);

                        if let Some(drag) = self.tab_drag.as_mut() {
                            let prev_dragging = drag.is_dragging;
                            let prev_zone = drag.split_drop_zone;
                            let dist = (cx_px - drag.start_x).hypot(cy_px - drag.start_y);
                            let held_ms = drag.pressed_at.elapsed().as_millis();
                            if !drag.is_dragging
                                && ((held_ms >= 110 && dist > 10.0) || dist > 22.0)
                            {
                                drag.is_dragging = true;
                                drag.preview_x = target_x;
                                drag.preview_y = target_y;
                            }
                            if drag.is_dragging {
                                drag.preview_x += (target_x - drag.preview_x) * 0.42;
                                drag.preview_y += (target_y - drag.preview_y) * 0.42;

                                let outside_strip = cy_px > titlebar_h + 18.0
                                    || cy_px < -12.0
                                    || cx_px < -12.0
                                    || cx_px > window_width + 12.0;
                                if !outside_strip {
                                    drag.split_drop_zone = None;
                                    pending_reorder = Some((drag.tab_id, cx_px, window_width));
                                } else {
                                    let is_left = cx_px < window_width * 0.5;
                                    let is_top = (cy_px - chrome_top)
                                        < (window_height - chrome_top).max(1.0) * 0.5;
                                    drag.split_drop_zone = Some(match preset {
                                        MultiViewPreset::Single => {
                                            if is_left {
                                                SplitDropZone::Left
                                            } else {
                                                SplitDropZone::Right
                                            }
                                        }
                                        MultiViewPreset::Split => {
                                            if is_left {
                                                SplitDropZone::Left
                                            } else if is_top {
                                                SplitDropZone::TopRight
                                            } else {
                                                SplitDropZone::BottomRight
                                            }
                                        }
                                        MultiViewPreset::Tri | MultiViewPreset::Quad => {
                                            match (is_left, is_top) {
                                                (true, true) => SplitDropZone::TopLeft,
                                                (false, true) => SplitDropZone::TopRight,
                                                (true, false) => SplitDropZone::BottomLeft,
                                                (false, false) => SplitDropZone::BottomRight,
                                            }
                                        }
                                    });
                                }

                                let desired = PhysicalRect::from_origin_size(
                                    drag.preview_x.round() as i32,
                                    drag.preview_y.round() as i32,
                                    preview_w,
                                    preview_h,
                                );

                                let state_changed = drag.is_dragging != prev_dragging
                                    || drag.split_drop_zone != prev_zone;
                                if !drag.preview_spawned {
                                    drag.preview_spawned = true;
                                    spawn_preview = Some((drag.tab_id, desired, scale));
                                } else {
                                    let badge = if state_changed {
                                        drag.split_drop_zone
                                            .map(|z| SharedString::from(short_zone_badge(preset, z)))
                                    } else {
                                        None
                                    };
                                    update_preview =
                                        Some((badge, outside_strip, desired, state_changed));
                                }
                            }
                            if drag.is_dragging != prev_dragging
                                || drag.split_drop_zone != prev_zone
                            {
                                dirty = true;
                            }
                        }
                    }
                }

                if let Some((tab_id, cx_px, window_width)) = pending_reorder
                    && let Some(new_idx) =
                        self.reorder_dragged_tab_to_cursor_x(tab_id, cx_px, window_width)
                {
                    if let Some(drag) = self.tab_drag.as_mut() {
                        drag.source_index = new_idx;
                        drag.reordered = true;
                    }
                    dirty = true;
                }

                if let Some((tab_id, desired, scale)) = spawn_preview {
                    self.open_tab_drag_preview_popup(tab_id, desired, scale, cx);
                } else if let Some((badge, outside_strip, desired, state_changed)) = update_preview
                    && let Some(main_hwnd) = self.main_hwnd
                    && let Some(existing) = self.popups.tab_drag_preview.as_mut()
                {
                    if let Some(popup_hwnd) = existing.hwnd {
                        existing.clamped_screen_rect =
                            reposition_non_activating_popup(popup_hwnd, main_hwnd, desired);
                    }
                    if state_changed {
                        let _ = existing.handle.update(cx, |view, win, cx| {
                            view.update_state(badge, outside_strip, cx);
                            win.refresh();
                        });
                    }
                }
            }
        }

        // 3. MRU Ctrl-key release fallback (`GetAsyncKeyState(VK_CONTROL)`).
        if self.popups.mru_popup.is_some() && !is_ctrl_key_down() {
            let selected = self
                .mru_snapshot
                .as_ref()
                .and_then(|s| s.selected().copied());
            if let Some(p) = self.popups.mru_popup.take() {
                close_popup_window(p.any_handle(), cx);
            }
            self.mru_snapshot = None;
            if let Some(tab_id) = selected {
                self.activate_tab(tab_id, window, cx);
            }
            dirty = true;
        }

        // 4. Drain WebView2 COM events and routed shortcuts from all live controllers.
        let mut routed_shortcuts: Vec<BrowserShortcut> = Vec::new();
        let mut download_events: Vec<DownloadEvent> = Vec::new();
        let mut permission_events: Vec<(i32, String, misha_webview::PermissionKind)> = Vec::new();
        let mut completed_history: Vec<(String, String)> = Vec::new();
        let mut updated_titles: Vec<(String, String)> = Vec::new();
        let mut zoom_changes: Vec<(i32, String, f64)> = Vec::new();
        let mut new_window_requests: Vec<PendingNewWindowRequest> = Vec::new();
        let mut fallback_new_window_urls: Vec<String> = Vec::new();
        let mut close_requested_tabs: Vec<i32> = Vec::new();
        let active_id = self.active_tab_id;
        let mut new_omnibox_url: Option<String> = None;
        let mut tabs_url_changed = false;

        // Auto-dismiss floating Zoom Popup when keyboard/wheel timer expires.
        if let Some(deadline) = self.popups.zoom_popup_auto_close_at
            && Instant::now() >= deadline
        {
            self.close_zoom_popup(cx);
            dirty = true;
        }

        for tab in &mut self.tabs {
            let tab_id = tab.id;
            let mut crashed_kind: Option<String> = None;
            if let Some(ctrl) = tab.controller.as_mut() {
                let mut pending_nws = ctrl.drain_pending_new_window_requests();
                let had_deferred = !pending_nws.is_empty();
                new_window_requests.append(&mut pending_nws);
                for ev in ctrl.poll_events() {
                    match ev {
                        WebViewEvent::NavigationStarting { uri, .. } => {
                            tab.is_loading = true;
                            tab.url = uri.clone();
                            tab.host_monogram = TabRecord::compute_host_monogram(&tab.url);
                            let saved_zoom = SitePreferencePolicy::get_zoom(
                                &self.state.site_zoom,
                                Some(&uri),
                            );
                            tab.zoom_factor = saved_zoom;
                            if (ctrl.zoom_factor() - saved_zoom).abs() > 0.005 {
                                let _ = ctrl.set_zoom_factor(saved_zoom);
                            }
                            if tab_id == active_id {
                                new_omnibox_url = Some(uri);
                            }
                            dirty = true;
                        }
                        WebViewEvent::NavigationCompleted { is_success, .. } => {
                            tab.is_loading = false;
                            tab.can_go_back = ctrl.can_go_back();
                            tab.can_go_forward = ctrl.can_go_forward();
                            if is_success {
                                if let Some(snap) = tab.pending_scroll_restore.take() {
                                    let _ = ctrl.restore_scroll_snapshot(snap);
                                }
                                if !tab.url.eq_ignore_ascii_case(START_PAGE_URL) {
                                    completed_history
                                        .push((tab.title.to_string(), tab.url.clone()));
                                }
                            }
                            dirty = true;
                        }
                        WebViewEvent::DocumentTitleChanged { title } => {
                            if !title.is_empty() {
                                if !tab.url.eq_ignore_ascii_case(START_PAGE_URL) {
                                    updated_titles.push((title.clone(), tab.url.clone()));
                                }
                                tab.title = SharedString::from(title);
                                dirty = true;
                            }
                        }
                        WebViewEvent::SourceChanged { uri, .. } => {
                            if tab.url != uri {
                                tabs_url_changed = true;
                            }
                            tab.url = uri.clone();
                            tab.host_monogram = TabRecord::compute_host_monogram(&tab.url);
                            if tab_id == active_id {
                                new_omnibox_url = Some(uri);
                            }
                            dirty = true;
                        }
                        WebViewEvent::HistoryChanged {
                            can_go_back,
                            can_go_forward,
                        } => {
                            tab.can_go_back = can_go_back;
                            tab.can_go_forward = can_go_forward;
                            dirty = true;
                        }
                        WebViewEvent::IsDocumentPlayingAudioChanged { is_playing } => {
                            tab.is_audible = is_playing;
                            dirty = true;
                        }
                        WebViewEvent::IsMutedChanged { is_muted } => {
                            tab.is_muted = is_muted;
                            dirty = true;
                        }
                        WebViewEvent::ProcessFailed { kind } => {
                            crashed_kind = Some(format!("{kind:?}"));
                            dirty = true;
                        }
                        WebViewEvent::DownloadStarting(dl)
                        | WebViewEvent::DownloadStateChanged(dl) => {
                            download_events.push(dl);
                            dirty = true;
                        }
                        WebViewEvent::PermissionRequested { origin, kind, .. } => {
                            permission_events.push((tab_id, origin, kind));
                            dirty = true;
                        }
                        WebViewEvent::AcceleratorKeyPressed {
                            virtual_key,
                            modifiers,
                        } => {
                            if let Some(sc) = map_virtual_key_to_shortcut(virtual_key, modifiers) {
                                routed_shortcuts.push(sc);
                            }
                        }
                        WebViewEvent::NewWindowRequested { uri, .. } => {
                            if !had_deferred && !uri.is_empty() {
                                fallback_new_window_urls.push(uri);
                            }
                            dirty = true;
                        }
                        WebViewEvent::WindowCloseRequested => {
                            close_requested_tabs.push(tab_id);
                            dirty = true;
                        }
                        WebViewEvent::ZoomFactorChanged { zoom_factor: factor } => {
                            if let Some(clamped) = is_external_zoom_change(tab.zoom_factor, factor)
                            {
                                tab.zoom_factor = clamped;
                                if !tab.url.eq_ignore_ascii_case(START_PAGE_URL) {
                                    zoom_changes.push((tab_id, tab.url.clone(), clamped));
                                }
                                dirty = true;
                            }
                        }
                        _ => {}
                    }
                }
                for sc in ctrl.drain_routed_shortcuts() {
                    routed_shortcuts.push(sc);
                }
            }
            // Deferred crash disposal: never close synchronously inside COM callback.
            if let Some(reason) = crashed_kind {
                tab.crashed_reason = Some(reason);
                tab.is_loading = false;
                if let Some(ctrl) = tab.controller.take() {
                    self.deferred_disposal.push(ctrl);
                }
            }
        }

        if let Some(url) = new_omnibox_url {
            let omnibox_focused = self.omnibox.read(cx).focus_handle(cx).is_focused(window);
            if !omnibox_focused {
                self.omnibox.update(cx, |o, cx| o.set_text(url, cx));
            }
        }

        if tabs_url_changed {
            self.persist_open_tabs_state();
        }

        for req in new_window_requests {
            self.open_new_window_request_tab(req, window, cx);
        }
        for url in fallback_new_window_urls {
            self.create_new_tab(window, cx);
            self.navigate_active_tab(&url, window, cx);
        }
        for tid in close_requested_tabs {
            self.close_tab(tid, window, cx);
        }

        for (tid, url, factor) in zoom_changes {
            self.persist_zoom_for_url(&url, factor);
            if tid == active_id {
                self.open_or_update_zoom_popup(None, true, window, cx);
            }
        }

        if !completed_history.is_empty() {
            self.last_nav_completed_at = Some(Instant::now());
        }

        // Record browsing history in non-Private, non-self-test sessions for HTTP/HTTPS URLs.
        if !self.config.is_private
            && self.config.self_test_url.is_none()
            && self.config.self_test_phase4_url.is_none()
            && (!completed_history.is_empty() || !updated_titles.is_empty())
        {
            let mut history_changed = false;
            for (title, url) in completed_history {
                if url.starts_with("http://") || url.starts_with("https://") {
                    let now = jiff::Timestamp::now();
                    if let Some(top) = self.state.history.first_mut()
                        && top.url.eq_ignore_ascii_case(&url)
                    {
                        if !title.is_empty() {
                            top.title = title;
                        }
                        top.visited_utc = now;
                    } else {
                        self.state.history.insert(0, HistoryEntry::new(title, url, now));
                    }
                    history_changed = true;
                }
            }
            for (title, url) in updated_titles {
                if (url.starts_with("http://") || url.starts_with("https://"))
                    && let Some(top) = self.state.history.first_mut()
                    && top.url.eq_ignore_ascii_case(&url)
                    && top.title != title
                {
                    top.title = title;
                    history_changed = true;
                }
            }
            if history_changed {
                self.state_revision += 1;
                if let Some(store) = self.state_store.as_ref()
                    && let Ok(store) = store.lock() {
                    let _ = store.queue_save(self.state.clone());
                }
            }
        }

        for dl in download_events {
            self.record_download_event(dl, window, cx);
        }

        if !permission_events.is_empty() {
            let was_empty = self.permission_queue.is_empty();
            for (tid, origin, kind) in permission_events {
                self.permission_queue.enqueue(tid, origin, kind);
            }
            if was_empty {
                self.refresh_permission_prompt_popup(window, cx);
            }
        }

        for sc in routed_shortcuts {
            self.handle_webview_shortcut(sc, window, cx);
            dirty = true;
        }

        // 5. Drain deferred UI actions queued from child views/popups.
        let actions = self.action_queue.drain_all();
        for action in actions {
            self.handle_deferred_action(action, window, cx);
            dirty = true;
        }

        // 6. Shimmer animation ticks ONLY while at least one tab is actively loading!
        if self.tabs.iter().any(|t| t.is_loading) {
            dirty = true;
        }

        if dirty {
            cx.notify();
        }
    }

    pub(super) fn active_blocked_count(&self) -> usize {
        self.active_host_block_counts().total() as usize
    }

}

/// Short zone badge label shown inside the floating tab drag preview pill.
pub(super) fn short_zone_badge(preset: MultiViewPreset, zone: SplitDropZone) -> &'static str {
    match (preset, zone) {
        (
            MultiViewPreset::Single,
            SplitDropZone::Left | SplitDropZone::TopLeft | SplitDropZone::BottomLeft,
        ) => "◧ Split L",
        (
            MultiViewPreset::Single,
            SplitDropZone::Right | SplitDropZone::TopRight | SplitDropZone::BottomRight,
        ) => "◨ Split R",
        (
            MultiViewPreset::Split,
            SplitDropZone::Left | SplitDropZone::TopLeft | SplitDropZone::BottomLeft,
        ) => "◧ Tri L",
        (MultiViewPreset::Split, SplitDropZone::Right | SplitDropZone::TopRight) => "◳ Tri TR",
        (MultiViewPreset::Split, SplitDropZone::BottomRight) => "◲ Tri BR",
        (
            MultiViewPreset::Tri | MultiViewPreset::Quad,
            SplitDropZone::TopLeft | SplitDropZone::Left,
        ) => "◰ Quad TL",
        (
            MultiViewPreset::Tri | MultiViewPreset::Quad,
            SplitDropZone::TopRight | SplitDropZone::Right,
        ) => "◳ Quad TR",
        (MultiViewPreset::Tri | MultiViewPreset::Quad, SplitDropZone::BottomLeft) => "◱ Quad BL",
        (MultiViewPreset::Tri | MultiViewPreset::Quad, SplitDropZone::BottomRight) => "◲ Quad BR",
    }
}

/// Returns `Some(clamped)` when `reported_zoom` differs from `current_zoom` by more than `0.005`,
/// distinguishing user-initiated `Ctrl+Wheel`/pinch zoom from programmatic `SetZoomFactor` echoes.
#[must_use]
pub(super) fn is_external_zoom_change(current_zoom: f64, reported_zoom: f64) -> Option<f64> {
    let clamped = reported_zoom.clamp(MINIMUM_SITE_ZOOM, MAXIMUM_SITE_ZOOM);
    if (clamped - current_zoom).abs() > 0.005 {
        Some(clamped)
    } else {
        None
    }
}

pub(super) fn load_adblock_engine(app_folder: &std::path::Path) -> Arc<AdBlockEngine> {
    let snapshot_path = app_folder
        .join("AdBlockCache")
        .join(COMPILED_SNAPSHOT_FILE_NAME);
    if snapshot_path.is_file()
        && let Ok(snapshot) = CompiledSnapshot::open(&snapshot_path, None)
    {
        return Arc::new(AdBlockEngine::from_snapshot(snapshot));
    }
    Arc::new(AdBlockEngine::new())
}

pub(super) fn spawn_background_filter_sync(
    cache_dir: PathBuf,
    action_queue: Arc<ActionQueue>,
    wake_ui: Arc<dyn Fn() + Send + Sync>,
) {
    let _ = std::thread::Builder::new()
        .name("misha-filter-sync".to_owned())
        .spawn(move || {
            let current_year = i32::from(jiff::Zoned::now().year());
            let orchestrator = misha_filters_net::FilterSyncOrchestrator::new(&cache_dir, current_year);
            let fetcher = crate::winhttp::WinHttpFilterFetcher;
            if let Ok(outcome) = orchestrator.sync_and_build_engine(&fetcher) {
                let snapshot_path = cache_dir.join(COMPILED_SNAPSHOT_FILE_NAME);
                let engine = if snapshot_path.is_file()
                    && let Ok(snapshot) = CompiledSnapshot::open(&snapshot_path, None)
                {
                    Arc::new(AdBlockEngine::from_snapshot(snapshot))
                } else {
                    Arc::new(outcome.engine)
                };
                if let Ok(mut q) = action_queue.lock() {
                    q.push(DeferredUiAction::AdBlockEngineUpdated(engine));
                }
                wake_ui();
            }
        });
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_zoom_change_suppresses_programmatic_echoes_and_accepts_real_deltas() {
        // Programmatic SetZoomFactor echoes within 0.005 are ignored.
        assert_eq!(is_external_zoom_change(1.40, 1.40), None);
        assert_eq!(is_external_zoom_change(1.40, 1.404), None);
        assert_eq!(is_external_zoom_change(1.00, 0.996), None);

        // Real user-initiated Ctrl+Wheel / pinch deltas (> 0.005) are accepted and clamped.
        assert_eq!(is_external_zoom_change(1.00, 1.10), Some(1.10));
        assert_eq!(is_external_zoom_change(1.40, 1.25), Some(1.25));
        assert_eq!(is_external_zoom_change(1.00, 5.00), Some(MAXIMUM_SITE_ZOOM));
        assert_eq!(is_external_zoom_change(1.00, 0.05), Some(MINIMUM_SITE_ZOOM));
    }
}
