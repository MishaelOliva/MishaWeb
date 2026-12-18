//! WebView2 environment configuration and Chromium argument builder matching
//! `desktop/MainForm.WebView.cs:41-199` and `desktop/MainForm.Chrome.cs:1588-1602`.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

/// Profile name passed to `CoreWebView2ControllerOptions::ProfileName` for private windows.
pub const PRIVATE_PROFILE_NAME: &str = "MishaWebPrivate";

/// Environment variable that disables GPU rasterization flags for a single run.
pub const DISABLE_GPU_RASTERIZATION_ENV: &str = "MISHAWEB_DISABLE_GPU_RASTERIZATION";

const FOUR_GIBIBYTES: u64 = 4 * 1024 * 1024 * 1024;
const EIGHT_GIBIBYTES: u64 = 8 * 1024 * 1024 * 1024;

/// Whether a WebView controller runs in the standard persisted profile or an ephemeral private profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum WebViewProfileMode {
    #[default]
    Standard,
    Private,
}

impl WebViewProfileMode {
    /// Returns `true` when running in private mode.
    #[must_use]
    pub const fn is_private(self) -> bool {
        matches!(self, Self::Private)
    }

    /// Returns the WebView2 controller profile name (`Some("MishaWebPrivate")` when private).
    #[must_use]
    pub const fn profile_name(self) -> Option<&'static str> {
        match self {
            Self::Standard => None,
            Self::Private => Some(PRIVATE_PROFILE_NAME),
        }
    }
}

/// Physical memory snapshot used to size Chromium disk/media caches and renderer limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct MemoryTierSnapshot {
    pub total_physical_bytes: u64,
    pub is_valid: bool,
}

impl MemoryTierSnapshot {
    /// Creates a valid memory tier snapshot for `total_physical_bytes`.
    #[must_use]
    pub const fn new(total_physical_bytes: u64, is_valid: bool) -> Self {
        Self {
            total_physical_bytes,
            is_valid,
        }
    }

    /// Matches `SystemMemorySnapshot.IsTinyMachine` (`0 < total <= 4 GiB`).
    #[must_use]
    pub const fn is_tiny_machine(self) -> bool {
        self.total_physical_bytes > 0 && self.total_physical_bytes <= FOUR_GIBIBYTES
    }
}

/// Evaluates whether a `MISHAWEB_DISABLE_GPU_RASTERIZATION` string disables GPU rasterization.
///
/// Matches `MainForm.IsGpuRasterizationDisabled`: empty string, `"1"`, `"true"`, or `"yes"`
/// (case-insensitive) all evaluate to `true`.
#[must_use]
pub fn is_gpu_rasterization_disabled_value(value: Option<&str>) -> bool {
    let Some(raw) = value else {
        return false;
    };
    raw.is_empty()
        || raw == "1"
        || raw.eq_ignore_ascii_case("true")
        || raw.eq_ignore_ascii_case("yes")
}

/// Reads `MISHAWEB_DISABLE_GPU_RASTERIZATION` from the process environment.
#[must_use]
pub fn is_gpu_rasterization_disabled() -> bool {
    let raw = std::env::var(DISABLE_GPU_RASTERIZATION_ENV).ok();
    is_gpu_rasterization_disabled_value(raw.as_deref())
}

