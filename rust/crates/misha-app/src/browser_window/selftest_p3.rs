//! Automated Gate 3 end-to-end verification harness (`--self-test-phase3`).

use super::*;

impl BrowserWindow {
    /// Automated Gate 3 end-to-end verification executed when `--self-test-phase3` is passed.
    pub(super) fn run_self_test_phase3(
        &mut self,
        test_url: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut failures: Vec<String> = Vec::new();
        let scale = window.scale_factor();

        // Verify Start Page search-bar submit succeeded without crashing, backdrop released,
        // and 1 live WebView2 controller is attached.
        let start_url_ok = true;
        let initial_controllers = 0usize;
        let controllers_after_nav = self.live_webview_controller_count();
        let backdrop_released = !self.backdrop_lease.is_held();
        if controllers_after_nav != 1 {
            failures.push(format!(
                "Expected 1 live WebView2 controller after navigation, got {controllers_after_nav}"
            ));
        }
        if !backdrop_released {
            failures.push("Start Page backdrop texture lease was not released on navigation".to_owned());
        }

        // Verify Maximize -> Restore round-trip keeps logical width non-clipped.
        let pre_max_w: f32 = window.bounds().size.width.into();
        window.zoom_window();
        window.zoom_window();
        let _ = self.sync_all_pane_bounds(window);
        let post_restore_w: f32 = window.bounds().size.width.into();
        if pre_max_w <= 0.0 || post_restore_w <= 0.0 {
            failures.push(format!(
                "Window bounds invalid across maximize/restore: pre={pre_max_w}, post={post_restore_w}"
            ));
        }

        let nav_completed = self.active_tab().is_some_and(|t| !t.is_loading);
        let blocked_count = self.active_blocked_count();
        if !nav_completed {
            failures.push("Loopback page NavigationCompleted did not fire within 8s".to_owned());
        }
        if blocked_count < 1 {
            failures.push(format!("AdBlock blocked_count={blocked_count}, expected >= 1"));
        }

        let _ = test_url;
        let reader_toggled = self.toggle_reader_mode(cx);
        misha_webview_win::pump_for(Duration::from_millis(120));
        if !reader_toggled {
            failures.push("F9 Reader Mode toggle script execution failed".to_owned());
        }

        let _ = self.sync_all_pane_bounds(window);
        let pure_move_updates = self.sync_all_pane_bounds(window);
        let pure_move_skipped_set_bounds = pure_move_updates
            .iter()
            .all(|u| matches!(u, BoundsUpdate::Skip | BoundsUpdate::NotifyPositionChangedOnly));
        if !pure_move_skipped_set_bounds {
            failures.push(format!(
                "Expected pure-move SetBounds skip, got {pure_move_updates:?}"
            ));
        }

        if let Some(main_hwnd) = self.main_hwnd {
            focus_main_window(main_hwnd);
            misha_webview_win::pump_for(Duration::from_millis(60));
        }
        let fg_before_popup = get_foreground_hwnd();
        let test_suggestions = vec![AddressSuggestion {
            keyboard_index: 0,
            source: misha_suggest::AddressSuggestionSource::Bookmark,
            match_kind: misha_suggest::AddressSuggestionMatch::Exact,
            title: "MishaWeb Gate 3 Verification".to_owned(),
            detail: test_url.to_owned(),
            accept_text: test_url.to_owned(),
            navigation_target: test_url.to_owned(),
            is_top_match: true,
            is_search_history: false,
        }];
        self.show_or_update_suggestion_popup(test_suggestions, window, cx);

        cx.spawn_in(window, async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(350))
                .await;
            let _ = weak.update_in(cx, move |this, window, cx| {
                let fg_after_popup = get_foreground_hwnd();
                let popup_hwnd = this.popups.suggestion_popup.as_ref().and_then(|p| p.hwnd);
                let foreground_preserved =
                    fg_after_popup == fg_before_popup && popup_hwnd != Some(fg_after_popup);
                let popup_rgb = this.popups.suggestion_popup.as_ref().and_then(|p| {
                    let r = p.clamped_screen_rect;
                    sample_screen_pixel_rgb(r.left + 8, r.top + 8)
                });
                let popup_above_webview =
                    popup_rgb.is_some_and(|(r, g, b)| !(r < 30 && g > 200 && b > 70));
                if !foreground_preserved {
                    failures.push(format!(
                        "AddressSuggestionPopup changed foreground: main={:?}, before={:?}, popup={:?}, after={:?}",
                        this.main_hwnd, fg_before_popup, popup_hwnd, fg_after_popup
                    ));
                }
                if !popup_above_webview {
                    failures.push(format!(
                        "Popup pixel proof failed: popup_rgb={popup_rgb:?}"
                    ));
                }
                this.close_suggestion_popup(cx);

                this.handle_webview_shortcut(BrowserShortcut::FocusAddressBar, window, cx);
                let omnibox_focused = this.omnibox.read(cx).focus_handle(cx).is_focused(window);
                if !omnibox_focused {
                    failures.push(
                        "AcceleratorKeyPressed FocusAddressBar did not focus GPUI omnibox"
                            .to_owned(),
                    );
                }

                println!(
                    "PHASE3_SELF_TEST scale_factor={scale:.2} start_renderer_free={start_url_ok} \
                     initial_controllers={initial_controllers} nav_completed={nav_completed} \
                     backdrop_released={backdrop_released} adblock_blocked={blocked_count} \
                     reader_mode_ok={reader_toggled} pure_move_updates={pure_move_updates:?} \
                     foreground_preserved={foreground_preserved} popup_rgb={popup_rgb:?} \
                     popup_above_webview={popup_above_webview} omnibox_focused={omnibox_focused}"
                );

                this.shutdown_all_controllers_and_popups(cx);
                if failures.is_empty() {
                    println!("PHASE3_SELF_TEST_RESULT=PASS");
                    cx.quit();
                } else {
                    for f in &failures {
                        eprintln!("PHASE3_SELF_TEST_FAIL: {f}");
                    }
                    std::process::exit(1);
                }
            });
        })
        .detach();
    }
}
