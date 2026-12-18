//! Pure-Rust port of `CommandRankingEngine` from `desktop/BrowserFeaturePolicies.cs`.
//!
//! Ranks command palette and open-tab rows using bounded, allocation-light matching and
//! the exact 7-level tie-breaker order.

use std::cmp::Ordering;

use misha_policy::{is_safe_http_url_fast, remove_unpaired_surrogates, truncate};
use serde::{Deserialize, Serialize};

use crate::text_match::{
    cmp_ignore_case, contains_ignore_case, eq_ignore_case, has_word_prefix, is_subsequence,
    starts_with_ignore_case, utf16_len,
};

/// Maximum rows returned by [`CommandRankingEngine::rank`].
pub const MAXIMUM_COMMAND_ROWS: usize = 10;
const MAXIMUM_TITLE_CHARACTERS: usize = 256;
const MAXIMUM_DETAIL_CHARACTERS: usize = 512;

/// Source category for a command palette candidate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CommandSource {
    BrowserCommand,
    OpenTab,
    Favorite,
    Session,
    RecentlyClosed,
    History,
}

impl CommandSource {
    #[inline]
    const fn priority(self) -> u8 {
        match self {
            Self::BrowserCommand => 0,
            Self::OpenTab => 1,
            Self::Favorite => 2,
            Self::Session => 3,
            Self::RecentlyClosed => 4,
            Self::History => 5,
        }
    }
}

/// Match tier ordered from strongest (`Exact`) to empty-query fallback (`Empty`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum CommandMatchClass {
    Exact,
    Prefix,
    Substring,
    Subsequence,
    Empty,
}

/// Input row evaluated by [`CommandRankingEngine`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandCandidate {
    pub title: String,
    pub detail: String,
    pub source: CommandSource,
    pub url: Option<String>,
    pub shortcut: String,
    pub mru_rank: i32,
    pub source_index: i32,
}

impl CommandCandidate {
    /// Creates a candidate with default `mru_rank = i32::MAX` and `source_index = 0`.
    pub fn new(
        title: impl Into<String>,
        detail: impl Into<String>,
        source: CommandSource,
        url: Option<String>,
        shortcut: impl Into<String>,
    ) -> Self {
        Self {
            title: title.into(),
            detail: detail.into(),
            source,
            url,
            shortcut: shortcut.into(),
            mru_rank: i32::MAX,
            source_index: 0,
        }
    }
}

/// Ranked command palette entry paired with its match class and intra-class quality.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RankedCommand {
    pub candidate: CommandCandidate,
    pub match_class: CommandMatchClass,
    pub quality: i32,
}

/// Ranks palette and open-tab rows using bounded text matching and deterministic 7-level ordering.
pub struct CommandRankingEngine;

impl CommandRankingEngine {
    pub const MAXIMUM_ROWS: usize = MAXIMUM_COMMAND_ROWS;

    /// Ranks `candidates` against `query`, returning at most `maximum_rows.min(10)` rows.
    pub fn rank(
        candidates: &[CommandCandidate],
        query: Option<&str>,
        maximum_rows: usize,
    ) -> Vec<RankedCommand> {
        let limit = maximum_rows.min(MAXIMUM_COMMAND_ROWS);
        if limit == 0 {
            return Vec::new();
        }

        let normalized_query = Self::normalize(query);
        let mut matches: Vec<RankedCommand> = Vec::with_capacity(limit);

        for candidate in candidates {
            if !is_safe_target(candidate.url.as_deref()) {
                continue;
            }
            let Some((match_class, quality)) = classify(candidate, &normalized_query) else {
                continue;
            };
            let ranked = RankedCommand {
                candidate: candidate.clone(),
                match_class,
                quality,
            };

            if matches.len() == limit
                && compare_ranked(&ranked, &matches[limit - 1]) != Ordering::Less
            {
                continue;
            }

            let mut insertion_index = matches.len();
            while insertion_index > 0
                && compare_ranked(&ranked, &matches[insertion_index - 1]) == Ordering::Less
            {
                insertion_index -= 1;
            }

            if matches.len() == limit {
                matches.pop();
            }
            matches.insert(insertion_index, ranked);
        }

        matches
    }

    /// Convenience wrapper returning only the ranked [`CommandCandidate`] items.
    pub fn rank_candidates(
        candidates: &[CommandCandidate],
        query: Option<&str>,
        maximum_rows: usize,
    ) -> Vec<CommandCandidate> {
        Self::rank(candidates, query, maximum_rows)
            .into_iter()
            .map(|item| item.candidate)
            .collect()
    }