/// Builds the merged Chromium command-line arguments string passed to `AdditionalBrowserArguments`,
/// matching `desktop/MainForm.WebView.cs:41-169` verbatim.
#[must_use]
pub fn build_additional_browser_arguments(
    extra_args: Option<&str>,
    disable_gpu_rasterization: bool,
    memory: MemoryTierSnapshot,
) -> String {
    let external_tokens: Vec<&str> = match extra_args {
        Some(raw) if !raw.trim().is_empty() => raw.split_whitespace().collect(),
        _ => Vec::new(),
    };

    let mut has_external_autoplay_policy = false;
    let mut has_external_hardware_overlays = false;
    let mut has_external_smooth_scrolling = false;
    let mut has_disk_cache_size = false;
    let mut has_media_cache_size = false;
    let mut has_renderer_limit = false;

    let mut enable_features: Vec<String> = Vec::new();
    let mut enable_feature_set: HashSet<String> = HashSet::new();
    if enable_feature_set.insert("intensivewakeupthrottling".to_owned()) {
        enable_features.push("IntensiveWakeUpThrottling".to_owned());
    }
    if !disable_gpu_rasterization {
        for feature in [
            "CanvasOopRasterization",
            "ParallelDownloading",
            "DirectCompositionLetterboxVideoOptimization",
        ] {
            if enable_feature_set.insert(feature.to_ascii_lowercase()) {
                enable_features.push(feature.to_owned());
            }
        }
    }

    let mut disable_features: Vec<String> = Vec::new();
    let mut disable_feature_set: HashSet<String> = HashSet::new();
    if memory.is_valid && memory.is_tiny_machine()
        && disable_feature_set.insert("backforwardcache".to_owned())
    {
        disable_features.push("BackForwardCache".to_owned());
    }
    for feature in [
        "SpareRendererForSitePerProcess",
        "PeriodicBackgroundSync",
    ] {
        if disable_feature_set.insert(feature.to_ascii_lowercase()) {
            disable_features.push(feature.to_owned());
        }
    }

    let mut passthrough_external: Vec<&str> = Vec::with_capacity(external_tokens.len());
    for token in external_tokens {
        if let Some(rest) = strip_prefix_ignore_ascii_case(token, "--enable-features=") {
            append_feature_tokens(rest, &mut enable_features, &mut enable_feature_set);
            continue;
        }
        if let Some(rest) = strip_prefix_ignore_ascii_case(token, "--disable-features=") {
            append_feature_tokens(rest, &mut disable_features, &mut disable_feature_set);
            continue;
        }
        if starts_with_ignore_ascii_case(token, "--autoplay-policy=")
            || token.eq_ignore_ascii_case("--autoplay-policy")
        {
            has_external_autoplay_policy = true;
        } else if starts_with_ignore_ascii_case(token, "--hardware-overlays")
            || starts_with_ignore_ascii_case(token, "--enable-hardware-overlays=")
        {
            has_external_hardware_overlays = true;
        } else if token.eq_ignore_ascii_case("--enable-smooth-scrolling")
            || token.eq_ignore_ascii_case("--disable-smooth-scrolling")
        {
            has_external_smooth_scrolling = true;
        } else if starts_with_ignore_ascii_case(token, "--disk-cache-size=") {
            has_disk_cache_size = true;
        } else if starts_with_ignore_ascii_case(token, "--media-cache-size=") {
            has_media_cache_size = true;
        } else if starts_with_ignore_ascii_case(token, "--renderer-process-limit=") {
            has_renderer_limit = true;
        } else if token.eq_ignore_ascii_case("--enable-quic")
            || (!disable_gpu_rasterization
                && (token.eq_ignore_ascii_case("--enable-gpu-rasterization")
                    || token.eq_ignore_ascii_case("--enable-zero-copy")))
        {
            continue;
        }

        passthrough_external.push(token);
    }

    let mut args: Vec<String> = Vec::with_capacity(14 + passthrough_external.len());
    if !has_external_autoplay_policy {
        args.push("--autoplay-policy=no-user-gesture-required".to_owned());
    }
    if !disable_gpu_rasterization {
        args.push("--enable-gpu-rasterization".to_owned());
        args.push("--enable-zero-copy".to_owned());
    }
    if !enable_features.is_empty() {
        args.push(format!("--enable-features={}", enable_features.join(",")));
    }
    args.push(format!("--disable-features={}", disable_features.join(",")));
    args.push("--enable-quic".to_owned());
    if !has_external_smooth_scrolling {
        args.push("--enable-smooth-scrolling".to_owned());
    }
    if !has_external_hardware_overlays {
        args.push("--enable-hardware-overlays=single-fullscreen,single-on-top".to_owned());
    }

    if memory.is_valid && memory.total_physical_bytes > 0 {
        if memory.is_tiny_machine() {
            if !has_disk_cache_size {
                args.push("--disk-cache-size=52428800".to_owned());
            }
            if !has_media_cache_size {
                args.push("--media-cache-size=26214400".to_owned());
            }
            if !has_renderer_limit {
                args.push("--renderer-process-limit=4".to_owned());
            }
        } else if memory.total_physical_bytes <= EIGHT_GIBIBYTES {
            if !has_disk_cache_size {
                args.push("--disk-cache-size=104857600".to_owned());
            }
            if !has_media_cache_size {
                args.push("--media-cache-size=52428800".to_owned());
            }
            if !has_renderer_limit {
                args.push("--renderer-process-limit=8".to_owned());
            }
        } else {
            if !has_disk_cache_size {
                args.push("--disk-cache-size=209715200".to_owned());
            }
            if !has_media_cache_size {
                args.push("--media-cache-size=104857600".to_owned());
            }
        }
    }

    for token in passthrough_external {
        args.push(token.to_owned());
    }

    args.join(" ")
}

