//! Pure-Rust browser URL, safety, PSL, text-safety, theme, and communication policies.
#![forbid(unsafe_code)]

pub mod browser_policy;
pub mod communication;
pub mod feature_policies;
pub mod public_suffix;
pub mod startup;
pub mod text_safety;
pub mod website_theme;

pub use browser_policy::{
    AVAILABLE_SEARCH_PROVIDERS, DEFAULT_SEARCH_PROVIDER_ID, MAXIMUM_URL_LENGTH,
    NavigationResolution, SEARCH_PROVIDER_NAME, START_PAGE_HOST_NAME, START_PAGE_URL,
    SearchProviderOption, create_search_url, get_search_provider_name, is_exact_host,
    is_high_risk_download_extension, is_http_url, is_legacy_duckduckgo_search_url,
    is_local_file_url, is_popup_bootstrap_url, is_recognized_address_input, is_safe_download_uri,
    is_safe_http_url_fast, is_safe_top_level_url, normalize_exact_host,
    normalize_search_provider_id, resolve_address, resolve_address_with_provider,
    try_normalize_local_file_url, url_equals,
};
pub use communication::{AdBlockResourceType, CommunicationCompatibilityPolicy};
pub use feature_policies::{
    AudioInputPolicy, AudioOutputPolicy, CleanLinkPolicy, MAXIMUM_SITE_ZOOM,
    MAXIMUM_SITE_ZOOM_ENTRIES, MINIMUM_SITE_ZOOM, SitePreferencePolicy, SiteZoomEntry,
};
pub use public_suffix::{PSL_EXACT, PSL_EXCEPTIONS, PSL_WILDCARDS, get_site_key};
pub use startup::{StartupArguments, parse_startup_arguments, resolve_startup_address};
pub use text_safety::{
    MAXIMUM_URL_INPUT_CHARACTERS_TO_PARSE, format_host_for_display, format_url_for_display,
    remove_unpaired_surrogates, remove_unpaired_surrogates_utf16, sanitize_single_line, truncate,
    truncate_with_ellipsis,
};
pub use website_theme::{
    AUTO_DARK_MODE_COMMAND, CLEAR_AUTO_DARK_MODE_PARAMETERS, ENABLE_AUTO_DARK_MODE_PARAMETERS,
    get_auto_dark_mode_parameters, is_host_excluded, should_apply_auto_dark,
};
