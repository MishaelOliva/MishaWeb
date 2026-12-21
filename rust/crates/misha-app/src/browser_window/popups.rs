//! Omnibox, Start-search, Find-bar, live search suggestions, popups, dialogs,
//! and `DeferredUiAction` dispatch.

use super::*;

impl BrowserWindow {
    pub(crate) fn show_download_toast(
        &mut self,
        item: DownloadItem,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if item.state == DownloadState::Completed {
            self.toast_timer.arm(Instant::now());
        }
        if let Some(existing) = self.popups.download_toast.as_ref() {
            let _ = existing.handle.update(cx, |v, _, cx| v.update_item(item, cx));
            return;
        }
        let Some(main_hwnd) = self.main_hwnd else {
            return;
        };
        let scale = window.scale_factor();
        let (origin_x, origin_y) = client_origin_screen_px(main_hwnd);
        let logical_w: f32 = window.bounds().size.width.into();
        let desired = PhysicalRect::from_origin_size(
            origin_x + ((logical_w - 340.0).max(16.0) * scale).round() as i32,
            origin_y + ((self.metrics.chrome_top_px + 4.0) * scale).round() as i32,
            (328.0 * scale).round() as i32,
            (118.0 * scale).round() as i32,
        );
        let palette = self.palette;
        let queue = Arc::clone(&self.action_queue);
        let task = open_non_activating_popup(main_hwnd, desired, scale, cx, move |_, _| {
            DownloadToastView::new(
                palette,
                item,
                Arc::new(move |act| {
                    if let Ok(mut q) = queue.lock() {
                        q.push(DeferredUiAction::Download(act));
                    }
                }),
            )
        });
        let expected_gen = self.popups.generation;
        cx.spawn(async move |weak, cx| {
            if let Ok(hosted) = task.await {
                let _ = weak.update(cx, |this, cx| {
                    if this.popups.generation == expected_gen {
                        if let Some(prev) = this.popups.download_toast.replace(hosted) {
                            close_popup_window(prev.any_handle(), cx);
                        }
                    } else {
                        close_popup_window(hosted.any_handle(), cx);
                    }
                });
            }
        })
        .detach();
    }

    pub(super) fn open_downloads_manager(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.close_all_popups(cx);
        let Some(main_hwnd) = self.main_hwnd else {
            return;
        };
        let scale = window.scale_factor();
        let (origin_x, origin_y) = client_origin_screen_px(main_hwnd);
        let logical_w: f32 = window.bounds().size.width.into();
        let desired = PhysicalRect::from_origin_size(
            origin_x + (((logical_w - 520.0) * 0.5).max(16.0) * scale).round() as i32,
            origin_y + ((self.metrics.chrome_top_px + 16.0) * scale).round() as i32,
            (520.0 * scale).round() as i32,
            (420.0 * scale).round() as i32,
        );
        let palette = self.palette;
        let items = self.downloads.clone();
        let queue = Arc::clone(&self.action_queue);
        let task = open_activating_popup(main_hwnd, desired, scale, cx, move |win, cx| {
            DownloadsManagerView::new(
                palette,
                items,
                Arc::new(move |act| {
                    if let Ok(mut q) = queue.lock() {
                        q.push(DeferredUiAction::Download(act));
                    }
                }),
                win,
                cx,
            )
        });
        let expected_gen = self.popups.generation;
        cx.spawn(async move |weak, cx| {
            if let Ok(hosted) = task.await {
                let _ = weak.update(cx, |this, cx| {
                    if this.popups.generation == expected_gen {
                        if let Some(prev) = this.popups.downloads_manager.replace(hosted) {
                            close_popup_window(prev.any_handle(), cx);
                        }
                    } else {
                        close_popup_window(hosted.any_handle(), cx);
                    }
                });
            }
        })
        .detach();
    }

    pub(super) fn open_extensions_manager(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.close_all_popups(cx);
        let Some(main_hwnd) = self.main_hwnd else {
            return;
        };
        let scale = window.scale_factor();
        let (origin_x, origin_y) = client_origin_screen_px(main_hwnd);
        let logical_w: f32 = window.bounds().size.width.into();
        let desired = PhysicalRect::from_origin_size(
            origin_x + (((logical_w - 560.0) * 0.5).max(16.0) * scale).round() as i32,
            origin_y + ((self.metrics.chrome_top_px + 16.0) * scale).round() as i32,
            (560.0 * scale).round() as i32,
            (440.0 * scale).round() as i32,
        );
        let palette = self.palette;
        let is_private = self.config.is_private;
        let entries = self.extensions_list.clone();
        let pending_diff = self.pending_extension_diff.clone();
        let queue = Arc::clone(&self.action_queue);
        let task = open_activating_popup(main_hwnd, desired, scale, cx, move |win, cx| {
            ExtensionsManagerView::new(
                palette,
                is_private,
                entries,
                pending_diff,
                Arc::new(move |act| {
                    if let Ok(mut q) = queue.lock() {
                        q.push(DeferredUiAction::Extensions(act));
                    }
                }),
                win,
                cx,
            )
        });
        let expected_gen = self.popups.generation;
        cx.spawn(async move |weak, cx| {
            if let Ok(hosted) = task.await {
                let _ = weak.update(cx, |this, cx| {
                    if this.popups.generation == expected_gen {
                        if let Some(prev) = this.popups.extensions_manager.replace(hosted) {
                            close_popup_window(prev.any_handle(), cx);
                        }
                    } else {
                        close_popup_window(hosted.any_handle(), cx);
                    }
                });
            }
        })
        .detach();
    }

    pub(super) fn build_site_permission_summary(&self, host: &str) -> SitePermissionSummary {
        let adblock_paused = !self.state.ad_block_enabled
            || self
                .state
                .ad_block_exception_hosts
                .iter()
                .any(|h| h.eq_ignore_ascii_case(host));
        let mic_allowed = self
            .state
            .allowed_microphone_hosts
            .iter()
            .any(|h| h.eq_ignore_ascii_case(host));
        let camera_allowed = self
            .state
            .allowed_camera_hosts
            .iter()
            .any(|h| h.eq_ignore_ascii_case(host));
        let notifications_allowed = self
            .state
            .allowed_notification_hosts
            .iter()
            .any(|h| h.eq_ignore_ascii_case(host));
        SitePermissionSummary {
            host: host.to_owned(),
            adblock_paused,
            mic_allowed,
            camera_allowed,
            notifications_allowed,
        }
    }