fn append_feature_tokens(
    value: &str,
    destination: &mut Vec<String>,
    seen_lower: &mut HashSet<String>,
) {
    for raw_token in value.split(',') {
        let token = raw_token.trim();
        if token.is_empty() {
            continue;
        }
        if seen_lower.insert(token.to_ascii_lowercase()) {
            destination.push(token.to_owned());
        }
    }
}

fn starts_with_ignore_ascii_case(haystack: &str, prefix: &str) -> bool {
    haystack
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

fn strip_prefix_ignore_ascii_case<'a>(haystack: &'a str, prefix: &str) -> Option<&'a str> {
    if starts_with_ignore_ascii_case(haystack, prefix) {
        Some(&haystack[prefix.len()..])
    } else {
        None
    }
}

/// Platform-agnostic snapshot of `CoreWebView2EnvironmentOptions` matching
/// `MainForm.CreateEnvironmentOptions`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebViewEnvironmentConfig {
    pub enable_tracking_prevention: bool,
    pub are_browser_extensions_enabled: bool,
    pub exclusive_user_data_folder_access: bool,
    pub additional_browser_arguments: String,
}

impl Default for WebViewEnvironmentConfig {
    fn default() -> Self {
        Self::new(None, false, MemoryTierSnapshot::default())
    }
}

impl WebViewEnvironmentConfig {
    /// Builds `WebViewEnvironmentConfig` using explicit inputs.
    #[must_use]
    pub fn new(
        extra_args: Option<&str>,
        disable_gpu_rasterization: bool,
        memory: MemoryTierSnapshot,
    ) -> Self {
        Self {
            enable_tracking_prevention: true,
            are_browser_extensions_enabled: true,
            exclusive_user_data_folder_access: true,
            additional_browser_arguments: build_additional_browser_arguments(
                extra_args,
                disable_gpu_rasterization,
                memory,
            ),
        }
    }

