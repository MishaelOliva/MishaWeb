//! Pure-Rust port of `desktop/SearchSuggestionService.cs`.
//!
//! Provides privacy-filtered query normalization, a 150-entry 10-minute TTL cache,
//! in-flight request coalescing, a `<= 64 KiB` bounded response reader, Google Firefox-client
//! JSON parsing, and a `15s -> 60s -> 180s` circuit-breaker backoff via an abstract
//! [`SuggestFetcher`] trait with zero HTTP/Win32 coupling.

use std::io::Read;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use misha_policy::{
    is_recognized_address_input, normalize_search_provider_id, remove_unpaired_surrogates,
    sanitize_single_line,
};
use rustc_hash::FxHashMap;
use serde_json::Value;
use thiserror::Error;

use crate::text_match::{eq_ignore_case, starts_with_ignore_case, utf16_len};

/// Hard cap on live search suggest response payload size (`64 KiB`).
pub const MAXIMUM_RESPONSE_BYTES: usize = 64 * 1024;
/// Maximum cached query entries retained in memory.
pub const MAXIMUM_CACHE_ENTRIES: usize = 150;
/// Cache entry time-to-live (`10` minutes).
pub const CACHE_DURATION: Duration = Duration::from_secs(10 * 60);
/// Exponential circuit-breaker backoff ladder (`15s -> 60s -> 180s`).
pub const BACKOFF_DURATIONS: [Duration; 3] = [
    Duration::from_secs(15),
    Duration::from_secs(60),
    Duration::from_secs(180),
];
/// Maximum normalized query length (in UTF-16 code units) sent to the suggest endpoint.
pub const MAXIMUM_QUERY_LENGTH: usize = 100;
/// Maximum number of suggestions extracted from a single response.
pub const MAXIMUM_SUGGESTIONS_PER_RESPONSE: usize = 6;

const BLOCKED_SCHEME_PREFIXES: &[&str] = &[
    "about:",
    "edge:",
    "chrome:",
    "file:",
    "javascript:",
    "data:",
    "misha:",
];

/// Time source abstraction enabling deterministic TTL and circuit-breaker testing.
pub trait Clock: Send + Sync {
    fn now(&self) -> Instant;
}

/// Default monotonic wall-clock implementation backed by [`Instant::now`].
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    #[inline]
    fn now(&self) -> Instant {
        Instant::now()
    }
}

/// Fetch error categories returned by [`SuggestFetcher`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SuggestFetchError {
    #[error("request timed out")]
    Timeout,
    #[error("network transport failure: {0}")]
    Transport(String),
    #[error("request canceled by caller")]
    Canceled,
    #[error("response exceeded {0} bytes")]
    ResponseTooLarge(usize),
}

/// Response body representation returned by [`SuggestFetcher`].
pub enum SuggestBody {
    Bytes(Vec<u8>),
    Stream(Box<dyn Read + Send>),
}

/// HTTP-agnostic response envelope passed back to [`SearchSuggestionService`].
pub struct SuggestFetchResponse {
    pub status_code: u16,
    pub content_length: Option<u64>,
    pub body: SuggestBody,
}

impl SuggestFetchResponse {
    /// Builds a `200 OK` response from an in-memory payload.
    pub fn ok(body: impl Into<Vec<u8>>) -> Self {
        let bytes = body.into();
        let len = bytes.len() as u64;
        Self {
            status_code: 200,
            content_length: Some(len),
            body: SuggestBody::Bytes(bytes),
        }
    }

    /// Builds a response with an explicit HTTP status code and in-memory payload.
    pub fn with_status(status_code: u16, body: impl Into<Vec<u8>>) -> Self {
        let bytes = body.into();
        let len = bytes.len() as u64;
        Self {
            status_code,
            content_length: Some(len),
            body: SuggestBody::Bytes(bytes),
        }
    }

    /// Builds a streaming response whose bytes are bounded to [`MAXIMUM_RESPONSE_BYTES`].
    pub fn from_reader(
        status_code: u16,
        content_length: Option<u64>,
        reader: impl Read + Send + 'static,
    ) -> Self {
        Self {
            status_code,
            content_length,
            body: SuggestBody::Stream(Box::new(reader)),
        }
    }
}

/// Pure transport abstraction for search suggestion lookups (zero reqwest/Win32 coupling).
pub trait SuggestFetcher: Send + Sync {
    fn fetch(&self, endpoint_url: &str) -> Result<SuggestFetchResponse, SuggestFetchError>;
}

