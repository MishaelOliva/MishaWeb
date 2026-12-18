//! Pure-Rust `settings.json` schema, bounded normalization, FNV-1a dirty tracking, and atomic persistence.
#![forbid(unsafe_code)]

pub mod normalize;
pub mod schema;
pub mod store;

pub use misha_policy::{AudioInputPolicy, AudioOutputPolicy, SiteZoomEntry};
pub use normalize::{
    MAXIMUM_ADBLOCK_EXCEPTION_HOSTS, MAXIMUM_AUDIO_HOSTS, MAXIMUM_BOOKMARKS,
    MAXIMUM_DARK_MODE_EXCLUDED_HOSTS, MAXIMUM_DISMISSED_SUGGESTIONS, MAXIMUM_HISTORY_ENTRIES,
    MAXIMUM_KEEP_AWAKE_HOSTS, MAXIMUM_MICROPHONE_HOSTS, MAXIMUM_MUTED_HOSTS,
    MAXIMUM_NAMED_SESSIONS, MAXIMUM_OPEN_TABS, MAXIMUM_PINNED_OPEN_TABS,
    MAXIMUM_PINNED_START_PAGE_LINKS, MAXIMUM_RECENT_DOWNLOADS, MAXIMUM_RECENTLY_CLOSED,
    MAXIMUM_SESSION_NAME_LENGTH, MAXIMUM_SESSION_TABS, MAXIMUM_SETTINGS_BYTES, MAXIMUM_SITE_ZOOM,
    MAXIMUM_SITE_ZOOM_ENTRIES, MAXIMUM_SUGGESTION_USAGE_ENTRIES, MAXIMUM_TITLE_LENGTH,
    MAXIMUM_URL_LENGTH, MINIMUM_SITE_ZOOM, normalize_for_persistence, normalize_open_tabs,
    normalize_session_name, sanitize_title,
};
pub use schema::{
    AddressSuggestionUsage, BookmarkEntry, BrowserMode, BrowserState, ClosedTabEntry, HistoryEntry,
    PinnedStartPageLink, RecentDownloadEntry, SavedMultiViewLayout, SavedSessionEntry,
    SavedSessionTab, SavedWindowPlacement, SavedWindowPresentation,
};
pub use store::{
    BrowserStateStore, StateError, compute_fingerprint, serialize_state_to_bytes,
    serialize_within_limit,
};
