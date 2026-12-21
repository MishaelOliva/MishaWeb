//! Pure-Rust port of `desktop/AddressSuggestionEngine.cs`.
//!
//! Produces local omnibox suggestions from open tabs, bookmarks, and browsing history
//! using a pre-normalized [`SuggestionIndexCache`], plus host autocomplete and live
//! search merging.

use std::borrow::Cow;
use std::cell::RefCell;
use std::cmp::Ordering;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use jiff::Timestamp;
use memchr::memmem;
use misha_policy::{
    MAXIMUM_URL_LENGTH, START_PAGE_URL, create_search_url, format_url_for_display,
    get_search_provider_name, is_http_url, is_legacy_duckduckgo_search_url,
    remove_unpaired_surrogates, sanitize_single_line, truncate, truncate_with_ellipsis, url_equals,
};
use misha_state::{AddressSuggestionUsage, BookmarkEntry, BrowserState, HistoryEntry};
use rustc_hash::{FxHashMap, FxHashSet, FxHasher};
use serde::{Deserialize, Serialize};
use url::Url;

use crate::text_match::{
    cmp_ignore_case, contains_ignore_case, eq_ignore_case, has_word_prefix, is_subsequence,
    starts_with_ignore_case, utf16_len,
};

/// Default suggestion row limit returned by [`get_suggestions`].
pub const DEFAULT_RESULT_LIMIT: usize = 6;
/// Hard cap on returned suggestion rows (including the trailing search row).
pub const MAXIMUM_RESULT_LIMIT: usize = 8;

/// Curated universal & PH navigation domains used as a fallback tier for smart
/// inline omnibox autocomplete when personal history and open tabs have no match.
pub const POPULAR_NAV_DOMAINS: &[&str] = &[
    "facebook.com",
    "youtube.com",
    "google.com",
    "gmail.com",
    "mail.google.com",
    "drive.google.com",
    "docs.google.com",
    "maps.google.com",
    "meet.google.com",
    "calendar.google.com",
    "translate.google.com",
    "gemini.google.com",
    "github.com",
    "reddit.com",
    "instagram.com",
    "tiktok.com",
    "messenger.com",
    "discord.com",
    "x.com",
    "twitter.com",
    "linkedin.com",
    "netflix.com",
    "spotify.com",
    "twitch.tv",
    "whatsapp.com",
    "web.whatsapp.com",
    "telegram.org",
    "web.telegram.org",
    "teams.microsoft.com",
    "zoom.us",
    "chatgpt.com",
    "claude.ai",
    "wikipedia.org",
    "amazon.com",
    "shopee.ph",
    "lazada.com.ph",
    "gcash.com",
    "canva.com",
    "figma.com",
    "notion.so",
    "stackoverflow.com",
    "store.steampowered.com",
    "steampowered.com",
    "outlook.live.com",
    "office.com",
    "microsoft.com",
    "apple.com",
    "icloud.com",
    "paypal.com",
    "pinterest.com",
    "quora.com",
    "medium.com",
    "imdb.com",
    "espn.com",
    "nba.com",
    "cnn.com",
    "bbc.com",
    "nytimes.com",
    "weather.com",
    "dropbox.com",
    "yahoo.com",
    "bing.com",
    "duckduckgo.com",
    "brave.com",
    "cloudflare.com",
    "vercel.com",
    "netlify.com",
    "npmjs.com",
    "crates.io",
    "docs.rs",
    "pypi.org",
    "huggingface.co",
    "kaggle.com",
    "leetcode.com",
    "coursera.org",
    "udemy.com",
    "duolingo.com",
    "roblox.com",
    "epicgames.com",
    "chess.com",
    "osu.ppy.sh",
    "anilist.co",
    "myanimelist.net",
    "crunchyroll.com",
    "bilibili.tv",
    "gitlab.com",
    "bitbucket.org",
    "trello.com",
    "slack.com",
    "airtable.com",
    "miro.com",
];

const MAXIMUM_BOOKMARKS_TO_SCAN: usize = 200;
const MAXIMUM_HISTORY_ITEMS_TO_SCAN: usize = 300;
const MAXIMUM_OPEN_TABS_TO_SCAN: usize = 256;
const MAXIMUM_QUERY_CHARACTERS_TO_MATCH: usize = 256;
const MAXIMUM_TITLE_CHARACTERS_TO_MATCH: usize = 256;
const MAXIMUM_URL_CHARACTERS_TO_MATCH: usize = 1_024;
const MAXIMUM_URL_CHARACTERS_TO_DISPLAY: usize = 512;
const MAXIMUM_DISPLAY_QUERY_CHARACTERS: usize = 80;

/// Epoch-equivalent sentinel matching C# `default(DateTimeOffset)` (`0001-01-01T00:00:00Z`).
const CSHARP_MIN_TIMESTAMP: Timestamp = Timestamp::constant(-62_135_596_800, 0);

thread_local! {
    static THREAD_INDEX_CACHE: RefCell<Option<SuggestionIndexCache>> = const { RefCell::new(None) };
}

/// Origin of a local or live omnibox suggestion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum AddressSuggestionSource {
    Bookmark,
    History,
    Search,
    OpenTab,
}

/// Match quality tier ordered from strongest to weakest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum AddressSuggestionMatch {
    Exact,
    Prefix,
    Fuzzy,
    Search,
}

/// Open tab metadata supplied by the browser shell for "Switch to tab" suggestions.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenTabCandidate {
    pub title: String,
    pub url: String,
    pub is_selected: bool,
}

impl OpenTabCandidate {
    pub fn new(title: impl Into<String>, url: impl Into<String>, is_selected: bool) -> Self {
        Self {
            title: title.into(),
            url: url.into(),
            is_selected,
        }
    }
}

/// Single omnibox suggestion row with stable zero-based `keyboard_index`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddressSuggestion {
    pub keyboard_index: usize,
    pub source: AddressSuggestionSource,
    #[serde(rename = "match")]
    pub match_kind: AddressSuggestionMatch,
    pub title: String,
    pub detail: String,
    pub accept_text: String,
    pub navigation_target: String,
    pub is_top_match: bool,
    pub is_search_history: bool,
}

impl AddressSuggestion {
    /// Returns `true` when this row represents a search action (`AddressSuggestionSource::Search`).
    #[inline]
    pub const fn is_search(&self) -> bool {
        matches!(self.source, AddressSuggestionSource::Search)
    }
}

/// Pre-normalized bookmark or history item stored inside [`SuggestionIndexCache`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexedEntry {
    pub source: AddressSuggestionSource,
    pub source_index: usize,
    pub title: String,
    pub url: String,
    pub formatted_url: String,
    pub url_hash: u64,
    pub accepted_count: i32,
    pub last_accepted_utc: Timestamp,
    pub is_search_query: bool,
    pub search_provider_name: String,
    pub host: String,
    pub is_root_host: bool,
    pub(crate) title_lower: String,
    pub(crate) title_span_byte_len: usize,
    pub(crate) url_lower: String,
    pub(crate) url_span_byte_len: usize,
    pub(crate) url_without_scheme_offset: usize,
    pub(crate) url_without_www_offset: usize,
    pub(crate) host_lower: String,
    pub(crate) is_ascii_searchable: bool,
    pub(crate) is_noisy_title: bool,
}

/// Cached, pre-normalized index over bounded slices of `BrowserState` bookmarks, history,
/// dismissed URLs, and suggestion usage.
#[derive(Debug, Clone)]
pub struct SuggestionIndexCache {
    state_revision: Option<u64>,
    fingerprint: u64,
    entries: Arc<[IndexedEntry]>,
}

