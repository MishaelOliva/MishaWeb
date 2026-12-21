//! Win32 frameless window polish, High Contrast detection, `WM_GETMINMAXINFO`
//! 1 px auto-hide taskbar carve-out, `WM_NCHITTEST -> HTMAXBUTTON` for Windows 11
//! Snap Layouts, `GetAsyncKeyState(VK_CONTROL)` fallback, and pixel sampling.

use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;

use gpui::Window;
use misha_state::{SavedWindowPlacement, SavedWindowPresentation};
use misha_ui_theme::HighContrastColors;
use misha_webview::PhysicalRect;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    COLOR_BTNFACE, COLOR_BTNTEXT, COLOR_GRAYTEXT, COLOR_HIGHLIGHT, COLOR_HIGHLIGHTTEXT,
    COLOR_WINDOW, COLOR_WINDOWTEXT, ClientToScreen, GetDC, GetMonitorInfoW, GetPixel, GetSysColor,
    MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromRect, MonitorFromWindow, ReleaseDC,
    ScreenToClient,
};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetFocus, SetFocus, VK_CONTROL, VK_LBUTTON,
};
use windows::Win32::UI::Shell::{
    ABM_GETSTATE, ABS_AUTOHIDE, APPBARDATA, DefSubclassProc, RemoveWindowSubclass,
    SHAppBarMessage, SetWindowSubclass,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, GetCursorPos, GetForegroundWindow, GetWindowPlacement, GetWindowRect,
    HTCLIENT, HTMAXBUTTON, IsIconic, IsZoomed, MINMAXINFO, SPI_GETHIGHCONTRAST, SW_RESTORE,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SetForegroundWindow, ShowWindow, SystemParametersInfoW,
    WINDOWPLACEMENT, WM_GETMINMAXINFO, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MBUTTONDOWN, WM_MOUSEMOVE, WM_NCDESTROY, WM_NCHITTEST, WM_NCLBUTTONDOWN, WM_NCRBUTTONDOWN,
    WM_PARENTNOTIFY, WM_RBUTTONDOWN, WM_SETTINGCHANGE, WM_SYSCOLORCHANGE, WPF_RESTORETOMAXIMIZED,
};

const SUBCLASS_ID: usize = 0x4D57_0301;

/// Shared state read by the Win32 window subclass procedure.
#[derive(Default)]
pub struct WindowSubclassState {
    /// Physical client-coordinate rectangle of the Maximize/Restore button.
    pub maximize_button_rect: Option<PhysicalRect>,
    /// Physical client-coordinate rectangle of the interactive tab strip + `+` button.
    /// Returning `HTCLIENT` here prevents GPUI's `HTTOP` resize border from blocking
    /// tab clicks at the very top edge (`y = 0`).
    pub tab_strip_rect: Option<PhysicalRect>,
    /// Set to `true` whenever `WM_SYSCOLORCHANGE` or `WM_SETTINGCHANGE` fires.
    pub theme_dirty: AtomicBool,
    /// Set to `true` whenever the user clicks the main window or a child WebView2 HWND,
    /// allowing `BrowserWindow` to dismiss any open floating context menu immediately.
    pub dismiss_context_menu: AtomicBool,
    /// Monotonic counter incremented on every `WM_LBUTTONUP` so rapid tab clicks never
    /// bleed across into a stale drag state.
    pub lbutton_up_seq: AtomicU64,
    /// Optional wake callback invoked after click-outside flags are set so the UI loop
    /// responds immediately instead of waiting for the idle maintenance timer.
    wake_ui: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl std::fmt::Debug for WindowSubclassState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WindowSubclassState")
            .field("maximize_button_rect", &self.maximize_button_rect)
            .field("tab_strip_rect", &self.tab_strip_rect)
            .field("theme_dirty", &self.theme_dirty.load(Ordering::Relaxed))
            .field(
                "dismiss_context_menu",
                &self.dismiss_context_menu.load(Ordering::Relaxed),
            )
            .field("has_wake_ui", &self.wake_ui.is_some())
            .finish()
    }
}

impl WindowSubclassState {
    pub fn set_maximize_button_rect(&mut self, rect: Option<PhysicalRect>) {
        self.maximize_button_rect = rect;
    }

