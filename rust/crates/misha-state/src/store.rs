//! FNV-1a fingerprinting, 16 MiB progressive shedding, atomic persistence, and background actor.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::SystemTime;

use jiff::Timestamp;
use serde::Serialize;
use thiserror::Error;

use crate::normalize::{MAXIMUM_SETTINGS_BYTES, normalize_for_persistence};
use crate::schema::{BrowserState, CSharpJsonFormatter};

const DIAGNOSTICS_MAX_BYTES: u64 = 524_288;
static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);
static LOG_SYNC: Mutex<()> = Mutex::new(());

/// Errors returned by [`BrowserStateStore`] and serialization helpers.
#[derive(Debug, Error)]
pub enum StateError {
    #[error("settings folder path cannot be empty")]
    EmptyAppFolder,
    #[error("normalized settings exceed the {0}-byte persistence limit")]
    PersistenceLimitExceeded(usize),
    #[error("JSON serialization failed: {0}")]
    Json(#[from] serde_json::Error),
    #[error("I/O failure: {0}")]
    Io(#[from] std::io::Error),
    #[error("background persistence worker is no longer running")]
    WorkerStopped,
}

/// Computes the 64-bit FNV-1a + 8-byte chunk fingerprint matching C# `BrowserStateStore.ComputeFingerprint`.
pub fn compute_fingerprint(value: &[u8]) -> u64 {
    const OFFSET_BASIS: u64 = 14_695_981_039_346_656_037;
    const PRIME: u64 = 1_099_511_628_211;

    let mut fingerprint = OFFSET_BASIS ^ (value.len() as u64);
    let (chunks, remainder) = value.as_chunks::<8>();
    for chunk in chunks {
        let word = u64::from_le_bytes(*chunk);
        fingerprint ^= word;
        fingerprint = fingerprint.wrapping_mul(PRIME);
        fingerprint ^= fingerprint >> 33;
    }

    for &byte in remainder {
        fingerprint ^= u64::from(byte);
        fingerprint = fingerprint.wrapping_mul(PRIME);
    }

    fingerprint
}

/// Serializes `state` into UTF-8 JSON bytes matching C# `BrowserStateJsonContext`.
pub fn serialize_state_to_bytes(state: &BrowserState) -> Result<Vec<u8>, StateError> {
    let mut buf = Vec::with_capacity(4096);
    let mut serializer = serde_json::Serializer::with_formatter(&mut buf, CSharpJsonFormatter);
    state.serialize(&mut serializer)?;
    Ok(buf)
}

/// Serializes `state` within the 16 MiB limit, progressively shedding the oldest half of
/// `History -> DismissedSuggestionUrls -> SuggestionUsage -> RecentlyClosed -> RecentDownloads -> Bookmarks -> NamedSessions`.
pub fn serialize_within_limit(state: &mut BrowserState) -> Result<Vec<u8>, StateError> {
    let mut serialized = serialize_state_to_bytes(state)?;
    while serialized.len() > MAXIMUM_SETTINGS_BYTES {
        let shed = remove_oldest_half(&mut state.history)
            || remove_oldest_half(&mut state.dismissed_suggestion_urls)
            || remove_oldest_half(&mut state.suggestion_usage)
            || remove_oldest_half(&mut state.recently_closed)
            || remove_oldest_half(&mut state.recent_downloads)
            || remove_oldest_half(&mut state.bookmarks)
            || remove_oldest_half(&mut state.named_sessions);
        if !shed {
            return Err(StateError::PersistenceLimitExceeded(MAXIMUM_SETTINGS_BYTES));
        }
        serialized = serialize_state_to_bytes(state)?;
    }
    Ok(serialized)
}

fn remove_oldest_half<T>(items: &mut Vec<T>) -> bool {
    if items.is_empty() {
        return false;
    }
    let remove_count = (items.len() / 2).max(1);
    items.truncate(items.len() - remove_count);
    true
}

#[derive(Debug, Default)]
struct PersistedTracker {
    has_fingerprint: bool,
    fingerprint: u64,
    serialized_len: usize,
    file_len: u64,
    modified: Option<SystemTime>,
}

impl PersistedTracker {
    fn is_unchanged(&self, settings_path: &Path, serialized_len: usize, fingerprint: u64) -> bool {
        if !self.has_fingerprint
            || serialized_len != self.serialized_len
            || fingerprint != self.fingerprint
        {
            return false;
        }
        let Ok(meta) = fs::metadata(settings_path) else {
            return false;
        };
        meta.is_file()
            && meta.len() == self.file_len
            && self.modified.is_some()
            && meta.modified().ok() == self.modified
    }

    fn remember(
        &mut self,
        settings_path: &Path,
        serialized: &[u8],
        fingerprint: Option<u64>,
        loaded_meta: Option<&fs::Metadata>,
    ) {
        let owned_meta;
        let meta = match loaded_meta {
            Some(m) => m,
            None => match fs::metadata(settings_path) {
                Ok(m) => {
                    owned_meta = m;
                    &owned_meta
                }
                Err(_) => {
                    self.has_fingerprint = false;
                    return;
                }
            },
        };
        if !meta.is_file() {
            self.has_fingerprint = false;
            return;
        }
        self.fingerprint = fingerprint.unwrap_or_else(|| compute_fingerprint(serialized));
        self.serialized_len = serialized.len();
        self.file_len = meta.len();
        self.modified = meta.modified().ok();
        self.has_fingerprint = self.modified.is_some();
    }
}

enum ActorMsg {
    QueueSave(BrowserState),
    Save(BrowserState, mpsc::Sender<Result<(), StateError>>),
    Flush(mpsc::Sender<Result<(), StateError>>),
    Load(mpsc::Sender<BrowserState>),
    Shutdown,
}

struct StoreWorker {
    settings_path: PathBuf,
    backup_path: PathBuf,
    log_path: PathBuf,
    diagnostics_enabled: bool,
    before_background_write: Option<Arc<dyn Fn() + Send + Sync>>,
    tracker: PersistedTracker,
}

impl StoreWorker {
    fn run(mut self, rx: mpsc::Receiver<ActorMsg>) {
        while let Ok(msg) = rx.recv() {
            match msg {
                ActorMsg::QueueSave(state) => {
                    let mut pending = Some(state);
                    let mut deferred: Option<ActorMsg> = None;

                    while let Ok(next) = rx.try_recv() {
                        match next {
                            ActorMsg::QueueSave(newer) => {
                                pending = Some(newer);
                            }
                            other => {
                                deferred = Some(other);
                                break;
                            }
                        }
                    }

                    if let Some(ActorMsg::Save(sync_state, reply)) = deferred {
                        drop(pending);
                        let res = self.persist_state(sync_state);
                        if let Err(ref err) = res {
                            self.log_error("Could not save settings", err);
                        }
                        let _ = reply.send(res);
                        continue;
                    }

                    let bg_res = if let Some(state_to_write) = pending {
                        if let Some(ref hook) = self.before_background_write {
                            hook();
                        }
                        self.persist_state(state_to_write)
                    } else {
                        Ok(())
                    };

                    match deferred {
                        Some(ActorMsg::Flush(reply)) => {
                            if let Err(ref err) = bg_res {
                                self.log_error("Could not save settings in the background", err);
                            }
                            let _ = reply.send(bg_res);
                        }
                        Some(ActorMsg::Load(reply)) => {
                            if let Err(ref err) = bg_res {
                                self.log_error("Could not save settings in the background", err);
                            }
                            let loaded = self.load_state();
                            let _ = reply.send(loaded);
                        }
                        Some(ActorMsg::Shutdown) => {
                            if let Err(ref err) = bg_res {
                                self.log_error("Could not finish saving settings", err);
                            }
                            break;
                        }
                        Some(ActorMsg::QueueSave(_)) | Some(ActorMsg::Save(_, _)) => {
                            unreachable!("handled above")
                        }
                        None => {
                            if let Err(ref err) = bg_res {
                                self.log_error("Could not save settings in the background", err);
                            }
                        }
                    }
                }
                ActorMsg::Save(state, reply) => {
                    let res = self.persist_state(state);
                    if let Err(ref err) = res {
                        self.log_error("Could not save settings", err);
                    }
                    let _ = reply.send(res);
                }
                ActorMsg::Flush(reply) => {
                    let _ = reply.send(Ok(()));
                }
                ActorMsg::Load(reply) => {
                    let loaded = self.load_state();
                    let _ = reply.send(loaded);
                }
                ActorMsg::Shutdown => break,
            }
        }
    }

    fn load_state(&mut self) -> BrowserState {
        if let Some((primary, raw_bytes, meta)) = self.try_load_from(&self.settings_path) {
            self.tracker
                .remember(&self.settings_path, &raw_bytes, None, Some(&meta));
            return primary;
        }

        if let Some((backup, _, _)) = self.try_load_from(&self.backup_path) {
            self.restore_from_backup_to_primary(&backup);
            return backup;
        }

        BrowserState::default()
    }

    fn try_load_from(&self, path: &Path) -> Option<(BrowserState, Vec<u8>, fs::Metadata)> {
        let meta = fs::metadata(path).ok()?;
        if !meta.is_file() || meta.len() > MAXIMUM_SETTINGS_BYTES as u64 {
            return None;
        }

        let bytes = fs::read(path).ok()?;
        if bytes.len() > MAXIMUM_SETTINGS_BYTES {
            return None;
        }

        let mut state: BrowserState = serde_json::from_slice(&bytes).ok()?;
        normalize_for_persistence(&mut state);
        Some((state, bytes, meta))
    }

    fn restore_from_backup_to_primary(&mut self, backup: &BrowserState) {
        if let Ok(bytes) = serialize_state_to_bytes(backup)
            && write_file_atomically(&self.settings_path, &bytes).is_ok()
        {
            self.tracker
                .remember(&self.settings_path, &bytes, None, None);
        }
    }

    fn persist_state(&mut self, mut state: BrowserState) -> Result<(), StateError> {
        normalize_for_persistence(&mut state);
        let serialized = serialize_within_limit(&mut state)?;
        self.persist_serialized_bytes(&serialized)
    }

    fn persist_serialized_bytes(&mut self, serialized: &[u8]) -> Result<(), StateError> {
        let fingerprint = compute_fingerprint(serialized);
        if self
            .tracker
            .is_unchanged(&self.settings_path, serialized.len(), fingerprint)
        {
            return Ok(());
        }

        if let Some(folder) = self.settings_path.parent() {
            fs::create_dir_all(folder)?;
        }
        write_file_atomically(&self.settings_path, serialized)?;
        fs::copy(&self.settings_path, &self.backup_path)?;
        self.tracker
            .remember(&self.settings_path, serialized, Some(fingerprint), None);
        Ok(())
    }

    fn log_error(&self, operation: &str, err: &StateError) {
        if !self.diagnostics_enabled {
            return;
        }
        let _guard = LOG_SYNC.lock();
        let Some(folder) = self.log_path.parent() else {
            return;
        };
        if fs::create_dir_all(folder).is_err() {
            return;
        }
        if let Ok(meta) = fs::metadata(&self.log_path)
            && meta.len() > DIAGNOSTICS_MAX_BYTES
        {
            let mut old_name = self.log_path.as_os_str().to_os_string();
            old_name.push(".old");
            let _ = fs::rename(&self.log_path, PathBuf::from(old_name));
        }
        if let Ok(mut file) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.log_path)
        {
            let now = Timestamp::now();
            let _ = writeln!(file, "[{now}] {operation}\n{err}\n");
        }
    }
}

fn write_file_atomically(destination: &Path, bytes: &[u8]) -> Result<(), std::io::Error> {
    let pid = std::process::id();
    let seq = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut temp_os = destination.as_os_str().to_os_string();
    temp_os.push(format!(".{pid}.{seq}.tmp"));
    let temp_path = PathBuf::from(temp_os);

    let write_res = (|| -> Result<(), std::io::Error> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp_path, destination)?;
        Ok(())
    })();

    if write_res.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    write_res
}