impl SuggestionIndexCache {
    /// Builds a new index from `state`, keyed by a structural content fingerprint.
    pub fn build(state: &BrowserState) -> Self {
        let fingerprint = compute_state_fingerprint(state);
        let entries = build_indexed_entries(state);
        Self {
            state_revision: None,
            fingerprint,
            entries,
        }
    }

    /// Builds a new index from `state` tagged with a caller-managed `state_revision`.
    pub fn build_with_revision(state: &BrowserState, state_revision: u64) -> Self {
        let fingerprint = compute_state_fingerprint(state);
        let entries = build_indexed_entries(state);
        Self {
            state_revision: Some(state_revision),
            fingerprint,
            entries,
        }
    }

    /// Returns `true` if this cache matches the current content fingerprint of `state`.
    pub fn matches_state(&self, state: &BrowserState) -> bool {
        self.fingerprint == compute_state_fingerprint(state)
    }

    /// Returns `true` if this cache was built for `state_revision`.
    pub const fn matches_revision(&self, state_revision: u64) -> bool {
        matches!(self.state_revision, Some(rev) if rev == state_revision)
    }

    /// Rebuilds the index in place if `state`'s content fingerprint changed; returns `true` if rebuilt.
    pub fn refresh(&mut self, state: &BrowserState) -> bool {
        let fingerprint = compute_state_fingerprint(state);
        if self.fingerprint == fingerprint {
            return false;
        }
        self.state_revision = None;
        self.fingerprint = fingerprint;
        self.entries = build_indexed_entries(state);
        true
    }

    /// Rebuilds the index in place if `state_revision` changed; returns `true` if rebuilt.
    pub fn refresh_with_revision(&mut self, state: &BrowserState, state_revision: u64) -> bool {
        if self.matches_revision(state_revision) {
            return false;
        }
        self.state_revision = Some(state_revision);
        self.fingerprint = compute_state_fingerprint(state);
        self.entries = build_indexed_entries(state);
        true
    }

    /// Pre-normalized entries in index scan order (bookmarks followed by history).
    pub fn entries(&self) -> &[IndexedEntry] {
        &self.entries
    }

    /// Caller-supplied revision if constructed via [`Self::build_with_revision`].
    pub const fn state_revision(&self) -> Option<u64> {
        self.state_revision
    }

    /// Structural fingerprint over the indexed slices of `BrowserState`.
    pub const fn fingerprint(&self) -> u64 {
        self.fingerprint
    }
}

/// Clears the current thread's cached [`SuggestionIndexCache`].
pub fn release_cache() {
    THREAD_INDEX_CACHE.with(|cell| {
        *cell.borrow_mut() = None;
    });
}

/// Produces local omnibox suggestions for `input` using a thread-local [`SuggestionIndexCache`]
/// keyed on `state`'s content fingerprint.
pub fn get_suggestions(
    input: Option<&str>,
    state: &BrowserState,
    open_tabs: Option<&[OpenTabCandidate]>,
    maximum_results: usize,
) -> Vec<AddressSuggestion> {
    let fingerprint = compute_state_fingerprint(state);
    THREAD_INDEX_CACHE.with(|cell| {
        let mut slot = cell.borrow_mut();
        let needs_rebuild = match slot.as_ref() {
            Some(cached) => cached.fingerprint != fingerprint,
            None => true,
        };
        if needs_rebuild {
            *slot = Some(SuggestionIndexCache {
                state_revision: None,
                fingerprint,
                entries: build_indexed_entries(state),
            });
        }
        let cache = slot.as_ref().expect("index cache populated");
        get_suggestions_with_index(input, state, open_tabs, maximum_results, cache)
    })
}

/// Produces local omnibox suggestions for `input` using an explicit pre-built [`SuggestionIndexCache`].
pub fn get_suggestions_with_index(
    input: Option<&str>,
    state: &BrowserState,
    open_tabs: Option<&[OpenTabCandidate]>,
    maximum_results: usize,
    index: &SuggestionIndexCache,
) -> Vec<AddressSuggestion> {
    let limit = maximum_results.min(MAXIMUM_RESULT_LIMIT);
    let trimmed = input.unwrap_or("").trim();
    let query = remove_unpaired_surrogates(trimmed);
    if limit == 0 || query.is_empty() {
        return Vec::new();
    }

    let provider_id = Some(state.search_provider_id.as_str());
    let search_url = if utf16_len(&query) <= MAXIMUM_URL_LENGTH {
        let candidate_search_url = create_search_url(&query, provider_id);
        if utf16_len(&candidate_search_url) <= MAXIMUM_URL_LENGTH {
            Some(candidate_search_url)
        } else {
            None
        }
    } else {
        None
    };

    // Reserve one slot for the deterministic search row when the search URL fits.
    let local_result_limit = if search_url.is_some() {
        limit - 1
    } else {
        limit
    };

    let mut top_candidates: Vec<Candidate<'_>> = Vec::with_capacity(local_result_limit);
    if local_result_limit > 0 {
        let matched_open_tab_urls = match open_tabs {
            Some(tabs) if !tabs.is_empty() => Some(add_open_tab_candidates(
                tabs,
                &query,
                &mut top_candidates,
                local_result_limit,
            )),
            _ => None,
        };

        let prepared_query = PreparedQuery::new(&query);
        let finder = prepared_query
            .is_ascii
            .then(|| memmem::Finder::new(prepared_query.lower.as_bytes()));
        for entry in index.entries() {
            if let Some(ref open_urls) = matched_open_tab_urls
                && open_urls.contains(&UrlKey::from_str(&entry.url))
            {
                continue;
            }
            add_indexed_candidate(
                entry,
                &prepared_query,
                finder.as_ref(),
                &mut top_candidates,
                local_result_limit,
            );
        }
    }

    let local_count = top_candidates.len();
    let search_provider_name = if search_url.is_some() {
        get_search_provider_name(provider_id)
    } else {
        ""
    };

    let total_len = local_count + usize::from(search_url.is_some());
    let mut results = Vec::with_capacity(total_len);
    for (idx, candidate) in top_candidates.into_iter().enumerate() {
        let is_top_match = idx == 0
            && (candidate.match_kind == AddressSuggestionMatch::Exact || candidate.quality <= 1);
        let detail = if candidate.source == AddressSuggestionSource::OpenTab {
            format!("Switch to tab \u{00B7} {}", candidate.formatted_url)
        } else if candidate.is_search_query {
            candidate.search_provider_name.into_owned()
        } else {
            candidate.formatted_url.into_owned()
        };
        let title = candidate.title.into_owned();
        let url = candidate.url.into_owned();
        let accept_text = if candidate.is_search_query {
            title.clone()
        } else {
            url.clone()
        };

        results.push(AddressSuggestion {
            keyboard_index: idx,
            source: candidate.source,
            match_kind: candidate.match_kind,
            title,
            detail,
            accept_text,
            navigation_target: url,
            is_top_match,
            is_search_history: candidate.is_search_query,
        });
    }

    if let Some(url) = search_url {
        let search_index = results.len();
        results.push(AddressSuggestion {
            keyboard_index: search_index,
            source: AddressSuggestionSource::Search,
            match_kind: AddressSuggestionMatch::Search,
            title: format!(
                "Search {search_provider_name} for \u{201c}{}\u{201d}",
                compact_for_display(&query)
            ),
            detail: format!("{search_provider_name} search"),
            accept_text: query.into_owned(),
            navigation_target: url,
            is_top_match: false,
            is_search_history: false,
        });
    }

    results
}