    /// Builds `WebViewEnvironmentConfig` reading `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS`
    /// and `MISHAWEB_DISABLE_GPU_RASTERIZATION` from the current process environment.
    #[must_use]
    pub fn from_process_env(memory: MemoryTierSnapshot) -> Self {
        let extra = std::env::var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS").ok();
        Self::new(extra.as_deref(), is_gpu_rasterization_disabled(), memory)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_mode_matches_private_profile_name() {
        assert_eq!(WebViewProfileMode::Standard.profile_name(), None);
        assert!(!WebViewProfileMode::Standard.is_private());
        assert_eq!(
            WebViewProfileMode::Private.profile_name(),
            Some("MishaWebPrivate")
        );
        assert!(WebViewProfileMode::Private.is_private());
    }

    #[test]
    fn gpu_env_parsing_matches_csharp() {
        assert!(!is_gpu_rasterization_disabled_value(None));
        assert!(is_gpu_rasterization_disabled_value(Some("")));
        assert!(is_gpu_rasterization_disabled_value(Some("1")));
        assert!(is_gpu_rasterization_disabled_value(Some("true")));
        assert!(is_gpu_rasterization_disabled_value(Some("TRUE")));
        assert!(is_gpu_rasterization_disabled_value(Some("yes")));
        assert!(!is_gpu_rasterization_disabled_value(Some("0")));
        assert!(!is_gpu_rasterization_disabled_value(Some("false")));
    }

    #[test]
    fn arguments_tiny_machine_4gib_and_below() {
        let mem = MemoryTierSnapshot::new(4 * 1024 * 1024 * 1024, true);
        let args = build_additional_browser_arguments(None, false, mem);
        assert_eq!(
            args,
            "--autoplay-policy=no-user-gesture-required \
             --enable-gpu-rasterization \
             --enable-zero-copy \
             --enable-features=IntensiveWakeUpThrottling,CanvasOopRasterization,ParallelDownloading,DirectCompositionLetterboxVideoOptimization \
             --disable-features=BackForwardCache,SpareRendererForSitePerProcess,PeriodicBackgroundSync \
             --enable-quic \
             --enable-smooth-scrolling \
             --enable-hardware-overlays=single-fullscreen,single-on-top \
             --disk-cache-size=52428800 \
             --media-cache-size=26214400 \
             --renderer-process-limit=4"
        );
    }

    #[test]
    fn arguments_mid_machine_8gib() {
        let mem = MemoryTierSnapshot::new(8 * 1024 * 1024 * 1024, true);
        let args = build_additional_browser_arguments(None, false, mem);
        assert!(!args.contains("BackForwardCache"));
        assert!(args.contains("IntensiveWakeUpThrottling"));
        assert!(args.contains("DirectCompositionLetterboxVideoOptimization"));
        assert!(args.contains("--enable-smooth-scrolling"));
        assert!(args.contains("--disk-cache-size=104857600"));
        assert!(args.contains("--media-cache-size=52428800"));
        assert!(args.contains("--renderer-process-limit=8"));
    }

    #[test]
    fn arguments_large_machine_over_8gib() {
        let mem = MemoryTierSnapshot::new(16 * 1024 * 1024 * 1024, true);
        let args = build_additional_browser_arguments(None, false, mem);
        assert!(!args.contains("BackForwardCache"));
        assert!(args.contains("--disk-cache-size=209715200"));
        assert!(args.contains("--media-cache-size=104857600"));
        assert!(!args.contains("--renderer-process-limit="));
    }

    #[test]
    fn arguments_disable_gpu_and_merge_features_without_duplicates() {
        let mem = MemoryTierSnapshot::new(4 * 1024 * 1024 * 1024, true);
        let extra = "--enable-features=CanvasOopRasterization,Vulkan,ParallelDownloading \
                     --disable-features=BackForwardCache,CustomFeature \
                     --enable-quic \
                     --disable-smooth-scrolling \
                     --enable-gpu-rasterization \
                     --autoplay-policy=document-user-activation-required \
                     --disk-cache-size=1234 \
                     --custom-flag=1";
        let args = build_additional_browser_arguments(Some(extra), true, mem);
        assert!(!args.contains("--enable-zero-copy"));
        assert!(!args.contains("--enable-smooth-scrolling"));
        assert!(args.contains("--disable-smooth-scrolling"));
        // Passed-through GPU rasterization is preserved when disable_gpu_rasterization=true,
        // matching MainForm.WebView.cs:114-118, while automatic GPU flags are omitted.
        assert!(args.contains("--enable-gpu-rasterization"));
        assert!(args.contains(
            "--enable-features=IntensiveWakeUpThrottling,CanvasOopRasterization,Vulkan,ParallelDownloading"
        ));
        assert!(args.contains(
            "--disable-features=BackForwardCache,SpareRendererForSitePerProcess,PeriodicBackgroundSync,CustomFeature"
        ));
        assert!(!args.contains("--autoplay-policy=no-user-gesture-required"));
        assert!(args.contains("--autoplay-policy=document-user-activation-required"));
        assert!(!args.contains("--disk-cache-size=52428800"));
        assert!(args.contains("--disk-cache-size=1234"));
        assert!(args.contains("--custom-flag=1"));
        assert_eq!(args.matches("--enable-quic").count(), 1);
    }

    #[test]
    fn arguments_dedup_gpu_flags_when_gpu_enabled_and_respects_overlays_override() {
        let mem = MemoryTierSnapshot::new(0, false);
        let extra = "--enable-gpu-rasterization --enable-zero-copy \
                     --enable-hardware-overlays=none --media-cache-size=999 \
                     --renderer-process-limit=2";
        let args = build_additional_browser_arguments(Some(extra), false, mem);
        assert_eq!(args.matches("--enable-gpu-rasterization").count(), 1);
        assert_eq!(args.matches("--enable-zero-copy").count(), 1);
        assert!(!args.contains("single-fullscreen"));
        assert!(args.contains("--enable-hardware-overlays=none"));
        assert!(!args.contains("--disk-cache-size="));
    }

    #[test]
    fn environment_config_defaults_match_csharp() {
        let cfg = WebViewEnvironmentConfig::new(
            None,
            false,
            MemoryTierSnapshot::new(16 * 1024 * 1024 * 1024, true),
        );
        assert!(cfg.enable_tracking_prevention);
        assert!(cfg.are_browser_extensions_enabled);
        assert!(cfg.exclusive_user_data_folder_access);
        assert!(cfg.additional_browser_arguments.contains("--enable-quic"));
    }
}
