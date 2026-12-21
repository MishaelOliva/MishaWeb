//! Zero-flash `WindowKind::PopUp` coordinator enforcing `PHASE_NOTES.md` #2:
//!
//! 1. Open GPUI popup with `show: false, kind: WindowKind::PopUp`.
//! 2. Apply `WS_EX_NOACTIVATE`, clear `WS_EX_TOPMOST`, set `GWLP_HWNDPARENT = main_hwnd`.
//! 3. Clamp physical screen coordinates to the monitor working area (`rcWork`).
//! 4. Reveal via `ShowWindow(hwnd, SW_SHOWNOACTIVATE)` (non-activating) or `SW_SHOW`.

use std::sync::{Arc, Mutex};

use gpui::{
    AnyWindowHandle, App, AppContext, Bounds, Context, Render, Task, Window, WindowBounds,
    WindowHandle, WindowKind, WindowOptions, point, px, size,
};
use misha_webview::PhysicalRect;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, GWLP_HWNDPARENT, GetWindowLongPtrW, HWND_NOTOPMOST, SW_SHOW, SW_SHOWNOACTIVATE,
    SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOOWNERZORDER, SWP_NOZORDER, SetWindowLongPtrW,
    SetWindowPos, ShowWindow, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT,
};

use crate::window_win32::{hwnd_from_window, monitor_work_area};

/// Clamps `desired` physical screen coordinates so the popup fits inside `work_area`
/// without clipping off-screen on multi-monitor or fractional-DPI setups.
#[must_use]
pub fn clamp_popup_screen_rect(desired: PhysicalRect, work_area: PhysicalRect) -> PhysicalRect {
    let w = desired.width().max(1).min(work_area.width().max(1));
    let h = desired.height().max(1).min(work_area.height().max(1));
    let max_x = work_area.left + work_area.width() - w;
    let max_y = work_area.top + work_area.height() - h;
    let x = desired.left.clamp(work_area.left, max_x.max(work_area.left));
    let y = desired.top.clamp(work_area.top, max_y.max(work_area.top));
    PhysicalRect::from_origin_size(x, y, w, h)
}

/// Handle to a live floating GPUI `WindowKind::PopUp` window.
pub struct HostedPopup<V: 'static> {
    pub handle: WindowHandle<V>,
    pub hwnd: Option<HWND>,
    pub clamped_screen_rect: PhysicalRect,
}

impl<V: 'static> HostedPopup<V> {
    pub fn any_handle(&self) -> AnyWindowHandle {
        self.handle.into()
    }
}

/// Opens a non-activating floating GPUI `WindowKind::PopUp` with zero 1-frame flash
/// and zero focus theft (`PHASE_NOTES.md` #2).
pub fn open_non_activating_popup<V, F>(
    main_hwnd: HWND,
    desired_screen_px: PhysicalRect,
    scale_factor: f32,
    cx: &mut App,
    build: F,
) -> Task<gpui::Result<HostedPopup<V>>>
where
    V: Render + 'static,
    F: FnOnce(&mut Window, &mut Context<V>) -> V + 'static,
{
    open_popup_inner(main_hwnd, desired_screen_px, scale_factor, false, cx, build)
}

/// Opens an activating floating GPUI `WindowKind::PopUp` (Command Palette / MRU Switcher),
/// clamped to `rcWork` and owned by `main_hwnd` with zero 1-frame mispositioned flash.
pub fn open_activating_popup<V, F>(
    main_hwnd: HWND,
    desired_screen_px: PhysicalRect,
    scale_factor: f32,
    cx: &mut App,
    build: F,
) -> Task<gpui::Result<HostedPopup<V>>>
where
    V: Render + 'static,
    F: FnOnce(&mut Window, &mut Context<V>) -> V + 'static,
{
    open_popup_inner(main_hwnd, desired_screen_px, scale_factor, true, cx, build)
}

fn open_popup_inner<V, F>(
    main_hwnd: HWND,
    desired_screen_px: PhysicalRect,
    scale_factor: f32,
    activate: bool,
    cx: &mut App,
    build: F,
) -> Task<gpui::Result<HostedPopup<V>>>
where
    V: Render + 'static,
    F: FnOnce(&mut Window, &mut Context<V>) -> V + 'static,
{
    let work_area = monitor_work_area(main_hwnd);
    let clamped = clamp_popup_screen_rect(desired_screen_px, work_area);
    let inv_scale = if scale_factor > 0.0 {
        1.0 / scale_factor
    } else {
        1.0
    };

    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            point(
                px(clamped.left as f32 * inv_scale),
                px(clamped.top as f32 * inv_scale),
            ),
            size(
                px(clamped.width() as f32 * inv_scale),
                px(clamped.height() as f32 * inv_scale),
            ),
        ))),
        titlebar: None,
        focus: activate,
        show: false,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        ..Default::default()
    };

    let main_raw = main_hwnd.0 as usize;
    let captured_hwnd: Arc<Mutex<Option<usize>>> = Arc::new(Mutex::new(None));
    let captured_cb = Arc::clone(&captured_hwnd);

    let open_task = cx.open_window(options, move |window, cx| {
        if let Some(popup_hwnd) = hwnd_from_window(window) {
            configure_popup_hwnd(popup_hwnd, HWND(main_raw as *mut _), clamped, activate);
            if let Ok(mut slot) = captured_cb.lock() {
                *slot = Some(popup_hwnd.0 as usize);
            }
        }
        let entity = cx.new(|cx| build(window, cx));
        window.refresh();
        entity
    });

    cx.spawn(async move |_| {
        let handle = open_task.await?;
        let hwnd = captured_hwnd
            .lock()
            .ok()
            .and_then(|g| *g)
            .map(|raw| HWND(raw as *mut _));
        Ok(HostedPopup {
            handle,
            hwnd,
            clamped_screen_rect: clamped,
        })
    })
}

