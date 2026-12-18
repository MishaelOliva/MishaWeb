//! Single-instance identity, mutex acquisition, current-user DACL named-pipe IPC, and handoff routing.

#![allow(unsafe_code)]

use std::collections::{HashSet, VecDeque};
use std::ffi::c_void;
use std::mem::size_of;
use std::panic::{self, AssertUnwindSafe};
use std::ptr;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_BROKEN_PIPE,
    ERROR_FILE_NOT_FOUND, ERROR_INSUFFICIENT_BUFFER, ERROR_IO_PENDING, ERROR_PIPE_BUSY,
    ERROR_PIPE_CONNECTED, GetLastError, HANDLE, HLOCAL, LocalFree, WAIT_OBJECT_0,
};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{
    GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
    TokenUser,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_OVERLAPPED, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_NONE,
    FlushFileBuffers, OPEN_EXISTING, PIPE_ACCESS_DUPLEX, ReadFile, SECURITY_IDENTIFICATION,
    SECURITY_SQOS_PRESENT, WriteFile,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT, WaitNamedPipeW,
};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, GetCurrentProcess, OpenProcessToken, ResetEvent, SetEvent,
    WaitForMultipleObjects, WaitForSingleObject,
};
use windows::core::{PCWSTR, PWSTR};

use crate::PlatformError;

/// Maximum UTF-8 byte length of a single-instance IPC navigation handoff payload (16 KiB).
pub const MAXIMUM_IPC_REQUEST_BYTES: usize = 16 * 1024;
/// Bounded capacity for queued pre-attach startup handoffs.
pub const STARTUP_QUEUE_CAPACITY: usize = 16;
/// Timeout when dispatching a handoff across a private-only window UI thread.
pub const PRIVATE_ONLY_UI_HANDOFF_TIMEOUT: Duration = Duration::from_millis(1_250);
/// Default overall timeout for a secondary instance trying to hand off to the primary pipe.
pub const CLIENT_HANDOFF_TIMEOUT: Duration = Duration::from_secs(6);

const REQUEST_TIMEOUT: Duration = Duration::from_secs(2);
const CLIENT_RETRY_DELAY: Duration = Duration::from_millis(100);
const PIPE_CONNECT_WAIT_MS: u32 = 750;
const INFINITE_WAIT: u32 = u32::MAX;

/// Per-user single-instance mutex and named-pipe names derived from the Windows user SID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SingleInstanceIdentity {
    pub mutex_name: String,
    pub pipe_name: String,
}

/// Derives deterministic per-user mutex and pipe names from a Windows user SID string.
pub fn create_single_instance_identity(
    user_sid: &str,
) -> Result<SingleInstanceIdentity, PlatformError> {
    if user_sid.trim().is_empty() {
        return Err(PlatformError::InvalidArgument(
            "user_sid must not be empty or whitespace".to_owned(),
        ));
    }

    let digest = Sha256::digest(user_sid.as_bytes());
    let mut user_key = String::with_capacity(32);
    for &byte in &digest[..16] {
        use std::fmt::Write;
        let _ = write!(user_key, "{byte:02x}");
    }

    Ok(SingleInstanceIdentity {
        mutex_name: format!(r"Global\MishaWeb-BrowserInstance-{user_key}"),
        pipe_name: format!("MishaWeb-BrowserInstancePipe-{user_key}"),
    })
}

/// Queries the current process token's user SID via Win32 (`OpenProcessToken` + `GetTokenInformation`
/// + `ConvertSidToStringSidW`) and returns the derived [`SingleInstanceIdentity`].
pub fn current_user_single_instance_identity() -> Result<SingleInstanceIdentity, PlatformError> {
    let sid = current_user_sid_string()?;
    create_single_instance_identity(&sid)
}

/// Acquired single-instance named mutex handle, closing on `Drop`.
pub struct SingleInstanceMutex {
    handle: OwnedHandle,
    is_first_instance: bool,
    effective_mutex_name: String,
}

