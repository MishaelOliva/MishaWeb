//! Communication-site compatibility exceptions and shared adblock resource types.

use serde::{Deserialize, Serialize};
use url::Url;

use crate::browser_policy::starts_with_ignore_ascii_case;

/// Request resource classification shared across policy and adblock crates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AdBlockResourceType {
    Document,
    SubDocument,
    Script,
    Image,
    Stylesheet,
    Media,
    Font,
    XmlHttpRequest,
    Fetch,
    WebSocket,
    Ping,
    Other,
}

const PROVIDER_HOSTS: &[&[&str]] = &[
    &["messenger.com", "facebook.com", "msngr.com"],
    &["discord.com", "discordapp.com"],
    &["zoom.us", "zoom.com", "zoomgov.com"],
];

const PROVIDER_TRANSPORT_HOSTS: &[&[&str]] = &[
    &[
        "messenger.com",
        "facebook.com",
        "msngr.com",
        "facebook.net",
        "fbcdn.net",
        "fbsbx.com",
        "meta.com",
        "m.me",
        "tfbnw.net",
        "meta.ai",
        "fb.com",
    ],
    &[
        "discord.com",
        "discordapp.com",
        "discord.gg",
        "discord.media",
    ],
    &["zoom.us", "zoom.com", "zoomgov.com", "zoomcdn.com"],
];

/// Narrowly scoped compatibility rules for browser-based voice/video calling.
pub struct CommunicationCompatibilityPolicy;

impl CommunicationCompatibilityPolicy {
    /// Returns `true` if `url` belongs to a known calling provider host.
    pub fn is_call_site(url: Option<&str>) -> bool {
        try_get_provider(url, false).is_some()
    }

    /// Evaluates whether the shield should bypass WebSocket/Media traffic on a call or media-granted origin.
    pub fn should_bypass_shield(
        top_level_url: Option<&str>,
        request_url: Option<&str>,
        resource_type: AdBlockResourceType,
        media_access_granted: bool,
    ) -> bool {
        if !matches!(
            resource_type,
            AdBlockResourceType::WebSocket | AdBlockResourceType::Media
        ) {
            return false;
        }

        let Some(request_url) = request_url else {
            return false;
        };
        if request_url.trim().is_empty() {
            return false;
        }
        let Ok(request_uri) = Url::parse(request_url) else {
            return false;
        };
        if !matches!(request_uri.scheme(), "https" | "wss") {
            return false;
        }

        // Once the user has granted a secure page device access, permit only
        // same-origin WebSocket signalling and media traffic.
        if media_access_granted
            && let Some(top_url) = top_level_url
            && let Ok(top_uri) = Url::parse(top_url)
            && top_uri.scheme() == "https"
            && let (Some(top_host), Some(req_host)) = (top_uri.host_str(), request_uri.host_str())
            && top_host.eq_ignore_ascii_case(req_host)
            && top_uri.port_or_known_default() == request_uri.port_or_known_default()
        {
            return true;
        }

        let Some(provider) = try_get_provider(top_level_url, false) else {
            return false;
        };
        let Some(req_host) = request_uri.host_str() else {
            return false;
        };
        let host = req_host.trim_end_matches('.');
        matches_any_provider_host(host, PROVIDER_TRANSPORT_HOSTS[provider])
    }

    /// Returns `true` if a background tab should remain protected from suspension.
    pub const fn should_protect_background_tab(
        user_keep_awake: bool,
        microphone_access_granted: bool,
        camera_access_granted: bool,
    ) -> bool {
        user_keep_awake || microphone_access_granted || camera_access_granted
    }

    /// Returns `true` if `host` belongs to any calling provider's transport domain list.
    pub fn is_provider_transport_host(host: Option<&str>) -> bool {
        let Some(host) = host else {
            return false;
        };
        if host.trim().is_empty() {
            return false;
        }
        let normalized = host.trim_end_matches('.');
        PROVIDER_TRANSPORT_HOSTS
            .iter()
            .any(|roots| matches_any_provider_host(normalized, roots))
    }

