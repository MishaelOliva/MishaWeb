//! Bounded normalization for `BrowserState` matching `BrowserStateStore.NormalizeForPersistence`.

use std::collections::{HashMap, HashSet};

use jiff::Timestamp;
use misha_policy::{
    AudioInputPolicy, AudioOutputPolicy, MAXIMUM_SITE_ZOOM as POLICY_MAX_SITE_ZOOM,
    MAXIMUM_URL_LENGTH as POLICY_MAX_URL_LENGTH, MINIMUM_SITE_ZOOM as POLICY_MIN_SITE_ZOOM,
    START_PAGE_URL, SiteZoomEntry, is_http_url, normalize_exact_host, normalize_search_provider_id,
    sanitize_single_line, truncate, url_equals,
};

use crate::schema::{
    AddressSuggestionUsage, BookmarkEntry, BrowserState, CSHARP_MIN_TIMESTAMP, ClosedTabEntry,
    HistoryEntry, PinnedStartPageLink, RecentDownloadEntry, SavedMultiViewLayout,
    SavedSessionEntry, SavedSessionTab, SavedWindowPlacement, SavedWindowPresentation,
};

pub const MAXIMUM_OPEN_TABS: usize = 128;
pub const MAXIMUM_URL_LENGTH: usize = POLICY_MAX_URL_LENGTH;
pub const MAXIMUM_TITLE_LENGTH: usize = 512;
pub const MAXIMUM_SETTINGS_BYTES: usize = 16 * 1024 * 1024;
pub const MAXIMUM_BOOKMARKS: usize = 200;
pub const MAXIMUM_HISTORY_ENTRIES: usize = 300;
pub const MAXIMUM_PINNED_START_PAGE_LINKS: usize = 3;
pub const MAXIMUM_ADBLOCK_EXCEPTION_HOSTS: usize = 200;
pub const MAXIMUM_DISMISSED_SUGGESTIONS: usize = 300;
pub const MAXIMUM_SUGGESTION_USAGE_ENTRIES: usize = 300;
pub const MAXIMUM_KEEP_AWAKE_HOSTS: usize = 200;
pub const MAXIMUM_PINNED_OPEN_TABS: usize = MAXIMUM_OPEN_TABS;
pub const MAXIMUM_NAMED_SESSIONS: usize = 20;
pub const MAXIMUM_SESSION_TABS: usize = 64;
pub const MAXIMUM_SESSION_NAME_LENGTH: usize = 80;
pub const MAXIMUM_RECENTLY_CLOSED: usize = 20;
pub const MAXIMUM_SITE_ZOOM_ENTRIES: usize = 200;
pub const MAXIMUM_MUTED_HOSTS: usize = 200;
pub const MAXIMUM_AUDIO_HOSTS: usize = 200;
pub const MAXIMUM_MICROPHONE_HOSTS: usize = 200;
pub const MAXIMUM_RECENT_DOWNLOADS: usize = 50;
pub const MAXIMUM_DARK_MODE_EXCLUDED_HOSTS: usize = 200;
pub const MINIMUM_SITE_ZOOM: f64 = POLICY_MIN_SITE_ZOOM;
pub const MAXIMUM_SITE_ZOOM: f64 = POLICY_MAX_SITE_ZOOM;

/// Unicode Format (`Cf`) scalar ranges at or above U+00AD, matching .NET `UnicodeCategory.Format`.
const FORMAT_CHAR_RANGES: &[(u32, u32)] = &[
    (0x00AD, 0x00AD),
    (0x0600, 0x0605),
    (0x061C, 0x061C),
    (0x06DD, 0x06DD),
    (0x070F, 0x070F),
    (0x0890, 0x0891),
    (0x08E2, 0x08E2),
    (0x180E, 0x180E),
    (0x200B, 0x200F),
    (0x202A, 0x202E),
    (0x2060, 0x2064),
    (0x2066, 0x206F),
    (0xFEFF, 0xFEFF),
    (0xFFF9, 0xFFFB),
    (0x110BD, 0x110BD),
    (0x110CD, 0x110CD),
    (0x13430, 0x1343F),
    (0x1BCA0, 0x1BCA3),
    (0x1D173, 0x1D17A),
    (0xE0001, 0xE0001),
    (0xE0020, 0xE007F),
];