/// Returns the best matching host prefix for inline omnibox autocomplete.
pub fn get_top_match_host(query: &str, state: &BrowserState) -> Option<String> {
    if query.trim().is_empty() || utf16_len(query) > 64 {
        return None;
    }
    let trimmed = query.trim();
    if trimmed.is_empty() || !can_be_host_prefix(trimmed) {
        return None;
    }

    let fingerprint = compute_state_fingerprint(state);
    THREAD_INDEX_CACHE.with(|cell| {
        let mut slot = cell.borrow_mut();
        let needs_rebuild = match slot.as_ref() {
            Some(cached) => cached.fingerprint != fingerprint,
            None => true,
        };
        if needs_rebuild {
            *slot = Some(SuggestionIndexCache {
                state_revision: None,
                fingerprint,
                entries: build_indexed_entries(state),
            });
        }
        let cache = slot.as_ref().expect("index cache populated");
        get_top_match_host_with_index(trimmed, cache)
    })
}

/// Returns the best matching host prefix using a pre-built [`SuggestionIndexCache`].
pub fn get_top_match_host_with_index(query: &str, index: &SuggestionIndexCache) -> Option<String> {
    if query.trim().is_empty() || utf16_len(query) > 64 {
        return None;
    }
    let trimmed = query.trim();
    if trimmed.is_empty() || !can_be_host_prefix(trimmed) {
        return None;
    }

    let query_is_ascii = trimmed.is_ascii();
    let query_lower = if query_is_ascii {
        trimmed.to_ascii_lowercase()
    } else {
        String::new()
    };
    let mut best_host: Option<&str> = None;
    let mut best_quality = i32::MAX;

    for candidate in index.entries() {
        if candidate.is_search_query || candidate.host.is_empty() {
            continue;
        }
        let host_matches = if query_is_ascii && candidate.is_ascii_searchable {
            candidate.host_lower.starts_with(query_lower.as_str())
        } else {
            starts_with_ignore_case(&candidate.host, trimmed)
        };
        if host_matches {
            let root_penalty = if candidate.is_root_host { 0 } else { 100 };
            let boost = 50_i32.min(candidate.accepted_count.saturating_mul(10));
            let quality = root_penalty - boost;
            if quality < best_quality {
                best_quality = quality;
                best_host = Some(candidate.host.as_str());
            }
        }
    }

    best_host.map(str::to_owned)
}

/// Curated exact short aliases for instant omnibox navigation (e.g. `fb` -> `facebook.com`).
pub const POPULAR_SHORT_ALIASES: &[(&str, &str)] = &[
    ("fb", "facebook.com"),
    ("yt", "youtube.com"),
    ("gh", "github.com"),
    ("ig", "instagram.com"),
    ("gm", "mail.google.com"),
    ("wa", "web.whatsapp.com"),
    ("tg", "web.telegram.org"),
    ("gpt", "chatgpt.com"),
    ("msgr", "messenger.com"),
    ("gdocs", "docs.google.com"),
    ("gdrive", "drive.google.com"),
    ("gmeet", "meet.google.com"),
    ("tw", "twitch.tv"),
    ("x", "x.com"),
];

/// Curated single-letter top-site fallbacks used only when personal history,
/// bookmarks, open tabs, and short aliases have no match.
pub const POPULAR_SINGLE_LETTER_DOMAINS: &[(char, &str)] = &[
    ('f', "facebook.com"),
    ('y', "youtube.com"),
    ('g', "google.com"),
    ('r', "reddit.com"),
    ('i', "instagram.com"),
    ('t', "tiktok.com"),
    ('d', "discord.com"),
    ('n', "netflix.com"),
    ('s', "spotify.com"),
    ('c', "chatgpt.com"),
    ('w', "wikipedia.org"),
    ('a', "amazon.com"),
    ('m', "messenger.com"),
    ('l', "linkedin.com"),
    ('z', "zoom.us"),
];

/// Returns the best matching host prefix for smart inline omnibox autocomplete across
/// four tiers: personal history/bookmarks/usage, non-search open tabs, exact short
/// aliases, and popular domains (including single-letter top sites).
pub fn get_smart_autocomplete_host(
    query: &str,
    index: &SuggestionIndexCache,
    open_tabs: &[OpenTabCandidate],
) -> Option<String> {
    let trimmed = query.trim();
    if trimmed.is_empty()
        || utf16_len(trimmed) > 64
        || trimmed.chars().any(char::is_whitespace)
        || !can_be_host_prefix(trimmed)
    {
        return None;
    }

    let q_lower = trimmed.to_ascii_lowercase();

    // Tier 1: Personal history, bookmarks, pinned, and suggestion usage (1+ chars).
    if let Some(host) = get_top_match_host_with_index(trimmed, index) {
        return Some(host);
    }

    // Tier 2: Non-Start-Page, non-search-results open tabs (1+ chars).
    for tab in open_tabs {
        if tab.url.trim().is_empty()
            || eq_ignore_case(&tab.url, START_PAGE_URL)
            || is_search_engine_results_url(&tab.url)
        {
            continue;
        }
        if let Some((host, _)) = try_extract_http_host_span(&tab.url) {
            let normalized = host.to_ascii_lowercase();
            if normalized.starts_with(q_lower.as_str()) {
                return Some(normalized);
            }
        }
    }

    // Tier 3: Exact short aliases.
    if let Some(&(_, domain)) = POPULAR_SHORT_ALIASES
        .iter()
        .find(|&&(alias, _)| alias == q_lower.as_str())
    {
        return Some(domain.to_owned());
    }

    // Tier 4: Popular domains (2+ chars prefix match) or single-letter top-site fallback.
    if q_lower.len() >= 2 {
        if let Some(&domain) = POPULAR_NAV_DOMAINS
            .iter()
            .find(|&&domain| domain.starts_with(q_lower.as_str()))
        {
            return Some(domain.to_owned());
        }
    } else if let Some(ch) = q_lower.chars().next()
        && ch.is_ascii()
        && let Some(&(_, domain)) = POPULAR_SINGLE_LETTER_DOMAINS
            .iter()
            .find(|&&(letter, _)| letter == ch)
    {
        return Some(domain.to_owned());
    }

    None
}

fn is_search_engine_results_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    if !lower.contains("/search?") {
        return false;
    }
    let Some((host, _)) = try_extract_http_host_span(url) else {
        return false;
    };
    let h = host.to_ascii_lowercase();
    is_google_search_host(&h)
        || h == "bing.com"
        || h.ends_with(".bing.com")
        || h == "duckduckgo.com"
        || h.ends_with(".duckduckgo.com")
        || h == "yahoo.com"
        || h.ends_with(".yahoo.com")
}