/// Live search suggestion client with strict privacy filtering, bounded caching,
/// in-flight deduplication, bounded response reading, and circuit-breaker backoff.
pub struct SearchSuggestionService<F, C = SystemClock> {
    fetcher: F,
    clock: C,
    state: Mutex<ServiceState>,
    in_flight: Mutex<FxHashMap<String, Arc<InFlightSlot>>>,
}

#[derive(Default)]
struct ServiceState {
    cache: FxHashMap<String, CacheEntry>,
    backoff_until: Option<Instant>,
    consecutive_failures: usize,
}

#[derive(Clone)]
struct CacheEntry {
    fetched_at: Instant,
    suggestions: Vec<String>,
}

struct InFlightSlot {
    result: Mutex<Option<Vec<String>>>,
    ready: Condvar,
}

impl InFlightSlot {
    fn new() -> Self {
        Self {
            result: Mutex::new(None),
            ready: Condvar::new(),
        }
    }

    fn complete(&self, suggestions: Vec<String>) {
        if let Ok(mut guard) = self.result.lock() {
            *guard = Some(suggestions);
            self.ready.notify_all();
        }
    }

    fn wait(&self) -> Vec<String> {
        let Ok(mut guard) = self.result.lock() else {
            return Vec::new();
        };
        while guard.is_none() {
            match self.ready.wait(guard) {
                Ok(next) => guard = next,
                Err(_) => return Vec::new(),
            }
        }
        guard.clone().unwrap_or_default()
    }
}

impl<F> SearchSuggestionService<F, SystemClock>
where
    F: SuggestFetcher,
{
    /// Creates a service backed by `fetcher` and the default [`SystemClock`].
    pub fn new(fetcher: F) -> Self {
        Self::with_clock(fetcher, SystemClock)
    }
}