/// Sanitizes a title string: collapses whitespace/control chars to single ASCII spaces,
/// strips unpaired surrogates (`\u{FFFD}`) and `Cf` format chars, and caps at 512 UTF-16 units.
pub fn sanitize_title(value: Option<&str>) -> String {
    let Some(value) = value else {
        return String::new();
    };
    if value.trim().is_empty() {
        return String::new();
    }
    if is_already_clean_title(value) {
        return value.to_owned();
    }

    let mut title = String::with_capacity(value.len().min(MAXIMUM_TITLE_LENGTH * 3));
    let mut title_utf16 = 0usize;
    let mut pending_space = false;

    for ch in value.chars() {
        if ch.is_control() || ch.is_whitespace() {
            pending_space = !title.is_empty();
            continue;
        }
        if ch == '\u{FFFD}' || is_unicode_format_char(ch) {
            continue;
        }

        let ch_utf16 = ch.len_utf16();
        let space_len = usize::from(pending_space && !title.is_empty());
        if title_utf16 + space_len + ch_utf16 > MAXIMUM_TITLE_LENGTH {
            break;
        }

        if space_len != 0 {
            title.push(' ');
        }
        pending_space = false;
        title.push(ch);
        title_utf16 += space_len + ch_utf16;
    }

    title.trim_end().to_owned()
}

/// Normalizes a named workspace session name, returning `None` if empty after sanitization.
pub fn normalize_session_name(value: Option<&str>) -> Option<String> {
    let normalized = sanitize_title(value);
    if normalized.is_empty() {
        return None;
    }
    let truncated = truncate(&normalized, MAXIMUM_SESSION_NAME_LENGTH).trim();
    if truncated.is_empty() {
        None
    } else {
        Some(truncated.to_owned())
    }
}

/// Normalizes `OpenTabs`, `ActiveTabIndex`, `PinnedOpenTabCount`, and `MultiViewLayout`.
pub fn normalize_open_tabs(state: &mut BrowserState) {
    let original_tabs = std::mem::take(&mut state.open_tabs);
    let original_active_index = normalize_active_tab_index(state.active_tab_index, &original_tabs);
    let max_pinned = i32::try_from(original_tabs.len()).unwrap_or(i32::MAX);
    let original_pinned_count = state.pinned_open_tab_count.clamp(0, max_pinned) as usize;

    let mut valid_tabs: Vec<(usize, String, bool)> = Vec::with_capacity(original_tabs.len());
    for (index, raw_url) in original_tabs.into_iter().enumerate() {
        let Some(url) = normalize_restorable_url(&raw_url) else {
            continue;
        };
        let is_pinned = index < original_pinned_count && !url.eq_ignore_ascii_case(START_PAGE_URL);
        valid_tabs.push((index, url, is_pinned));
    }

    let mut ordered_tabs: Vec<(usize, String, bool)> =
        Vec::with_capacity(valid_tabs.len().min(MAXIMUM_OPEN_TABS));
    for item in valid_tabs.iter().filter(|item| item.2) {
        if ordered_tabs.len() >= MAXIMUM_OPEN_TABS {
            break;
        }
        ordered_tabs.push((item.0, item.1.clone(), true));
    }
    for item in valid_tabs.into_iter().filter(|item| !item.2) {
        if ordered_tabs.len() >= MAXIMUM_OPEN_TABS {
            break;
        }
        ordered_tabs.push(item);
    }

    let normalized_active_index = original_active_index.and_then(|active| {
        ordered_tabs
            .iter()
            .position(|item| item.0 == active)
            .and_then(|pos| i32::try_from(pos).ok())
    });

    let pinned_count = ordered_tabs
        .iter()
        .take_while(|item| item.2)
        .count()
        .min(MAXIMUM_PINNED_OPEN_TABS);

    let normalized_mv = normalize_multi_view_layout(state.multi_view_layout.take(), &ordered_tabs);

    state.open_tabs = ordered_tabs.into_iter().map(|item| item.1).collect();
    state.active_tab_index = normalized_active_index;
    state.pinned_open_tab_count = i32::try_from(pinned_count).unwrap_or(i32::MAX);
    state.multi_view_layout = normalized_mv;
}