/// Merges local omnibox suggestions with live search completions, preserving up to 3 strong
/// local matches (`OpenTab`, `Bookmark`, `Exact`, or top-match `Prefix`).
pub fn merge_with_live_search(
    local_suggestions: &[AddressSuggestion],
    live_queries: &[String],
    query: &str,
    state: &BrowserState,
    maximum_results: usize,
) -> Vec<AddressSuggestion> {
    let normalized_query = sanitize_single_line(Some(query), MAXIMUM_QUERY_CHARACTERS_TO_MATCH);
    if live_queries.is_empty() || normalized_query.is_empty() {
        return local_suggestions.to_vec();
    }

    let provider_id = Some(state.search_provider_id.as_str());
    let base_search_url = create_search_url(&normalized_query, provider_id);
    if utf16_len(&base_search_url) > MAXIMUM_URL_LENGTH {
        return local_suggestions.to_vec();
    }

    let limit = maximum_results.clamp(1, MAXIMUM_RESULT_LIMIT);
    let search_provider = get_search_provider_name(provider_id);

    let mut merged: Vec<AddressSuggestion> = Vec::with_capacity(limit);
    let mut seen_targets: FxHashSet<String> = FxHashSet::default();
    let mut seen_urls: FxHashSet<UrlKey> = FxHashSet::default();

    // 1. Preserve up to 3 strong local matches.
    const MAX_STRONG_LOCAL_MATCHES: usize = 3;
    let strong_slot_budget = MAX_STRONG_LOCAL_MATCHES.min(limit.saturating_sub(1));
    let mut consumed_local = vec![false; local_suggestions.len()];

    for (i, candidate) in local_suggestions.iter().enumerate() {
        if merged.len() >= strong_slot_budget {
            break;
        }
        if candidate.is_search() {
            continue;
        }

        let is_strong_match = if i == 0 {
            candidate.is_top_match
                || matches!(
                    candidate.source,
                    AddressSuggestionSource::OpenTab | AddressSuggestionSource::Bookmark
                )
                || (!candidate.is_search_history
                    && matches!(
                        candidate.match_kind,
                        AddressSuggestionMatch::Exact | AddressSuggestionMatch::Prefix
                    ))
        } else {
            !candidate.is_search_history
                && (matches!(
                    candidate.source,
                    AddressSuggestionSource::OpenTab | AddressSuggestionSource::Bookmark
                ) || candidate.match_kind == AddressSuggestionMatch::Exact)
        };
        if !is_strong_match {
            continue;
        }
        if !candidate.navigation_target.is_empty()
            && !seen_urls.insert(UrlKey::from_str(&candidate.navigation_target))
        {
            continue;
        }

        seen_targets.insert(normalize_target_key(&candidate.accept_text));
        seen_targets.insert(normalize_target_key(&candidate.title));
        let mut cloned = candidate.clone();
        cloned.keyboard_index = merged.len();
        merged.push(cloned);
        consumed_local[i] = true;
    }

    // 2. Add high-quality live search suggestions.
    for live_query in live_queries {
        if merged.len() >= limit - 1 {
            break;
        }
        let trimmed_live =
            sanitize_single_line(Some(live_query), MAXIMUM_QUERY_CHARACTERS_TO_MATCH);
        if trimmed_live.is_empty() || eq_ignore_case(&trimmed_live, &normalized_query) {
            continue;
        }
        if !seen_targets.insert(normalize_target_key(&trimmed_live)) {
            continue;
        }

        let live_search_url = create_search_url(&trimmed_live, provider_id);
        if utf16_len(&live_search_url) > MAXIMUM_URL_LENGTH
            || !seen_urls.insert(UrlKey::from_str(&live_search_url))
        {
            continue;
        }

        merged.push(AddressSuggestion {
            keyboard_index: merged.len(),
            source: AddressSuggestionSource::Search,
            match_kind: AddressSuggestionMatch::Search,
            title: trimmed_live.clone(),
            detail: format!("{search_provider} search"),
            accept_text: trimmed_live,
            navigation_target: live_search_url,
            is_top_match: false,
            is_search_history: false,
        });
    }

    // 3. Add remaining local candidates if there is room.
    for (local_index, local) in local_suggestions.iter().enumerate() {
        if merged.len() >= limit - 1 {
            break;
        }
        if consumed_local[local_index] || local.is_search() {
            continue;
        }
        if !local.navigation_target.is_empty()
            && !seen_urls.insert(UrlKey::from_str(&local.navigation_target))
        {
            continue;
        }
        let accept_key = normalize_target_key(&local.accept_text);
        let title_key = normalize_target_key(&local.title);
        if seen_targets.contains(&accept_key) || seen_targets.contains(&title_key) {
            continue;
        }

        seen_targets.insert(accept_key);
        let mut cloned = local.clone();
        cloned.keyboard_index = merged.len();
        merged.push(cloned);
    }

    // 4. Always ensure the bottom row is the primary search action for the typed query.
    let final_index = merged.len();
    merged.push(AddressSuggestion {
        keyboard_index: final_index,
        source: AddressSuggestionSource::Search,
        match_kind: AddressSuggestionMatch::Search,
        title: format!(
            "Search {search_provider} for \u{201c}{}\u{201d}",
            compact_for_display(&normalized_query)
        ),
        detail: format!("{search_provider} search"),
        accept_text: normalized_query,
        navigation_target: base_search_url,
        is_top_match: false,
        is_search_history: false,
    });

    merged
}

#[inline]
fn normalize_target_key(value: &str) -> String {
    if value.is_ascii() {
        value.to_ascii_uppercase()
    } else {
        value.chars().flat_map(char::to_uppercase).collect()
    }
}

fn compute_state_fingerprint(state: &BrowserState) -> u64 {
    let mut hasher = FxHasher::default();

    let bookmarks = &state.bookmarks[..state.bookmarks.len().min(MAXIMUM_BOOKMARKS_TO_SCAN)];
    bookmarks.len().hash(&mut hasher);
    for b in bookmarks {
        b.title.hash(&mut hasher);
        b.url.hash(&mut hasher);
    }

    let history = &state.history[..state.history.len().min(MAXIMUM_HISTORY_ITEMS_TO_SCAN)];
    history.len().hash(&mut hasher);
    for h in history {
        h.title.hash(&mut hasher);
        h.url.hash(&mut hasher);
    }

    state.dismissed_suggestion_urls.len().hash(&mut hasher);
    for url in &state.dismissed_suggestion_urls {
        url.hash(&mut hasher);
    }

    state.suggestion_usage.len().hash(&mut hasher);
    for usage in &state.suggestion_usage {
        usage.url.hash(&mut hasher);
        usage.accepted_count.hash(&mut hasher);
        usage.last_accepted_utc.as_nanosecond().hash(&mut hasher);
    }

    hasher.finish()
}

fn build_indexed_entries(state: &BrowserState) -> Arc<[IndexedEntry]> {
    let bookmarks = &state.bookmarks[..state.bookmarks.len().min(MAXIMUM_BOOKMARKS_TO_SCAN)];
    let history = &state.history[..state.history.len().min(MAXIMUM_HISTORY_ITEMS_TO_SCAN)];

    let dismissed_urls: FxHashSet<UrlKey> = state
        .dismissed_suggestion_urls
        .iter()
        .map(|u| UrlKey::from_str(u))
        .collect();
    let usage_by_url = build_suggestion_usage_lookup(&state.suggestion_usage);

    let mut entries = Vec::with_capacity(bookmarks.len() + history.len());

    for (index, item) in bookmarks.iter().enumerate() {
        append_bookmark_candidate(&mut entries, item, index, &dismissed_urls, &usage_by_url);
    }
    for (index, item) in history.iter().enumerate() {
        append_history_candidate(&mut entries, item, index, &dismissed_urls, &usage_by_url);
    }

    Arc::from(entries)
}

fn append_bookmark_candidate(
    entries: &mut Vec<IndexedEntry>,
    item: &BookmarkEntry,
    source_index: usize,
    dismissed_urls: &FxHashSet<UrlKey>,
    usage_by_url: &FxHashMap<UrlKey, SuggestionUsageScore>,
) {
    append_indexed_entry(
        entries,
        &item.title,
        &item.url,
        AddressSuggestionSource::Bookmark,
        source_index,
        dismissed_urls,
        usage_by_url,
    );
}