impl SingleInstanceMutex {
    /// Acquires `identity.mutex_name` (`Global\...`), falling back to `Local\...` on `ERROR_ACCESS_DENIED`.
    pub fn acquire(identity: &SingleInstanceIdentity) -> Result<Self, PlatformError> {
        Self::acquire_named(&identity.mutex_name)
    }

    /// Acquires an arbitrary named mutex, falling back from `Global\...` to `Local\...` on `ERROR_ACCESS_DENIED`.
    pub fn acquire_named(mutex_name: &str) -> Result<Self, PlatformError> {
        if mutex_name.trim().is_empty() {
            return Err(PlatformError::InvalidArgument(
                "mutex_name must not be empty or whitespace".to_owned(),
            ));
        }

        match create_mutex_raw(mutex_name) {
            Ok((handle, is_first_instance)) => Ok(Self {
                handle,
                is_first_instance,
                effective_mutex_name: mutex_name.to_owned(),
            }),
            Err(err)
                if err.code() == ERROR_ACCESS_DENIED.to_hresult()
                    && mutex_name.starts_with(r"Global\") =>
            {
                let local_name = format!(r"Local\{}", &mutex_name[r"Global\".len()..]);
                let (handle, is_first_instance) =
                    create_mutex_raw(&local_name).map_err(|e| PlatformError::Win32 {
                        context: "CreateMutexW(Local fallback)",
                        source: e,
                    })?;
                Ok(Self {
                    handle,
                    is_first_instance,
                    effective_mutex_name: local_name,
                })
            }
            Err(err) => Err(PlatformError::Win32 {
                context: "CreateMutexW",
                source: err,
            }),
        }
    }

    /// Returns `true` when this process created the mutex (`GetLastError() != ERROR_ALREADY_EXISTS`).
    pub fn is_first_instance(&self) -> bool {
        self.is_first_instance
    }

    /// Returns the actual mutex name acquired (`Global\...` or `Local\...`).
    pub fn effective_mutex_name(&self) -> &str {
        &self.effective_mutex_name
    }

    /// Returns the raw Win32 handle without transferring ownership.
    pub fn as_raw_handle(&self) -> HANDLE {
        self.handle.0
    }
}

fn create_mutex_raw(name: &str) -> Result<(OwnedHandle, bool), windows::core::Error> {
    let wide = to_wide_null(name).map_err(|_| {
        windows::core::Error::from(windows::Win32::Foundation::ERROR_INVALID_PARAMETER)
    })?;
    // SAFETY: `wide` is NUL-terminated UTF-16 and lives across `CreateMutexW`.
    let raw = unsafe { CreateMutexW(None, true, PCWSTR::from_raw(wide.as_ptr())) }?;
    // SAFETY: `GetLastError()` immediately inspects the status set by `CreateMutexW` on this thread.
    let last_err = unsafe { GetLastError() };
    let is_first = last_err != ERROR_ALREADY_EXISTS;
    Ok((OwnedHandle(raw), is_first))
}

/// Thread-safe bounded deduplicated FIFO queue routing startup handoffs until a UI receiver attaches.
pub struct StartupHandoffRouter {
    inner: Mutex<RouterInner>,
}

type HandoffReceiver = Arc<dyn Fn(Option<&str>) -> bool + Send + Sync>;

struct RouterInner {
    capacity: usize,
    pending: VecDeque<String>,
    pending_set: HashSet<String>,
    receiver: Option<HandoffReceiver>,
}

impl StartupHandoffRouter {
    /// Creates a bounded router with `capacity` (must be `>= 1`).
    pub fn new(capacity: usize) -> Result<Self, PlatformError> {
        if capacity == 0 {
            return Err(PlatformError::InvalidArgument(
                "StartupHandoffRouter capacity must be > 0".to_owned(),
            ));
        }
        Ok(Self {
            inner: Mutex::new(RouterInner {
                capacity,
                pending: VecDeque::new(),
                pending_set: HashSet::new(),
                receiver: None,
            }),
        })
    }

    /// Returns the number of queued, unattached handoffs.
    pub fn pending_count(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pending
            .len()
    }

    /// Accepts a navigation handoff, queuing while unattached (deduplicated up to `capacity`)
    /// or forwarding directly to the attached receiver.
    pub fn try_accept(&self, address: Option<&str>) -> bool {
        let normalized = match address {
            Some(s) if !s.trim().is_empty() => s.to_owned(),
            _ => String::new(),
        };

        let active_receiver = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(ref receiver) = guard.receiver {
                Arc::clone(receiver)
            } else {
                if guard.pending_set.contains(&normalized) {
                    return true;
                }
                if guard.pending.len() >= guard.capacity {
                    return false;
                }
                guard.pending.push_back(normalized.clone());
                guard.pending_set.insert(normalized);
                return true;
            }
        };

        deliver_to_receiver(&active_receiver, &normalized)
    }

    /// Attaches a receiver and drains all queued handoffs in FIFO order.
    /// Returns `false` if a receiver was already attached.
    pub fn attach<F>(&self, new_receiver: F) -> bool
    where
        F: Fn(Option<&str>) -> bool + Send + Sync + 'static,
    {
        let receiver: HandoffReceiver = Arc::new(new_receiver);
        let queued: VecDeque<String> = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if guard.receiver.is_some() {
                return false;
            }
            let drained = std::mem::take(&mut guard.pending);
            guard.pending_set.clear();
            guard.receiver = Some(Arc::clone(&receiver));
            drained
        };

        for address in queued {
            let _ = deliver_to_receiver(&receiver, &address);
        }
        true
    }
}

impl Default for StartupHandoffRouter {
    fn default() -> Self {
        Self::new(STARTUP_QUEUE_CAPACITY).expect("STARTUP_QUEUE_CAPACITY > 0")
    }
}

fn deliver_to_receiver(receiver: &HandoffReceiver, address: &str) -> bool {
    let arg = if address.is_empty() {
        None
    } else {
        Some(address)
    };
    panic::catch_unwind(AssertUnwindSafe(|| receiver(arg))).unwrap_or(false)
}

/// Named-pipe server (`\\.\pipe\{pipe_name}`) protected by a current-user-only DACL.
pub struct SingleInstancePipeServer {
    shutdown_event: Arc<OwnedHandle>,
    worker: Option<JoinHandle<()>>,
}

impl SingleInstancePipeServer {
    /// Starts listening on `\\.\pipe\{pipe_name}` using a current-user-only DACL security descriptor.
    pub fn start<F>(pipe_name: &str, on_navigation: F) -> Result<Self, PlatformError>
    where
        F: Fn(Option<&str>) -> bool + Send + Sync + 'static,
    {
        if pipe_name.trim().is_empty() {
            return Err(PlatformError::InvalidArgument(
                "pipe_name must not be empty or whitespace".to_owned(),
            ));
        }

        let full_pipe_path = format!(r"\\.\pipe\{pipe_name}");
        let pipe_wide = to_wide_null(&full_pipe_path)?;
        let user_sid = current_user_sid_string()?;
        let sddl = format!("D:(A;;GA;;;{user_sid})");
        let sddl_wide = to_wide_null(&sddl)?;

        // SAFETY: `CreateEventW` creates an unnamed manual-reset event initialized to nonsignaled.
        let shutdown_raw =
            unsafe { CreateEventW(None, true, false, None) }.map_err(|e| PlatformError::Win32 {
                context: "CreateEventW(shutdown)",
                source: e,
            })?;
        let shutdown_event = Arc::new(OwnedHandle(shutdown_raw));
        let shutdown_worker = Arc::clone(&shutdown_event);

        let callback: HandoffReceiver = Arc::new(on_navigation);
        let worker = thread::Builder::new()
            .name("misha-ipc-pipe-server".to_owned())
            .spawn(move || {
                run_pipe_server_loop(&pipe_wide, &sddl_wide, shutdown_worker.0, &callback);
            })
            .map_err(|e| PlatformError::Io {
                context: "spawn pipe server thread",
                source: e,
            })?;

        Ok(Self {
            shutdown_event,
            worker: Some(worker),
        })
    }
}

impl Drop for SingleInstancePipeServer {
    fn drop(&mut self) {
        // SAFETY: `self.shutdown_event.0` is a valid manual-reset event handle.
        let _ = unsafe { SetEvent(self.shutdown_event.0) };
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn run_pipe_server_loop(
    pipe_wide: &[u16],
    sddl_wide: &[u16],
    shutdown_event: HANDLE,
    on_navigation: &HandoffReceiver,
) {
    let Ok(io_event_raw) = (unsafe { CreateEventW(None, true, false, None) }) else {
        return;
    };
    let io_event = OwnedHandle(io_event_raw);

    let Ok(sd) = SecurityDescriptorGuard::from_sddl(sddl_wide) else {
        return;
    };

    loop {
        if is_signaled(shutdown_event) {
            return;
        }

        let sa = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.0.0,
            bInheritHandle: false.into(),
        };

        // SAFETY: `pipe_wide` is NUL-terminated UTF-16 and `sa.lpSecurityDescriptor` is valid for this call.
        let pipe_raw = unsafe {
            CreateNamedPipeW(
                PCWSTR::from_raw(pipe_wide.as_ptr()),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                1024,
                (MAXIMUM_IPC_REQUEST_BYTES + 64) as u32,
                0,
                Some(&sa),
            )
        };
        if pipe_raw.is_invalid() {
            if sleep_or_shutdown(shutdown_event, 120) {
                return;
            }
            continue;
        }
        let pipe = OwnedHandle(pipe_raw);

        match connect_named_pipe_overlapped(pipe.0, io_event.0, shutdown_event) {
            WaitOutcome::Ready => {}
            WaitOutcome::Shutdown => return,
            WaitOutcome::Failed => {
                if sleep_or_shutdown(shutdown_event, 50) {
                    return;
                }
                continue;
            }
        }

        let deadline = Instant::now() + REQUEST_TIMEOUT;
        let request = read_pipe_message(pipe.0, io_event.0, Some(shutdown_event), deadline);
        let mut accepted = false;
        if let Some(ref msg) = request
            && (msg.is_empty() || misha_policy::resolve_address(msg).error.is_none())
        {
            accepted = deliver_to_receiver(on_navigation, msg);
        }

        let ack = [if accepted { 1u8 } else { 0u8 }];
        if write_all_overlapped(pipe.0, &ack, io_event.0, Some(shutdown_event), deadline) {
            // SAFETY: `pipe.0` is an open connected named pipe handle.
            let _ = unsafe { FlushFileBuffers(pipe.0) };
        }
        // SAFETY: `pipe.0` is an open server-side named pipe handle.
        let _ = unsafe { DisconnectNamedPipe(pipe.0) };
    }
}

/// Sends a startup navigation address to a running instance over `\\.\pipe\{pipe_name}`.
///
/// Uses the exact 4-byte LE `i32` length prefix (`0..=16_384`), strict UTF-8 payload,
/// 2-second per-request timeout, 100ms client retry loop, and 1-byte ack (`1` = accepted, `0` = rejected).
pub fn try_send_navigation_to_pipe(
    pipe_name: &str,
    startup_address: Option<&str>,
    timeout: Duration,
) -> Result<bool, PlatformError> {
    if pipe_name.trim().is_empty() {
        return Err(PlatformError::InvalidArgument(
            "pipe_name must not be empty or whitespace".to_owned(),
        ));
    }
    if timeout.is_zero() {
        return Ok(false);
    }

    let normalized = match startup_address {
        Some(s) if !s.trim().is_empty() => s,
        _ => "",
    };
    let payload = normalized.as_bytes();
    if payload.len() > MAXIMUM_IPC_REQUEST_BYTES {
        return Ok(false);
    }

    let full_pipe_path = format!(r"\\.\pipe\{pipe_name}");
    let pipe_wide = to_wide_null(&full_pipe_path)?;
    let io_event_raw =
        // SAFETY: Creates an unnamed manual-reset event for overlapped client I/O.
        unsafe { CreateEventW(None, true, false, None) }.map_err(|e| PlatformError::Win32 {
            context: "CreateEventW(client)",
            source: e,
        })?;
    let io_event = OwnedHandle(io_event_raw);

    let overall_deadline = Instant::now() + timeout;

    while Instant::now() < overall_deadline {
        let remaining = overall_deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }

        // SAFETY: `pipe_wide` is NUL-terminated UTF-16.
        let opened = unsafe {
            CreateFileW(
                PCWSTR::from_raw(pipe_wide.as_ptr()),
                (FILE_GENERIC_READ | FILE_GENERIC_WRITE).0,
                FILE_SHARE_NONE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                None,
            )
        };

        let pipe = match opened {
            Ok(raw) => OwnedHandle(raw),
            Err(err) => {
                let code = err.code();
                if code == ERROR_PIPE_BUSY.to_hresult() {
                    let wait_ms = remaining
                        .as_millis()
                        .min(u128::from(PIPE_CONNECT_WAIT_MS))
                        .max(1) as u32;
                    // SAFETY: `pipe_wide` is NUL-terminated UTF-16.
                    let _ =
                        unsafe { WaitNamedPipeW(PCWSTR::from_raw(pipe_wide.as_ptr()), wait_ms) };
                    continue;
                }
                if code == ERROR_FILE_NOT_FOUND.to_hresult()
                    || code == ERROR_ACCESS_DENIED.to_hresult()
                {
                    let sleep_for = CLIENT_RETRY_DELAY.min(remaining);
                    if !sleep_for.is_zero() {
                        thread::sleep(sleep_for);
                    }
                    continue;
                }
                let sleep_for = CLIENT_RETRY_DELAY.min(remaining);
                if !sleep_for.is_zero() {
                    thread::sleep(sleep_for);
                }
                continue;
            }
        };

        let request_deadline = overall_deadline.min(Instant::now() + REQUEST_TIMEOUT);
        let len_bytes = (payload.len() as i32).to_le_bytes();
        let mut frame = Vec::with_capacity(4 + payload.len());
        frame.extend_from_slice(&len_bytes);
        frame.extend_from_slice(payload);

        if write_all_overlapped(pipe.0, &frame, io_event.0, None, request_deadline) {
            let mut ack = [0u8; 1];
            if read_exact_overlapped(pipe.0, &mut ack, io_event.0, None, request_deadline) {
                return Ok(ack[0] == 1);
            }
        }

        let remaining_after = overall_deadline.saturating_duration_since(Instant::now());
        if remaining_after.is_zero() {
            break;
        }
        thread::sleep(CLIENT_RETRY_DELAY.min(remaining_after));
    }

