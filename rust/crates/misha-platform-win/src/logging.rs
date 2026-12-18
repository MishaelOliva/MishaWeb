//! Thread-safe rotating crash/diagnostics log and emergency panic hook.

use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::panic::{self, AssertUnwindSafe, PanicHookInfo};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

/// Maximum size in bytes before rolling over to `<log>.1` (256 KiB).
pub const MAXIMUM_LOG_BYTES: u64 = 256 * 1024;

/// Thread-safe size-bounded log file supporting `.1` rollover (for `Logs\crash.log` and `diagnostics.log`).
#[derive(Debug)]
pub struct RotatingLog {
    path: PathBuf,
    max_bytes: u64,
    sync: Mutex<()>,
}

impl RotatingLog {
    /// Creates a rotating log with the default 256 KiB cap.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self::with_max_bytes(path, MAXIMUM_LOG_BYTES)
    }

    /// Creates a rotating log with an explicit byte cap (minimum 1 byte).
    pub fn with_max_bytes(path: impl Into<PathBuf>, max_bytes: u64) -> Self {
        Self {
            path: path.into(),
            max_bytes: max_bytes.max(1),
            sync: Mutex::new(()),
        }
    }

    /// Returns the primary log file path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Returns the `.1` rollover path (`<path>.1`).
    pub fn backup_path(&self) -> PathBuf {
        let mut os: OsString = self.path.as_os_str().to_os_string();
        os.push(".1");
        PathBuf::from(os)
    }

    /// Returns the configured rollover byte threshold.
    pub fn max_bytes(&self) -> u64 {
        self.max_bytes
    }

    /// Formats a timestamped entry and appends it to the log, rolling over to `.1` if needed.
    pub fn write_entry(&self, source: &str, detail: &str) -> std::io::Result<()> {
        let timestamp = format_utc_timestamp(SystemTime::now());
        let formatted = format!("[{timestamp}] {source}\n{detail}\n\n");
        self.append_raw(formatted.as_bytes())
    }

    /// Appends raw bytes to the log under the internal mutex, rolling over to `.1` when
    /// the existing non-empty file exceeds `max_bytes` (or would exceed `max_bytes` with `data`).
    pub fn append_raw(&self, data: &[u8]) -> std::io::Result<()> {
        let _guard = self.sync.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(parent) = self.path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }

        if let Ok(meta) = fs::metadata(&self.path) {
            let existing_len = meta.len();
            if existing_len > 0
                && (existing_len > self.max_bytes
                    || existing_len.saturating_add(data.len() as u64) > self.max_bytes)
            {
                let backup = self.backup_path();
                if fs::rename(&self.path, &backup).is_err() {
                    let _ = fs::remove_file(&backup);
                    fs::rename(&self.path, &backup)?;
                }
            }
        }

        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        file.write_all(data)?;
        file.flush()?;
        Ok(())
    }
}

static IN_EMERGENCY_FLUSH: AtomicBool = AtomicBool::new(false);

struct ResetFlag<'a>(&'a AtomicBool);

impl Drop for ResetFlag<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// Installs a global panic hook that logs a panic summary to `crash_log_path` (`Logs\crash.log`)
/// and executes `flush_fn()` inside `std::panic::catch_unwind` before chaining to the prior hook.
pub fn install_emergency_panic_hook<F>(crash_log_path: impl Into<PathBuf>, flush_fn: F)
where
    F: Fn() + Send + Sync + 'static,
{
    let log = Arc::new(RotatingLog::new(crash_log_path));
    let flush = Arc::new(flush_fn);
    let previous = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        if IN_EMERGENCY_FLUSH
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            // A panic occurred inside the emergency flush itself; let `catch_unwind` absorb it.
            return;
        }
        let _reset = ResetFlag(&IN_EMERGENCY_FLUSH);

        let summary = format_panic_summary(info);
        let _ = log.write_entry("panic", &summary);

        // Execute `flush` inside `catch_unwind` on a fresh thread so a panic inside
        // `flush` does not increment the current thread's `PANIC_COUNT` and abort.
        let flush_target = Arc::clone(&flush);
        if let Ok(handle) = std::thread::Builder::new()
            .name("misha-panic-flush".to_owned())
            .spawn(move || {
                let _ = panic::catch_unwind(AssertUnwindSafe(|| {
                    flush_target();
                }));
            })
        {
            let _ = handle.join();
        }

        previous(info);
    }));
}

/// Formats a concise human-readable panic summary from `PanicHookInfo`.
pub fn format_panic_summary(info: &PanicHookInfo<'_>) -> String {
    let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
        *s
    } else if let Some(s) = info.payload().downcast_ref::<String>() {
        s.as_str()
    } else {
        "non-string panic payload"
    };

    let thread_name = std::thread::current()
        .name()
        .unwrap_or("<unnamed>")
        .to_owned();

    match info.location() {
        Some(loc) => format!(
            "thread '{thread_name}' panicked at {}:{}:{}: {payload}",
            loc.file(),
            loc.line(),
            loc.column()
        ),
        None => format!("thread '{thread_name}' panicked: {payload}"),
    }
}

fn format_utc_timestamp(now: SystemTime) -> String {
    let dur = now.duration_since(UNIX_EPOCH).unwrap_or_default();
    let total_secs = dur.as_secs();
    let millis = dur.subsec_millis();

    let days = (total_secs / 86_400) as i64;
    let secs_of_day = total_secs % 86_400;
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

// Howard Hinnant's civil-from-days algorithm (days since 1970-01-01).
fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    (year, m as u32, d as u32)
}