    /// Evaluates whether a communication request should bypass adblock rules for a call provider.
    pub fn should_bypass_communication_request(
        top_level_url: Option<&str>,
        request_url: Option<&str>,
        resource_type: AdBlockResourceType,
    ) -> bool {
        if !matches!(
            resource_type,
            AdBlockResourceType::WebSocket
                | AdBlockResourceType::Media
                | AdBlockResourceType::XmlHttpRequest
                | AdBlockResourceType::Fetch
                | AdBlockResourceType::Script
                | AdBlockResourceType::Ping
                | AdBlockResourceType::Other
        ) {
            return false;
        }

        let Some(provider) = try_get_provider(top_level_url, false) else {
            return false;
        };

        let Some(request_url) = request_url else {
            return false;
        };
        if request_url.trim().is_empty()
            || (!starts_with_ignore_ascii_case(request_url, "https://")
                && !starts_with_ignore_ascii_case(request_url, "wss://"))
        {
            return false;
        }

        if let Some(quick_host) = try_extract_simple_ascii_host(request_url)
            && !matches_any_provider_host(quick_host, PROVIDER_TRANSPORT_HOSTS[provider])
        {
            return false;
        }

        let Ok(request_uri) = Url::parse(request_url) else {
            return false;
        };
        if !matches!(request_uri.scheme(), "https" | "wss") {
            return false;
        }

        let Some(req_host) = request_uri.host_str() else {
            return false;
        };
        let host = req_host.trim_end_matches('.');
        matches_any_provider_host(host, PROVIDER_TRANSPORT_HOSTS[provider])
    }

    /// Returns `true` if `target_url` is a trusted popup opened from `source_url`.
    pub fn is_trusted_popup(source_url: Option<&str>, target_url: Option<&str>) -> bool {
        let (Some(source_url), Some(target_url)) = (source_url, target_url) else {
            return false;
        };
        if source_url.trim().is_empty() || target_url.trim().is_empty() {
            return false;
        }

        if target_url.eq_ignore_ascii_case("about:blank") {
            return try_get_provider(Some(source_url), false).is_some();
        }

        let Some(source_provider) = try_get_provider(Some(source_url), false) else {
            return false;
        };
        let Some(target_provider) = try_get_provider(Some(target_url), true) else {
            return false;
        };
        source_provider == target_provider
    }
}

fn try_get_provider(url: Option<&str>, allow_blob: bool) -> Option<usize> {
    let url = url?;
    if url.trim().is_empty() {
        return None;
    }

    let candidate = if allow_blob && starts_with_ignore_ascii_case(url, "blob:") {
        &url[5..]
    } else {
        url
    };

    if !starts_with_ignore_ascii_case(candidate, "https://") {
        return None;
    }

    if let Some(quick_host) = try_extract_simple_ascii_host(candidate) {
        let matched = PROVIDER_HOSTS
            .iter()
            .position(|roots| matches_any_provider_host(quick_host, roots));
        matched?;
    }

    let uri = Url::parse(candidate).ok()?;
    if uri.scheme() != "https" {
        return None;
    }
    let host_str = uri.host_str()?;
    if host_str.trim().is_empty() {
        return None;
    }
    let host = host_str.trim_end_matches('.');
    PROVIDER_HOSTS
        .iter()
        .position(|roots| matches_any_provider_host(host, roots))
}

fn try_extract_simple_ascii_host(url: &str) -> Option<&str> {
    let scheme_end = url.find("://")?;
    let authority_start = scheme_end + 3;
    if authority_start >= url.len() {
        return None;
    }

    let bytes = url.as_bytes();
    let mut authority_end = url.len();
    for (idx, &b) in bytes.iter().enumerate().skip(authority_start) {
        if matches!(b, b'/' | b'?' | b'#') {
            authority_end = idx;
            break;
        }
        if matches!(b, b'@' | b'[' | b']' | b'\\' | b'%') || b <= 0x20 || b >= 0x7F {
            return None;
        }
    }

    let authority = &url[authority_start..authority_end];
    let raw_host = match authority.find(':') {
        Some(colon) => &authority[..colon],
        None => authority,
    };
    let raw_host = raw_host.trim_end_matches('.');
    if raw_host.is_empty() {
        None
    } else {
        Some(raw_host)
    }
}

fn matches_any_provider_host(host: &str, roots: &[&str]) -> bool {
    roots.iter().any(|root| host_matches(host, root))
}

fn host_matches(host: &str, root: &str) -> bool {
    if host.eq_ignore_ascii_case(root) {
        return true;
    }
    host.len() > root.len()
        && host.as_bytes()[host.len() - root.len() - 1] == b'.'
        && host[host.len() - root.len()..].eq_ignore_ascii_case(root)
}
