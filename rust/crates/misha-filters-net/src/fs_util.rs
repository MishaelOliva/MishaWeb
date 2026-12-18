//! Atomic temporary-file + rename persistence helpers.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static TEMP_NONCE: AtomicU64 = AtomicU64::new(0);

/// Atomically writes `bytes` to `target_path` using a unique sibling `.tmp` file,
/// `sync_all`, and `rename`, cleaning up the temp file on failure.
pub(crate) fn atomic_write_bytes(target_path: &Path, bytes: &[u8]) -> Result<(), std::io::Error> {
    if let Some(parent) = target_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0u128, |d| d.as_nanos());
    let seq = TEMP_NONCE.fetch_add(1, Ordering::Relaxed);
    let base_name = target_path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("misha-filter-tmp");
    let temp_name = format!("{base_name}.{}.{nanos}.{seq}.tmp", std::process::id());
    let temp_path = target_path.with_file_name(temp_name);

    let write_result = (|| -> Result<(), std::io::Error> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(err) = write_result {
        let _ = fs::remove_file(&temp_path);
        return Err(err);
    }

    if let Err(err) = fs::rename(&temp_path, target_path) {
        let _ = fs::remove_file(&temp_path);
        return Err(err);
    }

    Ok(())
}