/// Applies Win32 owner, extended style, exact physical coordinates, and zero-flash reveal.
fn configure_popup_hwnd(
    popup_hwnd: HWND,
    main_hwnd: HWND,
    clamped: PhysicalRect,
    activate: bool,
) {
    // SAFETY: `popup_hwnd` and `main_hwnd` are live HWNDs owned by this process.
    unsafe {
        // 1. Set owner window so popup stays above main window & its WebView2 child HWNDs.
        SetWindowLongPtrW(popup_hwnd, GWLP_HWNDPARENT, main_hwnd.0 as isize);

        // 2. Patch extended style: clear WS_EX_TOPMOST; add WS_EX_TOOLWINDOW and (when
        //    non-activating) WS_EX_NOACTIVATE so typing in omnibox never loses focus.
        let mut ex_style = GetWindowLongPtrW(popup_hwnd, GWL_EXSTYLE) as u32;
        ex_style &= !WS_EX_TOPMOST.0;
        ex_style |= WS_EX_TOOLWINDOW.0;
        if !activate {
            ex_style |= WS_EX_NOACTIVATE.0;
        }
        SetWindowLongPtrW(popup_hwnd, GWL_EXSTYLE, ex_style as isize);

        // 3. Apply exact physical coordinates and clear TOPMOST z-order band BEFORE reveal.
        let flags = if activate {
            SWP_FRAMECHANGED | SWP_NOOWNERZORDER
        } else {
            SWP_FRAMECHANGED | SWP_NOACTIVATE | SWP_NOOWNERZORDER
        };
        let _ = SetWindowPos(
            popup_hwnd,
            Some(HWND_NOTOPMOST),
            clamped.left,
            clamped.top,
            clamped.width(),
            clamped.height(),
            flags,
        );

        // 4. Reveal without stealing focus (non-activating) or with focus (activating).
        let _ = ShowWindow(
            popup_hwnd,
            if activate { SW_SHOW } else { SW_SHOWNOACTIVATE },
        );
    }
}

/// Repositions an already-open popup window cleanly without activating it.
pub fn reposition_non_activating_popup(
    popup_hwnd: HWND,
    main_hwnd: HWND,
    desired_screen_px: PhysicalRect,
) -> PhysicalRect {
    let work_area = monitor_work_area(main_hwnd);
    let clamped = clamp_popup_screen_rect(desired_screen_px, work_area);
    // SAFETY: Live owned HWND reposition with `SWP_NOACTIVATE | SWP_NOZORDER`.
    unsafe {
        let _ = SetWindowPos(
            popup_hwnd,
            None,
            clamped.left,
            clamped.top,
            clamped.width(),
            clamped.height(),
            SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOOWNERZORDER,
        );
    }
    clamped
}

/// Makes a live owned popup HWND click-through by setting `WS_EX_TRANSPARENT`.
pub fn set_popup_click_through(popup_hwnd: HWND) {
    // SAFETY: `popup_hwnd` is a live owned popup HWND; adding `WS_EX_TRANSPARENT` makes
    // mouse input pass through without affecting ownership or activation.
    unsafe {
        let ex_style = (GetWindowLongPtrW(popup_hwnd, GWL_EXSTYLE) as u32) | WS_EX_TRANSPARENT.0;
        SetWindowLongPtrW(popup_hwnd, GWL_EXSTYLE, ex_style as isize);
    }
}

/// Verifies that a live non-activating popup HWND has `WS_EX_NOACTIVATE` set and `WS_EX_TOPMOST` cleared.
#[must_use]
pub fn verify_non_activating_popup_styles(popup_hwnd: HWND) -> bool {
    // SAFETY: Read-only `GetWindowLongPtrW` query on owned HWND.
    let ex_style = unsafe { GetWindowLongPtrW(popup_hwnd, GWL_EXSTYLE) as u32 };
    (ex_style & WS_EX_NOACTIVATE.0) != 0 && (ex_style & WS_EX_TOPMOST.0) == 0
}

/// Closes a hosted popup window if it is still open.
pub fn close_popup_window(handle: AnyWindowHandle, cx: &mut App) {
    let _ = handle.update(cx, |_, window, _| {
        window.remove_window();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_popup_keeps_popup_inside_monitor_work_area() {
        let work = PhysicalRect::from_origin_size(0, 0, 1920, 1040);
        // Overflow right and bottom
        let clamped =
            clamp_popup_screen_rect(PhysicalRect::from_origin_size(1700, 900, 400, 300), work);
        assert_eq!(clamped, PhysicalRect::from_origin_size(1520, 740, 400, 300));

        // Negative overflow on left/top
        let clamped2 =
            clamp_popup_screen_rect(PhysicalRect::from_origin_size(-50, -20, 300, 200), work);
        assert_eq!(clamped2, PhysicalRect::from_origin_size(0, 0, 300, 200));

        // Oversized popup shrinks to work area
        let clamped3 =
            clamp_popup_screen_rect(PhysicalRect::from_origin_size(100, 100, 3000, 2000), work);
        assert_eq!(clamped3, PhysicalRect::from_origin_size(0, 0, 1920, 1040));
    }
}