impl<F, C> SearchSuggestionService<F, C>
where
    F: SuggestFetcher,
    C: Clock,
{
    /// Creates a service backed by `fetcher` and an explicit [`Clock`].
    pub fn with_clock(fetcher: F, clock: C) -> Self {
        Self {
            fetcher,
            clock,
            state: Mutex::new(ServiceState::default()),
            in_flight: Mutex::new(FxHashMap::default()),
        }
    }

    /// Returns a non-expired cached suggestion list for `query` and `provider_id` without network I/O.
    pub fn try_get_cached_suggestions(
        &self,
        query: Option<&str>,
        provider_id: Option<&str>,
    ) -> Option<Vec<String>> {
        let normalized_query = normalize_query(query);
        if normalized_query.is_empty() {
            return None;
        }
        let cache_key = build_cache_key(provider_id, &normalized_query);
        let now = self.clock.now();
        let state = self.state.lock().ok()?;
        let cached = state.cache.get(&cache_key)?;
        if now.saturating_duration_since(cached.fetched_at) < CACHE_DURATION {
            Some(cached.suggestions.clone())
        } else {
            None
        }
    }

    /// Fetches search completions for `query`, applying privacy filtering, cache lookup,
    /// circuit-breaker gating, in-flight deduplication, bounded body reading, and JSON parsing.
    pub fn get_search_suggestions(&self, query: &str, provider_id: Option<&str>) -> Vec<String> {
        let normalized_query = normalize_query(Some(query));
        if normalized_query.is_empty() {
            return Vec::new();
        }

        let normalized_provider = normalize_search_provider_id(provider_id);
        let cache_key = build_cache_key(Some(normalized_provider), &normalized_query);
        let now = self.clock.now();

        if let Ok(state) = self.state.lock() {
            if let Some(cached) = state.cache.get(&cache_key)
                && now.saturating_duration_since(cached.fetched_at) < CACHE_DURATION
            {
                return cached.suggestions.clone();
            }
            if let Some(until) = state.backoff_until
                && now < until
            {
                return Vec::new();
            }
        }

        let (slot, is_leader) = {
            let Ok(mut in_flight) = self.in_flight.lock() else {
                return Vec::new();
            };
            if let Some(existing) = in_flight.get(&cache_key) {
                (Arc::clone(existing), false)
            } else {
                let created = Arc::new(InFlightSlot::new());
                in_flight.insert(cache_key.clone(), Arc::clone(&created));
                (created, true)
            }
        };

        if !is_leader {
            return slot.wait();
        }

        // Guard ensures the in-flight entry is always cleaned up and waiters released even on panic.
        struct InFlightGuard<'a, F, C> {
            service: &'a SearchSuggestionService<F, C>,
            cache_key: String,
            slot: Arc<InFlightSlot>,
            completed: bool,
        }
        impl<F, C> Drop for InFlightGuard<'_, F, C> {
            fn drop(&mut self) {
                if let Ok(mut in_flight) = self.service.in_flight.lock() {
                    in_flight.remove(&self.cache_key);
                }
                if !self.completed {
                    self.slot.complete(Vec::new());
                }
            }
        }

        let mut guard = InFlightGuard {
            service: self,
            cache_key: cache_key.clone(),
            slot: Arc::clone(&slot),
            completed: false,
        };

        let results = self.fetch_and_cache(&cache_key, normalized_provider, &normalized_query);
        slot.complete(results.clone());
        guard.completed = true;
        results
    }

    /// Returns `true` if the circuit breaker is currently open at `self.clock.now()`.
    pub fn is_in_backoff(&self) -> bool {
        let now = self.clock.now();
        self.state
            .lock()
            .ok()
            .and_then(|s| s.backoff_until)
            .is_some_and(|until| now < until)
    }

    /// Returns the number of consecutive failures recorded since the last successful fetch.
    pub fn consecutive_failures(&self) -> usize {
        self.state
            .lock()
            .map(|s| s.consecutive_failures)
            .unwrap_or(0)
    }

    fn fetch_and_cache(
        &self,
        cache_key: &str,
        provider_id: &str,
        normalized_query: &str,
    ) -> Vec<String> {
        let endpoint = build_endpoint_url(Some(provider_id), normalized_query);
        let response = match self.fetcher.fetch(&endpoint) {
            Ok(resp) => resp,
            Err(SuggestFetchError::Canceled) => return Vec::new(),
            Err(
                SuggestFetchError::Timeout
                | SuggestFetchError::Transport(_)
                | SuggestFetchError::ResponseTooLarge(_),
            ) => {
                self.record_failure();
                return Vec::new();
            }
        };

        if !(200..300).contains(&response.status_code) {
            if response.status_code == 429 || response.status_code >= 500 {
                self.record_failure();
            }
            return Vec::new();
        }

        if response
            .content_length
            .is_some_and(|len| len > MAXIMUM_RESPONSE_BYTES as u64)
        {
            self.record_failure();
            return Vec::new();
        }

        let bytes = match read_bounded_body(response.body, MAXIMUM_RESPONSE_BYTES) {
            Ok(bytes) => bytes,
            Err(SuggestFetchError::Canceled) => return Vec::new(),
            Err(_) => {
                self.record_failure();
                return Vec::new();
            }
        };

        let Ok(results) = parse_suggestions(&bytes) else {
            return Vec::new();
        };

        let now = self.clock.now();
        if let Ok(mut state) = self.state.lock() {
            store_in_cache(&mut state.cache, cache_key, now, results.clone());
            state.consecutive_failures = 0;
            state.backoff_until = None;
        }
        results
    }

    fn record_failure(&self) {
        let now = self.clock.now();
        if let Ok(mut state) = self.state.lock() {
            let idx = state
                .consecutive_failures
                .min(BACKOFF_DURATIONS.len().saturating_sub(1));
            state.consecutive_failures =
                (state.consecutive_failures + 1).min(BACKOFF_DURATIONS.len());
            state.backoff_until = Some(now + BACKOFF_DURATIONS[idx]);
        }
    }
}

/// Strictly filters `query` so typed URLs, internal schemes, hosts, IPs, localhost,
/// or queries exceeding 100 UTF-16 code units never leave the device.
pub fn normalize_query(query: Option<&str>) -> String {
    let Some(query) = query else {
        return String::new();
    };
    let trimmed_raw = query.trim();
    if trimmed_raw.is_empty() {
        return String::new();
    }

    let trimmed = remove_unpaired_surrogates(trimmed_raw);
    if trimmed.is_empty() || utf16_len(&trimmed) > MAXIMUM_QUERY_LENGTH {
        return String::new();
    }

    if trimmed.contains("://")
        || BLOCKED_SCHEME_PREFIXES
            .iter()
            .any(|prefix| starts_with_ignore_case(&trimmed, prefix))
        || is_recognized_address_input(&trimmed)
    {
        return String::new();
    }

    trimmed.into_owned()
}

/// Builds the Google Firefox-client autocomplete endpoint URL for `normalized_query`.
pub fn build_endpoint_url(_provider_id: Option<&str>, normalized_query: &str) -> String {
    let mut url =
        String::from("https://suggestqueries.google.com/complete/search?client=firefox&q=");
    push_escape_data_string(&mut url, normalized_query);
    url
}

