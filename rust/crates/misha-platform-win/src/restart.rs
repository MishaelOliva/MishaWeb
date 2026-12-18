//! Process restart coordination, PID-reuse-safe predecessor waiting, and restart guard policy.

#![allow(unsafe_code)]

use std::path::{Path, PathBuf};
use std::time::Duration;

use windows::Win32::Foundation::{
    CloseHandle, ERROR_INVALID_PARAMETER, FILETIME, HANDLE, WAIT_OBJECT_0,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetProcessTimes, OpenProcess, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, QueryFullProcessImageNameW,
    WaitForSingleObject,
};
use windows::core::PWSTR;

/// Offset in 100-nanosecond ticks between the .NET epoch (`0001-01-01T00:00:00Z`)
/// and the Windows FILETIME epoch (`1601-01-01T00:00:00Z`).
pub const FILETIME_TO_DOTNET_TICKS_OFFSET: i64 = 504_911_232_000_000_000;

/// Tolerance window (+/- 2 seconds in 100ns ticks) for predecessor creation time verification.
const START_TIME_TOLERANCE_TICKS: i64 = 2 * 10_000_000;

const RESTART_AFTER_PID_ARGUMENT: &str = "--restart-after-pid";
const RESTART_AFTER_START_TICKS_ARGUMENT: &str = "--restart-wait-start-ticks";

/// Per-window state snapshot collected before approving a browser process restart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BrowserRestartWindowState {
    pub is_private: bool,
    pub active_download_count: u32,
    pub active_media_capture_count: u32,
    pub active_extension_mutation_count: u32,
    pub non_restorable_tab_count: u32,
}

/// Aggregated restart guard across all open browser windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BrowserRestartGuard {
    pub window_count: usize,
    pub private_window_count: usize,
    pub active_download_count: u64,
    pub active_media_capture_count: u64,
    pub active_extension_mutation_count: u64,
    pub non_restorable_tab_count: u64,
}

impl BrowserRestartGuard {
    /// Aggregates per-window states into a process-wide restart guard.
    pub fn aggregate<'a>(states: impl IntoIterator<Item = &'a BrowserRestartWindowState>) -> Self {
        let mut guard = Self::default();
        for state in states {
            guard.window_count += 1;
            if state.is_private {
                guard.private_window_count += 1;
            }
            guard.active_download_count += u64::from(state.active_download_count);
            guard.active_media_capture_count += u64::from(state.active_media_capture_count);
            guard.active_extension_mutation_count +=
                u64::from(state.active_extension_mutation_count);
            guard.non_restorable_tab_count += u64::from(state.non_restorable_tab_count);
        }
        guard
    }

    /// Returns `true` when downloads or media capture sessions are active.
    pub fn has_active_work(&self) -> bool {
        self.active_download_count > 0 || self.active_media_capture_count > 0
    }

    /// Returns `true` when extension installation/removal/update mutations are active.
    pub fn has_active_extension_mutations(&self) -> bool {
        self.active_extension_mutation_count > 0
    }

    /// Returns `true` when the user must confirm closing windows before restarting.
    pub fn requires_confirmation(&self) -> bool {
        self.window_count > 1
            || self.private_window_count > 0
            || self.has_active_work()
            || self.non_restorable_tab_count > 0
    }
}

/// Outcome of requesting a process-wide browser restart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserRestartRequestResult {
    Started,
    Canceled,
    StateChanged,
    ExtensionOperationInProgress,
    SessionSaveFailed,
    LaunchFailed,
    Unavailable,
}

/// Converts a Windows `FILETIME` (100ns intervals since 1601-01-01 UTC) into .NET UTC ticks.
pub fn filetime_to_dotnet_utc_ticks(dw_low_date_time: u32, dw_high_date_time: u32) -> i64 {
    let filetime_100ns = (u64::from(dw_high_date_time) << 32) | u64::from(dw_low_date_time);
    (filetime_100ns as i64).saturating_add(FILETIME_TO_DOTNET_TICKS_OFFSET)
}

/// Returns the current process creation time in .NET UTC ticks, if available.
pub fn current_process_start_time_utc_ticks() -> Option<i64> {
    // SAFETY: `GetCurrentProcess()` returns a valid pseudo-handle.
    process_start_time_utc_ticks(unsafe { GetCurrentProcess() })
}

/// Builds the CLI arguments passed to a restart successor process.
pub fn build_restart_successor_args(
    predecessor_pid: u32,
    start_time_utc_ticks: Option<i64>,
) -> Vec<String> {
    let mut args = vec![
        RESTART_AFTER_PID_ARGUMENT.to_owned(),
        predecessor_pid.to_string(),
    ];
    if let Some(ticks) = start_time_utc_ticks
        && ticks > 0
    {
        args.push(RESTART_AFTER_START_TICKS_ARGUMENT.to_owned());
        args.push(ticks.to_string());
    }
    args
}

