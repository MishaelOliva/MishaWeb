//! Pure-Rust omnibox suggestions, command ranking, and privacy-filtered live search.
//!
//! Ports `desktop/AddressSuggestionEngine.cs`, `CommandRankingEngine` in
//! `desktop/BrowserFeaturePolicies.cs`, and `desktop/SearchSuggestionService.cs`.
#![forbid(unsafe_code)]

pub mod address;
pub mod command;
pub mod search;
mod text_match;

pub use address::{
    AddressSuggestion, AddressSuggestionMatch, AddressSuggestionSource, DEFAULT_RESULT_LIMIT,
    IndexedEntry, MAXIMUM_RESULT_LIMIT, OpenTabCandidate, POPULAR_NAV_DOMAINS,
    POPULAR_SHORT_ALIASES, POPULAR_SINGLE_LETTER_DOMAINS, SuggestionIndexCache,
    get_smart_autocomplete_host, get_suggestions, get_suggestions_with_index, get_top_match_host,
    get_top_match_host_with_index, merge_with_live_search, release_cache,
};
pub use command::{
    CommandCandidate, CommandMatchClass, CommandRankingEngine, CommandSource, MAXIMUM_COMMAND_ROWS,
    RankedCommand,
};
pub use search::{
    BACKOFF_DURATIONS, CACHE_DURATION, Clock, MAXIMUM_CACHE_ENTRIES, MAXIMUM_QUERY_LENGTH,
    MAXIMUM_RESPONSE_BYTES, MAXIMUM_SUGGESTIONS_PER_RESPONSE, SearchSuggestionService, SuggestBody,
    SuggestFetchError, SuggestFetchResponse, SuggestFetcher, SystemClock, build_endpoint_url,
    normalize_query, parse_suggestions, parse_suggestions_value,
};
