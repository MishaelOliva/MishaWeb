//! Reversible website auto-dark-mode policy and per-host exclusions.

use url::Url;

use crate::browser_policy::normalize_exact_host;

/// DevTools protocol command name for toggling Chromium auto dark mode.
pub const AUTO_DARK_MODE_COMMAND: &str = "Emulation.setAutoDarkModeOverride";
/// JSON payload enabling Chromium auto dark mode override.
pub const ENABLE_AUTO_DARK_MODE_PARAMETERS: &str = "{\"enabled\":true}";
/// JSON payload clearing Chromium auto dark mode override.
pub const CLEAR_AUTO_DARK_MODE_PARAMETERS: &str = "{}";

/// Returns the CDP parameter JSON string for `Emulation.setAutoDarkModeOverride`.
pub const fn get_auto_dark_mode_parameters(dark_mode_enabled: bool) -> &'static str {
    if dark_mode_enabled {
        ENABLE_AUTO_DARK_MODE_PARAMETERS
    } else {
        CLEAR_AUTO_DARK_MODE_PARAMETERS
    }
}

/// Returns `true` if `url` resolves to a host listed in `excluded_hosts`.
pub fn is_host_excluded<S: AsRef<str>>(url: Option<&str>, excluded_hosts: &[S]) -> bool {
    if excluded_hosts.is_empty() {
        return false;
    }
    let Some(target_host) = normalize_http_host_or_hostname(url) else {
        return false;
    };

    for entry in excluded_hosts {
        if let Some(normalized_entry) = normalize_exact_host(Some(entry.as_ref()))
            && target_host.eq_ignore_ascii_case(&normalized_entry)
        {
            return true;
        }
    }
    false
}

/// Returns `true` when global dark mode is enabled and `url` is not excluded.
pub fn should_apply_auto_dark<S: AsRef<str>>(
    global_dark_mode_enabled: bool,
    url: Option<&str>,
    excluded_hosts: &[S],
) -> bool {
    global_dark_mode_enabled && !is_host_excluded(url, excluded_hosts)
}

fn normalize_http_host_or_hostname(url_or_host: Option<&str>) -> Option<String> {
    let raw = url_or_host?;
    if raw.trim().is_empty() {
        return None;
    }
    let trimmed = raw.trim();
    if trimmed.contains("://") {
        let uri = Url::parse(trimmed).ok()?;
        if !matches!(uri.scheme(), "http" | "https") {
            return None;
        }
        return normalize_exact_host(uri.host_str());
    }
    normalize_exact_host(Some(trimmed))
}