    pub fn set_tab_strip_rect(&mut self, rect: Option<PhysicalRect>) {
        self.tab_strip_rect = rect;
    }

    pub fn set_wake_ui(&mut self, wake: Option<Arc<dyn Fn() + Send + Sync>>) {
        self.wake_ui = wake;
    }

    pub fn take_theme_dirty(&self) -> bool {
        self.theme_dirty.swap(false, Ordering::AcqRel)
    }

    pub fn clear_dismiss_context_menu(&self) {
        self.dismiss_context_menu.store(false, Ordering::Release);
    }

    pub fn take_dismiss_context_menu(&self) -> bool {
        self.dismiss_context_menu.swap(false, Ordering::AcqRel)
    }

    pub fn lbutton_up_seq(&self) -> u64 {
        self.lbutton_up_seq.load(Ordering::Acquire)
    }
}

/// Extracts the Win32 `HWND` from a GPUI [`Window`].
#[must_use]
pub fn hwnd_from_window(window: &Window) -> Option<HWND> {
    let handle = HasWindowHandle::window_handle(window).ok()?;
    match handle.as_raw() {
        RawWindowHandle::Win32(win32) => Some(HWND(win32.hwnd.get() as *mut c_void)),
        _ => None,
    }
}

/// Returns `true` when Windows High Contrast mode is active.
#[must_use]
pub fn is_high_contrast_active() -> bool {
    let mut hc = HIGHCONTRASTW {
        cbSize: std::mem::size_of::<HIGHCONTRASTW>() as u32,
        ..Default::default()
    };
    // SAFETY: `hc` is initialized with `cbSize` matching `HIGHCONTRASTW`.
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            hc.cbSize,
            Some((&mut hc as *mut HIGHCONTRASTW).cast::<c_void>()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    ok.is_ok() && (hc.dwFlags.0 & HCF_HIGHCONTRASTON.0) != 0
}

fn colorref_to_rgba_hex(colorref: u32) -> u32 {
    let r = colorref & 0xFF;
    let g = (colorref >> 8) & 0xFF;
    let b = (colorref >> 16) & 0xFF;
    (r << 24) | (g << 16) | (b << 8) | 0xFF
}

/// Reads current Windows system colors for High Contrast palette mapping.
#[must_use]
pub fn read_high_contrast_colors() -> HighContrastColors {
    // SAFETY: `GetSysColor` is a pure read-only Win32 query.
    unsafe {
        HighContrastColors {
            window_bg: colorref_to_rgba_hex(GetSysColor(COLOR_WINDOW)),
            window_text: colorref_to_rgba_hex(GetSysColor(COLOR_WINDOWTEXT)),
            highlight_bg: colorref_to_rgba_hex(GetSysColor(COLOR_HIGHLIGHT)),
            highlight_text: colorref_to_rgba_hex(GetSysColor(COLOR_HIGHLIGHTTEXT)),
            gray_text: colorref_to_rgba_hex(GetSysColor(COLOR_GRAYTEXT)),
            btn_face: colorref_to_rgba_hex(GetSysColor(COLOR_BTNFACE)),
            btn_text: colorref_to_rgba_hex(GetSysColor(COLOR_BTNTEXT)),
        }
    }
}

/// Returns `true` if either Control key is currently physically held down.
#[must_use]
pub fn is_ctrl_key_down() -> bool {
    // SAFETY: `GetAsyncKeyState` is thread-safe and read-only.
    unsafe { (GetAsyncKeyState(i32::from(VK_CONTROL.0)) as u16 & 0x8000) != 0 }
}

/// Returns `true` if the left mouse button is currently physically held down.
#[must_use]
pub fn is_left_mouse_button_down() -> bool {
    // SAFETY: `GetAsyncKeyState` is thread-safe and read-only.
    unsafe { GetAsyncKeyState(i32::from(VK_LBUTTON.0)) < 0 }
}

/// Returns the current cursor position in physical client coordinates of `hwnd`.
#[must_use]
pub fn cursor_client_pos(hwnd: HWND) -> Option<(i32, i32)> {
    let mut pt = POINT { x: 0, y: 0 };
    // SAFETY: `GetCursorPos` writes the current screen cursor position into valid stack `POINT`.
    if unsafe { GetCursorPos(&mut pt) }.is_err() {
        return None;
    }
    // SAFETY: `ScreenToClient` converts valid stack `POINT` into `hwnd`'s client coordinates.
    if !unsafe { ScreenToClient(hwnd, &mut pt) }.as_bool() {
        return None;
    }
    Some((pt.x, pt.y))
}

/// Snapshot of Windows physical memory load and CPU parallelism for `misha-tabs` lifecycle sweeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SystemMemoryInfo {
    pub memory_load_percent: u32,
    pub total_physical_bytes: u64,
    pub logical_processor_count: u32,
    pub is_valid: bool,
}