    pub(super) fn refresh_site_info_popover(&mut self, host: &str, cx: &mut Context<Self>) {
        let summary = self.build_site_permission_summary(host);
        if let Some(hosted) = self.popups.site_info_popover.as_ref() {
            let _ = hosted.handle.update(cx, |view, _win, cx| {
                view.set_summary(summary, cx);
            });
        }
    }

    pub(super) fn open_site_info_popover(
        &mut self,
        x_logical: i32,
        y_logical: i32,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(prev) = self.popups.site_info_popover.take() {
            close_popup_window(prev.any_handle(), cx);
        }
        let Some(main_hwnd) = self.main_hwnd else {
            return;
        };
        let scale = window.scale_factor();
        let (origin_x, origin_y) = client_origin_screen_px(main_hwnd);
        let desired = PhysicalRect::from_origin_size(
            origin_x + ((x_logical - 140).max(8) as f32 * scale).round() as i32,
            origin_y + ((y_logical + 16).max(40) as f32 * scale).round() as i32,
            (300.0 * scale).round() as i32,
            (290.0 * scale).round() as i32,
        );
        let host = self
            .active_tab()
            .map(|t| format_host_for_display(Some(&t.url), 64))
            .unwrap_or_default();
        let summary = self.build_site_permission_summary(&host);
        let counts = self.active_host_block_counts();
        let palette = self.palette;
        let queue = Arc::clone(&self.action_queue);
        let task = open_activating_popup(main_hwnd, desired, scale, cx, move |_, _| {
            SiteInfoPopover::new(
                palette,
                counts,
                summary,
                Arc::new(move |act| {
                    if let Ok(mut q) = queue.lock() {
                        q.push(DeferredUiAction::SiteInfo(act));
                    }
                }),
            )
        });
        let expected_gen = self.popups.generation;
        cx.spawn(async move |weak, cx| {
            if let Ok(hosted) = task.await {
                let _ = weak.update(cx, |this, cx| {
                    if this.popups.generation == expected_gen {
                        if let Some(prev) = this.popups.site_info_popover.replace(hosted) {
                            close_popup_window(prev.any_handle(), cx);
                        }
                    } else {
                        close_popup_window(hosted.any_handle(), cx);
                    }
                });
            }
        })
        .detach();
    }

    pub(super) fn open_saved_items(&mut self, tab: SavedItemsTab, window: &Window, cx: &mut Context<Self>) {
        self.close_all_popups(cx);
        let Some(main_hwnd) = self.main_hwnd else {
            return;
        };
        let scale = window.scale_factor();
        let (origin_x, origin_y) = client_origin_screen_px(main_hwnd);
        let logical_w: f32 = window.bounds().size.width.into();
        let desired = PhysicalRect::from_origin_size(
            origin_x + (((logical_w - 540.0) * 0.5).max(16.0) * scale).round() as i32,
            origin_y + ((self.metrics.chrome_top_px + 16.0) * scale).round() as i32,
            (540.0 * scale).round() as i32,
            (440.0 * scale).round() as i32,
        );
        let palette = self.palette;
        let bookmarks = self.state.bookmarks.clone();
        let history = self.state.history.clone();
        let queue = Arc::clone(&self.action_queue);
        let task = open_activating_popup(main_hwnd, desired, scale, cx, move |win, cx| {
            SavedItemsView::new(
                palette,
                tab,
                bookmarks,
                history,
                Arc::new(move |act| {
                    if let Ok(mut q) = queue.lock() {
                        q.push(DeferredUiAction::SavedItems(act));
                    }
                }),
                win,
                cx,
            )
        });
        let expected_gen = self.popups.generation;
        cx.spawn(async move |weak, cx| {
            if let Ok(hosted) = task.await {
                let _ = weak.update(cx, |this, cx| {
                    if this.popups.generation == expected_gen {
                        if let Some(prev) = this.popups.saved_items_popup.replace(hosted) {
                            close_popup_window(prev.any_handle(), cx);
                        }
                    } else {
                        close_popup_window(hosted.any_handle(), cx);
                    }
                });
            }
        })
        .detach();
    }

    pub(super) fn open_session_manager(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.close_all_popups(cx);
        let Some(main_hwnd) = self.main_hwnd else {
            return;
        };
        let scale = window.scale_factor();
        let (origin_x, origin_y) = client_origin_screen_px(main_hwnd);
        let logical_w: f32 = window.bounds().size.width.into();
        let desired = PhysicalRect::from_origin_size(
            origin_x + (((logical_w - 480.0) * 0.5).max(16.0) * scale).round() as i32,
            origin_y + ((self.metrics.chrome_top_px + 16.0) * scale).round() as i32,
            (480.0 * scale).round() as i32,
            (380.0 * scale).round() as i32,
        );
        let palette = self.palette;
        let sessions = self.state.named_sessions.clone();
        let queue = Arc::clone(&self.action_queue);
        let task = open_activating_popup(main_hwnd, desired, scale, cx, move |win, cx| {
            SessionManagerView::new(
                palette,
                sessions,
                Arc::new(move |act| {
                    if let Ok(mut q) = queue.lock() {
                        q.push(DeferredUiAction::SessionManager(act));
                    }
                }),
                win,
                cx,
            )
        });
        let expected_gen = self.popups.generation;
        cx.spawn(async move |weak, cx| {
            if let Ok(hosted) = task.await {
                let _ = weak.update(cx, |this, cx| {
                    if this.popups.generation == expected_gen {
                        if let Some(prev) = this.popups.session_manager_popup.replace(hosted) {
                            close_popup_window(prev.any_handle(), cx);
                        }
                    } else {
                        close_popup_window(hosted.any_handle(), cx);
                    }
                });
            }
        })
        .detach();
    }