fn append_history_candidate(
    entries: &mut Vec<IndexedEntry>,
    item: &HistoryEntry,
    source_index: usize,
    dismissed_urls: &FxHashSet<UrlKey>,
    usage_by_url: &FxHashMap<UrlKey, SuggestionUsageScore>,
) {
    append_indexed_entry(
        entries,
        &item.title,
        &item.url,
        AddressSuggestionSource::History,
        source_index,
        dismissed_urls,
        usage_by_url,
    );
}

fn append_indexed_entry(
    entries: &mut Vec<IndexedEntry>,
    raw_title: &str,
    url: &str,
    source: AddressSuggestionSource,
    source_index: usize,
    dismissed_urls: &FxHashSet<UrlKey>,
    usage_by_url: &FxHashMap<UrlKey, SuggestionUsageScore>,
) {
    if url.trim().is_empty()
        || utf16_len(url) > MAXIMUM_URL_LENGTH
        || url.chars().any(char::is_control)
    {
        return;
    }

    let Ok(parsed_url) = Url::parse(url) else {
        return;
    };
    if !matches!(parsed_url.scheme(), "http" | "https")
        || parsed_url.host_str().is_none_or(|h| h.trim().is_empty())
        || is_legacy_duckduckgo_search_url(url)
    {
        return;
    }

    let url_key = UrlKey::Parsed(parsed_url.clone());
    if dismissed_urls.contains(&url_key) {
        return;
    }

    let mut is_search_query = false;
    let mut search_provider_name = String::new();
    let title = if source == AddressSuggestionSource::History
        && let Some((query_text, provider_name)) = try_extract_search_engine_query(&parsed_url)
    {
        let sanitized_query =
            sanitize_single_line(Some(&query_text), MAXIMUM_TITLE_CHARACTERS_TO_MATCH);
        if !sanitized_query.is_empty() {
            is_search_query = true;
            search_provider_name = provider_name;
            sanitized_query
        } else {
            format_url_for_display(Some(url), MAXIMUM_TITLE_CHARACTERS_TO_MATCH)
        }
    } else if raw_title.trim().is_empty() {
        format_url_for_display(Some(url), MAXIMUM_TITLE_CHARACTERS_TO_MATCH)
    } else {
        raw_title.to_owned()
    };

    let raw_host = parsed_url.host_str().unwrap_or("");
    let host = strip_www_prefix(raw_host).to_owned();
    let is_root_host = parsed_url.path().len() <= 1 && parsed_url.query().is_none_or(str::is_empty);

    let usage = usage_by_url.get(&url_key).copied().unwrap_or_default();
    let url_hash = hash_parsed_url(&parsed_url);
    let is_ascii_searchable = title.is_ascii() && url.is_ascii() && host.is_ascii();
    let title_span = truncate(&title, MAXIMUM_TITLE_CHARACTERS_TO_MATCH);
    let title_span_byte_len = title_span.len();
    let url_span_byte_len = truncate(url, MAXIMUM_URL_CHARACTERS_TO_MATCH).len();
    let noisy_title = is_noisy_title(title_span);

    let (title_lower, url_lower, host_lower, url_without_scheme_offset, url_without_www_offset) =
        if is_ascii_searchable {
            let title_lower = title.to_ascii_lowercase();
            let url_lower = url.to_ascii_lowercase();
            let host_lower = host.to_ascii_lowercase();
            let scheme_off = if url_lower.starts_with("https://") {
                8
            } else if url_lower.starts_with("http://") {
                7
            } else {
                0
            };
            let www_off = if url_lower[scheme_off..].starts_with("www.") {
                scheme_off + 4
            } else {
                scheme_off
            };
            (title_lower, url_lower, host_lower, scheme_off, www_off)
        } else {
            (String::new(), String::new(), String::new(), 0, 0)
        };

    entries.push(IndexedEntry {
        source,
        source_index,
        title,
        url: url.to_owned(),
        formatted_url: format_url_for_display(Some(url), MAXIMUM_URL_CHARACTERS_TO_DISPLAY),
        url_hash,
        accepted_count: usage.accepted_count,
        last_accepted_utc: usage.last_accepted_utc,
        is_search_query,
        search_provider_name,
        host,
        is_root_host,
        title_lower,
        title_span_byte_len,
        url_lower,
        url_span_byte_len,
        url_without_scheme_offset,
        url_without_www_offset,
        host_lower,
        is_ascii_searchable,
        is_noisy_title: noisy_title,
    });
}

fn add_open_tab_candidates<'a>(
    open_tabs: &'a [OpenTabCandidate],
    query: &str,
    top_candidates: &mut Vec<Candidate<'a>>,
    top_candidate_limit: usize,
) -> FxHashSet<UrlKey> {
    let mut matched_urls: FxHashSet<UrlKey> = FxHashSet::default();
    let scan_count = open_tabs.len().min(MAXIMUM_OPEN_TABS_TO_SCAN);

    for (index, tab) in open_tabs.iter().take(scan_count).enumerate() {
        if tab.is_selected
            || tab.url.trim().is_empty()
            || utf16_len(&tab.url) > MAXIMUM_URL_LENGTH
            || tab.url.chars().any(char::is_control)
            || eq_ignore_case(&tab.url, START_PAGE_URL)
        {
            continue;
        }
        let Some((host_span, mut is_root_host)) = try_extract_http_host_span(&tab.url) else {
            continue;
        };

        let raw_title = if tab.title.trim().is_empty() {
            tab.url.as_str()
        } else {
            tab.title.as_str()
        };
        let Some(mut match_res) =
            classify(query, raw_title, &tab.url, host_span, is_root_host, false)
        else {
            continue;
        };

        if top_candidates.len() == top_candidate_limit {
            let worst = &top_candidates[top_candidates.len() - 1];
            if match_res.kind > worst.match_kind
                || (match_res.kind == worst.match_kind && match_res.quality >= worst.quality)
            {
                continue;
            }
        }

        let Ok(parsed_url) = Url::parse(&tab.url) else {
            continue;
        };
        if !matches!(parsed_url.scheme(), "http" | "https")
            || parsed_url.host_str().is_none_or(|h| h.trim().is_empty())
        {
            continue;
        }

        let formatted_url =
            format_url_for_display(Some(&tab.url), MAXIMUM_URL_CHARACTERS_TO_DISPLAY);
        let mut title = if tab.title.trim().is_empty() {
            format_url_for_display(Some(&tab.url), MAXIMUM_TITLE_CHARACTERS_TO_MATCH)
        } else {
            sanitize_single_line(Some(&tab.title), MAXIMUM_TITLE_CHARACTERS_TO_MATCH)
        };
        if title.is_empty() {
            title = format_url_for_display(Some(&tab.url), MAXIMUM_TITLE_CHARACTERS_TO_MATCH);
        }

        let host = strip_www_prefix(parsed_url.host_str().unwrap_or(""));
        is_root_host = parsed_url.path().len() <= 1 && parsed_url.query().is_none_or(str::is_empty);
        if title != raw_title || !eq_ignore_case(host_span, host) {
            let Some(reclassified) = classify(query, &title, &tab.url, host, is_root_host, false)
            else {
                continue;
            };
            match_res = reclassified;
        }

        let url_key = UrlKey::Parsed(parsed_url.clone());
        if !matched_urls.insert(url_key) {
            continue;
        }

        let candidate = Candidate {
            source: AddressSuggestionSource::OpenTab,
            match_kind: match_res.kind,
            quality: match_res.quality,
            source_index: index,
            title: Cow::Owned(title),
            url: Cow::Borrowed(&tab.url),
            formatted_url: Cow::Owned(formatted_url),
            accepted_count: 0,
            last_accepted_utc: Timestamp::UNIX_EPOCH,
            url_hash: hash_parsed_url(&parsed_url),
            is_search_query: false,
            search_provider_name: Cow::Borrowed(""),
        };
        add_top_candidate(candidate, top_candidates, top_candidate_limit);
    }

    matched_urls
}

