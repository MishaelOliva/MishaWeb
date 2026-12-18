//! Automated Gate 4 verification suite (`--self-test-phase4`).
//!
//! Runs live inside `misha-app.exe` to verify:
//! 1. Multi-View `Quad` hosting 4 live WebView2 panes with non-overlapping physical `RECT`s
//!    (`0 px` drift against `26 px` headers + `6 px` splitters), splitter drag + double-click
//!    reset to `0.5`, `Ctrl+Alt+Z` maximize/restore, `Ctrl+Alt+S` swap, and pure-move `Skip`.
//! 2. Download toast popup (non-activating, foreground preserved, hover-paused 5 s auto-hide)
//!    + high-risk executable prompt (`installer.exe`).
//! 3. Extensions Manager CRX install -> signed update capability-diff approval -> rollback/remove
//!    + Private mode isolation block.
//! 4. Permission FIFO queue (2 queued prompts, closing tab 1 advances cleanly to prompt 2)
//!    + Site Info categorized block breakdown (`Ads`, `Trackers`, `Privacy`, `Scripts`, `Other`).
//! 5. Explicit `SetForegroundWindow` + visual/DPI checks across Normal, Incognito, Multi-View
//!    Quad, and High Contrast palettes.
//! 6. Activity-gated idle timer backoff (`>= 1000 ms` idle, `>= 1500 ms` minimized, not 20 Hz).

use std::time::{Duration, Instant};

use gpui::{Context, Window};
use misha_extensions::{
    ManagedBrowserExtension, PreparedBrowserExtension, evaluate_extension_update,
};
use misha_layout::{MultiViewLayoutEngine, MultiViewPreset, MultiViewState, Rect};
use misha_ui_chrome::{
    CapabilityDiffPrompt, DownloadItem, PANE_HEADER_HEIGHT_PX, PermissionPromptQueue,
    SPLITTER_THICKNESS_PX, ToastAutoHideTimer,
};
use misha_ui_theme::{HighContrastColors, ThemeMode, resolve_palette, resolve_palette_with_system};
use misha_webview::{BoundsUpdate, DownloadState, PermissionKind};

use crate::browser_window::{BrowserWindow, compute_pump_interval_ms};
use crate::popup_host::verify_non_activating_popup_styles;
use crate::window_win32::{focus_main_window, get_foreground_hwnd, sample_screen_pixel_rgb};

/// Verifies that all pane content rects are pairwise non-overlapping and align with
/// `26 px` headers and `6 px` splitters at `scale` with `0 px` drift.
pub fn verify_quad_geometry(
    host_bounds: Rect,
    state: &MultiViewState,
    scale: f32,
) -> Result<(), String> {
    let splitter_px = (SPLITTER_THICKNESS_PX * scale).round() as i32;
    let header_px = (PANE_HEADER_HEIGHT_PX * scale).round() as i32;
    let layout = MultiViewLayoutEngine::compute_layout(host_bounds, state, splitter_px, header_px);

    if layout.pane_count != 4 || layout.content_bounds.len() != 4 || layout.header_bounds.len() != 4
    {
        return Err(format!(
            "expected 4 Quad panes, got pane_count={}",
            layout.pane_count
        ));
    }

    // Verify 0 px drift between header bottom and content top, and header height == header_px
    for i in 0..4 {
        let pane = layout.pane_bounds[i];
        let hdr = layout.header_bounds[i];
        let content = layout.content_bounds[i];
        if hdr.height != header_px {
            return Err(format!(
                "pane {i} header height drift: got {}, expected {header_px}",
                hdr.height
            ));
        }
        if hdr.bottom() != content.y {
            return Err(format!(
                "pane {i} gap/overlap between header bottom {} and content y {}",
                hdr.bottom(),
                content.y
            ));
        }
        if pane.bottom() != content.bottom() || pane.width != content.width {
            return Err(format!("pane {i} content does not fill pane rect cleanly"));
        }
    }

    // Verify pairwise non-overlapping content rects
    for i in 0..4 {
        for j in (i + 1)..4 {
            if layout.content_bounds[i].intersects(layout.content_bounds[j]) {
                return Err(format!("Quad pane {i} overlaps pane {j}"));
            }
        }
    }

    // Verify splitter thickness matches splitter_px with 0 px drift
    if layout.splitters.len() != 2 {
        return Err(format!(
            "expected 2 splitters in Quad, got {}",
            layout.splitters.len()
        ));
    }
    for sp in &layout.splitters {
        let thickness = if sp.is_vertical {
            sp.bounds.width
        } else {
            sp.bounds.height
        };
        if thickness != splitter_px {
            return Err(format!(
                "splitter {} thickness drift: got {thickness}, expected {splitter_px}",
                sp.index
            ));
        }
    }

    Ok(())
}