/// Atomic, FNV-1a dirty-skipping `settings.json` + `.bak` store backed by a coalescing background thread.
pub struct BrowserStateStore {
    sender: Option<mpsc::Sender<ActorMsg>>,
    worker: Option<JoinHandle<()>>,
}

impl BrowserStateStore {
    /// Creates a store rooted at `app_folder` with diagnostics logging enabled.
    pub fn new(app_folder: impl Into<PathBuf>) -> Result<Self, StateError> {
        Self::with_diagnostics(app_folder, true)
    }

    /// Creates a store rooted at `app_folder` with configurable diagnostics logging.
    pub fn with_diagnostics(
        app_folder: impl Into<PathBuf>,
        diagnostics_enabled: bool,
    ) -> Result<Self, StateError> {
        Self::with_optional_hook(app_folder.into(), diagnostics_enabled, None)
    }

    /// Creates a store with a hook invoked on the background thread right before writing a queued snapshot.
    pub fn with_test_hook(
        app_folder: impl Into<PathBuf>,
        diagnostics_enabled: bool,
        before_background_write: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Self, StateError> {
        Self::with_optional_hook(
            app_folder.into(),
            diagnostics_enabled,
            Some(before_background_write),
        )
    }

    fn with_optional_hook(
        app_folder: PathBuf,
        diagnostics_enabled: bool,
        before_background_write: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Result<Self, StateError> {
        if app_folder.to_string_lossy().trim().is_empty() {
            return Err(StateError::EmptyAppFolder);
        }

        let settings_path = app_folder.join("settings.json");
        let backup_path = app_folder.join("settings.json.bak");
        let log_path = app_folder.join("diagnostics.log");

        let (tx, rx) = mpsc::channel();
        let worker_state = StoreWorker {
            settings_path,
            backup_path,
            log_path,
            diagnostics_enabled,
            before_background_write,
            tracker: PersistedTracker::default(),
        };

        let handle = thread::Builder::new()
            .name("misha-state-store".to_owned())
            .spawn(move || worker_state.run(rx))?;

        Ok(Self {
            sender: Some(tx),
            worker: Some(handle),
        })
    }

    /// Loads `settings.json`, falling back to `settings.json.bak` and restoring primary on recovery.
    pub fn load(&mut self) -> BrowserState {
        let Some(ref sender) = self.sender else {
            return BrowserState::default();
        };
        let (reply_tx, reply_rx) = mpsc::channel();
        if sender.send(ActorMsg::Load(reply_tx)).is_err() {
            return BrowserState::default();
        }
        reply_rx.recv().unwrap_or_default()
    }

    /// Synchronously normalizes, sheds if needed, and atomically persists `state`.
    ///
    /// Supersedes any not-yet-started queued saves and preserves FNV-1a dirty skip.
    pub fn save(&mut self, state: &BrowserState) -> Result<(), StateError> {
        let Some(ref sender) = self.sender else {
            return Err(StateError::WorkerStopped);
        };
        let (reply_tx, reply_rx) = mpsc::channel();
        sender
            .send(ActorMsg::Save(state.clone(), reply_tx))
            .map_err(|_| StateError::WorkerStopped)?;
        reply_rx.recv().map_err(|_| StateError::WorkerStopped)?
    }

    /// Enqueues `state` for background normalization, serialization, and atomic persistence.
    ///
    /// Returns immediately without blocking the caller thread; newer queued snapshots coalesce
    /// over older pending ones.
    pub fn queue_save(&self, state: BrowserState) -> Result<(), StateError> {
        let Some(ref sender) = self.sender else {
            return Err(StateError::WorkerStopped);
        };
        sender
            .send(ActorMsg::QueueSave(state))
            .map_err(|_| StateError::WorkerStopped)
    }

    /// Blocks until all previously queued saves have been processed by the background worker.
    pub fn flush(&self) -> Result<(), StateError> {
        let Some(ref sender) = self.sender else {
            return Err(StateError::WorkerStopped);
        };
        let (reply_tx, reply_rx) = mpsc::channel();
        sender
            .send(ActorMsg::Flush(reply_tx))
            .map_err(|_| StateError::WorkerStopped)?;
        reply_rx.recv().map_err(|_| StateError::WorkerStopped)?
    }
}

impl Drop for BrowserStateStore {
    fn drop(&mut self) {
        if let Some(sender) = self.sender.take() {
            let _ = sender.send(ActorMsg::Shutdown);
        }
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}