/// Normalizes all fields and collections of `state` in-place matching C# `NormalizeForPersistence`.
pub fn normalize_for_persistence(state: &mut BrowserState) {
    state.search_provider_id =
        normalize_search_provider_id(Some(&state.search_provider_id)).to_owned();

    normalize_open_tabs(state);

    state.bookmarks = normalize_bookmarks(&state.bookmarks);
    state.history = normalize_history(&state.history);
    state.pinned_start_page_links =
        normalize_pinned_start_page_links(&state.pinned_start_page_links);
    state.named_sessions = normalize_sessions(&state.named_sessions);
    state.recently_closed = normalize_recently_closed(&state.recently_closed);
    state.site_zoom = normalize_site_zoom(&state.site_zoom);
    state.muted_hosts = normalize_exact_host_list(&state.muted_hosts, MAXIMUM_MUTED_HOSTS);

    state.audio_output_policy = AudioOutputPolicy::from_u8(state.audio_output_policy.as_u8())
        .unwrap_or(AudioOutputPolicy::AllowAll);

    state.allowed_audio_hosts =
        normalize_exact_host_list(&state.allowed_audio_hosts, MAXIMUM_AUDIO_HOSTS);

    state.audio_input_policy = AudioInputPolicy::from_u8(state.audio_input_policy.as_u8())
        .unwrap_or(AudioInputPolicy::AskEveryTime);

    state.allowed_microphone_hosts =
        normalize_exact_host_list(&state.allowed_microphone_hosts, MAXIMUM_MICROPHONE_HOSTS);
    state.blocked_microphone_hosts =
        normalize_exact_host_list(&state.blocked_microphone_hosts, MAXIMUM_MICROPHONE_HOSTS);
    state.ad_block_exception_hosts = normalize_exact_host_list(
        &state.ad_block_exception_hosts,
        MAXIMUM_ADBLOCK_EXCEPTION_HOSTS,
    );
    state.dismissed_suggestion_urls = normalize_dismissed_urls(&state.dismissed_suggestion_urls);
    state.suggestion_usage = normalize_suggestion_usage(&state.suggestion_usage);
    state.keep_awake_hosts =
        normalize_exact_host_list(&state.keep_awake_hosts, MAXIMUM_KEEP_AWAKE_HOSTS);
    state.recent_downloads = normalize_recent_downloads(&state.recent_downloads);
    state.dark_mode_excluded_hosts = normalize_exact_host_list(
        &state.dark_mode_excluded_hosts,
        MAXIMUM_DARK_MODE_EXCLUDED_HOSTS,
    );
    state.window_placement = normalize_window_placement(state.window_placement.take());
}

fn is_already_clean_title(value: &str) -> bool {
    if value.encode_utf16().count() > MAXIMUM_TITLE_LENGTH {
        return false;
    }
    let mut chars = value.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    let last = value.chars().next_back().unwrap_or(first);
    if first <= ' ' || last <= ' ' || first.is_whitespace() || last.is_whitespace() {
        return false;
    }

    let mut previous_was_space = false;
    for ch in value.chars() {
        if ch > ' ' && ch < '\x7F' {
            previous_was_space = false;
            continue;
        }
        if ch == ' ' {
            if previous_was_space {
                return false;
            }
            previous_was_space = true;
            continue;
        }
        if ch < ' '
            || ch == '\u{FFFD}'
            || ch.is_control()
            || ch.is_whitespace()
            || is_unicode_format_char(ch)
        {
            return false;
        }
        previous_was_space = false;
    }

    true
}

