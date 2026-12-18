//! Platform-agnostic WebView traits, bounds-update caching, environment argument
//! construction, keyboard shortcut mapping, generation-guarded document-start
//! scripts, Chrome Web Store install channel helpers, and adblock statistics.
//!
//! Zero Win32 (`windows*`) and zero UI (`gpui*`) dependencies.

#![forbid(unsafe_code)]

pub mod backend;
pub mod config;
pub mod geometry;
pub mod scripts;
pub mod shortcuts;
pub mod stats;

pub use backend::{
    DownloadEvent, DownloadState, FindInPageOptions, InstalledExtensionInfo, NavigationHistory,
    NavigationHistoryEntry, PermissionKind, PermissionState, ProcessFailedKind, WebViewColorScheme,
    WebViewController, WebViewEnvironment, WebViewError, WebViewEvent,
};
pub use config::{
    DISABLE_GPU_RASTERIZATION_ENV, MemoryTierSnapshot, PRIVATE_PROFILE_NAME,
    WebViewEnvironmentConfig, WebViewProfileMode, build_additional_browser_arguments,
    is_gpu_rasterization_disabled, is_gpu_rasterization_disabled_value,
};
pub use geometry::{BoundsUpdate, CachedBoundsTracker, PhysicalRect};
pub use scripts::{
    ADBLOCK_UNIVERSAL_BOOTSTRAP, ChromeStoreInstallChannel, DocumentScriptEntry,
    DocumentScriptKind, MEMORY_TRIM_SCRIPT, NO_MOTION_SCRIPT, READER_MODE_DETECTION_SCRIPT,
    READER_MODE_TOGGLE_SCRIPT, RESTORE_MOTION_SCRIPT, SITE_RESPONSIVENESS_SCRIPT,
    ScriptGenerationGuard, YouTubeRuntimeTransition, adblock_universal_bootstrap,
    adblock_youtube_runtime, adblock_youtube_runtime_source,
    build_adblock_policy_exception_script, build_document_start_scripts,
    compute_youtube_runtime_transition, is_host_in_exception_list, is_youtube_host,
    should_attach_youtube_runtime,
};
pub use shortcuts::{BrowserShortcut, KeyModifiers, map_virtual_key_to_shortcut};
pub use stats::{HostBlockCounts, HostBlockStatsTracker};