/// Queries system memory pressure via `GlobalMemoryStatusEx`.
#[must_use]
pub fn query_system_memory_status() -> SystemMemoryInfo {
    let logical_processor_count = std::thread::available_parallelism()
        .map(|n| n.get() as u32)
        .unwrap_or(4);
    let mut mem = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: `mem.dwLength` matches `size_of::<MEMORYSTATUSEX>()`.
    let ok = unsafe { GlobalMemoryStatusEx(&mut mem) }.is_ok();
    if ok {
        SystemMemoryInfo {
            memory_load_percent: mem.dwMemoryLoad,
            total_physical_bytes: mem.ullTotalPhys,
            logical_processor_count,
            is_valid: true,
        }
    } else {
        SystemMemoryInfo {
            memory_load_percent: 0,
            total_physical_bytes: 0,
            logical_processor_count,
            is_valid: false,
        }
    }
}

/// Returns `true` when `hwnd` is maximized (`IsZoomed`).
#[must_use]
pub fn is_window_maximized(hwnd: HWND) -> bool {
    // SAFETY: Valid HWND query.
    unsafe { IsZoomed(hwnd).as_bool() }
}

/// Returns `true` when `hwnd` is minimized (`IsIconic`).
#[must_use]
pub fn is_window_minimized(hwnd: HWND) -> bool {
    // SAFETY: Valid HWND query.
    unsafe { IsIconic(hwnd).as_bool() }
}

pub fn focus_main_window(hwnd: HWND) {
    // SAFETY: Standard Win32 restore (when minimized), foreground transfer, and explicit
    // Win32 keyboard focus reclaim from any child WebView2 HWND.
    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(hwnd));
    }
}

/// Returns the current foreground window handle.
#[must_use]
pub fn get_foreground_hwnd() -> HWND {
    // SAFETY: Read-only Win32 query.
    unsafe { GetForegroundWindow() }
}

/// Converts client `(0, 0)` of `hwnd` into physical screen coordinates.
#[must_use]
pub fn client_origin_screen_px(hwnd: HWND) -> (i32, i32) {
    let mut pt = POINT { x: 0, y: 0 };
    // SAFETY: `ClientToScreen` writes into valid stack `POINT`.
    unsafe {
        let _ = ClientToScreen(hwnd, &mut pt);
    }
    (pt.x, pt.y)
}

/// Returns the monitor working area (`rcWork`) in physical screen pixels for `hwnd`.
#[must_use]
pub fn monitor_work_area(hwnd: HWND) -> PhysicalRect {
    // SAFETY: `MonitorFromWindow` and `GetMonitorInfoW` with initialized `cbSize`.
    unsafe {
        let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut info).as_bool() {
            let r = info.rcWork;
            return PhysicalRect::new(r.left, r.top, r.right.max(r.left + 1), r.bottom.max(r.top + 1));
        }
    }
    PhysicalRect::from_origin_size(0, 0, 1920, 1040)
}

/// Samples a single RGB pixel from the desktop screen DC at physical coordinates `(x, y)`.
#[must_use]
pub fn sample_screen_pixel_rgb(x: i32, y: i32) -> Option<(u8, u8, u8)> {
    // SAFETY: Acquires screen DC, reads one pixel, and immediately releases DC.
    unsafe {
        let hdc = GetDC(None);
        if hdc.is_invalid() {
            return None;
        }
        let color = GetPixel(hdc, x, y);
        let _ = ReleaseDC(None, hdc);
        if color.0 == 0xFFFF_FFFF {
            return None;
        }
        let r = (color.0 & 0xFF) as u8;
        let g = ((color.0 >> 8) & 0xFF) as u8;
        let b = ((color.0 >> 16) & 0xFF) as u8;
        Some((r, g, b))
    }
}