    Ok(false)
}

enum WaitOutcome {
    Ready,
    Shutdown,
    Failed,
}

fn connect_named_pipe_overlapped(
    pipe: HANDLE,
    io_event: HANDLE,
    shutdown_event: HANDLE,
) -> WaitOutcome {
    // SAFETY: `io_event` is a valid event handle.
    let _ = unsafe { ResetEvent(io_event) };
    let mut overlapped = OVERLAPPED {
        hEvent: io_event,
        ..Default::default()
    };

    // SAFETY: `pipe` is a valid overlapped pipe handle and `overlapped` stays pinned on stack until completion/cancel.
    match unsafe { ConnectNamedPipe(pipe, Some(&mut overlapped)) } {
        Ok(()) => WaitOutcome::Ready,
        Err(err) => {
            let code = err.code();
            if code == ERROR_PIPE_CONNECTED.to_hresult() {
                WaitOutcome::Ready
            } else if code == ERROR_IO_PENDING.to_hresult() {
                let handles = [io_event, shutdown_event];
                // SAFETY: Both handles are valid waitable event handles.
                let wait = unsafe { WaitForMultipleObjects(&handles, false, INFINITE_WAIT) };
                if wait == WAIT_OBJECT_0 {
                    let mut transferred = 0u32;
                    // SAFETY: `overlapped` completed via `io_event`.
                    if unsafe { GetOverlappedResult(pipe, &overlapped, &mut transferred, false) }
                        .is_ok()
                    {
                        WaitOutcome::Ready
                    } else {
                        WaitOutcome::Failed
                    }
                } else {
                    // SAFETY: Cancelling pending `ConnectNamedPipe` before `overlapped` leaves stack frame.
                    let _ = unsafe { CancelIoEx(pipe, Some(&overlapped)) };
                    let mut transferred = 0u32;
                    let _ =
                        unsafe { GetOverlappedResult(pipe, &overlapped, &mut transferred, true) };
                    if wait.0 == WAIT_OBJECT_0.0 + 1 {
                        WaitOutcome::Shutdown
                    } else {
                        WaitOutcome::Failed
                    }
                }
            } else {
                WaitOutcome::Failed
            }
        }
    }
}

fn read_pipe_message(
    pipe: HANDLE,
    io_event: HANDLE,
    shutdown_event: Option<HANDLE>,
    deadline: Instant,
) -> Option<String> {
    let mut len_buf = [0u8; 4];
    if !read_exact_overlapped(pipe, &mut len_buf, io_event, shutdown_event, deadline) {
        return None;
    }

    let length = i32::from_le_bytes(len_buf);
    if length < 0 || (length as usize) > MAXIMUM_IPC_REQUEST_BYTES {
        return None;
    }
    if length == 0 {
        return Some(String::new());
    }

    let mut payload = vec![0u8; length as usize];
    if !read_exact_overlapped(pipe, &mut payload, io_event, shutdown_event, deadline) {
        return None;
    }

    String::from_utf8(payload).ok()
}

fn read_exact_overlapped(
    handle: HANDLE,
    buf: &mut [u8],
    io_event: HANDLE,
    shutdown_event: Option<HANDLE>,
    deadline: Instant,
) -> bool {
    let mut offset = 0usize;
    while offset < buf.len() {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return false;
        }
        // SAFETY: `io_event` is a valid event handle.
        let _ = unsafe { ResetEvent(io_event) };
        let mut overlapped = OVERLAPPED {
            hEvent: io_event,
            ..Default::default()
        };
        let mut read_now = 0u32;

        // SAFETY: `buf[offset..]` and `overlapped` remain live for the duration of the operation/cancellation.
        let res = unsafe {
            ReadFile(
                handle,
                Some(&mut buf[offset..]),
                Some(&mut read_now),
                Some(&mut overlapped),
            )
        };
        match res {
            Ok(()) => {
                if read_now == 0 {
                    return false;
                }
                offset += read_now as usize;
            }
            Err(err) if err.code() == ERROR_IO_PENDING.to_hresult() => {
                if !wait_overlapped_io(handle, &overlapped, io_event, shutdown_event, remaining) {
                    return false;
                }
                let mut transferred = 0u32;
                // SAFETY: `overlapped` signaled completion.
                if unsafe { GetOverlappedResult(handle, &overlapped, &mut transferred, false) }
                    .is_err()
                    || transferred == 0
                {
                    return false;
                }
                offset += transferred as usize;
            }
            Err(err) if err.code() == ERROR_BROKEN_PIPE.to_hresult() => return false,
            Err(_) => return false,
        }
    }
    true
}