fn is_unicode_format_char(ch: char) -> bool {
    let code = u32::from(ch);
    if code < 0x00AD {
        return false;
    }
    FORMAT_CHAR_RANGES
        .binary_search_by(|&(start, end)| {
            if code < start {
                std::cmp::Ordering::Greater
            } else if code > end {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .is_ok()
}

fn normalize_url_candidate(value: &str) -> Option<&str> {
    let trimmed = value.trim();
    if trimmed.is_empty()
        || trimmed.encode_utf16().count() > MAXIMUM_URL_LENGTH
        || trimmed.chars().any(char::is_control)
    {
        return None;
    }
    Some(trimmed)
}

fn normalize_http_url(value: &str) -> Option<String> {
    let candidate = normalize_url_candidate(value)?;
    if is_http_url(candidate) {
        Some(candidate.to_owned())
    } else {
        None
    }
}

fn normalize_restorable_url(value: &str) -> Option<String> {
    let candidate = normalize_url_candidate(value)?;
    if candidate.eq_ignore_ascii_case(START_PAGE_URL) {
        return Some(START_PAGE_URL.to_owned());
    }
    if is_http_url(candidate) {
        Some(candidate.to_owned())
    } else {
        None
    }
}

fn normalize_timestamp(value: Timestamp) -> Timestamp {
    if value == CSHARP_MIN_TIMESTAMP {
        Timestamp::UNIX_EPOCH
    } else {
        value
    }
}

fn url_bucket_key(url: &str) -> String {
    let Some(scheme_sep) = url.find("://") else {
        return url.to_owned();
    };
    let scheme = url[..scheme_sep].to_ascii_lowercase();
    let rest = &url[scheme_sep + 3..];
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    let host_only = if host_port.starts_with('[') {
        host_port
            .find(']')
            .map_or(host_port, |end| &host_port[..=end])
    } else {
        host_port.split(':').next().unwrap_or(host_port)
    };
    let norm_host =
        normalize_exact_host(Some(host_only)).unwrap_or_else(|| host_only.to_ascii_lowercase());
    format!("{scheme}://{norm_host}")
}

fn dedup_by_url_into<T, F>(items: impl Iterator<Item = T>, get_url: F, limit: usize) -> Vec<T>
where
    F: Fn(&T) -> &str,
{
    let mut out = Vec::new();
    let mut buckets: HashMap<String, Vec<usize>> = HashMap::new();
    for item in items {
        if out.len() >= limit {
            break;
        }
        let bucket_key = url_bucket_key(get_url(&item));
        let indices = buckets.entry(bucket_key).or_default();
        let candidate_url = get_url(&item);
        if indices
            .iter()
            .any(|&existing_idx| url_equals(candidate_url, get_url(&out[existing_idx])))
        {
            continue;
        }
        indices.push(out.len());
        out.push(item);
    }
    out
}

fn normalize_bookmarks(entries: &[BookmarkEntry]) -> Vec<BookmarkEntry> {
    let valid = entries.iter().filter_map(|item| {
        let url = normalize_http_url(&item.url)?;
        let title = sanitize_title(Some(&item.title));
        Some(BookmarkEntry { title, url })
    });
    dedup_by_url_into(valid, |item| &item.url, MAXIMUM_BOOKMARKS)
}

fn normalize_history(entries: &[HistoryEntry]) -> Vec<HistoryEntry> {
    let mut valid: Vec<HistoryEntry> = entries
        .iter()
        .filter_map(|item| {
            let url = normalize_http_url(&item.url)?;
            let title = sanitize_title(Some(&item.title));
            Some(HistoryEntry {
                title,
                url,
                visited_utc: item.visited_utc,
            })
        })
        .collect();
    valid.sort_by_key(|a| std::cmp::Reverse(a.visited_utc));
    dedup_by_url_into(valid.into_iter(), |item| &item.url, MAXIMUM_HISTORY_ENTRIES)
}

fn normalize_pinned_start_page_links(entries: &[PinnedStartPageLink]) -> Vec<PinnedStartPageLink> {
    let valid = entries.iter().filter_map(|item| {
        let url = normalize_http_url(&item.url)?;
        let title = sanitize_title(Some(&item.title));
        Some(PinnedStartPageLink { title, url })
    });
    dedup_by_url_into(valid, |item| &item.url, MAXIMUM_PINNED_START_PAGE_LINKS)
}

fn normalize_dismissed_urls(entries: &[String]) -> Vec<String> {
    let valid = entries.iter().filter_map(|item| normalize_http_url(item));
    dedup_by_url_into(valid, |url| url.as_str(), MAXIMUM_DISMISSED_SUGGESTIONS)
}

fn normalize_suggestion_usage(entries: &[AddressSuggestionUsage]) -> Vec<AddressSuggestionUsage> {
    let mut merged: Vec<AddressSuggestionUsage> = Vec::new();
    let mut buckets: HashMap<String, Vec<usize>> = HashMap::new();

    for item in entries {
        let Some(url) = normalize_http_url(&item.url) else {
            continue;
        };
        let accepted_count = item.accepted_count.max(1);
        let accepted_at = normalize_timestamp(item.last_accepted_utc);

        let bucket_key = url_bucket_key(&url);
        let existing_idx = buckets.get(&bucket_key).and_then(|indices| {
            indices
                .iter()
                .copied()
                .find(|&idx| url_equals(&url, &merged[idx].url))
        });

        if let Some(idx) = existing_idx {
            let existing = &mut merged[idx];
            existing.accepted_count = existing.accepted_count.saturating_add(accepted_count);
            if accepted_at > existing.last_accepted_utc {
                existing.last_accepted_utc = accepted_at;
            }
        } else {
            let idx = merged.len();
            buckets.entry(bucket_key).or_default().push(idx);
            merged.push(AddressSuggestionUsage {
                url,
                accepted_count,
                last_accepted_utc: accepted_at,
            });
        }
    }

    merged.sort_by(|a, b| {
        b.accepted_count
            .cmp(&a.accepted_count)
            .then_with(|| b.last_accepted_utc.cmp(&a.last_accepted_utc))
    });
    merged.truncate(MAXIMUM_SUGGESTION_USAGE_ENTRIES);
    merged
}

fn normalize_session(entry: &SavedSessionEntry) -> Option<SavedSessionEntry> {
    let name = normalize_session_name(Some(&entry.name))?;
    let original_active_index = entry.active_tab_index.and_then(|candidate| {
        if candidate >= 0 && (candidate as usize) < entry.tabs.len() {
            Some(candidate as usize)
        } else {
            None
        }
    });

    let mut valid_tabs: Vec<(usize, SavedSessionTab)> = Vec::with_capacity(entry.tabs.len());
    for (index, source_tab) in entry.tabs.iter().enumerate() {
        let Some(url) = normalize_restorable_url(&source_tab.url) else {
            continue;
        };
        let is_pinned = source_tab.is_pinned && !url.eq_ignore_ascii_case(START_PAGE_URL);
        valid_tabs.push((index, SavedSessionTab { url, is_pinned }));
    }

    if valid_tabs.is_empty() {
        return None;
    }

    let mut ordered_tabs: Vec<(usize, SavedSessionTab)> =
        Vec::with_capacity(valid_tabs.len().min(MAXIMUM_SESSION_TABS));
    for (idx, tab) in valid_tabs.iter().filter(|(_, t)| t.is_pinned) {
        if ordered_tabs.len() >= MAXIMUM_SESSION_TABS {
            break;
        }
        ordered_tabs.push((*idx, tab.clone()));
    }
    for (idx, tab) in valid_tabs.into_iter().filter(|(_, t)| !t.is_pinned) {
        if ordered_tabs.len() >= MAXIMUM_SESSION_TABS {
            break;
        }
        ordered_tabs.push((idx, tab));
    }

    let active_tab_index = original_active_index.and_then(|active| {
        ordered_tabs
            .iter()
            .position(|(orig_idx, _)| *orig_idx == active)
            .and_then(|pos| i32::try_from(pos).ok())
    });

    Some(SavedSessionEntry {
        name,
        updated_utc: normalize_timestamp(entry.updated_utc),
        tabs: ordered_tabs.into_iter().map(|(_, tab)| tab).collect(),
        active_tab_index,
    })
}

fn cmp_ordinal_ignore_case(left: &str, right: &str) -> std::cmp::Ordering {
    let mut left_chars = left.chars().flat_map(char::to_uppercase);
    let mut right_chars = right.chars().flat_map(char::to_uppercase);
    loop {
        match (left_chars.next(), right_chars.next()) {
            (Some(a), Some(b)) => match a.cmp(&b) {
                std::cmp::Ordering::Equal => continue,
                ord => return ord,
            },
            (Some(_), None) => return std::cmp::Ordering::Greater,
            (None, Some(_)) => return std::cmp::Ordering::Less,
            (None, None) => return std::cmp::Ordering::Equal,
        }
    }
}

fn normalize_sessions(entries: &[SavedSessionEntry]) -> Vec<SavedSessionEntry> {
    let mut newest_by_name: HashMap<String, SavedSessionEntry> = HashMap::new();
    for entry in entries {
        let Some(normalized) = normalize_session(entry) else {
            continue;
        };
        let key = normalized.name.to_lowercase();
        match newest_by_name.get(&key) {
            Some(existing) if normalized.updated_utc < existing.updated_utc => {}
            _ => {
                newest_by_name.insert(key, normalized);
            }
        }
    }

    let mut sorted: Vec<SavedSessionEntry> = newest_by_name.into_values().collect();
    sorted.sort_by(|a, b| {
        b.updated_utc
            .cmp(&a.updated_utc)
            .then_with(|| cmp_ordinal_ignore_case(&a.name, &b.name))
    });
    sorted.truncate(MAXIMUM_NAMED_SESSIONS);
    sorted
}

fn normalize_recently_closed(entries: &[ClosedTabEntry]) -> Vec<ClosedTabEntry> {
    let mut valid: Vec<ClosedTabEntry> = entries
        .iter()
        .filter_map(|item| {
            let url = normalize_restorable_url(&item.url)?;
            Some(ClosedTabEntry {
                title: sanitize_title(Some(&item.title)),
                url,
                closed_utc: normalize_timestamp(item.closed_utc),
            })
        })
        .collect();
    valid.sort_by_key(|a| std::cmp::Reverse(a.closed_utc));
    valid.truncate(MAXIMUM_RECENTLY_CLOSED);
    valid
}

fn normalize_site_zoom(entries: &[SiteZoomEntry]) -> Vec<SiteZoomEntry> {
    let mut normalized: Vec<SiteZoomEntry> = Vec::new();
    for item in entries {
        let Some(host) = normalize_exact_host(Some(&item.host)) else {
            continue;
        };
        if item.zoom_factor.is_nan() || item.zoom_factor.is_infinite() {
            continue;
        }
        let factor = item.zoom_factor.clamp(MINIMUM_SITE_ZOOM, MAXIMUM_SITE_ZOOM);
        let existing_pos = normalized
            .iter()
            .position(|e| e.host.eq_ignore_ascii_case(&host));
        if (factor - 1.0).abs() < 0.000_001 {
            if let Some(pos) = existing_pos {
                normalized.remove(pos);
            }
            continue;
        }
        if let Some(pos) = existing_pos {
            normalized[pos] = SiteZoomEntry {
                host,
                zoom_factor: factor,
            };
        } else {
            normalized.push(SiteZoomEntry {
                host,
                zoom_factor: factor,
            });
        }
    }
    normalized.truncate(MAXIMUM_SITE_ZOOM_ENTRIES);
    normalized
}

fn normalize_exact_host_list(entries: &[String], max_count: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for raw in entries {
        if out.len() >= max_count {
            break;
        }
        let Some(host) = normalize_exact_host(Some(raw)) else {
            continue;
        };
        let key = host.to_ascii_lowercase();
        if seen.insert(key) {
            out.push(host);
        }
    }
    out
}

fn normalize_download_source_url(value: &str) -> String {
    let Some(candidate) = normalize_url_candidate(value) else {
        return String::new();
    };
    if is_http_url(candidate) {
        return candidate.to_owned();
    }
    if candidate
        .get(..12)
        .is_some_and(|p| p.eq_ignore_ascii_case("blob:http://"))
        || candidate
            .get(..13)
            .is_some_and(|p| p.eq_ignore_ascii_case("blob:https://"))
    {
        return candidate.to_owned();
    }
    String::new()
}

fn extract_file_name(path: &str) -> &str {
    let bytes = path.as_bytes();
    if bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return "";
    }
    path.rsplit(['\\', '/']).next().unwrap_or("")
}

fn normalize_recent_downloads(entries: &[RecentDownloadEntry]) -> Vec<RecentDownloadEntry> {
    let mut valid: Vec<RecentDownloadEntry> = entries
        .iter()
        .filter_map(|item| {
            let target_path = normalize_url_candidate(&item.target_path)
                .unwrap_or_default()
                .to_owned();
            let mut file_name = sanitize_title(Some(&item.file_name));
            if file_name.is_empty() && !target_path.is_empty() {
                file_name = sanitize_title(Some(extract_file_name(&target_path)));
            }
            if file_name.is_empty() {
                return None;
            }
            let source_url = normalize_download_source_url(&item.source_url);
            let mut state_text = sanitize_single_line(Some(&item.state), 40);
            if state_text.is_empty() {
                state_text = "Complete".to_owned();
            }
            let completed_at_utc = normalize_timestamp(item.completed_at_utc);
            Some(RecentDownloadEntry {
                file_name,
                source_url,
                target_path,
                state: state_text,
                completed_at_utc,
            })
        })
        .collect();
    valid.sort_by_key(|a| std::cmp::Reverse(a.completed_at_utc));
    valid.truncate(MAXIMUM_RECENT_DOWNLOADS);
    valid
}

fn normalize_window_placement(
    placement: Option<SavedWindowPlacement>,
) -> Option<SavedWindowPlacement> {
    let placement = placement?;
    if placement.width < 320
        || placement.height < 240
        || placement.width > 65_536
        || placement.height > 65_536
        || !(-262_144..=262_144).contains(&placement.x)
        || !(-262_144..=262_144).contains(&placement.y)
    {
        return None;
    }

    let presentation = SavedWindowPresentation::from_i32(placement.presentation.as_i32());
    Some(SavedWindowPlacement {
        x: placement.x,
        y: placement.y,
        width: placement.width,
        height: placement.height,
        presentation,
        restore_maximized_after_full_screen: presentation == SavedWindowPresentation::FullScreen
            && placement.restore_maximized_after_full_screen,
    })
}

fn normalize_multi_view_layout(
    layout: Option<SavedMultiViewLayout>,
    ordered_tabs: &[(usize, String, bool)],
) -> Option<SavedMultiViewLayout> {
    let layout = layout?;
    if layout.pane_tab_indices.len() < 2 {
        return None;
    }

    let mut remapped: Vec<i32> = Vec::with_capacity(4);
    for &raw_index in &layout.pane_tab_indices {
        if raw_index < 0 {
            continue;
        }
        let target_orig = raw_index as usize;
        if let Some(mapped) = ordered_tabs.iter().position(|item| item.0 == target_orig) {
            let mapped_i32 = mapped as i32;
            if !remapped.contains(&mapped_i32) {
                remapped.push(mapped_i32);
                if remapped.len() >= 4 {
                    break;
                }
            }
        }
    }

    if remapped.len() < 2 {
        return None;
    }

    let preset = match remapped.len() {
        2 => "Split",
        3 => "Tri",
        _ => "Quad",
    }
    .to_owned();
    let max_pane = (remapped.len() - 1) as i32;
    let focused_pane_index = layout.focused_pane_index.clamp(0, max_pane);
    let horizontal_ratio = if layout.horizontal_ratio.is_finite() {
        layout.horizontal_ratio.clamp(0.22, 0.78)
    } else {
        0.5
    };
    let vertical_ratio = if layout.vertical_ratio.is_finite() {
        layout.vertical_ratio.clamp(0.25, 0.75)
    } else {
        0.5
    };

    Some(SavedMultiViewLayout {
        preset,
        pane_tab_indices: remapped,
        focused_pane_index,
        horizontal_ratio,
        vertical_ratio,
    })
}

fn normalize_active_tab_index(value: Option<i32>, open_tabs: &[String]) -> Option<usize> {
    let candidate = value?;
    if candidate < 0 {
        return None;
    }
    let idx = candidate as usize;
    if idx < open_tabs.len() {
        Some(idx)
    } else {
        None
    }
}
