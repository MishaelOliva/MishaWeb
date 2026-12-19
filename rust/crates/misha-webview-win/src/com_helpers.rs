//! STA COM initialization, hidden host window, message-pump runner, and string/stream helpers.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Once;
use std::time::{Duration, Instant};

use misha_webview::WebViewError;
use webview2_com::CoTaskMemPWSTR;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Com::StructuredStorage::{CreateStreamOnHGlobal, GetHGlobalFromStream};
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize, IStream, STATFLAG_NONAME, STATSTG,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::UI::WindowsAndMessaging::{
    CW_USEDEFAULT, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, MSG,
    PM_REMOVE, PeekMessageW, RegisterClassW, TranslateMessage, WINDOW_EX_STYLE, WNDCLASSW,
    WS_OVERLAPPEDWINDOW, WS_POPUP,
};
use windows::core::{Error as WinError, HSTRING, PCWSTR, PWSTR};

const HOST_CLASS_NAME: &str = "MishaWebViewHiddenHostClass";
static REGISTER_HOST_CLASS: Once = Once::new();

/// RAII guard that initializes COM as STA on the current thread and uninitializes on drop
/// when this guard performed the initialization.
pub struct ComStaGuard {
    should_uninit: bool,
}

impl ComStaGuard {
    /// Initializes COM with `COINIT_APARTMENTTHREADED` on the current thread.
    ///
    /// Succeeds if COM was already initialized in STA mode (`S_FALSE`).
    pub fn init() -> Result<Self, WebViewError> {
        // SAFETY: Standard COM STA initialization for the current thread.
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if hr.is_ok() {
            Ok(Self {
                should_uninit: true,
            })
        } else {
            Err(WebViewError::Platform(format!(
                "CoInitializeEx(COINIT_APARTMENTTHREADED) failed: {hr:?}"
            )))
        }
    }
}

impl Drop for ComStaGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            // SAFETY: Paired with `CoInitializeEx` on the same thread.
            unsafe {
                CoUninitialize();
            }
        }
    }
}

/// Hidden top-level Win32 host window used to parent WebView2 controllers on STA threads
/// (for pre-warming pools, headless probes, and automated runtime tests).
pub struct HiddenHostWindow {
    hwnd: HWND,
    _sta: ComStaGuard,
}

impl HiddenHostWindow {
    /// Creates an offscreen borderless host window with the given client dimensions.
    pub fn new(width: i32, height: i32) -> Result<Self, WebViewError> {
        let sta = ComStaGuard::init()?;
        let class_name = HSTRING::from(HOST_CLASS_NAME);

        // SAFETY: `GetModuleHandleW(None)` returns the current executable's HMODULE.
        let hmodule =
            unsafe { GetModuleHandleW(None) }.map_err(|err| com_err("GetModuleHandleW", err))?;
        let hinstance: HINSTANCE = hmodule.into();

        REGISTER_HOST_CLASS.call_once(|| {
            let wc = WNDCLASSW {
                lpfnWndProc: Some(hidden_host_wnd_proc),
                hInstance: hinstance,
                lpszClassName: PCWSTR(class_name.as_ptr()),
                ..Default::default()
            };
            // SAFETY: `wc` is a valid `WNDCLASSW` with a valid static window proc.
            unsafe {
                let _ = RegisterClassW(&wc);
            }
        });

        let title = HSTRING::from("MishaWeb Hidden Host");
        // SAFETY: Creating a standard Win32 popup window on the current STA thread.
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PCWSTR(class_name.as_ptr()),
                PCWSTR(title.as_ptr()),
                WS_POPUP | WS_OVERLAPPEDWINDOW,
                -20_000,
                -20_000,
                width.max(1),
                height.max(1),
                None,
                None,
                Some(hinstance),
                None,
            )
        }
        .map_err(|err| com_err("CreateWindowExW", err))?;

        Ok(Self { hwnd, _sta: sta })
    }

    /// Creates a minimal 1x1 hidden host window at `CW_USEDEFAULT`.
    pub fn minimal() -> Result<Self, WebViewError> {
        Self::new(CW_USEDEFAULT.clamp(1, 80), CW_USEDEFAULT.clamp(1, 80))
    }

    /// Returns the underlying Win32 `HWND`.
    #[must_use]
    pub const fn hwnd(&self) -> HWND {
        self.hwnd
    }
}

impl Drop for HiddenHostWindow {
    fn drop(&mut self) {
        if !self.hwnd.0.is_null() {
            // SAFETY: `self.hwnd` was created on this STA thread and is destroyed once.
            unsafe {
                let _ = DestroyWindow(self.hwnd);
            }
            self.hwnd = HWND::default();
        }
    }
}