fn write_all_overlapped(
    handle: HANDLE,
    buf: &[u8],
    io_event: HANDLE,
    shutdown_event: Option<HANDLE>,
    deadline: Instant,
) -> bool {
    let mut offset = 0usize;
    while offset < buf.len() {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return false;
        }
        // SAFETY: `io_event` is a valid event handle.
        let _ = unsafe { ResetEvent(io_event) };
        let mut overlapped = OVERLAPPED {
            hEvent: io_event,
            ..Default::default()
        };
        let mut written_now = 0u32;

        // SAFETY: `buf[offset..]` and `overlapped` remain live for the duration of the operation/cancellation.
        let res = unsafe {
            WriteFile(
                handle,
                Some(&buf[offset..]),
                Some(&mut written_now),
                Some(&mut overlapped),
            )
        };
        match res {
            Ok(()) => {
                if written_now == 0 {
                    return false;
                }
                offset += written_now as usize;
            }
            Err(err) if err.code() == ERROR_IO_PENDING.to_hresult() => {
                if !wait_overlapped_io(handle, &overlapped, io_event, shutdown_event, remaining) {
                    return false;
                }
                let mut transferred = 0u32;
                // SAFETY: `overlapped` signaled completion.
                if unsafe { GetOverlappedResult(handle, &overlapped, &mut transferred, false) }
                    .is_err()
                    || transferred == 0
                {
                    return false;
                }
                offset += transferred as usize;
            }
            Err(_) => return false,
        }
    }
    true
}