    /// Collapses whitespace runs to single ASCII spaces, trims, and strips unpaired-surrogate markers.
    pub fn normalize(value: Option<&str>) -> String {
        let Some(value) = value else {
            return String::new();
        };
        if value.trim().is_empty() {
            return String::new();
        }
        if is_already_normalized(value) {
            return value.to_owned();
        }

        let cleaned = remove_unpaired_surrogates(value);
        let mut out = String::with_capacity(cleaned.len());
        let mut pending_space = false;
        for ch in cleaned.chars() {
            if ch.is_whitespace() {
                pending_space = !out.is_empty();
                continue;
            }
            if pending_space {
                out.push(' ');
            }
            out.push(ch);
            pending_space = false;
        }
        out
    }
}

fn is_already_normalized(value: &str) -> bool {
    if value.starts_with(' ') || value.ends_with(' ') {
        return false;
    }
    let mut prev_space = false;
    for ch in value.chars() {
        if ch == '\u{FFFD}' {
            return false;
        }
        if ch == ' ' {
            if prev_space {
                return false;
            }
            prev_space = true;
            continue;
        }
        if ch.is_whitespace() {
            return false;
        }
        prev_space = false;
    }
    true
}

#[inline]
fn is_safe_target(url: Option<&str>) -> bool {
    url.is_none_or(is_safe_http_url_fast)
}

/// 7-level tie-breaker order:
/// 1. `MatchClass`
/// 2. `SourcePriority`
/// 3. `MruRank` (for `OpenTab`)
/// 4. `Quality`
/// 5. `SourceIndex`
/// 6. `Title` (`OrdinalIgnoreCase`)
/// 7. `Url` (`OrdinalIgnoreCase`)
fn compare_ranked(left: &RankedCommand, right: &RankedCommand) -> Ordering {
    left.match_class
        .cmp(&right.match_class)
        .then_with(|| {
            left.candidate
                .source
                .priority()
                .cmp(&right.candidate.source.priority())
        })
        .then_with(|| {
            if left.candidate.source == CommandSource::OpenTab {
                left.candidate.mru_rank.cmp(&right.candidate.mru_rank)
            } else {
                Ordering::Equal
            }
        })
        .then_with(|| left.quality.cmp(&right.quality))
        .then_with(|| {
            left.candidate
                .source_index
                .cmp(&right.candidate.source_index)
        })
        .then_with(|| cmp_ignore_case(&left.candidate.title, &right.candidate.title))
        .then_with(|| {
            cmp_ignore_case(
                left.candidate.url.as_deref().unwrap_or(""),
                right.candidate.url.as_deref().unwrap_or(""),
            )
        })
}

fn classify(candidate: &CommandCandidate, query: &str) -> Option<(CommandMatchClass, i32)> {
    if query.is_empty() {
        return Some((CommandMatchClass::Empty, 0));
    }

    let normalized_title = CommandRankingEngine::normalize(Some(&candidate.title));
    let normalized_detail = CommandRankingEngine::normalize(Some(&candidate.detail));
    let title = truncate(&normalized_title, MAXIMUM_TITLE_CHARACTERS);
    let detail = truncate(&normalized_detail, MAXIMUM_DETAIL_CHARACTERS);
    let url = truncate(
        candidate.url.as_deref().unwrap_or(""),
        MAXIMUM_DETAIL_CHARACTERS,
    );

    if eq_ignore_case(title, query) {
        return Some((CommandMatchClass::Exact, 0));
    }

    if starts_with_ignore_case(title, query) {
        return Some((CommandMatchClass::Prefix, 0));
    }

    if has_word_prefix(title, query) {
        return Some((CommandMatchClass::Prefix, 1));
    }

    if starts_with_ignore_case(detail, query) || starts_with_ignore_case(url, query) {
        return Some((CommandMatchClass::Prefix, 2));
    }

    if contains_ignore_case(title, query) {
        return Some((CommandMatchClass::Substring, 0));
    }

    if contains_ignore_case(detail, query) || contains_ignore_case(url, query) {
        return Some((CommandMatchClass::Substring, 1));
    }

    let query_utf16_len = utf16_len(query);
    if query_utf16_len >= 3 && is_subsequence(query, title) {
        return Some((CommandMatchClass::Subsequence, 0));
    }

    if query_utf16_len >= 3 && (is_subsequence(query, detail) || is_subsequence(query, url)) {
        return Some((CommandMatchClass::Subsequence, 1));
    }

    None
}