/// Waits for `pid` to exit up to `timeout`, verifying process identity against `expected_start_ticks`
/// and `expected_exe_path` to defend against OS PID reuse.
///
/// Returns `true` if the predecessor already exited, its PID was recycled to a different process,
/// or it exited within `timeout`. Returns `false` on invalid PID, self-PID, access error, or timeout.
pub fn wait_for_restart_predecessor(
    pid: u32,
    timeout: Duration,
    expected_start_ticks: Option<i64>,
    expected_exe_path: Option<&Path>,
) -> bool {
    if pid == 0 || pid == std::process::id() {
        return false;
    }

    // SAFETY: Opening process handle with query+wait rights; wrapped in `OwnedHandle`.
    let handle = match unsafe {
        OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
            false,
            pid,
        )
    } {
        Ok(raw) => OwnedHandle(raw),
        Err(err) => {
            // `ERROR_INVALID_PARAMETER` means the PID no longer exists (already exited).
            return err.code() == ERROR_INVALID_PARAMETER.to_hresult();
        }
    };

    // Check if the predecessor already exited.
    // SAFETY: `handle.0` has `SYNCHRONIZE` access.
    if unsafe { WaitForSingleObject(handle.0, 0) } == WAIT_OBJECT_0 {
        return true;
    }

    if !matches_restart_predecessor_identity(handle.0, expected_start_ticks, expected_exe_path) {
        // OS recycled the PID to an unrelated process; original predecessor already exited.
        return true;
    }

    let bounded_ms = timeout.as_millis().min(i32::MAX as u128) as u32;
    // SAFETY: `handle.0` has `SYNCHRONIZE` access.
    unsafe { WaitForSingleObject(handle.0, bounded_ms) == WAIT_OBJECT_0 }
}

fn matches_restart_predecessor_identity(
    handle: HANDLE,
    expected_start_ticks: Option<i64>,
    expected_exe_path: Option<&Path>,
) -> bool {
    if let Some(expected_ticks) = expected_start_ticks
        && let Some(actual_ticks) = process_start_time_utc_ticks(handle)
        && (actual_ticks - expected_ticks).abs() > START_TIME_TOLERANCE_TICKS
    {
        return false;
    }

    if let Some(expected_path) = expected_exe_path
        && !expected_path.as_os_str().is_empty()
        && let Some(actual_path) = query_process_image_path(handle)
        && !paths_equal_case_insensitive(&actual_path, expected_path)
    {
        return false;
    }

    true
}

fn process_start_time_utc_ticks(handle: HANDLE) -> Option<i64> {
    let mut creation = FILETIME::default();
    let mut exit = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();

    // SAFETY: `handle` is valid and all four `FILETIME` pointers point to initialized stack storage.
    let ok = unsafe { GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user) }
        .is_ok();
    if !ok {
        return None;
    }
    Some(filetime_to_dotnet_utc_ticks(
        creation.dwLowDateTime,
        creation.dwHighDateTime,
    ))
}

fn query_process_image_path(handle: HANDLE) -> Option<PathBuf> {
    let mut buf = vec![0u16; 1024];
    loop {
        let mut size = buf.len() as u32;
        // SAFETY: `buf` has capacity `size` UTF-16 code units.
        let ok = unsafe {
            QueryFullProcessImageNameW(
                handle,
                PROCESS_NAME_WIN32,
                PWSTR::from_raw(buf.as_mut_ptr()),
                &mut size,
            )
        }
        .is_ok();

        if ok {
            let len = size as usize;
            return Some(PathBuf::from(String::from_utf16_lossy(&buf[..len])));
        }

        if buf.len() >= 32_768 {
            return None;
        }
        buf.resize(buf.len() * 2, 0);
    }
}

fn paths_equal_case_insensitive(a: &Path, b: &Path) -> bool {
    let norm_a = normalize_for_compare(a);
    let norm_b = normalize_for_compare(b);
    norm_a.eq_ignore_ascii_case(&norm_b)
}

fn normalize_for_compare(path: &Path) -> String {
    let resolved = std::fs::canonicalize(path)
        .or_else(|_| std::path::absolute(path))
        .unwrap_or_else(|_| path.to_path_buf());
    let s = resolved.to_string_lossy();
    s.strip_prefix(r"\\?\").unwrap_or(&s).to_owned()
}

struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() && !self.0.0.is_null() {
            // SAFETY: `self.0` is a non-null owned Win32 handle.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }
}
