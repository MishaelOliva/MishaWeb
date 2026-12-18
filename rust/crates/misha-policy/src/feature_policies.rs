//! Safe tracking-parameter stripping and per-site preference resolution.

use percent_encoding::percent_decode_str;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::browser_policy::{MAXIMUM_URL_LENGTH, is_exact_host, normalize_exact_host};

/// Minimum allowed site zoom factor.
pub const MINIMUM_SITE_ZOOM: f64 = 0.25;
/// Maximum allowed site zoom factor.
pub const MAXIMUM_SITE_ZOOM: f64 = 3.0;
/// Maximum persisted per-site zoom entries.
pub const MAXIMUM_SITE_ZOOM_ENTRIES: usize = 200;

const REMOVABLE_KEYS: &[&str] = &[
    "fbclid",
    "gclid",
    "dclid",
    "msclkid",
    "mc_cid",
    "mc_eid",
    "igshid",
    "twclid",
    "ttclid",
    "srsltid",
    "gbraid",
    "wbraid",
    "gad_source",
    "li_fat_id",
    "mkt_tok",
    "rdt_cid",
    "sc_cid",
    "epik",
    "yclid",
    "vero_id",
    "vero_conv",
    "oly_anon_id",
    "oly_enc_id",
    "_hsenc",
    "_hsmi",
    "_gl",
    "_ga",
    "s_kwcid",
    "rb_clickid",
    "wickedid",
    "zanpid",
    "spm_id_from",
    "vd_source",
];

const SIGNING_KEYS: &[&str] = &[
    "signature",
    "sig",
    "x-amz-signature",
    "x-goog-signature",
    "token",
    "access_token",
    "auth",
    "expires",
    "policy",
    "key-pair-id",
];

/// Global policy for tab audio output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum AudioOutputPolicy {
    #[default]
    AllowAll,
    SpecificSitesOnly,
    MuteAll,
}

impl AudioOutputPolicy {
    /// Converts a legacy numeric settings value into `AudioOutputPolicy`.
    pub const fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::AllowAll),
            1 => Some(Self::SpecificSitesOnly),
            2 => Some(Self::MuteAll),
            _ => None,
        }
    }

    /// Returns the legacy numeric representation for `settings.json`.
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::AllowAll => 0,
            Self::SpecificSitesOnly => 1,
            Self::MuteAll => 2,
        }
    }
}

/// Global policy for microphone permission prompts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum AudioInputPolicy {
    #[default]
    AskEveryTime,
    SpecificSitesOnly,
    BlockAll,
}

impl AudioInputPolicy {
    /// Converts a legacy numeric settings value into `AudioInputPolicy`.
    pub const fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::AskEveryTime),
            1 => Some(Self::SpecificSitesOnly),
            2 => Some(Self::BlockAll),
            _ => None,
        }
    }

    /// Returns the legacy numeric representation for `settings.json`.
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::AskEveryTime => 0,
            Self::SpecificSitesOnly => 1,
            Self::BlockAll => 2,
        }
    }
}

/// Persisted zoom factor override for a single normalized host.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SiteZoomEntry {
    pub host: String,
    pub zoom_factor: f64,
}

/// Applies explicit, safe tracking-parameter cleanup while preserving signed URLs intact.
pub struct CleanLinkPolicy;

impl CleanLinkPolicy {
    /// Strips known tracking query parameters unless the URL carries signing/auth parameters.
    pub fn clean(value: Option<&str>) -> String {
        let Some(value) = value else {
            return String::new();
        };
        if value.is_empty() || value.encode_utf16().count() > MAXIMUM_URL_LENGTH {
            return value.to_owned();
        }
        let Some(query_start) = value.find('?') else {
            return value.to_owned();
        };
        if has_malformed_percent_escape(value) {
            return value.to_owned();
        }
        let Ok(uri) = Url::parse(value) else {
            return value.to_owned();
        };
        if !matches!(uri.scheme(), "http" | "https") {
            return value.to_owned();
        }

        let fragment_start = value[query_start + 1..]
            .find('#')
            .map(|offset| query_start + 1 + offset);
        let query_end = fragment_start.unwrap_or(value.len());
        let query_span = &value[query_start + 1..query_end];
        if query_span.is_empty() {
            return value.to_owned();
        }

        let mut retained: Option<String> = None;
        let mut any_retained = false;
        let mut offset = 0usize;

        while offset <= query_span.len() {
            let remaining = &query_span[offset..];
            let amp_index = remaining.find('&');
            let part = amp_index.map_or(remaining, |idx| &remaining[..idx]);

            if is_signing_key_part(part) {
                return value.to_owned();
            }

            if is_removable_key_part(part) {
                if retained.is_none() {
                    let mut buf = String::with_capacity(value.len());
                    buf.push_str(&value[..query_start]);
                    if offset > 0 {
                        buf.push('?');
                        buf.push_str(&query_span[..offset - 1]);
                        any_retained = true;
                    }
                    retained = Some(buf);
                }
            } else if let Some(buf) = retained.as_mut() {
                buf.push(if any_retained { '&' } else { '?' });
                buf.push_str(part);
                any_retained = true;
            }

            match amp_index {
                Some(idx) => offset += idx + 1,
                None => break,
            }
        }

        let Some(mut out) = retained else {
            return value.to_owned();
        };
        if let Some(frag) = fragment_start {
            out.push_str(&value[frag..]);
        }
        out
    }

    /// Cleans `value` and returns `(changed, cleaned_url)`.
    pub fn try_clean(value: Option<&str>) -> (bool, String) {
        let cleaned = Self::clean(value);
        let changed = cleaned != value.unwrap_or_default();
        (changed, cleaned)
    }
}