fn wait_overlapped_io(
    handle: HANDLE,
    overlapped: &OVERLAPPED,
    io_event: HANDLE,
    shutdown_event: Option<HANDLE>,
    remaining: Duration,
) -> bool {
    let wait_ms = remaining.as_millis().min(u128::from(u32::MAX - 1)) as u32;
    let ready = match shutdown_event {
        Some(shutdown) => {
            let handles = [io_event, shutdown];
            // SAFETY: Both event handles are valid.
            unsafe { WaitForMultipleObjects(&handles, false, wait_ms) == WAIT_OBJECT_0 }
        }
        None => {
            // SAFETY: `io_event` is a valid event handle.
            unsafe { WaitForSingleObject(io_event, wait_ms) == WAIT_OBJECT_0 }
        }
    };
    if !ready {
        // SAFETY: Cancel pending I/O and synchronize before `overlapped` is dropped.
        let _ = unsafe { CancelIoEx(handle, Some(overlapped)) };
        let mut transferred = 0u32;
        let _ = unsafe { GetOverlappedResult(handle, overlapped, &mut transferred, true) };
    }
    ready
}

fn is_signaled(event: HANDLE) -> bool {
    // SAFETY: `event` is a valid waitable event handle.
    unsafe { WaitForSingleObject(event, 0) == WAIT_OBJECT_0 }
}

