//! Filter list cache management, aggregate byte budgets, snapshot orchestration, and bounded rule loading.

use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use misha_adblock::{
    AdBlockEngine, COMPILED_SNAPSHOT_FILE_NAME, CompiledSnapshot, FilterListSourceDescriptor,
    FilterSourceCategory, compute_sources_fingerprint, default_filter_list_sources,
    preprocess_lines,
};

use crate::fetcher::{
    FilterFetchError, FilterFetchRequest, FilterFetchResponse, FilterFetcher,
    MAXIMUM_FILTER_REDIRECTS, validate_filter_url,
};
use crate::fs_util::atomic_write_bytes;
use crate::metadata::{
    HttpCacheValidators, read_http_cache_validators, validate_entity_tag,
    write_http_cache_validators,
};

/// Default TTL (`8 hours` = `28_800` seconds) before cached filter lists are refreshed.
pub const FILTER_CACHE_LIFETIME_SECS: u64 = 8 * 60 * 60;

/// Default TTL duration (`8 hours`) matching `AdBlockEngine.FilterCacheLifetime`.
pub const FILTER_CACHE_LIFETIME: Duration = Duration::from_secs(FILTER_CACHE_LIFETIME_SECS);

/// Maximum byte size allowed for a single cached or downloaded filter list (`16 MiB`).
pub const MAXIMUM_FILTER_LIST_BYTES: usize = 16 * 1024 * 1024;

/// Maximum aggregate byte size allowed across all cached filter lists (`48 MiB`).
pub const MAXIMUM_AGGREGATE_FILTER_BYTES: usize = 48 * 1024 * 1024;

/// Maximum total input lines read across all cached filter lists during compilation.
pub const MAXIMUM_INPUT_FILTER_LINES: usize = 500_000;

/// Maximum input lines accepted from a single filter list source during compilation.
pub const MAXIMUM_INPUT_LINES_PER_SOURCE: usize = 100_000;

/// Minimum line budget reserved per later filter source so early giant lists cannot starve later ones.
pub const MINIMUM_RESERVED_LINES_PER_LATER_SOURCE: usize = 5_000;

/// Maximum line length in UTF-16 code units accepted from a filter list file.
pub const MAXIMUM_FILTER_LINE_CHARACTERS: usize = 64 * 1024;

const SAMPLE_SNIFF_BYTES: usize = 16 * 1024;
const SAMPLE_SNIFF_MAX_LINES: usize = 64;

/// Per-source failure captured during [`FilterCacheManager::sync_and_build_engine`] while
/// preserving any last-known-good cached copy.
#[derive(Debug)]
pub struct SourceSyncFailure {
    pub file_name: String,
    pub url: String,
    pub error: FilterFetchError,
}

/// Result of loading an engine immediately from the local cache or baseline fallback rules.
#[derive(Debug)]
pub struct CachedEngineOutcome {
    pub engine: AdBlockEngine,
    pub loaded_from_snapshot: bool,
    pub cached_source_count: usize,
    pub fingerprint: u64,
}

/// Result of running [`FilterCacheManager::sync_and_build_engine`].
#[derive(Debug)]
pub struct SyncOutcome {
    pub engine: AdBlockEngine,
    pub loaded_from_snapshot: bool,
    pub fetched_sources: usize,
    pub not_modified_sources: usize,
    pub updated_sources: usize,
    pub failed_sources: Vec<SourceSyncFailure>,
    pub cached_source_count: usize,
    pub fingerprint: u64,
}

/// Orchestrates filter list freshness checks, conditional HTTP syncing via [`FilterFetcher`],
/// disk cache guardrails, and zero-copy `rkyv` (`compiled-rules-v2.rkyv`) snapshot persistence.
#[derive(Debug, Clone)]
pub struct FilterCacheManager {
    cache_dir: PathBuf,
    sources: Vec<FilterListSourceDescriptor>,
    cache_lifetime: Duration,
    max_list_bytes: usize,
    max_aggregate_bytes: usize,
    max_redirects: usize,
    strict_filter_syntax_check: bool,
}

/// Alias matching the dual naming convention for filter sync orchestration.
pub type FilterSyncOrchestrator = FilterCacheManager;

impl FilterCacheManager {
    /// Creates a cache manager using [`default_filter_list_sources(current_year)`].
    #[must_use]
    pub fn new(cache_dir: impl Into<PathBuf>, current_year: i32) -> Self {
        Self::with_sources(cache_dir, default_filter_list_sources(current_year))
    }