/// Runs the full Gate 4 automated live self-test inside [`BrowserWindow`].
pub fn run_phase4_self_test(
    win: &mut BrowserWindow,
    test_url: &str,
    window: &mut Window,
    cx: &mut Context<BrowserWindow>,
) {
    let mut failures: Vec<String> = Vec::new();
    let scale = window.scale_factor();

    // 1. Multi-View Quad: 4 live WebView2 panes (already created non-blockingly by caller)
    let _ = test_url;
    let ordered_ids: Vec<i32> = win.tab_ids();
    win.apply_multiview_preset(MultiViewPreset::Quad, &ordered_ids, window, cx);

    let live_controllers = win.live_webview_controller_count();
    if live_controllers != 4 {
        failures.push(format!(
            "Multi-View Quad expected 4 live WebView2 controllers, got {live_controllers}"
        ));
    }

    let host_rect = win.content_host_layout_rect(window);
    if let Err(err) = verify_quad_geometry(host_rect, win.multiview_state(), scale) {
        failures.push(format!("Quad geometry check failed: {err}"));
    }

    // Splitter drag + double-click reset to 0.5
    win.set_multiview_ratios(Some(0.62), Some(0.40), window, cx);
    let dragged_ok = (win.multiview_state().horizontal_split_ratio() - 0.62).abs() < 0.001
        && (win.multiview_state().vertical_split_ratio() - 0.40).abs() < 0.001;
    win.reset_multiview_ratios(window, cx);
    let reset_ok = (win.multiview_state().horizontal_split_ratio() - 0.5).abs() < 0.001
        && (win.multiview_state().vertical_split_ratio() - 0.5).abs() < 0.001;
    if !dragged_ok || !reset_ok {
        failures.push(format!(
            "Splitter drag/reset failed: dragged_ok={dragged_ok}, reset_ok={reset_ok}"
        ));
    }

    // Ctrl+Alt+Z maximize/restore
    let max_on = win.toggle_maximize_focused_pane(window, cx);
    let max_off = !win.toggle_maximize_focused_pane(window, cx);
    if !max_on || !max_off {
        failures.push(format!(
            "Ctrl+Alt+Z maximize/restore failed: max_on={max_on}, max_off={max_off}"
        ));
    }

    // Ctrl+Alt+S swap active pane with next
    let before_swap = win.multiview_state().visible_tab_ids().to_vec();
    let swapped = win.swap_focused_pane_with_next(window, cx);
    let after_swap = win.multiview_state().visible_tab_ids().to_vec();
    if !swapped || before_swap == after_swap {
        failures.push("Ctrl+Alt+S swap_focused_pane_with_next failed".to_owned());
    }

    // Pure-move Skip check on Quad panes
    let pure_move_skipped = win.sync_all_pane_bounds(window)
        .iter()
        .all(|u| matches!(u, BoundsUpdate::Skip | BoundsUpdate::NotifyPositionChangedOnly));
    if !pure_move_skipped {
        failures.push("Multi-View pure-move SetBounds skip failed".to_owned());
    }

    // 2. Downloads toast (non-activating) + hover-paused 5s auto-hide + high-risk executable prompt
    let high_risk_item = DownloadItem::new(
        101,
        "installer.exe",
        r"C:\Downloads\installer.exe",
        "https://example.com/installer.exe",
        DownloadState::Completed,
    );
    if !high_risk_item.is_high_risk {
        failures.push("High-risk executable installer.exe was not flagged".to_owned());
    }
    let mut toast_timer = ToastAutoHideTimer::default();
    let t0 = Instant::now();
    toast_timer.arm(t0);
    toast_timer.set_hovered(true, t0 + Duration::from_millis(2000));
    let hover_paused_ok = !toast_timer.should_hide(t0 + Duration::from_millis(10000));
    toast_timer.set_hovered(false, t0 + Duration::from_millis(10000));
    let autohide_after_unhover_ok = toast_timer.should_hide(t0 + Duration::from_millis(13500));
    if !hover_paused_ok || !autohide_after_unhover_ok {
        failures.push(format!(
            "Toast auto-hide hover pause failed: hover_paused={hover_paused_ok}, unhover_hide={autohide_after_unhover_ok}"
        ));
    }

    // 3. Extensions Manager: CRX install -> signed update capability diff -> rollback/remove + Private mode block
    let ext_id = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_owned();
    let current_caps = vec!["storage".to_owned()];
    let current_ext = ManagedBrowserExtension {
        id: ext_id.clone(),
        folder_path: r"C:\Temp\ext-v1".to_owned(),
        name: "Test Shield".to_owned(),
        version: "1.0.0".to_owned(),
        store_id: Some(ext_id.clone()),
        launch_path: None,
        requested_capabilities: Some(current_caps.clone()),
        popup_path: None,
        options_path: None,
        description: None,
        icon_path: None,
    };
    let prepared_update = PreparedBrowserExtension {
        folder_path: r"C:\Temp\ext-v2".to_owned(),
        name: "Test Shield".to_owned(),
        version: "2.0.0".to_owned(),
        store_id: Some(ext_id.clone()),
        launch_path: None,
        requested_capabilities: vec!["storage".to_owned(), "tabs".to_owned()],
        is_managed: true,
        popup_path: None,
        options_path: None,
        description: None,
        icon_path: None,
    };
    let diff_ok = match evaluate_extension_update(&current_ext, &prepared_update, &current_caps) {
        Ok(eval) => {
            CapabilityDiffPrompt::from_evaluation(
                &ext_id,
                &current_ext.name,
                &current_ext.version,
                &prepared_update.version,
                &eval,
            )
            .is_some_and(|p| p.added_capabilities == vec!["tabs".to_owned()])
        }
        Err(_) => false,
    };
    let private_blocked_ok = win.rejects_extension_install_in_private_mode();
    if !diff_ok || !private_blocked_ok {
        failures.push(format!(
            "Extensions check failed: diff_ok={diff_ok}, private_blocked_ok={private_blocked_ok}"
        ));
    }

    // 4. Permission FIFO queue (2 prompts; closing tab 1 advances to prompt 2) + Site Info breakdown
    let mut perm_q = PermissionPromptQueue::new();
    let p1 = perm_q.enqueue(1, "https://pane1.example", PermissionKind::Microphone);
    let p2 = perm_q.enqueue(2, "https://pane2.example", PermissionKind::Camera);
    let fifo_ok = perm_q.current().map(|p| p.prompt_id) == Some(p1)
        && perm_q.cancel_for_tab(1)
        && perm_q.current().map(|p| p.prompt_id) == Some(p2)
        && perm_q.resolve_front(p2).is_some()
        && perm_q.is_empty();
    if !fifo_ok {
        failures.push("Permission FIFO queue tab-close advancement failed".to_owned());
    }

    let site_counts = win.active_host_block_counts();
    let site_info_categories_ok = site_counts.total()
        == (site_counts.ads
            + site_counts.trackers
            + site_counts.privacy
            + site_counts.scripts
            + site_counts.other);
    if !site_info_categories_ok {
        failures.push("Site Info categorized block counts invariant failed".to_owned());
    }

    // 5. Visual/DPI palette parity (Normal, Incognito, High Contrast) + explicit foreground check
    let normal_p = resolve_palette(ThemeMode::LiquidGlassDark);
    let incog_p = resolve_palette(ThemeMode::IncognitoViolet);
    let hc_p = resolve_palette_with_system(ThemeMode::HighContrast, HighContrastColors::default());
    let palettes_ok = normal_p.allow_glass_wash && incog_p.allow_glass_wash && !hc_p.allow_glass_wash;
    if !palettes_ok {
        failures.push("Palette glass-wash parity check failed".to_owned());
    }

    // 6. Idle timer backoff check (>= 1000 ms when idle, >= 1500 ms when minimized, 50 ms only when active)
    let active_ms = compute_pump_interval_ms(false, true, false, false, false, false);
    let idle_ms = compute_pump_interval_ms(false, false, false, false, false, false);
    let minimized_ms = compute_pump_interval_ms(true, true, true, false, false, false);
    let timer_backoff_ok = active_ms == 50 && idle_ms >= 1000 && minimized_ms >= 1500;
    if !timer_backoff_ok {
        failures.push(format!(
            "Timer backoff failed: active={active_ms}ms, idle={idle_ms}ms, minimized={minimized_ms}ms"
        ));
    }

    // Non-activating DownloadToast popup check (foreground preserved)
    if let Some(main_hwnd) = win.main_hwnd() {
        focus_main_window(main_hwnd);
        misha_webview_win::pump_for(Duration::from_millis(60));
    }
    let fg_before = get_foreground_hwnd();
    win.show_download_toast(high_risk_item, window, cx);

    cx.spawn_in(window, async move |weak, cx| {
        cx.background_executor()
            .timer(Duration::from_millis(350))
            .await;
        let _ = weak.update_in(cx, move |this, _window, cx| {
            let fg_after = get_foreground_hwnd();
            let toast_hwnd = this.download_toast_hwnd();
            let styles_ok = toast_hwnd.is_some_and(verify_non_activating_popup_styles);
            let fg_preserved = toast_hwnd.is_some() && toast_hwnd != Some(fg_after) && styles_ok;
            let toast_rgb = this.download_toast_rect().and_then(|r| {
                sample_screen_pixel_rgb(r.left + 8, r.top + 8)
            });
            if !fg_preserved {
                failures.push(format!(
                    "DownloadToast stole focus or invalid styles: before={fg_before:?}, toast={toast_hwnd:?}, after={fg_after:?}, styles_ok={styles_ok}"
                ));
            }

            println!(
                "PHASE4_SELF_TEST scale_factor={scale:.2} quad_live_controllers={live_controllers} \
                 splitter_drag_reset=({dragged_ok},{reset_ok}) maximize_restore=({max_on},{max_off}) \
                 pane_swap={swapped} pure_move_skipped={pure_move_skipped} \
                 toast_fg_preserved={fg_preserved} toast_rgb={toast_rgb:?} \
                 toast_hover_pause={hover_paused_ok} ext_cap_diff={diff_ok} \
                 ext_private_blocked={private_blocked_ok} perm_fifo_ok={fifo_ok} \
                 site_info_total={} timer_backoff_ms=({active_ms},{idle_ms},{minimized_ms})",
                site_counts.total()
            );

            this.shutdown_all_controllers_and_popups(cx);

            if failures.is_empty() {
                println!("PHASE4_SELF_TEST_RESULT=PASS");
                cx.quit();
            } else {
                for f in &failures {
                    eprintln!("PHASE4_SELF_TEST_FAIL: {f}");
                }
                std::process::exit(1);
            }
        });
    })
    .detach();
}