struct PreparedQuery<'a> {
    raw: &'a str,
    utf16_len: usize,
    is_ascii: bool,
    lower: String,
}

impl<'a> PreparedQuery<'a> {
    fn new(raw: &'a str) -> Self {
        let is_ascii = raw.is_ascii();
        let (utf16_len, lower) = if is_ascii {
            (raw.len(), raw.to_ascii_lowercase())
        } else {
            (utf16_len(raw), String::new())
        };
        Self {
            raw,
            utf16_len,
            is_ascii,
            lower,
        }
    }
}

#[inline]
fn has_word_prefix_lower_ascii(
    haystack_bytes: &[u8],
    needle_len: usize,
    finder: &memmem::Finder<'_>,
) -> bool {
    if needle_len == 0 || haystack_bytes.len() <= needle_len {
        return false;
    }
    let mut offset = 1usize;
    while offset + needle_len <= haystack_bytes.len() {
        let Some(rel) = finder.find(&haystack_bytes[offset..]) else {
            return false;
        };
        let pos = offset + rel;
        if !haystack_bytes[pos - 1].is_ascii_alphanumeric() {
            return true;
        }
        offset = pos + 1;
    }
    false
}

#[inline]
fn is_subsequence_lower_ascii(needle: &[u8], haystack: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    if needle.len() > haystack.len() {
        return false;
    }
    let mut pos = 0usize;
    for &b in needle {
        let Some(rel) = memchr::memchr(b, &haystack[pos..]) else {
            return false;
        };
        pos += rel + 1;
    }
    true
}

#[inline]
fn classify_indexed(
    indexed: &IndexedEntry,
    pq: &PreparedQuery<'_>,
    finder: Option<&memmem::Finder<'_>>,
) -> Option<MatchResult> {
    if !(pq.is_ascii && indexed.is_ascii_searchable) {
        return classify(
            pq.raw,
            &indexed.title,
            &indexed.url,
            &indexed.host,
            indexed.is_root_host,
            indexed.is_search_query,
        );
    }

    let q = pq.lower.as_str();
    if indexed.title_lower == q {
        return Some(MatchResult::new(AddressSuggestionMatch::Exact, 0));
    }

    let q_trimmed = q.trim_end_matches('/');
    let url_trimmed = indexed.url_lower.trim_end_matches('/');
    if url_trimmed == q_trimmed
        || url_trimmed
            .get(indexed.url_without_scheme_offset..)
            .is_some_and(|s| s == q_trimmed)
        || url_trimmed
            .get(indexed.url_without_www_offset..)
            .is_some_and(|s| s == q_trimmed)
    {
        return Some(MatchResult::new(AddressSuggestionMatch::Exact, 1));
    }

    if pq.utf16_len > MAXIMUM_QUERY_CHARACTERS_TO_MATCH {
        return None;
    }

    if indexed.host_lower.starts_with(q) {
        return Some(MatchResult::new(
            AddressSuggestionMatch::Prefix,
            if indexed.is_root_host { 0 } else { 1 },
        ));
    }

    let title_span = &indexed.title_lower[..indexed.title_span_byte_len];
    if title_span.starts_with(q) {
        if indexed.is_search_query {
            return Some(MatchResult::new(AddressSuggestionMatch::Prefix, 1));
        }
        if !indexed.is_noisy_title {
            return Some(MatchResult::new(
                AddressSuggestionMatch::Prefix,
                if indexed.is_root_host { 0 } else { 1 },
            ));
        }
        return Some(MatchResult::new(AddressSuggestionMatch::Prefix, 3));
    }

    let finder = finder.expect("ASCII prepared query always has memmem finder");
    let title_bytes = title_span.as_bytes();
    if has_word_prefix_lower_ascii(title_bytes, q.len(), finder) {
        return Some(MatchResult::new(
            AddressSuggestionMatch::Prefix,
            if indexed.is_noisy_title { 3 } else { 2 },
        ));
    }

    let url_span = &indexed.url_lower[..indexed.url_span_byte_len];
    if url_span.starts_with(q)
        || url_span
            .get(indexed.url_without_scheme_offset..)
            .is_some_and(|s| s.starts_with(q))
        || url_span
            .get(indexed.url_without_www_offset..)
            .is_some_and(|s| s.starts_with(q))
    {
        return Some(MatchResult::new(AddressSuggestionMatch::Prefix, 2));
    }

    if finder.find(title_bytes).is_some() {
        return Some(MatchResult::new(AddressSuggestionMatch::Fuzzy, 0));
    }

    let url_bytes = url_span.as_bytes();
    if finder.find(url_bytes).is_some() {
        return Some(MatchResult::new(AddressSuggestionMatch::Fuzzy, 1));
    }

    if pq.utf16_len >= 3 && is_subsequence_lower_ascii(q.as_bytes(), title_bytes) {
        return Some(MatchResult::new(AddressSuggestionMatch::Fuzzy, 2));
    }

    if pq.utf16_len >= 3
        && let Some(no_scheme) = url_span.get(indexed.url_without_scheme_offset..)
        && is_subsequence_lower_ascii(q.as_bytes(), no_scheme.as_bytes())
    {
        return Some(MatchResult::new(AddressSuggestionMatch::Fuzzy, 3));
    }

    None
}

fn add_indexed_candidate<'a>(
    indexed: &'a IndexedEntry,
    pq: &PreparedQuery<'_>,
    finder: Option<&memmem::Finder<'_>>,
    top_candidates: &mut Vec<Candidate<'a>>,
    top_candidate_limit: usize,
) {
    let Some(match_res) = classify_indexed(indexed, pq, finder) else {
        return;
    };

    let candidate = Candidate {
        source: indexed.source,
        match_kind: match_res.kind,
        quality: match_res.quality,
        source_index: indexed.source_index,
        title: Cow::Borrowed(&indexed.title),
        url: Cow::Borrowed(&indexed.url),
        formatted_url: Cow::Borrowed(&indexed.formatted_url),
        accepted_count: indexed.accepted_count,
        last_accepted_utc: indexed.last_accepted_utc,
        url_hash: indexed.url_hash,
        is_search_query: indexed.is_search_query,
        search_provider_name: Cow::Borrowed(&indexed.search_provider_name),
    };
    add_top_candidate(candidate, top_candidates, top_candidate_limit);
}

fn add_top_candidate<'a>(
    candidate: Candidate<'a>,
    top_candidates: &mut Vec<Candidate<'a>>,
    top_candidate_limit: usize,
) {
    if top_candidates.len() == top_candidate_limit
        && compare_candidates(&candidate, &top_candidates[top_candidates.len() - 1])
            != Ordering::Less
    {
        return;
    }

    if let Some(existing_index) = top_candidates
        .iter()
        .position(|existing| urls_equal_candidates(existing, &candidate))
    {
        if compare_candidates(&candidate, &top_candidates[existing_index]) != Ordering::Less {
            return;
        }
        top_candidates.remove(existing_index);
    } else if top_candidates.len() == top_candidate_limit {
        top_candidates.pop();
    }

    let mut insertion_index = top_candidates.len();
    while insertion_index > 0
        && compare_candidates(&candidate, &top_candidates[insertion_index - 1]) == Ordering::Less
    {
        insertion_index -= 1;
    }
    top_candidates.insert(insertion_index, candidate);
}