/// Parses a Google Firefox-client OpenSearch JSON payload (`["query", ["sug1", ...]]`),
/// sanitizing each string to a single line (max 100 UTF-16 units), deduplicating
/// case-insensitively, and capping at 6 suggestions.
pub fn parse_suggestions(bytes: &[u8]) -> Result<Vec<String>, serde_json::Error> {
    let root: Value = serde_json::from_slice(bytes)?;
    Ok(parse_suggestions_value(&root))
}

/// Extracts sanitized suggestions from an already-parsed JSON [`Value`].
pub fn parse_suggestions_value(root: &Value) -> Vec<String> {
    let Some(top_array) = root.as_array() else {
        return Vec::new();
    };
    if top_array.len() < 2 {
        return Vec::new();
    }
    let Some(items) = top_array[1].as_array() else {
        return Vec::new();
    };
    if items.is_empty() {
        return Vec::new();
    }

    let mut list: Vec<String> = Vec::with_capacity(MAXIMUM_SUGGESTIONS_PER_RESPONSE);
    for elem in items {
        let Some(raw) = elem.as_str() else {
            continue;
        };
        let sanitized = sanitize_single_line(Some(raw), MAXIMUM_QUERY_LENGTH);
        if sanitized.is_empty()
            || list
                .iter()
                .any(|existing| eq_ignore_case(existing, &sanitized))
        {
            continue;
        }
        list.push(sanitized);
        if list.len() >= MAXIMUM_SUGGESTIONS_PER_RESPONSE {
            break;
        }
    }
    list
}

fn read_bounded_body(body: SuggestBody, max_bytes: usize) -> Result<Vec<u8>, SuggestFetchError> {
    match body {
        SuggestBody::Bytes(bytes) => {
            if bytes.len() > max_bytes {
                Err(SuggestFetchError::ResponseTooLarge(max_bytes))
            } else {
                Ok(bytes)
            }
        }
        SuggestBody::Stream(mut reader) => {
            let mut buffer = Vec::with_capacity(4096.min(max_bytes));
            let mut chunk = [0u8; 4096];
            loop {
                let remaining = max_bytes - buffer.len();
                if remaining == 0 {
                    let mut probe = [0u8; 1];
                    match reader.read(&mut probe) {
                        Ok(0) => return Ok(buffer),
                        Ok(_) => return Err(SuggestFetchError::ResponseTooLarge(max_bytes)),
                        Err(err) => return Err(SuggestFetchError::Transport(err.to_string())),
                    }
                }
                let max_step = chunk.len().min(remaining);
                match reader.read(&mut chunk[..max_step]) {
                    Ok(0) => return Ok(buffer),
                    Ok(n) => buffer.extend_from_slice(&chunk[..n]),
                    Err(err) => return Err(SuggestFetchError::Transport(err.to_string())),
                }
            }
        }
    }
}

fn build_cache_key(provider_id: Option<&str>, normalized_query: &str) -> String {
    let provider = normalize_search_provider_id(provider_id);
    let upper_query = if normalized_query.is_ascii() {
        normalized_query.to_ascii_uppercase()
    } else {
        normalized_query
            .chars()
            .flat_map(char::to_uppercase)
            .collect()
    };
    format!("{provider}|{upper_query}")
}

fn store_in_cache(
    cache: &mut FxHashMap<String, CacheEntry>,
    cache_key: &str,
    now: Instant,
    results: Vec<String>,
) {
    if cache.len() >= MAXIMUM_CACHE_ENTRIES {
        cache.retain(|_, entry| now.saturating_duration_since(entry.fetched_at) <= CACHE_DURATION);

        if cache.len() >= MAXIMUM_CACHE_ENTRIES {
            let quarter = 16.max(MAXIMUM_CACHE_ENTRIES / 4);
            let target_count = 1.max(MAXIMUM_CACHE_ENTRIES - quarter);
            let to_evict_count = cache.len() - target_count + 1;

            let mut ordered: Vec<(String, Instant)> = cache
                .iter()
                .map(|(k, v)| (k.clone(), v.fetched_at))
                .collect();
            ordered.sort_by_key(|(_, fetched_at)| *fetched_at);
            for (key, _) in ordered.into_iter().take(to_evict_count) {
                cache.remove(&key);
            }
        }
    }

    cache.insert(
        cache_key.to_owned(),
        CacheEntry {
            fetched_at: now,
            suggestions: results,
        },
    );
}

fn push_escape_data_string(out: &mut String, input: &str) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    for &b in input.as_bytes() {
        if matches!(b, b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            out.push('%');
            out.push(char::from(HEX[(b >> 4) as usize]));
            out.push(char::from(HEX[(b & 0x0F) as usize]));
        }
    }
}
