//! Pure-Rust filter list downloader, ETag/Last-Modified cache, and compiled snapshot orchestration.
#![forbid(unsafe_code)]

pub mod cache;
pub mod fetcher;
mod fs_util;
pub mod metadata;

pub use cache::{
    CachedEngineOutcome, FILTER_CACHE_LIFETIME, FILTER_CACHE_LIFETIME_SECS, FilterCacheManager,
    FilterSyncOrchestrator, MAXIMUM_AGGREGATE_FILTER_BYTES, MAXIMUM_FILTER_LINE_CHARACTERS,
    MAXIMUM_FILTER_LIST_BYTES, MAXIMUM_INPUT_FILTER_LINES, MAXIMUM_INPUT_LINES_PER_SOURCE,
    MINIMUM_RESERVED_LINES_PER_LATER_SOURCE, SourceSyncFailure, SyncOutcome,
    contains_html_document_marker, looks_like_filter_list, read_bounded_tagged_lines,
};
pub use fetcher::{
    FilterFetchError, FilterFetchRequest, FilterFetchResponse, FilterFetcher,
    MAXIMUM_FILTER_REDIRECTS, is_allowed_filter_url, resolve_redirect_url, validate_filter_url,
    validate_redirect_chain,
};
pub use metadata::{
    HTTP_CACHE_SUFFIX, HTTP_CACHE_VERSION, HttpCacheValidators, MAXIMUM_ENTITY_TAG_CHARACTERS,
    MAXIMUM_HTTP_CACHE_METADATA_BYTES, decode_http_cache_metadata, encode_http_cache_metadata,
    http_cache_metadata_path, read_http_cache_validators, validate_entity_tag,
    write_http_cache_validators,
};
pub use misha_adblock::{
    AdBlockEngine, AdBlockError, COMPILED_SNAPSHOT_FILE_NAME, CompiledRuleSet, CompiledSnapshot,
    FilterListSourceDescriptor, FilterSourceCategory, LEGACY_SNAPSHOT_FILE_NAME,
    compute_sources_fingerprint, default_filter_list_sources,
};