    pub(super) fn open_voice_audio_settings(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.close_all_popups(cx);
        let Some(main_hwnd) = self.main_hwnd else {
            return;
        };
        let scale = window.scale_factor();
        let (origin_x, origin_y) = client_origin_screen_px(main_hwnd);
        let logical_w: f32 = window.bounds().size.width.into();
        let desired = PhysicalRect::from_origin_size(
            origin_x + (((logical_w - 400.0) * 0.5).max(16.0) * scale).round() as i32,
            origin_y + ((self.metrics.chrome_top_px + 20.0) * scale).round() as i32,
            (400.0 * scale).round() as i32,
            (220.0 * scale).round() as i32,
        );
        let host = self
            .active_tab()
            .map(|t| format_host_for_display(Some(&t.url), 64))
            .unwrap_or_default();
        let is_muted = self
            .state
            .muted_hosts
            .iter()
            .any(|h| h.eq_ignore_ascii_case(&host));
        let mic_allowed = self
            .state
            .allowed_microphone_hosts
            .iter()
            .any(|h| h.eq_ignore_ascii_case(&host));
        let palette = self.palette;
        let queue = Arc::clone(&self.action_queue);
        let task = open_activating_popup(main_hwnd, desired, scale, cx, move |_, _| {
            VoiceAudioSettingsView::new(
                palette,
                host,
                is_muted,
                mic_allowed,
                Arc::new(move |act| {
                    if let Ok(mut q) = queue.lock() {
                        q.push(DeferredUiAction::VoiceAudio(act));
                    }
                }),
            )
        });
        let expected_gen = self.popups.generation;
        cx.spawn(async move |weak, cx| {
            if let Ok(hosted) = task.await {
                let _ = weak.update(cx, |this, cx| {
                    if this.popups.generation == expected_gen {
                        if let Some(prev) = this.popups.voice_audio_popup.replace(hosted) {
                            close_popup_window(prev.any_handle(), cx);
                        }
                    } else {
                        close_popup_window(hosted.any_handle(), cx);
                    }
                });
            }
        })
        .detach();
    }

    pub(super) fn refresh_permission_prompt_popup(&mut self, window: &Window, cx: &mut Context<Self>) {
        if let Some(prev) = self.popups.permission_popup.take() {
            close_popup_window(prev.any_handle(), cx);
        }
        let Some(front) = self.permission_queue.current().cloned() else {
            return;
        };
        let Some(main_hwnd) = self.main_hwnd else {
            return;
        };
        let scale = window.scale_factor();
        let (origin_x, origin_y) = client_origin_screen_px(main_hwnd);
        let desired = PhysicalRect::from_origin_size(
            origin_x + (140.0 * scale).round() as i32,
            origin_y + ((self.metrics.chrome_top_px + 4.0) * scale).round() as i32,
            (380.0 * scale).round() as i32,
            (108.0 * scale).round() as i32,
        );
        let palette = self.palette;
        let queued_count = self.permission_queue.len();
        let queue = Arc::clone(&self.action_queue);
        let task = open_activating_popup(main_hwnd, desired, scale, cx, move |_, _| {
            PermissionPromptView::new(
                palette,
                front,
                queued_count,
                Arc::new(move |prompt_id, decision| {
                    if let Ok(mut q) = queue.lock() {
                        q.push(DeferredUiAction::PermissionDecision {
                            prompt_id,
                            decision,
                        });
                    }
                }),
            )
        });
        let expected_gen = self.popups.generation;
        cx.spawn(async move |weak, cx| {
            if let Ok(hosted) = task.await {
                let _ = weak.update(cx, |this, cx| {
                    if this.popups.generation == expected_gen {
                        if let Some(prev) = this.popups.permission_popup.replace(hosted) {
                            close_popup_window(prev.any_handle(), cx);
                        }
                    } else {
                        close_popup_window(hosted.any_handle(), cx);
                    }
                });
            }
        })
        .detach();
    }

    // --- Omnibox, Start Page Search & Find Input handlers ---

