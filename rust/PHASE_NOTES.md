# MishaWeb Phoenix — Phases 2–3 Architecture & Efficiency Notes

1. **Pure-Move Controller Optimization (Phase 2/3)**:
   Cache the last applied physical `RECT` per `ICoreWebView2Controller`. When a window move occurs without changing logical size or DPI scale (`WM_MOVE` / pure origin change), skip `SetBounds(rect)` completely and invoke only `NotifyParentWindowPositionChanged()`.
2. **Zero-Flash `WindowKind::PopUp` Reveal (Phase 3)**:
   Open floating GPUI `WindowKind::PopUp` windows (`AddressSuggestionPopup`, menus, `DownloadNotification` toast, Command Palette, MRU switcher, drag-zone previews) with `show: false`. Apply `WS_EX_NOACTIVATE`, clear `WS_EX_TOPMOST`, set `GWLP_HWNDPARENT = main_hwnd`, and set exact screen coordinates first, then reveal via `SW_SHOWNOACTIVATE` so there is zero 1-frame topmost/mispositioned flash.
3. **Remove `misha-spike` After Phase 2 (Phase 2/3)**:
   Remove `rust/crates/misha-spike` from the Cargo workspace once Phase 2's real `misha-webview-win` harness is live to keep the workspace lean.