fn sleep_or_shutdown(shutdown_event: HANDLE, ms: u32) -> bool {
    // SAFETY: `shutdown_event` is a valid waitable event handle.
    unsafe { WaitForSingleObject(shutdown_event, ms) == WAIT_OBJECT_0 }
}

fn current_user_sid_string() -> Result<String, PlatformError> {
    let mut token_raw = HANDLE::default();
    // SAFETY: `GetCurrentProcess()` returns a valid pseudo-handle and `token_raw` is valid out-ptr.
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token_raw) }.map_err(|e| {
        PlatformError::Win32 {
            context: "OpenProcessToken",
            source: e,
        }
    })?;
    let token = OwnedHandle(token_raw);

    let mut required_bytes = 0u32;
    // SAFETY: Initial size query for `TokenUser`.
    let first = unsafe { GetTokenInformation(token.0, TokenUser, None, 0, &mut required_bytes) };
    if let Err(err) = first
        && err.code() != ERROR_INSUFFICIENT_BUFFER.to_hresult()
    {
        return Err(PlatformError::Win32 {
            context: "GetTokenInformation(size)",
            source: err,
        });
    }

    let mut buffer = vec![0u8; required_bytes as usize];
    // SAFETY: `buffer` has `required_bytes` capacity.
    unsafe {
        GetTokenInformation(
            token.0,
            TokenUser,
            Some(buffer.as_mut_ptr().cast::<c_void>()),
            required_bytes,
            &mut required_bytes,
        )
    }
    .map_err(|e| PlatformError::Win32 {
        context: "GetTokenInformation(TokenUser)",
        source: e,
    })?;

    if buffer.len() < size_of::<TOKEN_USER>() {
        return Err(PlatformError::InvalidArgument(
            "TokenUser buffer too small".to_owned(),
        ));
    }

    // SAFETY: `buffer` contains a valid `TOKEN_USER` structure populated by `GetTokenInformation`.
    let token_user = unsafe { ptr::read_unaligned(buffer.as_ptr().cast::<TOKEN_USER>()) };
    let mut sid_pwstr = PWSTR::null();
    // SAFETY: `token_user.User.Sid` points inside `buffer` which lives through `ConvertSidToStringSidW`.
    unsafe { ConvertSidToStringSidW(token_user.User.Sid, &mut sid_pwstr) }.map_err(|e| {
        PlatformError::Win32 {
            context: "ConvertSidToStringSidW",
            source: e,
        }
    })?;
    let _sid_guard = LocalAllocGuard(sid_pwstr.0.cast::<c_void>());

    // SAFETY: `sid_pwstr` is a NUL-terminated UTF-16 string allocated by `ConvertSidToStringSidW`.
    let sid_string = unsafe { sid_pwstr.to_string() }.map_err(|_| {
        PlatformError::InvalidArgument("ConvertSidToStringSidW produced invalid UTF-16".to_owned())
    })?;
    Ok(sid_string)
}