/// Installs the MishaWeb Win32 subclass on `hwnd` for `WM_GETMINMAXINFO` (1 px auto-hide
/// taskbar carve-out), `WM_NCHITTEST -> HTMAXBUTTON` (Win11 Snap Layouts), and
/// `WM_SYSCOLORCHANGE` (High Contrast updates).
pub fn install_window_subclass(hwnd: HWND, state: Arc<Mutex<WindowSubclassState>>) -> bool {
    let raw = Arc::into_raw(state) as usize;
    // SAFETY: Subclass callback releases `Arc` on `WM_NCDESTROY`.
    let ok = unsafe { SetWindowSubclass(hwnd, Some(window_subclass_proc), SUBCLASS_ID, raw) };
    if !ok.as_bool() {
        // SAFETY: Reclaim `Arc` if `SetWindowSubclass` failed.
        unsafe {
            drop(Arc::from_raw(raw as *const Mutex<WindowSubclassState>));
        }
        return false;
    }
    true
}

fn is_taskbar_auto_hide() -> bool {
    let mut data = APPBARDATA {
        cbSize: std::mem::size_of::<APPBARDATA>() as u32,
        ..Default::default()
    };
    // SAFETY: Standard read-only `SHAppBarMessage(ABM_GETSTATE)`.
    let state = unsafe { SHAppBarMessage(ABM_GETSTATE, &mut data) };
    (state & (ABS_AUTOHIDE as usize)) != 0
}