/// Evaluates per-site zoom, mute, audio-output, and microphone-input policies.
pub struct SitePreferencePolicy;

impl SitePreferencePolicy {
    /// Extracts and normalizes the host from an HTTP(S) URL or raw hostname.
    pub fn get_host(url_or_host: Option<&str>) -> Option<String> {
        let raw = url_or_host?;
        if raw.trim().is_empty() {
            return None;
        }
        if let Ok(uri) = Url::parse(raw)
            && matches!(uri.scheme(), "http" | "https")
        {
            return normalize_exact_host(uri.host_str());
        }
        normalize_exact_host(Some(raw))
    }

    /// Returns the clamped zoom factor configured for `url_or_host`, defaulting to `1.0`.
    pub fn get_zoom(entries: &[SiteZoomEntry], url_or_host: Option<&str>) -> f64 {
        let Some(host) = Self::get_host(url_or_host) else {
            return 1.0;
        };
        let Some(entry) = entries
            .iter()
            .find(|item| is_exact_host(Some(&item.host), Some(&host)))
        else {
            return 1.0;
        };
        if entry.zoom_factor.is_nan() || entry.zoom_factor.is_infinite() {
            1.0
        } else {
            entry
                .zoom_factor
                .clamp(MINIMUM_SITE_ZOOM, MAXIMUM_SITE_ZOOM)
        }
    }

    /// Returns `true` if `url_or_host` matches any entry in `entries`.
    pub fn is_muted<S: AsRef<str>>(entries: &[S], url_or_host: Option<&str>) -> bool {
        let Some(host) = Self::get_host(url_or_host) else {
            return false;
        };
        entries
            .iter()
            .any(|item| is_exact_host(Some(item.as_ref()), Some(&host)))
    }

    /// Evaluates whether tab audio should be muted under `policy`.
    pub fn should_mute_audio<S1: AsRef<str>, S2: AsRef<str>>(
        policy: AudioOutputPolicy,
        allowed_audio_hosts: &[S1],
        muted_hosts: &[S2],
        url_or_host: Option<&str>,
    ) -> bool {
        if policy == AudioOutputPolicy::MuteAll {
            return true;
        }
        let Some(host) = Self::get_host(url_or_host) else {
            return false;
        };
        if policy == AudioOutputPolicy::SpecificSitesOnly {
            return !allowed_audio_hosts
                .iter()
                .any(|item| is_exact_host(Some(item.as_ref()), Some(&host)));
        }
        muted_hosts
            .iter()
            .any(|item| is_exact_host(Some(item.as_ref()), Some(&host)))
    }

    /// Evaluates microphone access for `url_or_host`, returning `(can_request, auto_decision)`.
    pub fn can_request_microphone<S1: AsRef<str>, S2: AsRef<str>>(
        policy: AudioInputPolicy,
        allowed_microphone_hosts: &[S1],
        blocked_microphone_hosts: &[S2],
        url_or_host: Option<&str>,
    ) -> (bool, Option<bool>) {
        let host = Self::get_host(url_or_host);
        if policy == AudioInputPolicy::BlockAll {
            return (false, Some(false));
        }
        if let Some(ref host_str) = host
            && blocked_microphone_hosts
                .iter()
                .any(|item| is_exact_host(Some(item.as_ref()), Some(host_str)))
        {
            return (false, Some(false));
        }
        if let Some(ref host_str) = host
            && allowed_microphone_hosts
                .iter()
                .any(|item| is_exact_host(Some(item.as_ref()), Some(host_str)))
        {
            return (true, Some(true));
        }
        if policy == AudioInputPolicy::SpecificSitesOnly {
            return (false, Some(false));
        }
        (true, None)
    }
}

fn is_signing_key_part(part: &str) -> bool {
    let raw_key = part.split('=').next().unwrap_or(part);
    if !raw_key.contains(['%', '+']) {
        return contains_ignore_ascii_case_in_set(SIGNING_KEYS, raw_key);
    }
    let decoded = decode_query_key(raw_key);
    contains_ignore_ascii_case_in_set(SIGNING_KEYS, &decoded)
}

fn is_removable_key_part(part: &str) -> bool {
    let raw_key = part.split('=').next().unwrap_or(part);
    if !raw_key.contains(['%', '+']) {
        return is_removable_key(raw_key);
    }
    let decoded = decode_query_key(raw_key);
    is_removable_key(&decoded)
}

fn is_removable_key(key: &str) -> bool {
    key.get(..4).is_some_and(|p| p.eq_ignore_ascii_case("utm_"))
        || key.get(..4).is_some_and(|p| p.eq_ignore_ascii_case("mtm_"))
        || key.get(..3).is_some_and(|p| p.eq_ignore_ascii_case("pk_"))
        || key.get(..4).is_some_and(|p| p.eq_ignore_ascii_case("hsa_"))
        || contains_ignore_ascii_case_in_set(REMOVABLE_KEYS, key)
}

fn contains_ignore_ascii_case_in_set(set: &[&str], key: &str) -> bool {
    set.iter()
        .any(|candidate| candidate.eq_ignore_ascii_case(key))
}

fn decode_query_key(raw_key: &str) -> String {
    let plus_replaced = raw_key.replace('+', " ");
    percent_decode_str(&plus_replaced)
        .decode_utf8()
        .map_or_else(|_| raw_key.to_owned(), |cow| cow.into_owned())
}

fn has_malformed_percent_escape(value: &str) -> bool {
    let bytes = value.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'%' {
            i += 1;
            continue;
        }
        if i + 2 >= bytes.len()
            || !bytes[i + 1].is_ascii_hexdigit()
            || !bytes[i + 2].is_ascii_hexdigit()
        {
            return true;
        }
        i += 3;
    }
    false
}