    /// Creates a cache manager over an explicit `sources` catalog.
    #[must_use]
    pub fn with_sources(
        cache_dir: impl Into<PathBuf>,
        sources: Vec<FilterListSourceDescriptor>,
    ) -> Self {
        Self {
            cache_dir: cache_dir.into(),
            sources,
            cache_lifetime: FILTER_CACHE_LIFETIME,
            max_list_bytes: MAXIMUM_FILTER_LIST_BYTES,
            max_aggregate_bytes: MAXIMUM_AGGREGATE_FILTER_BYTES,
            max_redirects: MAXIMUM_FILTER_REDIRECTS,
            strict_filter_syntax_check: false,
        }
    }

    /// Overrides the cache freshness TTL (defaults to [`FILTER_CACHE_LIFETIME`], 8 hours).
    #[must_use]
    pub const fn with_cache_lifetime(mut self, cache_lifetime: Duration) -> Self {
        self.cache_lifetime = cache_lifetime;
        self
    }

    /// Overrides the per-list and aggregate byte budgets (defaults to 16 MiB / 48 MiB).
    #[must_use]
    pub const fn with_byte_budgets(
        mut self,
        max_list_bytes: usize,
        max_aggregate_bytes: usize,
    ) -> Self {
        self.max_list_bytes = max_list_bytes;
        self.max_aggregate_bytes = max_aggregate_bytes;
        self
    }

    /// Enables or disables the 5-line syntax heuristic check ([`looks_like_filter_list`]) on
    /// downloaded payloads. HTML error pages and empty payloads are always rejected.
    #[must_use]
    pub const fn with_strict_filter_syntax_check(mut self, enabled: bool) -> Self {
        self.strict_filter_syntax_check = enabled;
        self
    }

    /// Returns the cache directory path.
    #[must_use]
    pub fn cache_dir(&self) -> &Path {
        &self.cache_dir
    }

    /// Returns the configured remote filter list sources.
    #[must_use]
    pub fn sources(&self) -> &[FilterListSourceDescriptor] {
        &self.sources
    }

    /// Returns all currently cached, size-bounded list files in configured source order.
    #[must_use]
    pub fn cached_sources(&self) -> Vec<(PathBuf, FilterSourceCategory)> {
        self.cached_sources_at(SystemTime::now())
    }

    /// Deterministic timestamp variant of [`Self::cached_sources`].
    #[must_use]
    pub fn cached_sources_at(&self, now: SystemTime) -> Vec<(PathBuf, FilterSourceCategory)> {
        self.sweep_abandoned_temp_files(now);
        let mut out = Vec::with_capacity(self.sources.len());
        let mut aggregate_bytes = 0usize;

        for source in &self.sources {
            let path = self.cache_dir.join(&source.file_name);
            let Some(len) = usable_file_len(&path, self.max_list_bytes) else {
                continue;
            };
            let Some(next_aggregate) = aggregate_bytes.checked_add(len) else {
                break;
            };
            if next_aggregate > self.max_aggregate_bytes {
                continue;
            }
            aggregate_bytes = next_aggregate;
            out.push((path, source.category));
        }

        out
    }

    /// Returns all configured sources whose cached file is missing, unreadable, invalid, or older
    /// than `cache_lifetime` relative to `now`.
    #[must_use]
    pub fn sources_needing_refresh(&self, now: SystemTime) -> Vec<&FilterListSourceDescriptor> {
        let mut stale = Vec::new();
        for source in &self.sources {
            let path = self.cache_dir.join(&source.file_name);
            if self.is_source_stale(&path, now) {
                stale.push(source);
            }
        }
        stale
    }

    fn is_source_stale(&self, path: &Path, now: SystemTime) -> bool {
        let Ok(meta) = fs::metadata(path) else {
            return true;
        };
        let Ok(len) = usize::try_from(meta.len()) else {
            return true;
        };
        if !meta.is_file() || len == 0 || len > self.max_list_bytes {
            return true;
        }
        let Ok(modified) = meta.modified() else {
            return true;
        };
        match now.duration_since(modified) {
            Ok(age) => age > self.cache_lifetime,
            // Future mtime (clock skew): treat as fresh unless explicitly invalidated.
            Err(_) => false,
        }
    }