unsafe extern "system" fn window_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _uid_subclass: usize,
    ref_data: usize,
) -> LRESULT {
    if msg == WM_NCDESTROY {
        // SAFETY: Remove subclass and reclaim the boxed `Arc` passed to `SetWindowSubclass`.
        unsafe {
            let _ = RemoveWindowSubclass(hwnd, Some(window_subclass_proc), SUBCLASS_ID);
            if ref_data != 0 {
                drop(Arc::from_raw(ref_data as *const Mutex<WindowSubclassState>));
            }
            return DefSubclassProc(hwnd, msg, wparam, lparam);
        }
    }

    if msg == WM_GETMINMAXINFO && lparam.0 != 0 {
        // SAFETY: Let GPUI compute its own maximized bounds/frame insets first; only carve out
        // 1 px at the bottom when the Windows taskbar is set to auto-hide on this monitor.
        let res = unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
        if is_taskbar_auto_hide() {
            let hmon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if unsafe { GetMonitorInfoW(hmon, &mut info).as_bool() }
                && info.rcWork == info.rcMonitor
            {
                let mmi = unsafe { &mut *(lparam.0 as *mut MINMAXINFO) };
                if mmi.ptMaxSize.y > 1 {
                    mmi.ptMaxSize.y -= 1;
                }
            }
        }
        return res;
    }

    if msg == WM_NCHITTEST && ref_data != 0 {
        let sx = (lparam.0 & 0xFFFF) as i16 as i32;
        let sy = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
        let mut pt = POINT { x: sx, y: sy };
        // SAFETY: `ScreenToClient` writes into valid stack `POINT` for live `hwnd`.
        if unsafe { ScreenToClient(hwnd, &mut pt).as_bool() } {
            // SAFETY: Read-only window state query on live subclassed `hwnd`.
            let is_zoomed = unsafe { IsZoomed(hwnd).as_bool() };
            let (max_rect, tab_rect) = {
                // SAFETY: `ref_data` points to the live `Arc<Mutex<WindowSubclassState>>` until `WM_NCDESTROY`.
                let state_ref = unsafe { &*(ref_data as *const Mutex<WindowSubclassState>) };
                state_ref
                    .lock()
                    .ok()
                    .map(|guard| (guard.maximize_button_rect, guard.tab_strip_rect))
                    .unwrap_or((None, None))
            };
            if let Some(rect) = max_rect
                && pt.x >= rect.left
                && pt.x < rect.right
                && if is_zoomed {
                    pt.y <= rect.bottom
                } else {
                    pt.y >= rect.top && pt.y < rect.bottom
                }
            {
                return LRESULT(HTMAXBUTTON as isize);
            }
            if let Some(rect) = tab_rect
                && pt.x >= rect.left
                && pt.x < rect.right
                && if is_zoomed {
                    pt.y <= rect.bottom
                } else {
                    pt.y >= rect.top && pt.y < rect.bottom
                }
            {
                return LRESULT(HTCLIENT as isize);
            }
        }
    }

    let is_parent_click = msg == WM_PARENTNOTIFY
        && matches!(
            (wparam.0 & 0xFFFF) as u32,
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN
        );
    let is_main_click = matches!(
        msg,
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_NCLBUTTONDOWN | WM_NCRBUTTONDOWN
    );
    if (is_main_click || is_parent_click) && ref_data != 0 {
        let wake = {
            // SAFETY: `ref_data` points to the live `Arc<Mutex<WindowSubclassState>>` until `WM_NCDESTROY`.
            let state_ref = unsafe { &*(ref_data as *const Mutex<WindowSubclassState>) };
            if let Ok(guard) = state_ref.lock() {
                guard.dismiss_context_menu.store(true, Ordering::Release);
                guard.wake_ui.clone()
            } else {
                None
            }
        };
        if let Some(wake) = wake {
            wake();
        }
    }

    if msg == WM_LBUTTONDOWN || msg == WM_RBUTTONDOWN {
        // Reclaim Win32 keyboard focus from any child WebView2 HWND when the user clicks
        // GPUI chrome (omnibox, find bar, tabs, toolbar) so Ctrl+A/C/V/Backspace reach GPUI.
        // SAFETY: Standard focus transfer to our live main HWND.
        unsafe {
            if GetFocus() != hwnd {
                let _ = SetFocus(Some(hwnd));
            }
        }
    }

    if (msg == WM_SYSCOLORCHANGE || msg == WM_SETTINGCHANGE) && ref_data != 0 {
        let state_ref = unsafe { &*(ref_data as *const Mutex<WindowSubclassState>) };
        if let Ok(guard) = state_ref.lock() {
            guard.theme_dirty.store(true, Ordering::Release);
        }
    }

    if msg == WM_LBUTTONUP && ref_data != 0 {
        // SAFETY: `ref_data` points to the live `Arc<Mutex<WindowSubclassState>>` until `WM_NCDESTROY`.
        let state_ref = unsafe { &*(ref_data as *const Mutex<WindowSubclassState>) };
        if let Ok(guard) = state_ref.lock() {
            guard.lbutton_up_seq.fetch_add(1, Ordering::Release);
        }
    }

    let mut forwarded_lparam = lparam;
    if ref_data != 0
        && matches!(
            msg,
            WM_MOUSEMOVE
                | WM_LBUTTONDOWN
                | WM_LBUTTONUP
                | WM_LBUTTONDBLCLK
                | WM_RBUTTONDOWN
                | WM_MBUTTONDOWN
        )
    {
        let mx = (lparam.0 & 0xFFFF) as i16 as i32;
        let my = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
        if my <= 2 {
            // SAFETY: `ref_data` points to the live `Arc<Mutex<WindowSubclassState>>` until `WM_NCDESTROY`.
            let tab_rect = unsafe { &*(ref_data as *const Mutex<WindowSubclassState>) }
                .lock()
                .ok()
                .and_then(|guard| guard.tab_strip_rect);
            if let Some(rect) = tab_rect
                && mx >= rect.left
                && mx < rect.right
            {
                let clamped_y: i16 = 4;
                forwarded_lparam = LPARAM(
                    (((clamped_y as u16 as usize) << 16) | (mx as i16 as u16 as usize)) as isize,
                );
            }
        }
    }

    // SAFETY: Forward all other messages to the default subclass chain.
    unsafe { DefSubclassProc(hwnd, msg, wparam, forwarded_lparam) }
}