fn urls_equal_candidates(left: &Candidate<'_>, right: &Candidate<'_>) -> bool {
    if left.url_hash != right.url_hash {
        return false;
    }
    if left.url == right.url {
        return true;
    }
    url_equals(&left.url, &right.url)
}

fn compare_candidates(left: &Candidate<'_>, right: &Candidate<'_>) -> Ordering {
    left.match_kind
        .cmp(&right.match_kind)
        .then_with(|| {
            let left_open = left.source == AddressSuggestionSource::OpenTab;
            let right_open = right.source == AddressSuggestionSource::OpenTab;
            right_open.cmp(&left_open)
        })
        .then_with(|| right.accepted_count.cmp(&left.accepted_count))
        .then_with(|| right.last_accepted_utc.cmp(&left.last_accepted_utc))
        .then_with(|| left.quality.cmp(&right.quality))
        .then_with(|| left.source.cmp(&right.source))
        .then_with(|| left.source_index.cmp(&right.source_index))
        .then_with(|| cmp_ignore_case(&left.url, &right.url))
}

fn classify(
    query: &str,
    title: &str,
    url: &str,
    host: &str,
    is_root_host: bool,
    is_search_query: bool,
) -> Option<MatchResult> {
    if eq_ignore_case(title, query) {
        return Some(MatchResult::new(AddressSuggestionMatch::Exact, 0));
    }

    if url_equals_input(url, query) {
        return Some(MatchResult::new(AddressSuggestionMatch::Exact, 1));
    }

    if utf16_len(query) > MAXIMUM_QUERY_CHARACTERS_TO_MATCH {
        return None;
    }

    let title_span = truncate(title, MAXIMUM_TITLE_CHARACTERS_TO_MATCH);
    let url_span = truncate(url, MAXIMUM_URL_CHARACTERS_TO_MATCH);

    // 1. Host Prefix Matches
    if starts_with_ignore_case(host, query) {
        return Some(MatchResult::new(
            AddressSuggestionMatch::Prefix,
            if is_root_host { 0 } else { 1 },
        ));
    }

    // 2. Clean Site Title or Search Query Prefix Matches
    if starts_with_ignore_case(title_span, query) {
        if is_search_query {
            return Some(MatchResult::new(AddressSuggestionMatch::Prefix, 1));
        }
        if !is_noisy_title(title_span) {
            return Some(MatchResult::new(
                AddressSuggestionMatch::Prefix,
                if is_root_host { 0 } else { 1 },
            ));
        }
        return Some(MatchResult::new(AddressSuggestionMatch::Prefix, 3));
    }

    if has_word_prefix(title_span, query) {
        return Some(MatchResult::new(
            AddressSuggestionMatch::Prefix,
            if is_noisy_title(title_span) { 3 } else { 2 },
        ));
    }

    if url_starts_with_input(url_span, query) {
        return Some(MatchResult::new(AddressSuggestionMatch::Prefix, 2));
    }

    if contains_ignore_case(title_span, query) {
        return Some(MatchResult::new(AddressSuggestionMatch::Fuzzy, 0));
    }

    if contains_ignore_case(url_span, query) {
        return Some(MatchResult::new(AddressSuggestionMatch::Fuzzy, 1));
    }

    let query_utf16_len = utf16_len(query);
    if query_utf16_len >= 3 && is_subsequence(query, title_span) {
        return Some(MatchResult::new(AddressSuggestionMatch::Fuzzy, 2));
    }

    if query_utf16_len >= 3 && is_subsequence(query, url_without_scheme(url_span)) {
        return Some(MatchResult::new(AddressSuggestionMatch::Fuzzy, 3));
    }

    None
}

#[inline]
fn is_noisy_title(title: &str) -> bool {
    let len = utf16_len(title);
    if len > 60 {
        return true;
    }
    if (title.contains(" - ") || title.contains(" | ")) && len > 35 {
        return true;
    }
    false
}

fn try_extract_http_host_span(url: &str) -> Option<(&str, bool)> {
    let rest = url.trim_start();
    let rest = if starts_with_ignore_case(rest, "https://") {
        &rest[8..]
    } else if starts_with_ignore_case(rest, "http://") {
        &rest[7..]
    } else {
        return None;
    };

    let authority_end = rest.find(['/', '?', '#']);
    let mut authority = match authority_end {
        Some(idx) => &rest[..idx],
        None => rest,
    };
    if authority.is_empty() {
        return None;
    }

    if let Some(at_idx) = authority.find('@') {
        authority = &authority[at_idx + 1..];
    }
    if authority.is_empty() {
        return None;
    }

    if !authority.starts_with('[')
        && let Some(colon_idx) = authority.find(':')
    {
        authority = &authority[..colon_idx];
    }
    if authority.is_empty() {
        return None;
    }

    let host = strip_www_prefix(authority);
    let path_and_query = match authority_end {
        Some(idx) => &rest[idx..],
        None => "",
    };
    let is_root_host = path_and_query.is_empty() || path_and_query == "/";
    Some((host, is_root_host))
}

#[inline]
fn strip_www_prefix(host: &str) -> &str {
    if host.len() >= 4 && host[..4].eq_ignore_ascii_case("www.") {
        &host[4..]
    } else {
        host
    }
}

#[inline]
fn url_without_scheme(value: &str) -> &str {
    if starts_with_ignore_case(value, "https://") {
        &value[8..]
    } else if starts_with_ignore_case(value, "http://") {
        &value[7..]
    } else {
        value
    }
}

#[inline]
fn equals_ignoring_trailing_slash(left: &str, right: &str) -> bool {
    eq_ignore_case(left.trim_end_matches('/'), right.trim_end_matches('/'))
}

fn url_equals_input(url: &str, query: &str) -> bool {
    if equals_ignoring_trailing_slash(url, query) {
        return true;
    }
    let without_scheme = url_without_scheme(url);
    if equals_ignoring_trailing_slash(without_scheme, query) {
        return true;
    }
    let without_www = strip_www_prefix(without_scheme);
    equals_ignoring_trailing_slash(without_www, query)
}

fn url_starts_with_input(url: &str, query: &str) -> bool {
    if starts_with_ignore_case(url, query) {
        return true;
    }
    let without_scheme = url_without_scheme(url);
    starts_with_ignore_case(without_scheme, query)
        || starts_with_ignore_case(strip_www_prefix(without_scheme), query)
}

#[inline]
fn compact_for_display(query: &str) -> String {
    truncate_with_ellipsis(query, MAXIMUM_DISPLAY_QUERY_CHARACTERS)
}

fn can_be_host_prefix(value: &str) -> bool {
    for ch in value.chars() {
        if ch <= '\x20'
            || ch.is_whitespace()
            || matches!(
                ch,
                '/' | '\\'
                    | '?'
                    | '#'
                    | '@'
                    | ':'
                    | '!'
                    | '"'
                    | '\''
                    | '<'
                    | '>'
                    | '|'
                    | '*'
                    | '%'
                    | ';'
                    | ','
                    | '('
                    | ')'
                    | '{'
                    | '}'
                    | '['
                    | ']'
                    | '`'
                    | '^'
                    | '='
                    | '+'
                    | '&'
            )
        {
            return false;
        }
    }
    true
}