    /// Removes abandoned `*.tmp` staging files older than `cache_lifetime`.
    pub fn sweep_abandoned_temp_files(&self, now: SystemTime) {
        let Ok(entries) = fs::read_dir(&self.cache_dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("tmp") {
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            let Ok(modified) = meta.modified() else {
                continue;
            };
            if now
                .duration_since(modified)
                .is_ok_and(|age| age > self.cache_lifetime)
            {
                let _ = fs::remove_file(path);
            }
        }
    }

    /// Immediately builds an [`AdBlockEngine`] from local cached files / `compiled-rules-v2.rkyv`,
    /// falling back to the built-in offline rules when no valid cache exists.
    ///
    /// Legacy `compiled-rules-v1.bin` files are explicitly ignored.
    #[must_use]
    pub fn load_cached_or_fallback(&self) -> AdBlockEngine {
        self.load_cached_or_fallback_outcome().engine
    }

    /// Same as [`Self::load_cached_or_fallback`], returning snapshot and fingerprint diagnostics.
    #[must_use]
    pub fn load_cached_or_fallback_outcome(&self) -> CachedEngineOutcome {
        let cached = self.cached_sources();
        if cached.is_empty() {
            return CachedEngineOutcome {
                engine: AdBlockEngine::new(),
                loaded_from_snapshot: false,
                cached_source_count: 0,
                fingerprint: 0,
            };
        }

        let (engine, loaded_from_snapshot, fingerprint) = self.compile_or_load_snapshot(&cached);
        CachedEngineOutcome {
            engine,
            loaded_from_snapshot,
            cached_source_count: cached.len(),
            fingerprint,
        }
    }

    /// Synchronizes stale or missing lists via `fetcher`, enforces HTTPS, per-list, and aggregate
    /// byte guardrails, persists `list-*.txt` + `.http-cache` atomically, and returns the updated
    /// [`AdBlockEngine`] (loading or updating `compiled-rules-v2.rkyv`).
    pub fn sync_and_build_engine(
        &self,
        fetcher: &dyn FilterFetcher,
    ) -> Result<SyncOutcome, FilterFetchError> {
        self.sync_and_build_engine_at(fetcher, SystemTime::now())
    }

    /// Deterministic timestamp variant of [`Self::sync_and_build_engine`] for testing TTL expiry.
    pub fn sync_and_build_engine_at(
        &self,
        fetcher: &dyn FilterFetcher,
        now: SystemTime,
    ) -> Result<SyncOutcome, FilterFetchError> {
        fs::create_dir_all(&self.cache_dir)?;
        self.sweep_abandoned_temp_files(now);

        let stale_sources: Vec<FilterListSourceDescriptor> = self
            .sources_needing_refresh(now)
            .into_iter()
            .cloned()
            .collect();

        let mut fetched_sources = 0usize;
        let mut not_modified_sources = 0usize;
        let mut updated_sources = 0usize;
        let mut failed_sources = Vec::new();

        for source in stale_sources {
            let filter_path = self.cache_dir.join(&source.file_name);
            if let Err(err) = validate_filter_url(&source.url) {
                failed_sources.push(SourceSyncFailure {
                    file_name: source.file_name,
                    url: source.url,
                    error: err,
                });
                continue;
            }

            let has_usable_cache = usable_file_len(&filter_path, self.max_list_bytes).is_some();
            let cached_validators = if has_usable_cache {
                read_http_cache_validators(&filter_path)
            } else {
                HttpCacheValidators::default()
            };

            let request = FilterFetchRequest {
                url: source.url.clone(),
                etag: cached_validators.etag.clone(),
                last_modified_unix: cached_validators.last_modified_unix,
                max_bytes: self.max_list_bytes,
                max_redirects: self.max_redirects,
            };

            match fetcher.fetch(&request) {
                Err(err) => {
                    failed_sources.push(SourceSyncFailure {
                        file_name: source.file_name,
                        url: source.url,
                        error: err,
                    });
                }
                Ok(FilterFetchResponse::NotModified) => {
                    if !usable_file_len(&filter_path, self.max_list_bytes).is_some() {
                        failed_sources.push(SourceSyncFailure {
                            file_name: source.file_name,
                            url: source.url,
                            error: FilterFetchError::InvalidPayload(
                                "304 Not Modified received without a usable cached copy",
                            ),
                        });
                        continue;
                    }
                    if let Err(err) = set_file_modified(&filter_path, now) {
                        failed_sources.push(SourceSyncFailure {
                            file_name: source.file_name,
                            url: source.url,
                            error: err.into(),
                        });
                        continue;
                    }
                    let _ = write_http_cache_validators(&filter_path, &cached_validators);
                    not_modified_sources += 1;
                }
                Ok(FilterFetchResponse::Modified {
                    bytes,
                    etag,
                    last_modified_unix,
                }) => {
                    match self.commit_modified_source(
                        &filter_path,
                        &bytes,
                        etag,
                        last_modified_unix,
                        now,
                    ) {
                        Ok(changed) => {
                            fetched_sources += 1;
                            if changed {
                                updated_sources += 1;
                            }
                        }
                        Err(err) => {
                            failed_sources.push(SourceSyncFailure {
                                file_name: source.file_name,
                                url: source.url,
                                error: err,
                            });
                        }
                    }
                }
            }
        }

        let cached = self.cached_sources_at(now);
        if cached.is_empty() {
            return Ok(SyncOutcome {
                engine: AdBlockEngine::new(),
                loaded_from_snapshot: false,
                fetched_sources,
                not_modified_sources,
                updated_sources,
                failed_sources,
                cached_source_count: 0,
                fingerprint: 0,
            });
        }

        let (engine, loaded_from_snapshot, fingerprint) = self.compile_or_load_snapshot(&cached);
        Ok(SyncOutcome {
            engine,
            loaded_from_snapshot,
            fetched_sources,
            not_modified_sources,
            updated_sources,
            failed_sources,
            cached_source_count: cached.len(),
            fingerprint,
        })
    }

    fn commit_modified_source(
        &self,
        filter_path: &Path,
        bytes: &[u8],
        etag: Option<String>,
        last_modified_unix: Option<i64>,
        now: SystemTime,
    ) -> Result<bool, FilterFetchError> {
        if bytes.is_empty() {
            return Err(FilterFetchError::InvalidPayload(
                "downloaded filter list is empty",
            ));
        }
        if bytes.len() > self.max_list_bytes {
            return Err(FilterFetchError::PayloadTooLarge {
                actual_bytes: bytes.len(),
                max_bytes: self.max_list_bytes,
            });
        }
        if contains_html_document_marker(bytes) {
            return Err(FilterFetchError::InvalidPayload(
                "downloaded content appears to be HTML rather than a filter list",
            ));
        }
        if self.strict_filter_syntax_check && !looks_like_filter_list(bytes) {
            return Err(FilterFetchError::InvalidPayload(
                "downloaded content did not look like a filter list",
            ));
        }

        let sanitized_etag = etag
            .as_deref()
            .and_then(|raw| validate_entity_tag(raw).ok().map(str::to_owned));
        let validators = HttpCacheValidators {
            etag: sanitized_etag,
            last_modified_unix,
        };

        if filter_path.is_file() && fs::read(filter_path).is_ok_and(|existing| existing == bytes) {
            set_file_modified(filter_path, now)?;
            let _ = write_http_cache_validators(filter_path, &validators);
            return Ok(false);
        }

        self.check_aggregate_budget(filter_path, bytes.len())?;
        atomic_write_bytes(filter_path, bytes)?;
        set_file_modified(filter_path, now)?;
        write_http_cache_validators(filter_path, &validators)?;
        Ok(true)
    }

    fn check_aggregate_budget(
        &self,
        target_path: &Path,
        candidate_len: usize,
    ) -> Result<(), FilterFetchError> {
        let mut total = candidate_len;
        if total > self.max_aggregate_bytes {
            return Err(FilterFetchError::AggregateBudgetExceeded {
                actual_bytes: total,
                max_bytes: self.max_aggregate_bytes,
            });
        }

        for source in &self.sources {
            let configured_path = self.cache_dir.join(&source.file_name);
            if paths_match_case_insensitive(&configured_path, target_path) {
                continue;
            }
            if let Some(len) = usable_file_len(&configured_path, self.max_list_bytes) {
                total = total.saturating_add(len);
                if total > self.max_aggregate_bytes {
                    return Err(FilterFetchError::AggregateBudgetExceeded {
                        actual_bytes: total,
                        max_bytes: self.max_aggregate_bytes,
                    });
                }
            }
        }

        Ok(())
    }

    fn compile_or_load_snapshot(
        &self,
        cached_sources: &[(PathBuf, FilterSourceCategory)],
    ) -> (AdBlockEngine, bool, u64) {
        let source_refs: Vec<(&Path, FilterSourceCategory)> = cached_sources
            .iter()
            .map(|(path, cat)| (path.as_path(), *cat))
            .collect();
        let fingerprint = compute_sources_fingerprint(&source_refs);

        if fingerprint != 0 {
            let snapshot_path = self.cache_dir.join(COMPILED_SNAPSHOT_FILE_NAME);
            if let Ok(snapshot) = CompiledSnapshot::open(&snapshot_path, Some(fingerprint)) {
                return (AdBlockEngine::from_snapshot(snapshot), true, fingerprint);
            }
        }

        let tagged_lines = read_bounded_tagged_lines(cached_sources);
        let engine = AdBlockEngine::with_fallback_and_tagged_lines(
            tagged_lines
                .iter()
                .map(|(line, category)| (line.as_str(), *category)),
        );

        if fingerprint != 0 {
            let _ = engine.save_snapshot_to_dir(&self.cache_dir, fingerprint);
        }

        (engine, false, fingerprint)
    }
}

/// Reads and preprocesses bounded filter lines from `sources` matching the C# engine's line
/// budgets (500k total, 100k per source, 5k reserved per later source, 64 KiB max line length).
#[must_use]
pub fn read_bounded_tagged_lines(
    sources: &[(PathBuf, FilterSourceCategory)],
) -> Vec<(String, FilterSourceCategory)> {
    let mut out = Vec::new();
    let mut remaining_lines = MAXIMUM_INPUT_FILTER_LINES;

    for (source_index, (path, category)) in sources.iter().enumerate() {
        if remaining_lines == 0 {
            break;
        }
        let Ok(raw_bytes) = fs::read(path) else {
            continue;
        };
        let later_sources = sources.len().saturating_sub(source_index + 1);
        let reserved_for_later = remaining_lines
            .min(later_sources.saturating_mul(MINIMUM_RESERVED_LINES_PER_LATER_SOURCE));
        let source_budget =
            MAXIMUM_INPUT_LINES_PER_SOURCE.min(remaining_lines.saturating_sub(reserved_for_later));
        if source_budget == 0 {
            continue;
        }

        let decoded = String::from_utf8_lossy(&raw_bytes);
        let text = decoded.strip_prefix('\u{FEFF}').unwrap_or(&decoded);
        let raw_lines: Vec<&str> = text.lines().collect();
        let mut accepted_from_source = 0usize;

        for line in preprocess_lines(raw_lines) {
            let trimmed = line.trim();
            if trimmed.is_empty()
                || trimmed.starts_with('!')
                || trimmed.starts_with('[')
                || trimmed.encode_utf16().count() > MAXIMUM_FILTER_LINE_CHARACTERS
            {
                continue;
            }
            if remaining_lines == 0 || accepted_from_source >= source_budget {
                break;
            }
            accepted_from_source += 1;
            remaining_lines -= 1;
            out.push((trimmed.to_owned(), *category));
        }
    }

    out
}

/// Checks whether the first 16 KiB of `bytes` contain an HTML document marker (`<html` or `<!doctype`).
#[must_use]
pub fn contains_html_document_marker(bytes: &[u8]) -> bool {
    let sample = &bytes[..bytes.len().min(SAMPLE_SNIFF_BYTES)];
    let text = String::from_utf8_lossy(sample);
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(&text);
    for line in text.lines().take(SAMPLE_SNIFF_MAX_LINES) {
        let lower = line.to_ascii_lowercase();
        if lower.contains("<html") || lower.contains("<!doctype") {
            return true;
        }
    }
    false
}

/// Heuristic matching `AdBlockEngine.LooksLikeFilterList`: rejects HTML, requires at least 5
/// non-empty lines in the first 16 KiB, and requires at least one `!`, `||`, or `##` marker.
#[must_use]
pub fn looks_like_filter_list(bytes: &[u8]) -> bool {
    if bytes.is_empty() {
        return false;
    }
    let sample = &bytes[..bytes.len().min(SAMPLE_SNIFF_BYTES)];
    let text = String::from_utf8_lossy(sample);
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(&text);

    let mut non_empty_lines = 0usize;
    let mut has_filter_syntax = false;

    for line in text.lines() {
        if non_empty_lines >= SAMPLE_SNIFF_MAX_LINES {
            break;
        }
        let lower = line.to_ascii_lowercase();
        if lower.contains("<html") || lower.contains("<!doctype") {
            return false;
        }
        if line.trim().is_empty() {
            continue;
        }
        non_empty_lines += 1;
        has_filter_syntax |= line.starts_with('!') || line.starts_with("||") || line.contains("##");
    }

    non_empty_lines >= 5 && has_filter_syntax
}

fn usable_file_len(path: &Path, max_list_bytes: usize) -> Option<usize> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let len = usize::try_from(meta.len()).ok()?;
    (len > 0 && len <= max_list_bytes).then_some(len)
}

fn set_file_modified(path: &Path, time: SystemTime) -> Result<(), std::io::Error> {
    let file = OpenOptions::new().write(true).open(path)?;
    file.set_modified(time)
}

fn paths_match_case_insensitive(left: &Path, right: &Path) -> bool {
    left == right
        || left
            .to_string_lossy()
            .eq_ignore_ascii_case(&right.to_string_lossy())
}