unsafe extern "system" fn hidden_host_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: Forwarding unhandled messages to `DefWindowProcW`.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// Pumps pending Win32 messages on the current STA thread without blocking.
pub fn pump_messages_once() {
    let mut msg = MSG::default();
    // SAFETY: Standard Win32 non-blocking message pump on the current STA thread.
    unsafe {
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

/// Pumps Win32 messages on the current STA thread until `slot` becomes `Some(value)` or `timeout` elapses.
pub fn pump_until_ready<T>(
    slot: &Rc<RefCell<Option<T>>>,
    timeout: Duration,
    context: &str,
) -> Result<T, WebViewError> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(value) = slot.borrow_mut().take() {
            return Ok(value);
        }
        pump_messages_once();
        if let Some(value) = slot.borrow_mut().take() {
            return Ok(value);
        }
        if Instant::now() >= deadline {
            return Err(WebViewError::Platform(format!(
                "timed out after {}ms waiting for {context}",
                timeout.as_millis()
            )));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Pumps Win32 messages on the current STA thread for `duration`.
pub fn pump_for(duration: Duration) {
    let deadline = Instant::now() + duration;
    while Instant::now() < deadline {
        pump_messages_once();
        std::thread::sleep(Duration::from_millis(10));
    }
    pump_messages_once();
}

/// Converts a `webview2_com::CoTaskMemPWSTR` into an owned `String`, freeing the COM string.
#[must_use]
pub fn take_co_task_mem_string(ptr: PWSTR) -> String {
    if ptr.is_null() {
        return String::new();
    }
    CoTaskMemPWSTR::from(ptr).to_string()
}

/// Converts a `windows::core::Error` into `WebViewError::Platform` with context.
#[must_use]
pub fn com_err(context: &str, err: WinError) -> WebViewError {
    WebViewError::Platform(format!("{context} failed: {err}"))
}

/// Converts a `webview2_com::Error` into `WebViewError::Platform` with context.
#[must_use]
pub fn wv2_err(context: &str, err: webview2_com::Error) -> WebViewError {
    WebViewError::Platform(format!("{context} failed: {err}"))
}

/// Creates an in-memory COM `IStream` backed by an auto-freed `HGLOBAL`.
pub fn create_memory_stream() -> Result<IStream, WebViewError> {
    // SAFETY: Passing `None` allocates a new movable HGLOBAL; `true` frees it on stream release.
    unsafe { CreateStreamOnHGlobal(Default::default(), true) }
        .map_err(|err| com_err("CreateStreamOnHGlobal", err))
}

/// Reads all bytes written to an `HGLOBAL`-backed COM `IStream` using its logical length.
pub fn read_memory_stream(stream: &IStream) -> Result<Vec<u8>, WebViewError> {
    let mut stat = STATSTG::default();
    // SAFETY: `stream` is a valid COM `IStream` and `STATFLAG_NONAME` avoids allocating a name string.
    unsafe { stream.Stat(&mut stat, STATFLAG_NONAME) }
        .map_err(|err| com_err("IStream::Stat", err))?;
    let logical_len = usize::try_from(stat.cbSize).unwrap_or(0);

    // SAFETY: `stream` was created via `CreateStreamOnHGlobal`.
    let hglobal = unsafe { GetHGlobalFromStream(stream) }
        .map_err(|err| com_err("GetHGlobalFromStream", err))?;
    // SAFETY: `hglobal` is a valid global memory handle owned by `stream`.
    let global_size = unsafe { GlobalSize(hglobal) };
    let copy_len = logical_len.min(global_size);
    if copy_len == 0 {
        return Ok(Vec::new());
    }
    // SAFETY: Locking `hglobal` to copy `copy_len` bytes, then unlocking unconditionally.
    let ptr = unsafe { GlobalLock(hglobal) };
    if ptr.is_null() {
        return Err(WebViewError::Platform(
            "GlobalLock returned null for IStream buffer".to_owned(),
        ));
    }
    // SAFETY: `ptr` is non-null and `copy_len <= global_size` bounds the slice within the locked allocation.
    let bytes = unsafe { std::slice::from_raw_parts(ptr.cast::<u8>(), copy_len) }.to_vec();
    // SAFETY: Paired with `GlobalLock(hglobal)` above.
    unsafe {
        let _ = GlobalUnlock(hglobal);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_memory_stream_respects_logical_length() {
        let stream = create_memory_stream().expect("create_memory_stream");
        let payload = b"13-byte-check";
        assert_eq!(payload.len(), 13);

        let mut written: u32 = 0;
        // SAFETY: `payload` is valid for reading `payload.len()` bytes and `written` is a valid out-param.
        let hr = unsafe {
            stream.Write(
                payload.as_ptr().cast(),
                u32::try_from(payload.len()).expect("len fits u32"),
                Some(&mut written),
            )
        };
        assert!(hr.is_ok(), "IStream::Write failed: {hr:?}");
        assert_eq!(written, 13);

        let bytes = read_memory_stream(&stream).expect("read_memory_stream");
        assert_eq!(bytes.len(), 13);
        assert_eq!(bytes.as_slice(), payload);
    }
}