    pub(super) fn on_omnibox_event(
        &mut self,
        _entity: &Entity<TextInput>,
        event: &TextInputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            TextInputEvent::Changed(query) => {
                self.omnibox_ghost_dismissed = false;
                if query.trim().is_empty() {
                    self.omnibox.update(cx, |o, cx| o.set_ghost_suffix(None, cx));
                    self.close_suggestion_popup(cx);
                } else {
                    self.update_suggestions_for_query(query, window, cx);
                }
            }
            TextInputEvent::GhostDismissed => {
                self.omnibox_ghost_dismissed = true;
            }
            TextInputEvent::MoveUp => {
                if let Some(popup) = self.popups.suggestion_popup.as_ref() {
                    let _ = popup.handle.update(cx, |view, _, cx| view.move_selection(-1, cx));
                }
            }
            TextInputEvent::MoveDown => {
                if let Some(popup) = self.popups.suggestion_popup.as_ref() {
                    let _ = popup.handle.update(cx, |view, _, cx| view.move_selection(1, cx));
                }
            }
            TextInputEvent::Submit(text) => {
                let selected_target = self.popups.suggestion_popup.as_ref().and_then(|p| {
                    p.handle
                        .read_with(cx, |v, _| v.selected_suggestion().cloned())
                        .ok()
                        .flatten()
                });
                let ghost_suffix = self.omnibox.read(cx).ghost_suffix().map(str::to_owned);
                let trimmed = text.trim();
                let nav_target = if let Some(selected) = selected_target {
                    selected.navigation_target
                } else if let Some(suffix) = ghost_suffix.filter(|s| !s.is_empty())
                    && !trimmed.is_empty()
                {
                    format!("https://{trimmed}{suffix}")
                } else if !self.omnibox_ghost_dismissed
                    && !trimmed.is_empty()
                    && !trimmed.contains(char::is_whitespace)
                {
                    let open_tabs: Vec<OpenTabCandidate> = self
                        .tabs
                        .iter()
                        .map(|t| {
                            OpenTabCandidate::new(
                                t.title.as_ref(),
                                &t.url,
                                t.id == self.active_tab_id,
                            )
                        })
                        .collect();
                    if let Some(host) =
                        get_smart_autocomplete_host(trimmed, &self.suggestion_cache, &open_tabs)
                    {
                        format!("https://{host}")
                    } else {
                        text.clone()
                    }
                } else {
                    text.clone()
                };
                self.omnibox_ghost_dismissed = false;
                self.omnibox.update(cx, |o, cx| o.set_ghost_suffix(None, cx));
                self.close_suggestion_popup(cx);
                let provider = self.state.search_provider_id.as_str();
                if let Some(resolved_url) =
                    resolve_address_with_provider(&nav_target, Some(provider)).url
                {
                    self.record_suggestion_usage(&resolved_url);
                }
                let entity = cx.entity().downgrade();
                window.defer(cx, move |window, cx| {
                    let _ = entity.update(cx, |this, cx| {
                        this.navigate_active_tab(&nav_target, window, cx);
                    });
                });
            }
            TextInputEvent::Escape => {
                self.close_suggestion_popup(cx);
            }
            TextInputEvent::TabAcceptGhost => {
                let query = self.omnibox.read(cx).text().to_owned();
                self.update_suggestions_for_query(&query, window, cx);
            }
        }
    }

    pub(super) fn on_start_search_event(
        &mut self,
        _entity: &Entity<TextInput>,
        event: &TextInputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let TextInputEvent::Submit(text) = event {
            let nav_target = text.clone();
            self.start_search.update(cx, |i, cx| i.set_text("", cx));
            let entity = cx.entity().downgrade();
            window.defer(cx, move |window, cx| {
                let _ = entity.update(cx, |this, cx| {
                    this.navigate_active_tab(&nav_target, window, cx);
                });
            });
        }
    }

    pub(super) fn on_find_input_event(
        &mut self,
        _entity: &Entity<TextInput>,
        event: &TextInputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            TextInputEvent::Changed(query) => {
                if let Some(tab) = self.active_tab_mut()
                    && let Some(ctrl) = tab.controller.as_mut()
                {
                    if query.is_empty() {
                        let _ = ctrl.stop_find_in_page();
                        self.find_active_match = 0;
                        self.find_total_matches = 0;
                    } else {
                        let opts = FindInPageOptions {
                            find_term: query.clone(),
                            ..Default::default()
                        };
                        if ctrl.find_in_page(&opts).is_ok() {
                            self.find_active_match = 1;
                            self.find_total_matches = 1;
                        }
                    }
                    cx.notify();
                }
            }
            TextInputEvent::Submit(query) => {
                if !query.is_empty()
                    && let Some(tab) = self.active_tab_mut()
                    && let Some(ctrl) = tab.controller.as_mut()
                {
                    let opts = FindInPageOptions {
                        find_term: query.clone(),
                        ..Default::default()
                    };
                    let _ = ctrl.find_in_page(&opts);
                }
            }
            TextInputEvent::Escape => {
                self.close_find_bar(window, cx);
            }
            _ => {}
        }
    }

    pub(super) fn update_suggestions_for_query(
        &mut self,
        query: &str,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.suggest_query_generation = self.suggest_query_generation.wrapping_add(1);
        let generation = self.suggest_query_generation;

        self.suggestion_cache
            .refresh_with_revision(&self.state, self.state_revision);

        let open_tabs: Vec<OpenTabCandidate> = self
            .tabs
            .iter()
            .map(|t| OpenTabCandidate::new(t.title.as_ref(), &t.url, t.id == self.active_tab_id))
            .collect();

        let smart_host = get_smart_autocomplete_host(query, &self.suggestion_cache, &open_tabs);
        let ghost = smart_host.as_ref().and_then(|host| {
            let q_lower = query.trim().to_ascii_lowercase();
            let host_lower = host.to_ascii_lowercase();
            if host_lower.len() > q_lower.len()
                && host_lower.starts_with(&q_lower)
                && host.is_char_boundary(q_lower.len())
            {
                Some(host[q_lower.len()..].to_owned())
            } else {
                None
            }
        });
        self.omnibox.update(cx, |o, cx| o.set_ghost_suffix(ghost, cx));

        let local_suggestions = get_suggestions_with_index(
            Some(query),
            &self.state,
            Some(&open_tabs),
            DEFAULT_RESULT_LIMIT,
            &self.suggestion_cache,
        );

        let live_enabled = self.state.enable_live_search_suggestions
            && !self.config.is_private
            && self.config.self_test_url.is_none()
            && self.config.self_test_phase4_url.is_none();

        let provider_id = self.state.search_provider_id.clone();
        let trimmed = query.trim();

        // Check in-memory live suggestion cache immediately (zero network latency).
        let cached_live = if live_enabled && !trimmed.is_empty() {
            self.search_suggest
                .try_get_cached_suggestions(Some(trimmed), Some(&provider_id))
        } else {
            None
        };

        let mut suggestions = if let Some(ref live_items) = cached_live {
            merge_with_live_search(
                &local_suggestions,
                live_items,
                query,
                &self.state,
                DEFAULT_RESULT_LIMIT,
            )
        } else {
            local_suggestions
        };

        self.finalize_omnibox_suggestions(smart_host.as_deref(), &mut suggestions);

        if suggestions.is_empty() {
            self.close_suggestion_popup(cx);
        } else {
            self.show_or_update_suggestion_popup(suggestions, window, cx);
        }

        // Debounced (120 ms) background live suggestion fetch when uncached.
        if live_enabled && cached_live.is_none() && !trimmed.is_empty() {
            let query_owned = query.to_owned();
            let suggest_service = Arc::clone(&self.search_suggest);
            let queue = Arc::clone(&self.action_queue);
            let wake = Arc::clone(&self.wake_ui);
            cx.spawn(async move |weak, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(120))
                    .await;
                let still_current = weak
                    .update(cx, |this, _| this.suggest_query_generation == generation)
                    .unwrap_or(false);
                if !still_current {
                    return;
                }
                let q_for_fetch = query_owned.clone();
                let live_items = cx
                    .background_executor()
                    .spawn(async move {
                        suggest_service
                            .get_search_suggestions(&q_for_fetch, Some(provider_id.as_str()))
                    })
                    .await;
                if !live_items.is_empty() {
                    if let Ok(mut q) = queue.lock() {
                        q.push(DeferredUiAction::LiveSuggestionsReady {
                            generation,
                            query: query_owned,
                            live_items,
                        });
                    }
                    wake();
                }
            })
            .detach();
        }
    }

    pub(super) fn show_or_update_suggestion_popup(
        &mut self,
        suggestions: Vec<AddressSuggestion>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(main_hwnd) = self.main_hwnd else {
            return;
        };
        let scale = window.scale_factor();
        let (origin_x, origin_y) = client_origin_screen_px(main_hwnd);
        let logical_w: f32 = window.bounds().size.width.into();
        let popup_logical_w = (logical_w - 280.0).clamp(360.0, 680.0);
        let popup_logical_h = AddressSuggestionPopupView::preferred_height_px(suggestions.len());

        let desired = PhysicalRect::from_origin_size(
            origin_x + (140.0 * scale).round() as i32,
            origin_y + ((self.metrics.chrome_top_px - 4.0) * scale).round() as i32,
            (popup_logical_w * scale).round() as i32,
            (popup_logical_h * scale).round() as i32,
        );

        if let Some(existing) = self.popups.suggestion_popup.as_mut() {
            let _ = existing.handle.update(cx, |view, _, cx| {
                view.set_suggestions(suggestions, cx);
            });
            if let Some(popup_hwnd) = existing.hwnd {
                existing.clamped_screen_rect =
                    reposition_non_activating_popup(popup_hwnd, main_hwnd, desired);
            }
            return;
        }

        let palette = self.palette;
        let queue = Arc::clone(&self.action_queue);
        let task = open_non_activating_popup(main_hwnd, desired, scale, cx, move |_, _| {
            AddressSuggestionPopupView::new(
                palette,
                suggestions,
                Arc::new(move |act| {
                    if let Ok(mut q) = queue.lock() {
                        match act {
                            AddressSuggestionPopupAction::Accept(s) => {
                                q.push(DeferredUiAction::AcceptSuggestion(s));
                            }
                            AddressSuggestionPopupAction::Remove(s) => {
                                q.push(DeferredUiAction::RemoveSuggestion(s));
                            }
                        }
                    }
                }),
            )
        });
        let expected_gen = self.popups.generation;
        let expected_suggestion_gen = self.popups.suggestion_gen;
        cx.spawn(async move |weak, cx| {
            if let Ok(hosted) = task.await {
                let _ = weak.update(cx, |this, cx| {
                    if this.popups.generation == expected_gen
                        && this.popups.suggestion_gen == expected_suggestion_gen
                    {
                        if let Some(prev) = this.popups.suggestion_popup.replace(hosted) {
                            close_popup_window(prev.any_handle(), cx);
                        }
                    } else {
                        close_popup_window(hosted.any_handle(), cx);
                    }
                });
            }
        })
        .detach();
    }

    pub(super) fn close_suggestion_popup(&mut self, cx: &mut Context<Self>) {
        self.popups.next_suggestion_gen();
        if let Some(hosted) = self.popups.suggestion_popup.take() {
            close_popup_window(hosted.any_handle(), cx);
        }
    }

    pub(super) fn open_command_palette(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.close_all_popups(cx);
        let Some(main_hwnd) = self.main_hwnd else {
            return;
        };
        let scale = window.scale_factor();
        let (origin_x, origin_y) = client_origin_screen_px(main_hwnd);
        let logical_w: f32 = window.bounds().size.width.into();
        let w_px = (540.0 * scale).round() as i32;
        let h_px = (380.0 * scale).round() as i32;
        let x_px = origin_x + (((logical_w - 540.0) * 0.5).max(16.0) * scale).round() as i32;
        let y_px = origin_y + ((self.metrics.chrome_top_px + 12.0) * scale).round() as i32;

        let mut candidates = vec![
            CommandCandidate::new("New Tab", "Open Start Page", CommandSource::BrowserCommand, None, "Ctrl+T"),
            CommandCandidate::new("Toggle Reader Mode", "Clean article view", CommandSource::BrowserCommand, None, "F9"),
            CommandCandidate::new("Find in Page", "Search text on current page", CommandSource::BrowserCommand, None, "Ctrl+F"),
            CommandCandidate::new("Downloads Manager", "View active & completed downloads", CommandSource::BrowserCommand, None, "Ctrl+J"),
            CommandCandidate::new("Extensions Manager", "Manage installed extensions", CommandSource::BrowserCommand, None, ""),
            CommandCandidate::new("History", "Browse visited pages", CommandSource::BrowserCommand, None, "Ctrl+H"),
            CommandCandidate::new("Bookmarks", "Browse saved bookmarks", CommandSource::BrowserCommand, None, "Ctrl+Shift+O"),
            CommandCandidate::new("Session Manager", "Save or restore tab sessions", CommandSource::BrowserCommand, None, ""),
            CommandCandidate::new("Voice & Audio Settings", "Per-site audio & mic policies", CommandSource::BrowserCommand, None, ""),
        ];
        for tab in &self.tabs {
            candidates.push(CommandCandidate::new(
                tab.title.as_ref(),
                &tab.url,
                CommandSource::OpenTab,
                Some(tab.url.clone()),
                "Switch",
            ));
        }

        let palette = self.palette;
        let queue = Arc::clone(&self.action_queue);
        let task = open_activating_popup(
            main_hwnd,
            PhysicalRect::from_origin_size(x_px, y_px, w_px, h_px),
            scale,
            cx,
            move |win, cx| {
                CommandPaletteView::new(
                    palette,
                    candidates,
                    Arc::new(move |act| {
                        if let Ok(mut q) = queue.lock() {
                            match act {
                                CommandPaletteAction::Execute(c) => {
                                    q.push(DeferredUiAction::ExecuteCommand(c));
                                }
                                CommandPaletteAction::Dismiss => {
                                    q.push(DeferredUiAction::DismissCommandPalette);
                                }
                            }
                        }
                    }),
                    win,
                    cx,
                )
            },
        );
        let expected_gen = self.popups.generation;
        cx.spawn(async move |weak, cx| {
            if let Ok(hosted) = task.await {
                let _ = weak.update(cx, |this, cx| {
                    if this.popups.generation == expected_gen {
                        if let Some(prev) = this.popups.command_palette.replace(hosted) {
                            close_popup_window(prev.any_handle(), cx);
                        }
                    } else {
                        close_popup_window(hosted.any_handle(), cx);
                    }
                });
            }
        })
        .detach();
    }

    pub(super) fn open_or_step_mru_switcher(&mut self, reverse: bool, window: &Window, cx: &mut Context<Self>) {
        if let Some(snapshot) = self.mru_snapshot.as_mut() {
            snapshot.move_selection(if reverse { -1 } else { 1 });
            let cloned = snapshot.clone();
            if let Some(popup) = self.popups.mru_popup.as_ref() {
                let _ = popup
                    .handle
                    .update(cx, |v, _, cx| v.update_snapshot(cloned, cx));
            }
            return;
        }

        let mut snapshot = self.mru_model.begin(self.active_tab_id);
        if snapshot.items().is_empty() {
            return;
        }
        if reverse {
            snapshot.move_selection(-1);
        }
        let titles: Vec<(i32, String)> = self
            .tabs
            .iter()
            .map(|t| (t.id, t.title.to_string()))
            .collect();

        let Some(main_hwnd) = self.main_hwnd else {
            return;
        };
        let scale = window.scale_factor();
        let (origin_x, origin_y) = client_origin_screen_px(main_hwnd);
        let logical_w: f32 = window.bounds().size.width.into();
        let w_px = (380.0 * scale).round() as i32;
        let h_px = ((snapshot.items().len() as f32 * 38.0 + 48.0).clamp(96.0, 380.0) * scale)
            .round() as i32;
        let x_px = origin_x + (((logical_w - 380.0) * 0.5).max(16.0) * scale).round() as i32;
        let y_px = origin_y + ((self.metrics.chrome_top_px + 24.0) * scale).round() as i32;

        self.mru_snapshot = Some(snapshot.clone());
        let palette = self.palette;
        let queue = Arc::clone(&self.action_queue);
        let task = open_activating_popup(
            main_hwnd,
            PhysicalRect::from_origin_size(x_px, y_px, w_px, h_px),
            scale,
            cx,
            move |win, cx| {
                MruTabSwitcherView::new(
                    palette,
                    snapshot,
                    titles,
                    Arc::new(move |act| {
                        if let Ok(mut q) = queue.lock() {
                            q.push(DeferredUiAction::MruAction(act));
                        }
                    }),
                    win,
                    cx,
                )
            },
        );
        let expected_gen = self.popups.generation;
        cx.spawn(async move |weak, cx| {
            if let Ok(hosted) = task.await {
                let _ = weak.update(cx, |this, cx| {
                    if this.popups.generation == expected_gen {
                        if let Some(prev) = this.popups.mru_popup.replace(hosted) {
                            close_popup_window(prev.any_handle(), cx);
                        }
                    } else {
                        close_popup_window(hosted.any_handle(), cx);
                    }
                });
            }
        })
        .detach();
    }

    pub(super) fn open_context_menu(
        &mut self,
        header: Option<String>,
        items: Vec<ContextMenuItem>,
        x_logical: i32,
        y_logical: i32,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        // Clear any click-outside flag set by the right-click that just opened this menu.
        if let Ok(guard) = self.subclass_state.lock() {
            guard.clear_dismiss_context_menu();
        }
        if let Some(prev) = self.popups.context_menu.take() {
            close_popup_window(prev.any_handle(), cx);
        }
        let Some(main_hwnd) = self.main_hwnd else {
            return;
        };
        let scale = window.scale_factor();
        let (origin_x, origin_y) = client_origin_screen_px(main_hwnd);
        let header_h = if header.is_some() { 28.0 } else { 0.0 };
        let items_h: f32 = items
            .iter()
            .map(|i| if i.is_separator { 9.0 } else { 30.0 })
            .sum();
        let approx_h = (header_h + items_h + 12.0).clamp(48.0, 560.0);
        let desired = PhysicalRect::from_origin_size(
            origin_x + (x_logical as f32 * scale).round() as i32,
            origin_y + (y_logical as f32 * scale).round() as i32,
            (250.0 * scale).round() as i32,
            (approx_h * scale).round() as i32,
        );

        let palette = self.palette;
        let queue = Arc::clone(&self.action_queue);
        let wake = Arc::clone(&self.wake_ui);
        let task = open_non_activating_popup(main_hwnd, desired, scale, cx, move |win, cx| {
            ContextMenuView::new(
                palette,
                header,
                items,
                Arc::new(move |act| {
                    if let Ok(mut q) = queue.lock() {
                        q.push(DeferredUiAction::ContextMenu(act));
                    }
                    wake();
                }),
                win,
                cx,
            )
        });
        let expected_gen = self.popups.generation;
        cx.spawn(async move |weak, cx| {
            if let Ok(hosted) = task.await {
                let _ = weak.update(cx, |this, cx| {
                    if this.popups.generation == expected_gen {
                        if let Some(prev) = this.popups.context_menu.replace(hosted) {
                            close_popup_window(prev.any_handle(), cx);
                        }
                    } else {
                        close_popup_window(hosted.any_handle(), cx);
                    }
                });
            }
        })
        .detach();
    }

    pub(super) fn has_any_popup_open(&self) -> bool {
        self.popups.has_any_open()
    }

    pub(super) fn close_zoom_popup(&mut self, cx: &mut Context<Self>) {
        self.popups.next_zoom_gen();
        self.popups.zoom_popup_auto_close_at = None;
        if let Some(p) = self.popups.zoom_popup.take() {
            close_popup_window(p.any_handle(), cx);
        }
    }

    pub(super) fn open_or_update_zoom_popup(
        &mut self,
        anchor_x_logical: Option<i32>,
        auto_dismiss: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let zoom_factor = self.active_tab_zoom_factor();
        self.popups.zoom_popup_auto_close_at = if auto_dismiss {
            Some(Instant::now() + Duration::from_millis(2_500))
        } else {
            None
        };

        if let Some(hosted) = self.popups.zoom_popup.as_ref() {
            let _ = hosted.handle.update(cx, |view, _win, cx| {
                view.update_zoom(zoom_factor, cx);
            });
            return;
        }

        let Some(main_hwnd) = self.main_hwnd else {
            return;
        };
        let scale = window.scale_factor();
        let (origin_x, origin_y) = client_origin_screen_px(main_hwnd);
        let logical_w: f32 = window.bounds().size.width.into();
        let popup_w = 248.0_f32;
        let popup_h = 54.0_f32;
        let anchor_x = anchor_x_logical
            .map(|x| (x as f32 - popup_w + 20.0).max(8.0))
            .unwrap_or_else(|| (logical_w - popup_w - 220.0).max(8.0));
        let top_y = self
            .metrics
            .top_chrome_height_px(self.find_bar_visible, window.is_fullscreen())
            + 4.0;
        let desired = PhysicalRect::from_origin_size(
            origin_x + (anchor_x * scale).round() as i32,
            origin_y + (top_y * scale).round() as i32,
            (popup_w * scale).round() as i32,
            (popup_h * scale).round() as i32,
        );

        let palette = self.palette;
        let queue = Arc::clone(&self.action_queue);
        let task = open_non_activating_popup(main_hwnd, desired, scale, cx, move |_, _| {
            ZoomPopupView::new(
                palette,
                zoom_factor,
                Arc::new(move |act| {
                    if let Ok(mut q) = queue.lock() {
                        q.push(DeferredUiAction::Zoom(act));
                    }
                }),
            )
        });
        let expected_gen = self.popups.generation;
        let expected_zoom_gen = self.popups.zoom_gen;
        cx.spawn(async move |weak, cx| {
            if let Ok(hosted) = task.await {
                let handle = hosted.handle;
                let mut keep = false;
                let _ = weak.update(cx, |this, cx| {
                    if this.popups.generation == expected_gen
                        && this.popups.zoom_gen == expected_zoom_gen
                    {
                        keep = true;
                        if let Some(prev) = this.popups.zoom_popup.replace(hosted) {
                            close_popup_window(prev.any_handle(), cx);
                        }
                        cx.notify();
                    } else {
                        close_popup_window(hosted.any_handle(), cx);
                    }
                });
                if keep {
                    let _ = handle.update(cx, |_view, win, cx| {
                        win.refresh();
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }

    pub(super) fn capture_and_store_window_placement(&mut self, window: &Window) {
        if self.config.is_private
            || self.config.self_test_url.is_some()
            || self.config.self_test_phase4_url.is_some()
        {
            return;
        }
        let Some(hwnd) = self.main_hwnd else {
            return;
        };
        let Some(placement) = capture_window_placement(
            hwnd,
            window.is_fullscreen(),
            self.restore_maximized_after_fullscreen,
        ) else {
            return;
        };
        if self.last_saved_placement.as_ref() == Some(&placement) {
            return;
        }
        self.last_saved_placement = Some(placement.clone());
        self.state.window_placement = Some(placement);
        if let Some(store) = self.state_store.as_ref()
            && let Ok(store) = store.lock() {
            let _ = store.queue_save(self.state.clone());
        }
    }

    pub(super) fn flush_state_on_close(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.close_all_popups(cx);
        self.capture_and_store_window_placement(window);
        self.sync_open_tabs_to_state();
        if let Some(store) = self.state_store.as_ref()
            && let Ok(store) = store.lock() {
            let _ = store.queue_save(self.state.clone());
            let _ = store.flush();
        }
    }

    pub(super) fn toggle_fullscreen_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let was_fullscreen = window.is_fullscreen();
        if !was_fullscreen {
            self.restore_maximized_after_fullscreen =
                self.main_hwnd.is_some_and(is_window_maximized);
            window.toggle_fullscreen();
        } else {
            window.toggle_fullscreen();
            if self.restore_maximized_after_fullscreen {
                self.restore_maximized_after_fullscreen = false;
                if !self.main_hwnd.is_some_and(is_window_maximized) {
                    window.zoom_window();
                }
            }
        }
        let _ = self.sync_all_pane_bounds(window);
        self.capture_and_store_window_placement(window);
        cx.notify();
    }

    pub(super) fn close_all_popups(&mut self, cx: &mut Context<Self>) {
        self.popups.close_all(cx);
        self.mru_snapshot = None;
    }

    pub(super) fn open_find_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find_bar_visible = true;
        let focus = self.find_input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        let _ = self.sync_all_pane_bounds(window);
        cx.notify();
    }

    pub(super) fn close_find_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find_bar_visible = false;
        self.find_active_match = 0;
        self.find_total_matches = 0;
        if let Some(tab) = self.active_tab_mut()
            && let Some(ctrl) = tab.controller.as_mut()
        {
            let _ = ctrl.stop_find_in_page();
        }
        let _ = self.sync_all_pane_bounds(window);
        cx.notify();
    }

    pub(super) fn finalize_omnibox_suggestions(
        &self,
        smart_host: Option<&str>,
        suggestions: &mut Vec<AddressSuggestion>,
    ) {
        // Demote open-tab rows pointing at search-engine result pages below real site matches,
        // while keeping trailing Search action rows at the bottom.
        suggestions.sort_by_key(|s| {
            if s.is_search() {
                2_u8
            } else if s.source == AddressSuggestionSource::OpenTab
                && is_search_results_url(&s.navigation_target)
            {
                1_u8
            } else {
                0_u8
            }
        });

        if let Some(host) = smart_host {
            let first_is_root = suggestions
                .first()
                .is_some_and(|s| !s.is_search() && is_root_url_for_host(&s.navigation_target, host));
            if !first_is_root {
                let target_url = format!("https://{host}");
                let nav_row = AddressSuggestion {
                    keyboard_index: 0,
                    source: AddressSuggestionSource::History,
                    match_kind: AddressSuggestionMatch::Prefix,
                    title: host.to_owned(),
                    detail: target_url.clone(),
                    accept_text: target_url.clone(),
                    navigation_target: target_url,
                    is_top_match: true,
                    is_search_history: false,
                };
                suggestions.insert(0, nav_row);
            }
        }

        while suggestions.len() > DEFAULT_RESULT_LIMIT {
            if let Some(pos) = suggestions.iter().rposition(|s| !s.is_search())
                && pos > 0
            {
                suggestions.remove(pos);
            } else {
                suggestions.pop();
            }
        }

        for (idx, item) in suggestions.iter_mut().enumerate() {
            item.keyboard_index = idx;
        }
    }

    pub(super) fn record_suggestion_usage(&mut self, url: &str) {
        if self.config.is_private
            || self.config.self_test_url.is_some()
            || self.config.self_test_phase4_url.is_some()
        {
            return;
        }
        let trimmed = url.trim();
        if !(trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
            return;
        }
        let now = jiff::Timestamp::now();
        if let Some(existing) = self
            .state
            .suggestion_usage
            .iter_mut()
            .find(|u| u.url.eq_ignore_ascii_case(trimmed))
        {
            existing.accepted_count = existing.accepted_count.saturating_add(1);
            existing.last_accepted_utc = now;
        } else {
            self.state.suggestion_usage.insert(
                0,
                AddressSuggestionUsage::new(trimmed.to_owned(), 1, now),
            );
            self.state
                .suggestion_usage
                .truncate(MAXIMUM_SUGGESTION_USAGE_ENTRIES);
        }
        self.state_revision += 1;
        if let Some(store) = self.state_store.as_ref()
            && let Ok(store) = store.lock()
        {
            let _ = store.queue_save(self.state.clone());
        }
    }

    pub(super) fn focus_omnibox_and_select(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(hwnd) = self.main_hwnd {
            focus_main_window(hwnd);
        }
        let focus = self.omnibox.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        self.omnibox.update(cx, |o, cx| o.select_all_text(window, cx));
    }

    pub(super) fn open_tab_drag_preview_popup(
        &mut self,
        tab_id: i32,
        desired_screen_px: PhysicalRect,
        scale: f32,
        cx: &mut Context<Self>,
    ) {
        let Some(main_hwnd) = self.main_hwnd else {
            return;
        };
        let (monogram, title) = self
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .map(|t| (t.host_monogram.clone(), t.title.clone()))
            .unwrap_or_else(|| (SharedString::from("T"), SharedString::from("Tab")));
        let palette = self.palette;
        let expected_gen = self.popups.next_tab_drag_preview_gen();
        let expected_global = self.popups.generation;
        let task = open_non_activating_popup(main_hwnd, desired_screen_px, scale, cx, move |_, _| {
            TabDragPreviewView::new(palette, monogram, title)
        });
        cx.spawn(async move |weak, cx| {
            if let Ok(hosted) = task.await {
                let handle = hosted.handle;
                let mut keep = false;
                let mut latest_badge_and_detached: Option<(Option<SharedString>, bool)> = None;
                let _ = weak.update(cx, |this, cx| {
                    let still_valid = this.popups.generation == expected_global
                        && this.popups.tab_drag_preview_gen == expected_gen
                        && this.tab_drag.as_ref().is_some_and(|d| d.is_dragging);
                    if still_valid {
                        keep = true;
                        if let Some(hwnd) = hosted.hwnd {
                            set_popup_click_through(hwnd);
                        }
                        if let Some(prev) = this.popups.tab_drag_preview.replace(hosted) {
                            close_popup_window(prev.any_handle(), cx);
                        }
                        if let Some(drag) = this.tab_drag.as_ref() {
                            latest_badge_and_detached = Some((
                                drag.split_drop_zone.map(|z| {
                                    SharedString::from(webview_bridge::short_zone_badge(
                                        this.multi_view.preset(),
                                        z,
                                    ))
                                }),
                                drag.split_drop_zone.is_some(),
                            ));
                            if let Some(main_hwnd) = this.main_hwnd
                                && let Some(preview) = this.popups.tab_drag_preview.as_mut()
                                && let Some(popup_hwnd) = preview.hwnd
                            {
                                let w = (TabDragPreviewView::WIDTH_PX * scale).round() as i32;
                                let h = (TabDragPreviewView::HEIGHT_PX * scale).round() as i32;
                                let latest = PhysicalRect::from_origin_size(
                                    drag.preview_x.round() as i32,
                                    drag.preview_y.round() as i32,
                                    w,
                                    h,
                                );
                                preview.clamped_screen_rect =
                                    reposition_non_activating_popup(popup_hwnd, main_hwnd, latest);
                            }
                        }
                    } else {
                        close_popup_window(hosted.any_handle(), cx);
                    }
                });
                if keep {
                    let _ = handle.update(cx, |view, win, cx| {
                        if let Some((badge, detached)) = latest_badge_and_detached {
                            view.update_state(badge, detached, cx);
                        }
                        win.refresh();
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }

    pub(super) fn close_tab_drag_preview_popup(&mut self, cx: &mut Context<Self>) {
        self.popups.next_tab_drag_preview_gen();
        if let Some(p) = self.popups.tab_drag_preview.take() {
            close_popup_window(p.any_handle(), cx);
        }
    }

}

fn is_search_results_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    if !lower.contains("/search?") {
        return false;
    }
    let Some(host) = SitePreferencePolicy::get_host(Some(url)) else {
        return false;
    };
    let h = host.to_ascii_lowercase();
    h == "google.com"
        || h.ends_with(".google.com")
        || h.starts_with("google.")
        || h == "bing.com"
        || h.ends_with(".bing.com")
        || h == "duckduckgo.com"
        || h.ends_with(".duckduckgo.com")
        || h == "yahoo.com"
        || h.ends_with(".yahoo.com")
}

fn is_root_url_for_host(url: &str, target_host: &str) -> bool {
    let trimmed = url.trim();
    let rest = if trimmed
        .get(..8)
        .is_some_and(|p| p.eq_ignore_ascii_case("https://"))
    {
        &trimmed[8..]
    } else if trimmed
        .get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case("http://"))
    {
        &trimmed[7..]
    } else {
        trimmed
    };
    let (authority, path_and_query) = match rest.find(['/', '?', '#']) {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };
    let host_no_port = authority
        .rsplit_once('@')
        .map_or(authority, |(_, h)| h)
        .split(':')
        .next()
        .unwrap_or("");
    let norm_host = if host_no_port.len() >= 4 && host_no_port[..4].eq_ignore_ascii_case("www.") {
        &host_no_port[4..]
    } else {
        host_no_port
    };
    norm_host.eq_ignore_ascii_case(target_host)
        && (path_and_query.is_empty() || path_and_query == "/")
}