const MIN_WINDOW_WIDTH_PX: i32 = 640;
const MIN_WINDOW_HEIGHT_PX: i32 = 420;
const DEFAULT_WINDOW_WIDTH_PX: i32 = 1280;
const DEFAULT_WINDOW_HEIGHT_PX: i32 = 820;

/// Captures the window's restored physical screen rect and presentation state
/// (`Normal`, `Maximized`, or `FullScreen`) without ever saving Win32's
/// `-32000, -32000` minimized sentinel coordinates.
#[must_use]
pub fn capture_window_placement(
    hwnd: HWND,
    is_fullscreen: bool,
    restore_maximized_after_fullscreen: bool,
) -> Option<SavedWindowPlacement> {
    let mut wp = WINDOWPLACEMENT {
        length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    // SAFETY: `wp.length` matches `size_of::<WINDOWPLACEMENT>()`.
    if unsafe { GetWindowPlacement(hwnd, &mut wp) }.is_err() {
        return None;
    }

    let is_zoomed = is_window_maximized(hwnd);
    let is_iconic = is_window_minimized(hwnd);

    let presentation = if is_fullscreen {
        SavedWindowPresentation::FullScreen
    } else if is_zoomed || (is_iconic && (wp.flags.0 & WPF_RESTORETOMAXIMIZED.0) != 0) {
        SavedWindowPresentation::Maximized
    } else {
        SavedWindowPresentation::Normal
    };

    let (x, y, width, height) = if presentation == SavedWindowPresentation::Normal && !is_iconic {
        let mut rc = RECT::default();
        // SAFETY: `GetWindowRect` writes screen coordinates into valid stack `RECT`.
        if unsafe { GetWindowRect(hwnd, &mut rc) }.is_ok() {
            (rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top)
        } else {
            let n = wp.rcNormalPosition;
            (n.left, n.top, n.right - n.left, n.bottom - n.top)
        }
    } else {
        // `rcNormalPosition` is in workspace coordinates; convert to screen coordinates
        // using the target monitor's `(rcWork - rcMonitor)` offset so top/left taskbars
        // do not shift restored positions.
        let n = wp.rcNormalPosition;
        let (dx, dy) = unsafe {
            let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(hmon, &mut info).as_bool() {
                (
                    info.rcWork.left - info.rcMonitor.left,
                    info.rcWork.top - info.rcMonitor.top,
                )
            } else {
                (0, 0)
            }
        };
        (n.left + dx, n.top + dy, n.right - n.left, n.bottom - n.top)
    };

    if width <= 0 || height <= 0 || x <= -30_000 || y <= -30_000 {
        return None;
    }

    Some(SavedWindowPlacement::new(
        x,
        y,
        width,
        height,
        presentation,
        is_fullscreen && restore_maximized_after_fullscreen,
    ))
}

/// Pure helper clamping a [`SavedWindowPlacement`] into a concrete monitor work area (`rcWork`),
/// enforcing minimum size (`640x420`) and keeping the entire window reachable.
#[must_use]
pub fn clamp_placement_to_work_area(
    placement: &SavedWindowPlacement,
    work: PhysicalRect,
) -> SavedWindowPlacement {
    let work_w = work.width().max(1);
    let work_h = work.height().max(1);

    let raw_w = if placement.width > 0 {
        placement.width
    } else {
        DEFAULT_WINDOW_WIDTH_PX
    };
    let raw_h = if placement.height > 0 {
        placement.height
    } else {
        DEFAULT_WINDOW_HEIGHT_PX
    };

    let width = raw_w.clamp(MIN_WINDOW_WIDTH_PX.min(work_w), work_w);
    let height = raw_h.clamp(MIN_WINDOW_HEIGHT_PX.min(work_h), work_h);

    let max_x = (work.right - width).max(work.left);
    let max_y = (work.bottom - height).max(work.top);
    let x = placement.x.clamp(work.left, max_x);
    let y = placement.y.clamp(work.top, max_y);

    SavedWindowPlacement::new(
        x,
        y,
        width,
        height,
        placement.presentation,
        placement.restore_maximized_after_full_screen,
    )
}

/// Finds the nearest monitor for `placement` via `MonitorFromRect` and clamps the
/// window rect into its `rcWork` (handling unplugged monitors or resolution changes).
#[must_use]
pub fn clamp_placement_to_nearest_monitor(
    placement: &SavedWindowPlacement,
) -> SavedWindowPlacement {
    let w = placement.width.max(1);
    let h = placement.height.max(1);
    let query_rect = RECT {
        left: placement.x,
        top: placement.y,
        right: placement.x.saturating_add(w),
        bottom: placement.y.saturating_add(h),
    };
    let work = unsafe {
        let hmon = MonitorFromRect(&query_rect, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut info).as_bool() {
            let r = info.rcWork;
            PhysicalRect::new(
                r.left,
                r.top,
                r.right.max(r.left + 1),
                r.bottom.max(r.top + 1),
            )
        } else {
            PhysicalRect::from_origin_size(0, 0, 1920, 1040)
        }
    };
    clamp_placement_to_work_area(placement, work)
}

/// Returns the effective DPI scale factor (`dpi / 96.0`) of the monitor nearest `rect`.
#[must_use]
pub fn monitor_scale_factor_for_rect(rect: PhysicalRect) -> f32 {
    let win_rect = RECT {
        left: rect.left,
        top: rect.top,
        right: rect.right.max(rect.left + 1),
        bottom: rect.bottom.max(rect.top + 1),
    };
    let mut dpi_x: u32 = 0;
    let mut dpi_y: u32 = 0;
    // SAFETY: `MonitorFromRect` and `GetDpiForMonitor` are read-only Win32 queries.
    let ok = unsafe {
        let hmon = MonitorFromRect(&win_rect, MONITOR_DEFAULTTONEAREST);
        GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y)
    };
    if ok.is_ok() && dpi_x > 0 {
        (dpi_x as f32 / 96.0).max(0.5)
    } else {
        1.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_placement_brings_disconnected_monitor_rect_into_work_area() {
        let work = PhysicalRect::from_origin_size(0, 0, 1920, 1040);
        let offscreen = SavedWindowPlacement::new(
            2600,
            -400,
            1280,
            820,
            SavedWindowPresentation::Normal,
            false,
        );
        let clamped = clamp_placement_to_work_area(&offscreen, work);
        assert_eq!(clamped.x, 1920 - 1280);
        assert_eq!(clamped.y, 0);
        assert_eq!(clamped.width, 1280);
        assert_eq!(clamped.height, 820);
        assert_eq!(clamped.presentation, SavedWindowPresentation::Normal);
    }

    #[test]
    fn clamp_placement_preserves_exact_top_right_windowed_coordinates() {
        let work = PhysicalRect::from_origin_size(0, 0, 1920, 1040);
        let top_right = SavedWindowPlacement::new(
            960,
            0,
            960,
            540,
            SavedWindowPresentation::Normal,
            false,
        );
        let clamped = clamp_placement_to_work_area(&top_right, work);
        assert_eq!(clamped, top_right);
    }

    #[test]
    fn clamp_placement_enforces_min_size_and_zero_dimension_fallback() {
        let work = PhysicalRect::from_origin_size(0, 0, 1920, 1040);
        let tiny = SavedWindowPlacement::new(
            100,
            100,
            200,
            150,
            SavedWindowPresentation::Maximized,
            false,
        );
        let clamped_tiny = clamp_placement_to_work_area(&tiny, work);
        assert_eq!(clamped_tiny.width, MIN_WINDOW_WIDTH_PX);
        assert_eq!(clamped_tiny.height, MIN_WINDOW_HEIGHT_PX);
        assert_eq!(clamped_tiny.presentation, SavedWindowPresentation::Maximized);

        let zero = SavedWindowPlacement::new(
            50,
            50,
            0,
            -10,
            SavedWindowPresentation::FullScreen,
            true,
        );
        let clamped_zero = clamp_placement_to_work_area(&zero, work);
        assert_eq!(clamped_zero.width, DEFAULT_WINDOW_WIDTH_PX);
        assert_eq!(clamped_zero.height, DEFAULT_WINDOW_HEIGHT_PX);
        assert_eq!(
            clamped_zero.presentation,
            SavedWindowPresentation::FullScreen
        );
        assert!(clamped_zero.restore_maximized_after_full_screen);
    }
}
