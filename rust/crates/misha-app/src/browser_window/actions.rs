//! Deferred UI action bus dispatch (DeferredUiAction).

use super::*;

impl BrowserWindow {
    pub(super) fn handle_deferred_action(
        &mut self,
        action: DeferredUiAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            DeferredUiAction::TabStrip(act) => match act {
                TabStripAction::ActivateTab(id) => self.activate_tab(id, window, cx),
                TabStripAction::CloseTab(id) => self.close_tab(id, window, cx),
                TabStripAction::ToggleMuteTab(id) => {
                    if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) {
                        tab.is_muted = !tab.is_muted;
                        if let Some(ctrl) = tab.controller.as_mut() {
                            let _ = ctrl.set_muted(tab.is_muted);
                        }
                    }
                }
                TabStripAction::ContextMenuTab { tab_id, x_px, y_px } => {
                    let is_pinned = self
                        .tabs
                        .iter()
                        .find(|t| t.id == tab_id)
                        .is_some_and(|t| t.is_pinned);
                    let items = vec![
                        ContextMenuItem {
                            id: format!("tab:pin:{tab_id}"),
                            label: if is_pinned {
                                "Unpin Tab".to_owned()
                            } else {
                                "Pin Tab".to_owned()
                            },
                            shortcut: None,
                            enabled: true,
                            is_separator: false,
                        },
                        ContextMenuItem {
                            id: format!("tab:split:{tab_id}"),
                            label: "Open in Split Pane".to_owned(),
                            shortcut: None,
                            enabled: true,
                            is_separator: false,
                        },
                        ContextMenuItem {
                            id: format!("tab:close:{tab_id}"),
                            label: "Close Tab".to_owned(),
                            shortcut: Some("Ctrl+W".to_owned()),
                            enabled: true,
                            is_separator: false,
                        },
                    ];
                    self.open_context_menu(Some("Tab".to_owned()), items, x_px, y_px, window, cx);
                }
                TabStripAction::ReorderTab {
                    from_index,
                    to_index,
                } => {
                    if from_index < self.tabs.len() && to_index < self.tabs.len() {
                        let tab = self.tabs.remove(from_index);
                        self.tabs.insert(to_index, tab);
                    }
                }
                TabStripAction::NewTab => self.create_new_tab(window, cx),
                TabStripAction::MinimizeWindow => {
                    window.minimize_window();
                }
                TabStripAction::ToggleMaximizeWindow => {
                    window.zoom_window();
                }
                TabStripAction::CloseWindow => {
                    self.flush_state_on_close(window, cx);
                    window.remove_window();
                }
            },
            DeferredUiAction::Toolbar(act) => match act {
                ToolbarAction::Back => {
                    if let Some(tab) = self.active_tab_mut()
                        && let Some(ctrl) = tab.controller.as_mut()
                    {
                        let _ = ctrl.go_back();
                    }
                }
                ToolbarAction::Forward => {
                    if let Some(tab) = self.active_tab_mut()
                        && let Some(ctrl) = tab.controller.as_mut()
                    {
                        let _ = ctrl.go_forward();
                    }
                }
                ToolbarAction::ShowBackHistoryMenu { x_px, y_px }
                | ToolbarAction::ShowForwardHistoryMenu { x_px, y_px } => {
                    let entries = self
                        .active_tab_mut()
                        .and_then(|t| t.controller.as_mut())
                        .and_then(|c| c.get_navigation_history(false).ok())
                        .map(|h| h.entries)
                        .unwrap_or_default();
                    let items: Vec<ContextMenuItem> = entries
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
                }
                ToolbarAction::ReloadOrStop => {
                    if let Some(tab) = self.active_tab_mut()
                        && let Some(ctrl) = tab.controller.as_mut()
                    {
                        if tab.is_loading {
                            let _ = ctrl.stop();
                        } else {
                            let _ = ctrl.reload();
                        }
                    }
                }
                ToolbarAction::Home => self.navigate_active_tab(START_PAGE_URL, window, cx),
                ToolbarAction::ToggleReaderMode => {
                    let _ = self.toggle_reader_mode(cx);
                }
                ToolbarAction::ShowSiteInfoMenu { x_px, y_px } => {
                    self.open_site_info_popover(x_px, y_px, window, cx);
                }
                ToolbarAction::ShowDownloads { .. } => {
                    self.open_downloads_manager(window, cx);
                }
                ToolbarAction::ShowExtensions => {
                    self.open_extensions_manager(window, cx);
                }
                ToolbarAction::CycleMultiView => {
                    let next = match self.multi_view.preset() {
                        MultiViewPreset::Single => MultiViewPreset::Split,
                        MultiViewPreset::Split => MultiViewPreset::Tri,
                        MultiViewPreset::Tri => MultiViewPreset::Quad,
                        MultiViewPreset::Quad => MultiViewPreset::Single,
                    };
                    let ids: Vec<i32> = self.tabs.iter().map(|t| t.id).collect();
                    self.apply_multiview_preset(next, &ids, window, cx);
                }
                ToolbarAction::ShowAppMenu { x_px, y_px } => {
                    let items = vec![
                        ContextMenuItem {
                            id: "app:new-tab".to_owned(),
                            label: "New Tab".to_owned(),
                            shortcut: Some("Ctrl+T".to_owned()),
                            enabled: true,
                            is_separator: false,
                        },
                        ContextMenuItem {
                            id: "app:command-palette".to_owned(),
                            label: "Command Palette".to_owned(),
                            shortcut: Some("Ctrl+Shift+P".to_owned()),
                            enabled: true,
                            is_separator: false,
                        },
                        ContextMenuItem {
                            id: "app:downloads".to_owned(),
                            label: "Downloads".to_owned(),
                            shortcut: Some("Ctrl+J".to_owned()),
                            enabled: true,
                            is_separator: false,
                        },
                        ContextMenuItem {
                            id: "app:extensions".to_owned(),
                            label: "Extensions Manager".to_owned(),
                            shortcut: None,
                            enabled: true,
                            is_separator: false,
                        },
                        ContextMenuItem {
                            id: "app:history".to_owned(),
                            label: "History".to_owned(),
                            shortcut: Some("Ctrl+H".to_owned()),
                            enabled: true,
                            is_separator: false,
                        },
                        ContextMenuItem {
                            id: "app:bookmarks".to_owned(),
                            label: "Bookmarks".to_owned(),
                            shortcut: Some("Ctrl+Shift+O".to_owned()),
                            enabled: true,
                            is_separator: false,
                        },
                        ContextMenuItem {
                            id: "app:sessions".to_owned(),
                            label: "Session Manager".to_owned(),
                            shortcut: None,
                            enabled: true,
                            is_separator: false,
                        },
                        ContextMenuItem {
                            id: "app:voice-audio".to_owned(),
                            label: "Voice & Audio Settings".to_owned(),
                            shortcut: None,
                            enabled: true,
                            is_separator: false,
                        },
                        ContextMenuItem {
                            id: "app:find".to_owned(),
                            label: "Find in Page".to_owned(),
                            shortcut: Some("Ctrl+F".to_owned()),
                            enabled: true,
                            is_separator: false,
                        },
                        ContextMenuItem {
                            id: "app:reader".to_owned(),
                            label: "Reader Mode".to_owned(),
                            shortcut: Some("F9".to_owned()),
                            enabled: true,
                            is_separator: false,
                        },
                    ];
                    self.open_context_menu(
                        Some("MishaWeb Phoenix".to_owned()),
                        items,
                        x_px,
                        y_px,
                        window,
                        cx,
                    );
                }
                ToolbarAction::FindPrevious | ToolbarAction::FindNext => {
                    let query = self.find_input.read(cx).text().to_owned();
                    let backwards = matches!(act, ToolbarAction::FindPrevious);
                    if !query.is_empty()
                        && let Some(tab) = self.active_tab_mut()
                        && let Some(ctrl) = tab.controller.as_mut()
                    {
                        let opts = FindInPageOptions {
                            find_term: query,
                            backwards,
                            ..Default::default()
                        };
                        let _ = ctrl.find_in_page(&opts);
                    }
                }
                ToolbarAction::CloseFindBar => self.close_find_bar(window, cx),
            },
            DeferredUiAction::MultiView(act) => match act {
                MultiViewAction::FocusPane(idx) => {
                    self.multi_view.focus_pane(idx);
                    let tid = self.multi_view.get_tab_id_for_pane(idx);
                    if tid > 0 {
                        self.active_tab_id = tid;
                    }
                }
                MultiViewAction::ToggleMutePane(tid) => {
                    if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tid) {
                        tab.is_muted = !tab.is_muted;
                        if let Some(ctrl) = tab.controller.as_mut() {
                            let _ = ctrl.set_muted(tab.is_muted);
                        }
                    }
                }
                MultiViewAction::ToggleMaximizePane(idx) => {
                    self.multi_view.focus_pane(idx);
                    let _ = self.toggle_maximize_focused_pane(window, cx);
                }
                MultiViewAction::SwapPaneWithNext(idx) => {
                    self.multi_view.focus_pane(idx);
                    let _ = self.swap_focused_pane_with_next(window, cx);
                }
                MultiViewAction::ClosePane(idx) => {
                    self.multi_view.close_pane(idx);
                    let _ = self.sync_all_pane_bounds(window);
                }
                MultiViewAction::WakeSleepingPane(tid)
                | MultiViewAction::ReloadCrashedPane(tid) => {
                    let url = self
                        .tabs
                        .iter()
                        .find(|t| t.id == tid)
                        .map(|t| t.url.clone());
                    if let Some(url) = url {
                        self.active_tab_id = tid;
                        self.navigate_active_tab(&url, window, cx);
                    }
                }
                MultiViewAction::StartSplitterDrag { is_vertical, .. } => {
                    self.dragging_splitter = Some(is_vertical);
                }
                MultiViewAction::ResetSplitterRatio => {
                    self.reset_multiview_ratios(window, cx);
                }
            },
            DeferredUiAction::Download(act) => match act {
                DownloadUiAction::HoverChanged(hovered) => {
                    self.toast_timer.set_hovered(hovered, Instant::now());
                }
                DownloadUiAction::ConfirmHighRisk(id) => {
                    if let Some(item) = self.downloads.iter_mut().find(|d| d.id == id) {
                        item.high_risk_confirmed = true;
                    }
                }
                DownloadUiAction::DismissHighRisk(id) => {
                    self.downloads.retain(|d| d.id != id);
                    if let Some(p) = self.download_toast.take() {
                        close_popup_window(p.any_handle(), cx);
                    }
                }
                DownloadUiAction::OpenFile(id) => {
                    if let Some(item) = self.downloads.iter().find(|d| d.id == id)
                        && (!item.is_high_risk || item.high_risk_confirmed)
                        && !item.file_path.is_empty()
                    {
                        let _ = std::process::Command::new("explorer.exe")
                            .arg(&item.file_path)
                            .spawn();
                    }
                }
                DownloadUiAction::ShowInFolder(id) => {
                    if let Some(item) = self.downloads.iter().find(|d| d.id == id)
                        && !item.file_path.is_empty()
                    {
                        let _ = std::process::Command::new("explorer.exe")
                            .arg(format!("/select,{}", item.file_path))
                            .spawn();
                    }
                }
                DownloadUiAction::Cancel(id) => {
                    if let Some(item) = self.downloads.iter_mut().find(|d| d.id == id)
                        && item.state == DownloadState::InProgress
                    {
                        item.state = DownloadState::Interrupted;
                    }
                }
                DownloadUiAction::OpenDownloadsFolder => {
                    if let Some(profile) = std::env::var_os("USERPROFILE") {
                        let downloads_dir = PathBuf::from(profile).join("Downloads");
                        let _ = std::process::Command::new("explorer.exe")
                            .arg(downloads_dir)
                            .spawn();
                    }
                }
                DownloadUiAction::ClearCompleted => {
                    self.downloads
                        .retain(|d| d.state == DownloadState::InProgress);
                }
                DownloadUiAction::Close => {
                    if let Some(p) = self.download_toast.take() {
                        close_popup_window(p.any_handle(), cx);
                    }
                    if let Some(p) = self.downloads_manager.take() {
                        close_popup_window(p.any_handle(), cx);
                    }
                }
                DownloadUiAction::Retry(_) => {}
            },
            DeferredUiAction::Extensions(act) => match act {
                ExtensionsUiAction::ToggleEnabled { id, enabled } => {
                    if !self.config.is_private
                        && let Some(ext) = self.extensions_list.iter_mut().find(|e| e.id == id)
                    {
                        ext.enabled = enabled;
                    }
                }
                ExtensionsUiAction::Remove(id) => {
                    if !self.config.is_private {
                        self.extensions_list.retain(|e| e.id != id);
                        if let Some(store) = self.extension_store.as_ref() {
                            let _ = store.forget_installed(&id);
                        }
                    }
                }
                ExtensionsUiAction::InstallFromCwsInput(input) => {
                    if !self.config.is_private
                        && let Some(ext_id) = parse_chrome_web_store_extension_id(Some(&input))
                    {
                        if let Some(p) = self.extensions_manager.take() {
                            close_popup_window(p.any_handle(), cx);
                        }
                        let cws_url = format!(
                            "https://chromewebstore.google.com/detail/{ext_id}"
                        );
                        self.create_new_tab(window, cx);
                        self.navigate_active_tab(&cws_url, window, cx);
                    }
                }
                ExtensionsUiAction::ApproveUpdate(_) | ExtensionsUiAction::RollbackUpdate(_) => {
                    self.pending_extension_diff = None;
                }
                ExtensionsUiAction::Close => {
                    if let Some(p) = self.extensions_manager.take() {
                        close_popup_window(p.any_handle(), cx);
                    }
                }
                ExtensionsUiAction::Reload(_) | ExtensionsUiAction::ImportLocalPackage => {}
            },
            DeferredUiAction::SiteInfo(act) => match act {
                SiteInfoAction::ToggleAdBlockForHost(host) => {
                    if let Some(pos) = self
                        .state
                        .ad_block_exception_hosts
                        .iter()
                        .position(|h| h.eq_ignore_ascii_case(&host))
                    {
                        self.state.ad_block_exception_hosts.remove(pos);
                    } else if !host.is_empty() {
                        self.state.ad_block_exception_hosts.push(host.clone());
                    }
                    self.state_revision += 1;
                    if let Some(store) = self.state_store.as_ref() {
                        let _ = store.queue_save(self.state.clone());
                    }
                    let reduce_motion = self.state.reduce_website_motion_enabled;
                    let adblock_enabled = self.state.ad_block_enabled;
                    let exception_hosts = self.state.ad_block_exception_hosts.clone();
                    let target_host_list = [host];
                    for tab in &mut self.tabs {
                        let matches_host = misha_adblock::ParsedUrl::parse(&tab.url).is_some_and(
                            |parsed| {
                                misha_webview::is_host_in_exception_list(
                                    parsed.host.as_ref(),
                                    &target_host_list,
                                )
                            },
                        );
                        if matches_host && let Some(ctrl) = tab.controller.as_mut() {
                            let _ = ctrl.sync_document_start_scripts(
                                Some(&tab.url),
                                reduce_motion,
                                adblock_enabled,
                                None,
                                &exception_hosts,
                                &[],
                            );
                        }
                    }
                }
                SiteInfoAction::ToggleMicForHost(host) => {
                    toggle_host_in_list(&mut self.state.allowed_microphone_hosts, &host);
                    if let Some(store) = self.state_store.as_ref() {
                        let _ = store.queue_save(self.state.clone());
                    }
                }
                SiteInfoAction::Close => {
                    if let Some(p) = self.site_info_popover.take() {
                        close_popup_window(p.any_handle(), cx);
                    }
                }
                _ => {}
            },
            DeferredUiAction::SavedItems(act) => match act {
                SavedItemsAction::OpenInTab(url) => {
                    if let Some(p) = self.saved_items_popup.take() {
                        close_popup_window(p.any_handle(), cx);
                    }
                    self.navigate_active_tab(&url, window, cx);
                }
                SavedItemsAction::OpenInSplitPane(url) => {
                    if let Some(p) = self.saved_items_popup.take() {
                        close_popup_window(p.any_handle(), cx);
                    }
                    self.create_new_tab(window, cx);
                    let new_id = self.active_tab_id;
                    self.navigate_active_tab(&url, window, cx);
                    self.multi_view.add_pane(new_id);
                    let _ = self.sync_all_pane_bounds(window);
                }
                SavedItemsAction::DeleteBookmark(url) => {
                    self.state
                        .bookmarks
                        .retain(|b| !b.url.eq_ignore_ascii_case(&url));
                    self.state_revision += 1;
                    if let Some(store) = self.state_store.as_ref() {
                        let _ = store.queue_save(self.state.clone());
                    }
                }
                SavedItemsAction::DeleteHistory(url) => {
                    self.state
                        .history
                        .retain(|h| !h.url.eq_ignore_ascii_case(&url));
                    self.state_revision += 1;
                    if let Some(store) = self.state_store.as_ref() {
                        let _ = store.queue_save(self.state.clone());
                    }
                }
                SavedItemsAction::Close => {
                    if let Some(p) = self.saved_items_popup.take() {
                        close_popup_window(p.any_handle(), cx);
                    }
                }
            },
            DeferredUiAction::SessionManager(act) => match act {
                SessionManagerAction::SaveCurrentSession(name) => {
                    let tabs: Vec<SavedSessionTab> = self
                        .tabs
                        .iter()
                        .map(|t| SavedSessionTab::new(&t.url, t.is_pinned))
                        .collect();
                    let entry = SavedSessionEntry {
                        name: name.clone(),
                        tabs,
                        active_tab_index: self
                            .tabs
                            .iter()
                            .position(|t| t.id == self.active_tab_id)
                            .map(|i| i as i32),
                        ..Default::default()
                    };
                    self.state
                        .named_sessions
                        .retain(|s| !s.name.eq_ignore_ascii_case(&name));
                    self.state.named_sessions.insert(0, entry);
                    if let Some(store) = self.state_store.as_ref() {
                        let _ = store.queue_save(self.state.clone());
                    }
                    if let Some(p) = self.session_manager_popup.take() {
                        close_popup_window(p.any_handle(), cx);
                    }
                }
                SessionManagerAction::RestoreSession(name) => {
                    if let Some(sess) = self
                        .state
                        .named_sessions
                        .iter()
                        .find(|s| s.name.eq_ignore_ascii_case(&name))
                        .cloned()
                    {
                        for st in sess.tabs {
                            self.create_new_tab(window, cx);
                            self.navigate_active_tab(&st.url, window, cx);
                        }
                    }
                    if let Some(p) = self.session_manager_popup.take() {
                        close_popup_window(p.any_handle(), cx);
                    }
                }
                SessionManagerAction::DeleteSession(name) => {
                    self.state
                        .named_sessions
                        .retain(|s| !s.name.eq_ignore_ascii_case(&name));
                    if let Some(store) = self.state_store.as_ref() {
                        let _ = store.queue_save(self.state.clone());
                    }
                }
                SessionManagerAction::Close => {
                    if let Some(p) = self.session_manager_popup.take() {
                        close_popup_window(p.any_handle(), cx);
                    }
                }
            },
            DeferredUiAction::VoiceAudio(act) => match act {
                VoiceAudioAction::ToggleHostMuted(host) => {
                    toggle_host_in_list(&mut self.state.muted_hosts, &host);
                    if let Some(store) = self.state_store.as_ref() {
                        let _ = store.queue_save(self.state.clone());
                    }
                }
                VoiceAudioAction::ToggleHostMicrophone(host) => {
                    toggle_host_in_list(&mut self.state.allowed_microphone_hosts, &host);
                    if let Some(store) = self.state_store.as_ref() {
                        let _ = store.queue_save(self.state.clone());
                    }
                }
                VoiceAudioAction::Close => {
                    if let Some(p) = self.voice_audio_popup.take() {
                        close_popup_window(p.any_handle(), cx);
                    }
                }
            },
            DeferredUiAction::PermissionDecision {
                prompt_id,
                decision,
            } => {
                if let Some(resolved) = self.permission_queue.resolve_front(prompt_id)
                    && decision == PermissionPromptDecision::Allow
                {
                    let host = format_host_for_display(Some(&resolved.origin), 64);
                    if resolved.kind == misha_webview::PermissionKind::Microphone
                        && !host.is_empty()
                    {
                        toggle_host_in_list(&mut self.state.allowed_microphone_hosts, &host);
                        if let Some(store) = self.state_store.as_ref() {
                            let _ = store.queue_save(self.state.clone());
                        }
                    }
                }
                self.refresh_permission_prompt_popup(window, cx);
            }
            DeferredUiAction::StartPage(act) => match act {
                StartPageAction::Navigate(url) => self.navigate_active_tab(&url, window, cx),
                StartPageAction::OpenQuickLinkInNewTab(url) => {
                    self.create_new_tab(window, cx);
                    self.navigate_active_tab(&url, window, cx);
                }
                StartPageAction::CycleSearchProvider => {
                    let providers = AVAILABLE_SEARCH_PROVIDERS;
                    let idx = providers
                        .iter()
                        .position(|p| p.id.eq_ignore_ascii_case(&self.state.search_provider_id))
                        .unwrap_or(0);
                    let next = providers[(idx + 1) % providers.len()].id;
                    self.state.search_provider_id = next.to_owned();
                    self.state_revision += 1;
                    if let Some(store) = self.state_store.as_ref() {
                        let _ = store.queue_save(self.state.clone());
                    }
                }
                StartPageAction::CycleResourceMode => {
                    match (
                        self.state.memory_saver_enabled,
                        self.state.ultra_light_mode_enabled.unwrap_or(false),
                    ) {
                        (false, _) => {
                            self.state.memory_saver_enabled = true;
                            self.state.ultra_light_mode_enabled = Some(false);
                        }
                        (true, false) => {
                            self.state.ultra_light_mode_enabled = Some(true);
                        }
                        (true, true) => {
                            self.state.memory_saver_enabled = false;
                            self.state.ultra_light_mode_enabled = Some(false);
                        }
                    }
                    self.state_revision += 1;
                    if let Some(store) = self.state_store.as_ref() {
                        let _ = store.queue_save(self.state.clone());
                    }
                }
                StartPageAction::ShowTabs => self.open_command_palette(window, cx),
            },
            DeferredUiAction::AcceptSuggestion(sugg) => {
                self.navigate_active_tab(&sugg.navigation_target, window, cx);
            }
            DeferredUiAction::RemoveSuggestion(sugg) => {
                self.state
                    .dismissed_suggestion_urls
                    .push(sugg.navigation_target);
                self.state_revision += 1;
                if let Some(store) = self.state_store.as_ref() {
                    let _ = store.queue_save(self.state.clone());
                }
                let q = self.omnibox.read(cx).text().to_owned();
                self.update_suggestions_for_query(&q, window, cx);
            }
            DeferredUiAction::ExecuteCommand(cmd) => {
                if let Some(p) = self.command_palette.take() {
                    close_popup_window(p.any_handle(), cx);
                }
                if let Some(url) = cmd.url {
                    self.navigate_active_tab(&url, window, cx);
                } else {
                    match cmd.title.as_str() {
                        "New Tab" => self.create_new_tab(window, cx),
                        "Toggle Reader Mode" => {
                            let _ = self.toggle_reader_mode(cx);
                        }
                        "Find in Page" => self.open_find_bar(window, cx),
                        "Downloads Manager" => self.open_downloads_manager(window, cx),
                        "Extensions Manager" => self.open_extensions_manager(window, cx),
                        "History" => self.open_saved_items(SavedItemsTab::History, window, cx),
                        "Bookmarks" => self.open_saved_items(SavedItemsTab::Bookmarks, window, cx),
                        "Session Manager" => self.open_session_manager(window, cx),
                        "Voice & Audio Settings" => self.open_voice_audio_settings(window, cx),
                        _ => {}
                    }
                }
            }
            DeferredUiAction::DismissCommandPalette => {
                if let Some(p) = self.command_palette.take() {
                    close_popup_window(p.any_handle(), cx);
                }
            }
            DeferredUiAction::MruAction(act) => match act {
                MruTabSwitcherAction::CommitTab(id) => {
                    if let Some(p) = self.mru_popup.take() {
                        close_popup_window(p.any_handle(), cx);
                    }
                    self.mru_snapshot = None;
                    self.activate_tab(id, window, cx);
                }
                MruTabSwitcherAction::Step { reverse } => {
                    self.open_or_step_mru_switcher(reverse, window, cx);
                }
                MruTabSwitcherAction::Cancel => {
                    if let Some(p) = self.mru_popup.take() {
                        close_popup_window(p.any_handle(), cx);
                    }
                    self.mru_snapshot = None;
                }
            },
            DeferredUiAction::ContextMenu(act) => {
                if let Some(p) = self.context_menu.take() {
                    close_popup_window(p.any_handle(), cx);
                }
                if let ContextMenuAction::Select(id) = act {
                    if let Some(rest) = id.strip_prefix("tab:pin:") {
                        if let Ok(tid) = rest.parse::<i32>()
                            && let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tid)
                        {
                            tab.is_pinned = !tab.is_pinned;
                        }
                    } else if let Some(rest) = id.strip_prefix("tab:split:") {
                        if let Ok(tid) = rest.parse::<i32>() {
                            self.multi_view.add_pane(tid);
                            let _ = self.sync_all_pane_bounds(window);
                        }
                    } else if let Some(rest) = id.strip_prefix("tab:close:") {
                        if let Ok(tid) = rest.parse::<i32>() {
                            self.close_tab(tid, window, cx);
                        }
                    } else if let Some(url) = id.strip_prefix("nav:") {
                        self.navigate_active_tab(url, window, cx);
                    } else if id == "app:new-tab" {
                        self.create_new_tab(window, cx);
                    } else if id == "app:command-palette" {
                        self.open_command_palette(window, cx);
                    } else if id == "app:downloads" {
                        self.open_downloads_manager(window, cx);
                    } else if id == "app:extensions" {
                        self.open_extensions_manager(window, cx);
                    } else if id == "app:history" {
                        self.open_saved_items(SavedItemsTab::History, window, cx);
                    } else if id == "app:bookmarks" {
                        self.open_saved_items(SavedItemsTab::Bookmarks, window, cx);
                    } else if id == "app:sessions" {
                        self.open_session_manager(window, cx);
                    } else if id == "app:voice-audio" {
                        self.open_voice_audio_settings(window, cx);
                    } else if id == "app:find" {
                        self.open_find_bar(window, cx);
                    } else if id == "app:reader" {
                        let _ = self.toggle_reader_mode(cx);
                    }
                }
            }
            DeferredUiAction::AdBlockEngineUpdated(engine) => {
                self.adblock_engine = engine;
                let adblock_enabled = self.state.ad_block_enabled;
                for tab in &mut self.tabs {
                    if let Some(ctrl) = tab.controller.as_mut() {
                        let _ = ctrl.configure_adblock(
                            Arc::clone(&self.adblock_engine),
                            adblock_enabled,
                            false,
                        );
                    }
                }
            }
            DeferredUiAction::LiveSuggestionsReady {
                generation,
                query,
                live_items,
            } => {
                if generation == self.suggest_query_generation
                    && self.omnibox.read(cx).text() == query
                {
                    let open_tabs: Vec<OpenTabCandidate> = self
                        .tabs
                        .iter()
                        .map(|t| OpenTabCandidate::new(t.title.as_ref(), &t.url, t.id == self.active_tab_id))
                        .collect();
                    let local_suggestions = get_suggestions_with_index(
                        Some(&query),
                        &self.state,
                        Some(&open_tabs),
                        DEFAULT_RESULT_LIMIT,
                        &self.suggestion_cache,
                    );
                    let merged = merge_with_live_search(
                        &local_suggestions,
                        &live_items,
                        &query,
                        &self.state,
                        DEFAULT_RESULT_LIMIT,
                    );
                    if !merged.is_empty() {
                        self.show_or_update_suggestion_popup(merged, window, cx);
                    }
                }
            }
        }
    }
}

fn toggle_host_in_list(list: &mut Vec<String>, host: &str) {
    if host.is_empty() {
        return;
    }
    if let Some(pos) = list.iter().position(|h| h.eq_ignore_ascii_case(host)) {
        list.remove(pos);
    } else {
        list.push(host.to_owned());
    }
}

