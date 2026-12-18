//! System memory telemetry, working-set trimming, EcoQoS power throttling, and user-idle detection.

#![allow(unsafe_code)]

use std::mem::size_of;
use std::time::Duration;

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::ProcessStatus::K32EmptyWorkingSet;
use windows::Win32::System::SystemInformation::{
    GetSystemInfo, GetTickCount, GlobalMemoryStatusEx, MEMORYSTATUSEX, SYSTEM_INFO,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, IDLE_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS, OpenProcess,
    PROCESS_POWER_THROTTLING_CURRENT_VERSION, PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
    PROCESS_POWER_THROTTLING_STATE, PROCESS_QUERY_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SET_INFORMATION, PROCESS_SET_QUOTA, ProcessPowerThrottling, SetPriorityClass,
    SetProcessInformation,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};

const FOUR_GIBIBYTES: u64 = 4 * 1024 * 1024 * 1024;

/// Snapshot of system memory and logical CPU count matching `SystemResourceInfo.cs`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SystemMemorySnapshot {
    pub memory_load_percent: u32,
    pub total_physical_bytes: u64,
    pub available_physical_bytes: u64,
    pub logical_processor_count: u32,
    pub is_valid: bool,
}

impl SystemMemorySnapshot {
    /// Captures the current system memory and logical CPU snapshot via `GlobalMemoryStatusEx` and `GetSystemInfo`.
    pub fn capture() -> Self {
        let mut sys_info = SYSTEM_INFO::default();
        // SAFETY: `sys_info` is valid writable memory of `SYSTEM_INFO`.
        unsafe {
            GetSystemInfo(&mut sys_info);
        }
        let logical_processor_count = sys_info.dwNumberOfProcessors;

        let mut status = MEMORYSTATUSEX {
            dwLength: size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        // SAFETY: `status.dwLength` is initialized to `size_of::<MEMORYSTATUSEX>()` and `status` is valid writable memory.
        let ok = unsafe { GlobalMemoryStatusEx(&mut status) }.is_ok();
        if ok {
            Self {
                memory_load_percent: status.dwMemoryLoad,
                total_physical_bytes: status.ullTotalPhys,
                available_physical_bytes: status.ullAvailPhys,
                logical_processor_count,
                is_valid: true,
            }
        } else {
            Self {
                memory_load_percent: 0,
                total_physical_bytes: 0,
                available_physical_bytes: 0,
                logical_processor_count,
                is_valid: false,
            }
        }
    }

    /// Returns `true` when physical RAM is non-zero and at most 4 GiB.
    pub fn is_tiny_machine(&self) -> bool {
        self.total_physical_bytes > 0 && self.total_physical_bytes <= FOUR_GIBIBYTES
    }

    /// Returns `true` on tiny-RAM machines or systems with at most 2 logical processors.
    pub fn is_low_spec_machine(&self) -> bool {
        self.is_tiny_machine()
            || (self.logical_processor_count > 0 && self.logical_processor_count <= 2)
    }
}

/// Trims the current process working set via `K32EmptyWorkingSet`.
pub fn trim_current_process_working_set() -> bool {
    // SAFETY: `GetCurrentProcess()` returns a valid pseudo-handle that requires no closing.
    unsafe { K32EmptyWorkingSet(GetCurrentProcess()).as_bool() }
}

/// Trims the working set of `pid` via `K32EmptyWorkingSet`.
pub fn trim_process_working_set(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }

    // SAFETY: Opening process with query+quota rights and wrapping handle in `OwnedHandle`.
    let handle = unsafe {
        OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_QUOTA,
            false,
            pid,
        )
        .or_else(|_| OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_SET_QUOTA, false, pid))
    };
    let Ok(raw) = handle else {
        return false;
    };
    let owned = OwnedHandle(raw);

    // SAFETY: `owned.0` is a valid process handle opened with `PROCESS_SET_QUOTA`.
    unsafe { K32EmptyWorkingSet(owned.0).as_bool() }
}

/// Enables or clears Windows EcoQoS (`PROCESS_POWER_THROTTLING_EXECUTION_SPEED`) and
/// adjusts process priority class (`IDLE_PRIORITY_CLASS` vs `NORMAL_PRIORITY_CLASS`).
pub fn try_set_process_efficiency_mode(pid: u32, enable: bool) -> bool {
    if pid == 0 {
        return false;
    }

    // SAFETY: Opening process with `PROCESS_SET_INFORMATION` and closing via `OwnedHandle`.
    let Ok(raw) = (unsafe { OpenProcess(PROCESS_SET_INFORMATION, false, pid) }) else {
        return false;
    };
    let owned = OwnedHandle(raw);

    let state = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        StateMask: if enable {
            PROCESS_POWER_THROTTLING_EXECUTION_SPEED
        } else {
            0
        },
    };

    // SAFETY: `owned.0` is a valid process handle and `state` has exact `PROCESS_POWER_THROTTLING_STATE` size.
    let throttled = unsafe {
        SetProcessInformation(
            owned.0,
            ProcessPowerThrottling,
            (&raw const state).cast(),
            size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        )
    }
    .is_ok();

    let priority = if enable {
        IDLE_PRIORITY_CLASS
    } else {
        NORMAL_PRIORITY_CLASS
    };
    // SAFETY: `owned.0` is a valid process handle opened with `PROCESS_SET_INFORMATION`.
    let _ = unsafe { SetPriorityClass(owned.0, priority) };

    throttled
}

/// Returns the elapsed duration since the last keyboard or mouse input event via `GetLastInputInfo` + `GetTickCount`.
pub fn user_idle_duration() -> Option<Duration> {
    let mut info = LASTINPUTINFO {
        cbSize: size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    // SAFETY: `info.cbSize` is initialized to `size_of::<LASTINPUTINFO>()`.
    if !unsafe { GetLastInputInfo(&mut info) }.as_bool() {
        return None;
    }
    // SAFETY: `GetTickCount()` has no preconditions and returns wrap-around 32-bit milliseconds.
    let now_ticks = unsafe { GetTickCount() };
    let elapsed_ms = now_ticks.wrapping_sub(info.dwTime);
    Some(Duration::from_millis(u64::from(elapsed_ms)))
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