fn try_extract_search_engine_query(uri: &Url) -> Option<(String, String)> {
    let raw_host = uri.host_str()?;
    let host = strip_www_prefix(raw_host);
    let query = uri.query()?;

    if is_google_search_host(host) {
        if uri.path().eq_ignore_ascii_case("/search")
            && let Some(q) = try_get_query_param(query, "q")
        {
            return Some((q, "Google search".to_owned()));
        }
    } else if (host.eq_ignore_ascii_case("bing.com")
        || ends_with_ignore_ascii_case(host, ".bing.com"))
        && uri.path().eq_ignore_ascii_case("/search")
        && let Some(q) = try_get_query_param(query, "q")
    {
        return Some((q, "Bing search".to_owned()));
    } else if host.eq_ignore_ascii_case("duckduckgo.com")
        && uri.path().eq_ignore_ascii_case("/html")
        && let Some(q) = try_get_query_param(query, "q")
    {
        return Some((q, "DuckDuckGo search".to_owned()));
    }

    None
}

fn is_google_search_host(host: &str) -> bool {
    if host.eq_ignore_ascii_case("google.com") || ends_with_ignore_ascii_case(host, ".google.com") {
        return true;
    }
    if !starts_with_ignore_case(host, "google.") {
        return false;
    }
    let suffix = &host[7..];
    if is_two_ascii_letters(suffix) || suffix.eq_ignore_ascii_case("cat") {
        return true;
    }
    if starts_with_ignore_case(suffix, "co.") && is_two_ascii_letters(&suffix[3..]) {
        return true;
    }
    starts_with_ignore_case(suffix, "com.") && is_two_ascii_letters(&suffix[4..])
}

#[inline]
fn is_two_ascii_letters(value: &str) -> bool {
    let b = value.as_bytes();
    b.len() == 2 && b[0].is_ascii_alphabetic() && b[1].is_ascii_alphabetic()
}

#[inline]
fn ends_with_ignore_ascii_case(haystack: &str, suffix: &str) -> bool {
    haystack.len() >= suffix.len()
        && haystack[haystack.len() - suffix.len()..].eq_ignore_ascii_case(suffix)
}

fn try_get_query_param(query: &str, param_name: &str) -> Option<String> {
    let query = query.strip_prefix('?').unwrap_or(query);
    if query.is_empty() {
        return None;
    }
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let Some((key, raw_val)) = pair.split_once('=') else {
            continue;
        };
        if key.is_empty() || !key.eq_ignore_ascii_case(param_name) {
            continue;
        }
        let plus_decoded = raw_val.replace('+', " ");
        let unescaped = unescape_data_string_or_raw(&plus_decoded);
        let trimmed = unescaped.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
        return None;
    }
    None
}

fn unescape_data_string_or_raw(value: &str) -> String {
    if !value.contains('%') {
        return value.to_owned();
    }
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return value.to_owned();
            }
            let Some(hi) = hex_val(bytes[i + 1]) else {
                return value.to_owned();
            };
            let Some(lo) = hex_val(bytes[i + 2]) else {
                return value.to_owned();
            };
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| value.to_owned())
}

#[inline]
fn hex_val(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn build_suggestion_usage_lookup(
    usage_entries: &[AddressSuggestionUsage],
) -> FxHashMap<UrlKey, SuggestionUsageScore> {
    let mut usage_by_url: FxHashMap<UrlKey, SuggestionUsageScore> = FxHashMap::default();
    if usage_entries.is_empty() {
        return usage_by_url;
    }

    for usage in usage_entries {
        if usage.url.trim().is_empty() || !is_http_url(&usage.url) {
            continue;
        }
        let last_accepted = if usage.last_accepted_utc == CSHARP_MIN_TIMESTAMP {
            Timestamp::UNIX_EPOCH
        } else {
            usage.last_accepted_utc
        };
        let score = SuggestionUsageScore {
            accepted_count: usage.accepted_count.max(1),
            last_accepted_utc: last_accepted,
        };

        let key = UrlKey::from_str(&usage.url);
        match usage_by_url.get_mut(&key) {
            Some(existing) => {
                if score.accepted_count > existing.accepted_count
                    || (score.accepted_count == existing.accepted_count
                        && score.last_accepted_utc > existing.last_accepted_utc)
                {
                    *existing = score;
                }
            }
            None => {
                usage_by_url.insert(key, score);
            }
        }
    }

    usage_by_url
}

fn hash_parsed_url(uri: &Url) -> u64 {
    let mut hasher = FxHasher::default();
    uri.scheme().hash(&mut hasher);
    uri.host_str().unwrap_or("").hash(&mut hasher);
    uri.port_or_known_default().hash(&mut hasher);
    uri.username().hash(&mut hasher);
    uri.password().hash(&mut hasher);
    uri.path().hash(&mut hasher);
    uri.query().hash(&mut hasher);
    uri.fragment().hash(&mut hasher);
    hasher.finish()
}

#[derive(Clone)]
enum UrlKey {
    Parsed(Url),
    Raw(String),
}

impl UrlKey {
    fn from_str(value: &str) -> Self {
        if !value.chars().any(char::is_control)
            && let Ok(uri) = Url::parse(value)
        {
            return Self::Parsed(uri);
        }
        Self::Raw(value.to_owned())
    }
}

impl PartialEq for UrlKey {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Parsed(l), Self::Parsed(r)) => {
                l.scheme().eq_ignore_ascii_case(r.scheme())
                    && match (l.host_str(), r.host_str()) {
                        (Some(lh), Some(rh)) => lh.eq_ignore_ascii_case(rh),
                        (None, None) => true,
                        _ => false,
                    }
                    && l.port_or_known_default() == r.port_or_known_default()
                    && l.username() == r.username()
                    && l.password() == r.password()
                    && l.path() == r.path()
                    && l.query() == r.query()
                    && l.fragment() == r.fragment()
            }
            (Self::Raw(l), Self::Raw(r)) => l == r,
            _ => false,
        }
    }
}

impl Eq for UrlKey {}

impl Hash for UrlKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        match self {
            Self::Parsed(uri) => {
                0u8.hash(state);
                hash_parsed_url(uri).hash(state);
            }
            Self::Raw(raw) => {
                1u8.hash(state);
                raw.hash(state);
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct SuggestionUsageScore {
    accepted_count: i32,
    last_accepted_utc: Timestamp,
}

impl Default for SuggestionUsageScore {
    fn default() -> Self {
        Self {
            accepted_count: 0,
            last_accepted_utc: Timestamp::UNIX_EPOCH,
        }
    }
}

#[derive(Debug, Clone)]
struct Candidate<'a> {
    source: AddressSuggestionSource,
    match_kind: AddressSuggestionMatch,
    quality: i32,
    source_index: usize,
    title: Cow<'a, str>,
    url: Cow<'a, str>,
    formatted_url: Cow<'a, str>,
    accepted_count: i32,
    last_accepted_utc: Timestamp,
    url_hash: u64,
    is_search_query: bool,
    search_provider_name: Cow<'a, str>,
}

#[derive(Debug, Clone, Copy)]
struct MatchResult {
    kind: AddressSuggestionMatch,
    quality: i32,
}

impl MatchResult {
    const fn new(kind: AddressSuggestionMatch, quality: i32) -> Self {
        Self { kind, quality }
    }
}