fn to_wide_null(s: &str) -> Result<Vec<u16>, PlatformError> {
    if s.contains('\0') {
        return Err(PlatformError::InvalidArgument(
            "Win32 string contains interior NUL".to_owned(),
        ));
    }
    let mut wide: Vec<u16> = s.encode_utf16().collect();
    wide.push(0);
    Ok(wide)
}

struct OwnedHandle(HANDLE);

// SAFETY: Win32 kernel handles (mutexes, pipes, events, process tokens) can be waited on,
// signaled, and closed safely across threads; `OwnedHandle` is only used with kernel handles
// (`CreateEventW`, `CreateMutexW`, `CreateNamedPipeW`, `CreateFileW`, `OpenProcessToken`).
unsafe impl Send for OwnedHandle {}
// SAFETY: Shared kernel handles (`Arc<OwnedHandle>` for the manual-reset shutdown event)
// support concurrent `SetEvent` / `WaitForSingleObject` / `WaitForMultipleObjects` calls.
unsafe impl Sync for OwnedHandle {}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() && !self.0.0.is_null() {
            // SAFETY: `self.0` is an owned Win32 handle.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }
}

struct LocalAllocGuard(*mut c_void);

impl Drop for LocalAllocGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` was allocated by `LocalAlloc` (`ConvertSidToStringSidW` / SDDL).
            let _ = unsafe { LocalFree(Some(HLOCAL(self.0))) };
        }
    }
}

struct SecurityDescriptorGuard(PSECURITY_DESCRIPTOR);

impl SecurityDescriptorGuard {
    fn from_sddl(sddl_wide: &[u16]) -> Result<Self, PlatformError> {
        let mut sd = PSECURITY_DESCRIPTOR::default();
        // SAFETY: `sddl_wide` is NUL-terminated UTF-16.
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                PCWSTR::from_raw(sddl_wide.as_ptr()),
                SDDL_REVISION_1,
                &mut sd,
                None,
            )
        }
        .map_err(|e| PlatformError::Win32 {
            context: "ConvertStringSecurityDescriptorToSecurityDescriptorW",
            source: e,
        })?;
        Ok(Self(sd))
    }
}

impl Drop for SecurityDescriptorGuard {
    fn drop(&mut self) {
        if !self.0.0.is_null() {
            // SAFETY: `self.0.0` was allocated by `ConvertStringSecurityDescriptorToSecurityDescriptorW`.
            let _ = unsafe { LocalFree(Some(HLOCAL(self.0.0))) };
        }
    }
}
