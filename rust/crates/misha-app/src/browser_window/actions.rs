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
                TabStripAction::BeginDragTab {
                    tab_id,
                    index,
                    x_px,
                    y_px,
                } => {
                    self.activate_tab(tab_id, window, cx);
                    if !is_left_mouse_button_down() {
                        self.tab_drag = None;
                    } else {
                        let scale = window.scale_factor().max(0.5);
                        let (start_x, start_y) = self
                            .main_hwnd
                            .and_then(cursor_client_pos)
                            .map_or((x_px, y_px), |(px, py)| (px as f32 / scale, py as f32 / scale));
                        self.tab_drag = Some(TabDragState {
                            tab_id,
                            source_index: index,
                            start_x,
                            start_y,
                            is_dragging: false,
                            split_drop_zone: None,
                            preview_x: 0.0,
                            preview_y: 0.0,
                            preview_spawned: false,
                            reordered: false,
                            start_lbutton_up_seq: self
                                .subclass_state
                                .lock()
                                .ok()
                                .map_or(0, |s| s.lbutton_up_seq()),
                            pressed_at: Instant::now(),
                        });
                    }
                }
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
                    let Some(pos) = self.tabs.iter().position(|t| t.id == tab_id) else {
                        return;
                    };
                    let tab = &self.tabs[pos];
                    let is_start_page = tab.is_start_page();
                    let is_pinned = tab.is_pinned;
                    let is_muted = tab.is_muted;
                    let tab_url = tab.url.clone();
                    let site_host = if is_start_page {
                        None
                    } else {
                        SitePreferencePolicy::get_host(Some(&tab_url)).filter(|h| !h.is_empty())
                    };
                    let is_site_muted = site_host.as_deref().is_some_and(|host| {
                        self.state
                            .muted_hosts
                            .iter()
                            .any(|h| h.eq_ignore_ascii_case(host))
                    });
                    let has_duplicate = self
                        .tabs
                        .iter()
                        .any(|t| t.id != tab_id && t.url.eq_ignore_ascii_case(&tab_url));
                    let has_other_unpinned = self
                        .tabs
                        .iter()
                        .any(|t| t.id != tab_id && !t.is_pinned);
                    let has_right_unpinned = self.tabs.iter().skip(pos + 1).any(|t| !t.is_pinned);
                    let can_reopen_closed = !self.state.recently_closed.is_empty();
                    let has_non_start_tab = self.tabs.iter().any(|t| !t.is_start_page());

                    let sep = |id: &str| ContextMenuItem {
                        id: id.to_owned(),
                        label: String::new(),
                        shortcut: None,
                        enabled: false,
                        is_separator: true,
                    };
                    let items = vec![
                        ContextMenuItem {
                            id: format!("tab:new_right:{tab_id}"),
                            label: "New tab to the right".to_owned(),
                            shortcut: None,
                            enabled: true,
                            is_separator: false,
                        },
                        ContextMenuItem {
                            id: format!("tab:split:{tab_id}"),
                            label: "Add tab to new split view".to_owned(),
                            shortcut: None,
                            enabled: true,
                            is_separator: false,
                        },
                        sep("tab:sep-1"),
                        ContextMenuItem {
                            id: format!("tab:reload:{tab_id}"),
                            label: "Reload".to_owned(),
                            shortcut: Some("Ctrl+R".to_owned()),
                            enabled: !is_start_page,
                            is_separator: false,
                        },
                        ContextMenuItem {
                            id: format!("tab:duplicate:{tab_id}"),
                            label: "Duplicate".to_owned(),
                            shortcut: None,
                            enabled: true,
                            is_separator: false,
                        },
                        ContextMenuItem {
                            id: format!("tab:pin:{tab_id}"),
                            label: if is_pinned {
                                "Unpin".to_owned()
                            } else {
                                "Pin".to_owned()
                            },
                            shortcut: None,
                            enabled: !is_start_page,
                            is_separator: false,
                        },
                        ContextMenuItem {
                            id: format!("tab:mute:{tab_id}"),
                            label: if is_muted {
                                "Unmute tab".to_owned()
                            } else {
                                "Mute tab".to_owned()
                            },
                            shortcut: None,
                            enabled: !is_start_page,
                            is_separator: false,
                        },
                        ContextMenuItem {
                            id: format!("tab:mute_site:{tab_id}"),
                            label: if is_site_muted {
                                "Unmute site".to_owned()
                            } else {
                                "Mute site".to_owned()
                            },
                            shortcut: None,
                            enabled: site_host.is_some(),
                            is_separator: false,
                        },
                        sep("tab:sep-2"),
                        ContextMenuItem {
                            id: format!("tab:close:{tab_id}"),
                            label: "Close".to_owned(),
                            shortcut: Some("Ctrl+W".to_owned()),
                            enabled: true,
                            is_separator: false,
                        },
                        ContextMenuItem {
                            id: format!("tab:close_duplicates:{tab_id}"),
                            label: "Close duplicate tabs".to_owned(),
                            shortcut: None,
                            enabled: has_duplicate,
                            is_separator: false,
                        },
                        ContextMenuItem {
                            id: format!("tab:close_others:{tab_id}"),
                            label: "Close other tabs".to_owned(),
                            shortcut: None,
                            enabled: has_other_unpinned,
                            is_separator: false,
                        },
                        ContextMenuItem {
                            id: format!("tab:close_right:{tab_id}"),
                            label: "Close tabs to the right".to_owned(),
                            shortcut: None,
                            enabled: has_right_unpinned,
                            is_separator: false,
                        },
                        sep("tab:sep-3"),
                        ContextMenuItem {
                            id: "tab:reopen_closed".to_owned(),
                            label: "Reopen closed tab".to_owned(),
                            shortcut: Some("Ctrl+Shift+T".to_owned()),
                            enabled: can_reopen_closed,
                            is_separator: false,
                        },
                        ContextMenuItem {
                            id: "tab:bookmark_all".to_owned(),
                            label: "Bookmark all tabs...".to_owned(),
                            shortcut: None,
                            enabled: has_non_start_tab,
                            is_separator: false,
                        },
                    ];
                    self.open_context_menu(None, items, x_px, y_px, window, cx);
                }
                TabStripAction::ReorderTab {
                    from_index,
                    to_index,
                } => {
                    if from_index < self.tabs.len() && to_index < self.tabs.len() {
                        let tab = self.tabs.remove(from_index);
                        self.tabs.insert(to_index, tab);
                        let _ = self.sync_all_pane_bounds(window);
                        self.persist_open_tabs_state();
                        cx.notify();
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
                    if let Some(tab) = self.active_tab_mut()
                        && let Some(ctrl) = tab.controller.as_mut()
                        && let Ok(pending) = ctrl.begin_get_navigation_history(false)
                    {
                        self.pending_history_menu = Some((pending, x_px, y_px));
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
                ToolbarAction::ToggleZoomPopup { x_px, .. } => {
                    if self.popups.zoom_popup.is_some() {
                        self.close_zoom_popup(cx);
                    } else {
                        self.open_or_update_zoom_popup(Some(x_px), false, window, cx);
                    }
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
                    self.apply_multiview_preset_ensuring_tabs(next, window, cx);
                }
                ToolbarAction::ShowMultiViewMenu { x_px, y_px } => {
                    let current = self.multi_view.preset();
                    let label_with_check = |preset: MultiViewPreset, text: &str| {
                        if current == preset {
                            format!("✓ {text}")
                        } else {
                            text.to_owned()
                        }
                    };
                    let items = vec![
                        ContextMenuItem {
                            id: "mv:preset:single".to_owned(),
                            label: label_with_check(MultiViewPreset::Single, "Single (1P)"),
                            shortcut: None,
                            enabled: true,
                            is_separator: false,
                        },
                        ContextMenuItem {
                            id: "mv:preset:split".to_owned(),
                            label: label_with_check(MultiViewPreset::Split, "Split (2P)"),
                            shortcut: None,
                            enabled: true,
                            is_separator: false,
                        },
                        ContextMenuItem {
                            id: "mv:preset:tri".to_owned(),
                            label: label_with_check(MultiViewPreset::Tri, "Tri (3P)"),
                            shortcut: None,
                            enabled: true,
                            is_separator: false,
                        },
                        ContextMenuItem {
                            id: "mv:preset:quad".to_owned(),
                            label: label_with_check(MultiViewPreset::Quad, "Quad (4P)"),
                            shortcut: None,
                            enabled: true,
                            is_separator: false,
                        },
                        ContextMenuItem {
                            id: "mv:sep".to_owned(),
                            label: String::new(),
                            shortcut: None,
                            enabled: false,
                            is_separator: true,
                        },
                        ContextMenuItem {
                            id: "mv:reset-ratios".to_owned(),
                            label: "Reset Split Ratios".to_owned(),
                            shortcut: None,
                            enabled: self.multi_view.is_multi_view_active(),
                            is_separator: false,
                        },
                    ];
                    self.open_context_menu(
                        Some("Multi-View Layout".to_owned()),
                        items,
                        x_px,
                        y_px,
                        window,
                        cx,
                    );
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
                        ContextMenuItem {
                            id: "app:sep-zoom".to_owned(),
                            label: String::new(),
                            shortcut: None,
                            enabled: false,
                            is_separator: true,
                        },
                        ContextMenuItem {
                            id: "app:zoom-in".to_owned(),
                            label: "Zoom In".to_owned(),
                            shortcut: Some("Ctrl++".to_owned()),
                            enabled: true,
                            is_separator: false,
                        },
                        ContextMenuItem {
                            id: "app:zoom-out".to_owned(),
                            label: "Zoom Out".to_owned(),
                            shortcut: Some("Ctrl+-".to_owned()),
                            enabled: true,
                            is_separator: false,
                        },
                        ContextMenuItem {
                            id: "app:zoom-reset".to_owned(),
                            label: "Reset Zoom (100%)".to_owned(),
                            shortcut: Some("Ctrl+0".to_owned()),
                            enabled: true,
                            is_separator: false,
                        },
                        ContextMenuItem {
                            id: "app:sep-mv".to_owned(),
                            label: String::new(),
                            shortcut: None,
                            enabled: false,
                            is_separator: true,
                        },
                        ContextMenuItem {
                            id: "mv:preset:split".to_owned(),
                            label: "Multi-View: Split (2P)".to_owned(),
                            shortcut: None,
                            enabled: true,
                            is_separator: false,
                        },
                        ContextMenuItem {
                            id: "mv:preset:tri".to_owned(),
                            label: "Multi-View: Tri (3P)".to_owned(),
                            shortcut: None,
                            enabled: true,
                            is_separator: false,
                        },
                        ContextMenuItem {
                            id: "mv:preset:quad".to_owned(),
                            label: "Multi-View: Quad (4P)".to_owned(),
                            shortcut: None,
                            enabled: true,
                            is_separator: false,
                        },
                        ContextMenuItem {
                            id: "mv:preset:single".to_owned(),
                            label: "Multi-View: Single (1P)".to_owned(),
                            shortcut: None,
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
                        self.mru_model.observe_activation(tid);
                        let (is_start, url) = self
                            .tabs
                            .iter()
                            .find(|t| t.id == tid)
                            .map(|t| (t.is_start_page(), t.url.clone()))
                            .unwrap_or((true, String::new()));
                        let omnibox_focused =
                            self.omnibox.read(cx).focus_handle(cx).is_focused(window);
                        if is_start {
                            self.omnibox.update(cx, |o, cx| o.set_text("", cx));
                            self.focus_omnibox_and_select(window, cx);
                        } else if !omnibox_focused {
                            self.omnibox.update(cx, |o, cx| o.set_text(url, cx));
                        }
                        self.persist_open_tabs_state();
                        cx.notify();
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
                    self.persist_open_tabs_state();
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
                    if let Some(p) = self.popups.download_toast.take() {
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
                    for tab in &mut self.tabs {
                        if let Some(ctrl) = tab.controller.as_mut()
                            && ctrl.cancel_download(id).unwrap_or(false)
                        {
                            break;
                        }
                    }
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
                    if let Some(p) = self.popups.download_toast.take() {
                        close_popup_window(p.any_handle(), cx);
                    }
                    if let Some(p) = self.popups.downloads_manager.take() {
                        close_popup_window(p.any_handle(), cx);
                    }
                }
                DownloadUiAction::Retry(id) => {
                    if let Some(url) = self
                        .downloads
                        .iter()
                        .find(|d| d.id == id)
                        .map(|d| d.source_url.clone())
                        .filter(|u| !u.is_empty())
                    {
                        self.navigate_active_tab(&url, window, cx);
                    }
                }
            },
            DeferredUiAction::Extensions(act) => match act {
                ExtensionsUiAction::ToggleEnabled { id, enabled } => {
                    if !self.config.is_private {
                        if let Some(ext) = self.extensions_list.iter_mut().find(|e| e.id == id) {
                            ext.enabled = enabled;
                        }
                        for tab in &mut self.tabs {
                            if let Some(ctrl) = tab.controller.as_mut() {
                                let _ = ctrl.begin_set_browser_extension_enabled(&id, enabled);
                                break;
                            }
                        }
                        if self.popups.extensions_manager.is_some() {
                            self.open_extensions_manager(window, cx);
                        }
                    }
                }
                ExtensionsUiAction::Remove(id) => {
                    if !self.config.is_private {
                        self.extensions_list.retain(|e| e.id != id);
                        if let Some(store) = self.extension_store.as_ref() {
                            let _ = store.forget_installed(&id);
                        }
                        for tab in &mut self.tabs {
                            if let Some(ctrl) = tab.controller.as_mut() {
                                let _ = ctrl.begin_remove_browser_extension(&id);
                                break;
                            }
                        }
                        if self.popups.extensions_manager.is_some() {
                            self.open_extensions_manager(window, cx);
                        }
                    }
                }
                ExtensionsUiAction::InstallFromCwsInput(input) => {
                    if !self.config.is_private
                        && let Some(ext_id) = parse_chrome_web_store_extension_id(Some(&input))
                    {
                        if let Some(p) = self.popups.extensions_manager.take() {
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
                    if let Some(p) = self.popups.extensions_manager.take() {
                        close_popup_window(p.any_handle(), cx);
                    }
                }
                ExtensionsUiAction::Reload(_) => {
                    if !self.config.is_private {
                        for tab in &mut self.tabs {
                            if let Some(ctrl) = tab.controller.as_mut()
                                && let Ok(pending) = ctrl.begin_list_browser_extensions()
                            {
                                self.pending_extension_list = Some(pending);
                                break;
                            }
                        }
                    }
                }
                ExtensionsUiAction::ImportLocalPackage => {}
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
                    if let Some(store) = self.state_store.as_ref()
                        && let Ok(store) = store.lock() {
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
                            let _ = ctrl.begin_sync_document_start_scripts(
                                Some(&tab.url),
                                reduce_motion,
                                adblock_enabled,
                                None,
                                &exception_hosts,
                                &[],
                            );
                        }
                    }
                    self.refresh_site_info_popover(&target_host_list[0], cx);
                }
                SiteInfoAction::ToggleMicForHost(host) => {
                    toggle_host_in_list(&mut self.state.allowed_microphone_hosts, &host);
                    self.state_revision += 1;
                    if let Some(store) = self.state_store.as_ref()
                        && let Ok(store) = store.lock() {
                        let _ = store.queue_save(self.state.clone());
                    }
                    self.refresh_site_info_popover(&host, cx);
                }
                SiteInfoAction::ToggleCameraForHost(host) => {
                    toggle_host_in_list(&mut self.state.allowed_camera_hosts, &host);
                    self.state_revision += 1;
                    if let Some(store) = self.state_store.as_ref()
                        && let Ok(store) = store.lock() {
                        let _ = store.queue_save(self.state.clone());
                    }
                    self.refresh_site_info_popover(&host, cx);
                }
                SiteInfoAction::ToggleNotificationsForHost(host) => {
                    toggle_host_in_list(&mut self.state.allowed_notification_hosts, &host);
                    self.state_revision += 1;
                    if let Some(store) = self.state_store.as_ref()
                        && let Ok(store) = store.lock() {
                        let _ = store.queue_save(self.state.clone());
                    }
                    self.refresh_site_info_popover(&host, cx);
                }
                SiteInfoAction::Close => {
                    if let Some(p) = self.popups.site_info_popover.take() {
                        close_popup_window(p.any_handle(), cx);
                    }
                }
            },
            DeferredUiAction::SavedItems(act) => match act {
                SavedItemsAction::OpenInTab(url) => {
                    if let Some(p) = self.popups.saved_items_popup.take() {
                        close_popup_window(p.any_handle(), cx);
                    }
                    self.navigate_active_tab(&url, window, cx);
                }
                SavedItemsAction::OpenInSplitPane(url) => {
                    if let Some(p) = self.popups.saved_items_popup.take() {
                        close_popup_window(p.any_handle(), cx);
                    }
                    let prev_id = self.active_tab_id;
                    self.create_new_tab(window, cx);
                    let new_id = self.active_tab_id;
                    self.navigate_active_tab(&url, window, cx);
                    if prev_id > 0 && prev_id != new_id {
                        if !self.multi_view.is_multi_view_active() {
                            self.apply_multiview_preset(
                                MultiViewPreset::Split,
                                &[prev_id, new_id],
                                window,
                                cx,
                            );
                        } else {
                            self.multi_view.add_pane(new_id);
                            let _ = self.sync_all_pane_bounds(window);
                        }
                    }
                }
                SavedItemsAction::DeleteBookmark(url) => {
                    self.state
                        .bookmarks
                        .retain(|b| !b.url.eq_ignore_ascii_case(&url));
                    self.state_revision += 1;
                    if let Some(store) = self.state_store.as_ref()
                        && let Ok(store) = store.lock() {
                        let _ = store.queue_save(self.state.clone());
                    }
                }
                SavedItemsAction::DeleteHistory(url) => {
                    self.state
                        .history
                        .retain(|h| !h.url.eq_ignore_ascii_case(&url));
                    self.state_revision += 1;
                    if let Some(store) = self.state_store.as_ref()
                        && let Ok(store) = store.lock() {
                        let _ = store.queue_save(self.state.clone());
                    }
                }
                SavedItemsAction::Close => {
                    if let Some(p) = self.popups.saved_items_popup.take() {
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
                    if let Some(store) = self.state_store.as_ref()
                        && let Ok(store) = store.lock() {
                        let _ = store.queue_save(self.state.clone());
                    }
                    if let Some(p) = self.popups.session_manager_popup.take() {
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
                    if let Some(p) = self.popups.session_manager_popup.take() {
                        close_popup_window(p.any_handle(), cx);
                    }
                }
                SessionManagerAction::DeleteSession(name) => {
                    self.state
                        .named_sessions
                        .retain(|s| !s.name.eq_ignore_ascii_case(&name));
                    if let Some(store) = self.state_store.as_ref()
                        && let Ok(store) = store.lock() {
                        let _ = store.queue_save(self.state.clone());
                    }
                }
                SessionManagerAction::Close => {
                    if let Some(p) = self.popups.session_manager_popup.take() {
                        close_popup_window(p.any_handle(), cx);
                    }
                }
            },
            DeferredUiAction::VoiceAudio(act) => match act {
                VoiceAudioAction::ToggleHostMuted(host) => {
                    toggle_host_in_list(&mut self.state.muted_hosts, &host);
                    if let Some(store) = self.state_store.as_ref()
                        && let Ok(store) = store.lock() {
                        let _ = store.queue_save(self.state.clone());
                    }
                }
                VoiceAudioAction::ToggleHostMicrophone(host) => {
                    toggle_host_in_list(&mut self.state.allowed_microphone_hosts, &host);
                    if let Some(store) = self.state_store.as_ref()
                        && let Ok(store) = store.lock() {
                        let _ = store.queue_save(self.state.clone());
                    }
                }
                VoiceAudioAction::Close => {
                    if let Some(p) = self.popups.voice_audio_popup.take() {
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
                        if let Some(store) = self.state_store.as_ref()
                            && let Ok(store) = store.lock() {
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
                    if let Some(store) = self.state_store.as_ref()
                        && let Ok(store) = store.lock() {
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
                    if let Some(store) = self.state_store.as_ref()
                        && let Ok(store) = store.lock() {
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
                if let Some(store) = self.state_store.as_ref()
                    && let Ok(store) = store.lock() {
                    let _ = store.queue_save(self.state.clone());
                }
                let q = self.omnibox.read(cx).text().to_owned();
                self.update_suggestions_for_query(&q, window, cx);
            }
            DeferredUiAction::ExecuteCommand(cmd) => {
                if let Some(p) = self.popups.command_palette.take() {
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
                if let Some(p) = self.popups.command_palette.take() {
                    close_popup_window(p.any_handle(), cx);
                }
            }
            DeferredUiAction::MruAction(act) => match act {
                MruTabSwitcherAction::CommitTab(id) => {
                    if let Some(p) = self.popups.mru_popup.take() {
                        close_popup_window(p.any_handle(), cx);
                    }
                    self.mru_snapshot = None;
                    self.activate_tab(id, window, cx);
                }
                MruTabSwitcherAction::Step { reverse } => {
                    self.open_or_step_mru_switcher(reverse, window, cx);
                }
                MruTabSwitcherAction::Cancel => {
                    if let Some(p) = self.popups.mru_popup.take() {
                        close_popup_window(p.any_handle(), cx);
                    }
                    self.mru_snapshot = None;
                }
            },
            DeferredUiAction::ContextMenu(act) => {
                if let Some(p) = self.popups.context_menu.take() {
                    close_popup_window(p.any_handle(), cx);
                }
                if let ContextMenuAction::Select(id) = act {
                    if let Some(rest) = id.strip_prefix("tab:new_right:") {
                        if let Ok(tid) = rest.parse::<i32>()
                            && let Some(pos) = self.tabs.iter().position(|t| t.id == tid)
                        {
                            let new_id = self.next_tab_id;
                            self.next_tab_id += 1;
                            self.tabs.insert(pos + 1, TabRecord::new_start_tab(new_id));
                            self.activate_tab(new_id, window, cx);
                            self.focus_omnibox_and_select(window, cx);
                            self.persist_open_tabs_state();
                        }
                    } else if let Some(rest) = id.strip_prefix("tab:reload:") {
                        if let Ok(tid) = rest.parse::<i32>() {
                            let should_wake = if let Some(tab) =
                                self.tabs.iter_mut().find(|t| t.id == tid)
                            {
                                if let Some(ctrl) = tab.controller.as_mut() {
                                    let _ = ctrl.reload();
                                    false
                                } else {
                                    tab.is_sleeping && !tab.is_start_page()
                                }
                            } else {
                                false
                            };
                            if should_wake {
                                self.activate_tab(tid, window, cx);
                            }
                        }
                    } else if let Some(rest) = id.strip_prefix("tab:duplicate:") {
                        if let Ok(tid) = rest.parse::<i32>()
                            && let Some(pos) = self.tabs.iter().position(|t| t.id == tid)
                        {
                            let is_start = self.tabs[pos].is_start_page();
                            let source_url = self.tabs[pos].url.clone();
                            let new_id = self.next_tab_id;
                            self.next_tab_id += 1;
                            self.tabs.insert(pos + 1, TabRecord::new_start_tab(new_id));
                            self.activate_tab(new_id, window, cx);
                            if !is_start {
                                self.navigate_active_tab(&source_url, window, cx);
                            }
                            self.persist_open_tabs_state();
                        }
                    } else if let Some(rest) = id.strip_prefix("tab:pin:") {
                        if let Ok(tid) = rest.parse::<i32>()
                            && let Some(pos) = self.tabs.iter().position(|t| t.id == tid)
                            && !self.tabs[pos].is_start_page()
                        {
                            self.tabs[pos].is_pinned = !self.tabs[pos].is_pinned;
                            let tab = self.tabs.remove(pos);
                            let first_unpinned = self
                                .tabs
                                .iter()
                                .position(|t| !t.is_pinned)
                                .unwrap_or(self.tabs.len());
                            self.tabs.insert(first_unpinned, tab);
                            let _ = self.sync_all_pane_bounds(window);
                            self.persist_open_tabs_state();
                            cx.notify();
                        }
                    } else if let Some(rest) = id.strip_prefix("tab:mute:") {
                        if let Ok(tid) = rest.parse::<i32>()
                            && let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tid)
                            && !tab.is_start_page()
                        {
                            tab.is_muted = !tab.is_muted;
                            if let Some(ctrl) = tab.controller.as_mut() {
                                let _ = ctrl.set_muted(tab.is_muted);
                            }
                            cx.notify();
                        }
                    } else if let Some(rest) = id.strip_prefix("tab:mute_site:") {
                        if let Ok(tid) = rest.parse::<i32>()
                            && let Some(host) = self
                                .tabs
                                .iter()
                                .find(|t| t.id == tid)
                                .filter(|t| !t.is_start_page())
                                .and_then(|t| SitePreferencePolicy::get_host(Some(&t.url)))
                                .filter(|h| !h.is_empty())
                        {
                            toggle_host_in_list(&mut self.state.muted_hosts, &host);
                            let now_muted = self
                                .state
                                .muted_hosts
                                .iter()
                                .any(|h| h.eq_ignore_ascii_case(&host));
                            for tab in &mut self.tabs {
                                let matches = SitePreferencePolicy::get_host(Some(&tab.url))
                                    .is_some_and(|h| h.eq_ignore_ascii_case(&host));
                                if matches {
                                    tab.is_muted = now_muted;
                                    if let Some(ctrl) = tab.controller.as_mut() {
                                        let _ = ctrl.set_muted(now_muted);
                                    }
                                }
                            }
                            self.state_revision += 1;
                            if let Some(store) = self.state_store.as_ref()
                                && let Ok(store) = store.lock()
                            {
                                let _ = store.queue_save(self.state.clone());
                            }
                            cx.notify();
                        }
                    } else if let Some(rest) = id.strip_prefix("tab:split:") {
                        if let Ok(tid) = rest.parse::<i32>() {
                            self.ensure_tabs_for_preset(MultiViewPreset::Split);
                            if !self.multi_view.is_multi_view_active() {
                                self.active_tab_id = tid;
                                self.apply_multiview_preset_ensuring_tabs(
                                    MultiViewPreset::Split,
                                    window,
                                    cx,
                                );
                            } else {
                                self.multi_view.add_pane(tid);
                                let _ = self.sync_all_pane_bounds(window);
                                self.persist_open_tabs_state();
                            }
                        }
                    } else if let Some(rest) = id.strip_prefix("tab:close:") {
                        if let Ok(tid) = rest.parse::<i32>() {
                            self.close_tab(tid, window, cx);
                        }
                    } else if let Some(rest) = id.strip_prefix("tab:close_duplicates:") {
                        if let Ok(tid) = rest.parse::<i32>()
                            && let Some(target_url) = self
                                .tabs
                                .iter()
                                .find(|t| t.id == tid)
                                .map(|t| t.url.clone())
                        {
                            let to_close: Vec<i32> = self
                                .tabs
                                .iter()
                                .filter(|t| {
                                    t.id != tid && t.url.eq_ignore_ascii_case(&target_url)
                                })
                                .map(|t| t.id)
                                .collect();
                            for close_id in to_close {
                                self.close_tab(close_id, window, cx);
                            }
                        }
                    } else if let Some(rest) = id.strip_prefix("tab:close_others:") {
                        if let Ok(tid) = rest.parse::<i32>() {
                            let to_close: Vec<i32> = self
                                .tabs
                                .iter()
                                .filter(|t| t.id != tid && !t.is_pinned)
                                .map(|t| t.id)
                                .collect();
                            for close_id in to_close {
                                self.close_tab(close_id, window, cx);
                            }
                        }
                    } else if let Some(rest) = id.strip_prefix("tab:close_right:") {
                        if let Ok(tid) = rest.parse::<i32>()
                            && let Some(pos) = self.tabs.iter().position(|t| t.id == tid)
                        {
                            let to_close: Vec<i32> = self
                                .tabs
                                .iter()
                                .skip(pos + 1)
                                .filter(|t| !t.is_pinned)
                                .map(|t| t.id)
                                .collect();
                            for close_id in to_close {
                                self.close_tab(close_id, window, cx);
                            }
                        }
                    } else if id == "tab:reopen_closed" {
                        self.reopen_closed_tab(window, cx);
                    } else if id == "tab:bookmark_all" {
                        let mut added = false;
                        for tab in &self.tabs {
                            if tab.is_start_page() || tab.url.trim().is_empty() {
                                continue;
                            }
                            let exists = self
                                .state
                                .bookmarks
                                .iter()
                                .any(|b| b.url.eq_ignore_ascii_case(&tab.url));
                            if !exists {
                                self.state.bookmarks.push(BookmarkEntry::new(
                                    tab.title.to_string(),
                                    tab.url.clone(),
                                ));
                                added = true;
                            }
                        }
                        if added {
                            self.state_revision += 1;
                            if let Some(store) = self.state_store.as_ref()
                                && let Ok(store) = store.lock()
                            {
                                let _ = store.queue_save(self.state.clone());
                            }
                            cx.notify();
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
                    } else if id == "app:zoom-in" {
                        self.zoom_in_active_tab(true, window, cx);
                    } else if id == "app:zoom-out" {
                        self.zoom_out_active_tab(true, window, cx);
                    } else if id == "app:zoom-reset" {
                        self.reset_zoom_active_tab(true, window, cx);
                    } else if id == "mv:preset:single" {
                        self.apply_multiview_preset_ensuring_tabs(
                            MultiViewPreset::Single,
                            window,
                            cx,
                        );
                    } else if id == "mv:preset:split" {
                        self.apply_multiview_preset_ensuring_tabs(
                            MultiViewPreset::Split,
                            window,
                            cx,
                        );
                    } else if id == "mv:preset:tri" {
                        self.apply_multiview_preset_ensuring_tabs(
                            MultiViewPreset::Tri,
                            window,
                            cx,
                        );
                    } else if id == "mv:preset:quad" {
                        self.apply_multiview_preset_ensuring_tabs(
                            MultiViewPreset::Quad,
                            window,
                            cx,
                        );
                    } else if id == "mv:reset-ratios" {
                        self.reset_multiview_ratios(window, cx);
                    }
                }
            }
            DeferredUiAction::Zoom(act) => match act {
                ZoomPopupAction::ZoomIn => self.zoom_in_active_tab(false, window, cx),
                ZoomPopupAction::ZoomOut => self.zoom_out_active_tab(false, window, cx),
                ZoomPopupAction::Reset => self.reset_zoom_active_tab(false, window, cx),
                ZoomPopupAction::Close => self.close_zoom_popup(cx),
            },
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
                    let mut merged = merge_with_live_search(
                        &local_suggestions,
                        &live_items,
                        &query,
                        &self.state,
                        DEFAULT_RESULT_LIMIT,
                    );
                    let smart_host =
                        get_smart_autocomplete_host(&query, &self.suggestion_cache, &open_tabs);
                    self.finalize_omnibox_suggestions(smart_host.as_deref(), &mut merged);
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

