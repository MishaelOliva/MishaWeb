//! Zero-allocation ASCII HTTP(S) URL slicing, host matching, and site-key helpers.

use std::borrow::Cow;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::str::FromStr;

use misha_policy::get_site_key;
use url::{Host, Url};

/// Host classification mirroring `.NET Uri.CheckHostName` for rule/domain validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostNameKind {
    Unknown,
    Basic,
    Dns,
    Ipv4,
    Ipv6,
}

/// Known dedicated redirector/shortener hosts from `AdBlockEngine.KnownRedirectHosts`.
pub const KNOWN_REDIRECT_HOSTS: &[&str] = &[
    "adf.ly",
    "adfoc.us",
    "bc.vc",
    "cuty.io",
    "go2cloud.org",
    "linkshrink.net",
    "linkvertise.com",
    "luugy.com",
    "ouo.io",
    "ouo.press",
    "popads.net",
    "popcash.net",
    "shorte.st",
];

/// Zero-allocation parsed view of an HTTP or HTTPS URL.
#[derive(Debug, Clone)]
pub struct ParsedUrl<'a> {
    /// Lowercase ASCII/IDN host without trailing dots.
    pub host: Cow<'a, str>,
    /// Path and query starting with `'/'`, excluding `#fragment`.
    pub path_and_query: Cow<'a, str>,
    /// Canonical absolute URI (`scheme://host[:port]/path?query#fragment`).
    pub absolute_uri: Cow<'a, str>,
    /// `host[:port]/path?query` slice when default port, no userinfo, and no fragment.
    pub host_and_path: Option<Cow<'a, str>>,
    /// Index of the first `'/'` in `host_and_path` (equal to `host.len()` when valid).
    pub host_and_path_host_end: usize,
}

impl<'a> ParsedUrl<'a> {
    /// Parses `raw` as an `http:` or `https:` URL, slicing ASCII inputs with zero allocations.
    pub fn parse(raw: &'a str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        if let Some(fast) = Self::try_parse_fast_ascii(trimmed) {
            return Some(fast);
        }
        Self::parse_fallback(trimmed)
    }

    fn try_parse_fast_ascii(url: &'a str) -> Option<Self> {
        let bytes = url.as_bytes();
        let (scheme_len, is_https) = if url.starts_with("https://") {
            (5usize, true)
        } else if url.starts_with("http://") {
            (4usize, false)
        } else {
            return None;
        };
        let _ = is_https;

        let authority_start = scheme_len + 3;
        if authority_start >= bytes.len() {
            return None;
        }

        let mut authority_end = bytes.len();
        let mut prev_dot = true;
        for (idx, &b) in bytes.iter().enumerate().skip(authority_start) {
            match b {
                b'/' | b'?' | b'#' => {
                    authority_end = idx;
                    break;
                }
                b'a'..=b'z' | b'0'..=b'9' | b'-' => {
                    prev_dot = false;
                }
                b'.' => {
                    if prev_dot {
                        return None;
                    }
                    prev_dot = true;
                }
                // Uppercase host, port `:`, IPv6 `[...]`, userinfo `@`, percent `%`, non-ASCII, etc.
                _ => return None,
            }
        }

        if authority_end == authority_start || prev_dot {
            // Trailing dot or empty host falls back to `url::Url` normalization.
            return None;
        }

        let host = &url[authority_start..authority_end];
        if host.len() > 253 {
            return None;
        }

        // Validate remainder characters so anything needing percent-encoding falls back to `Url`.
        let mut fragment_start: Option<usize> = None;
        for (idx, &b) in bytes.iter().enumerate().skip(authority_end) {
            if !is_fast_uri_tail_byte(b) {
                return None;
            }
            if b == b'#' && fragment_start.is_none() {
                fragment_start = Some(idx);
            }
        }

        let has_slash_at_authority_end =
            authority_end < bytes.len() && bytes[authority_end] == b'/';
        let has_query_at_authority_end =
            authority_end < bytes.len() && bytes[authority_end] == b'?';

        if has_query_at_authority_end {
            // `https://example.com?a=1` needs a leading `/` in `PathAndQuery` and `AbsoluteUri`.
            return None;
        }

        let path_and_query = if has_slash_at_authority_end {
            let end = fragment_start.unwrap_or(bytes.len());
            Cow::Borrowed(&url[authority_end..end])
        } else {
            Cow::Borrowed("/")
        };

        let absolute_uri = if has_slash_at_authority_end {
            Cow::Borrowed(url)
        } else if fragment_start.is_none() {
            // `https://example.com` -> `https://example.com/`
            let mut s = String::with_capacity(url.len() + 1);
            s.push_str(url);
            s.push('/');
            Cow::Owned(s)
        } else {
            return None;
        };

        let host_and_path = if fragment_start.is_none() && has_slash_at_authority_end {
            Some(Cow::Borrowed(&url[authority_start..]))
        } else {
            None
        };

        Some(Self {
            host: Cow::Borrowed(host),
            path_and_query,
            absolute_uri,
            host_and_path,
            host_and_path_host_end: host.len(),
        })
    }

    fn parse_fallback(trimmed: &str) -> Option<Self> {
        let uri = Url::parse(trimmed).ok()?;
        if !matches!(uri.scheme(), "http" | "https") {
            return None;
        }
        let parsed_host = uri.host()?;
        let host_str = match parsed_host {
            Host::Domain(d) => d.trim_end_matches('.').to_ascii_lowercase(),
            Host::Ipv4(ip) => ip.to_string(),
            Host::Ipv6(ip) => format!("[{ip}]"),
        };
        if host_str.is_empty() {
            return None;
        }

        let mut path_and_query = uri.path().to_owned();
        if path_and_query.is_empty() {
            path_and_query.push('/');
        }
        if let Some(q) = uri.query() {
            path_and_query.push('?');
            path_and_query.push_str(q);
        }

        let absolute_uri = uri.as_str().to_owned();
        let is_default_port = uri.port().is_none();
        let has_userinfo = !uri.username().is_empty() || uri.password().is_some();
        let has_fragment = uri.fragment().is_some();
        let host_and_path = if is_default_port && !has_userinfo && !has_fragment {
            Some(Cow::Owned(format!("{host_str}{path_and_query}")))
        } else {
            None
        };
        let host_len = host_str.len();

        Some(Self {
            host: Cow::Owned(host_str),
            path_and_query: Cow::Owned(path_and_query),
            absolute_uri: Cow::Owned(absolute_uri),
            host_and_path,
            host_and_path_host_end: host_len,
        })
    }

    /// Returns `host + path_and_query` and the byte index where path begins.
    pub fn host_and_path_parts(&self) -> (Cow<'_, str>, usize) {
        if let Some(ref hap) = self.host_and_path {
            (Cow::Borrowed(hap.as_ref()), self.host_and_path_host_end)
        } else {
            let mut combined = String::with_capacity(self.host.len() + self.path_and_query.len());
            combined.push_str(&self.host);
            combined.push_str(&self.path_and_query);
            (Cow::Owned(combined), self.host.len())
        }
    }
}

#[inline]
const fn is_fast_uri_tail_byte(b: u8) -> bool {
    matches!(
        b,
        b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'-'
            | b'.'
            | b'_'
            | b'~'
            | b':'
            | b'/'
            | b'?'
            | b'#'
            | b'@'
            | b'!'
            | b'$'
            | b'&'
            | b'\''
            | b'('
            | b')'
            | b'*'
            | b'+'
            | b','
            | b';'
            | b'='
            | b'%'
    )
}

/// Returns `true` if `request_host` equals `rule_host` or is a subdomain of `rule_host`.
/// Leading/trailing dots on `rule_host` and trailing dots on `request_host` are ignored.
#[inline]
pub fn host_matches(request_host: &str, rule_host: &str) -> bool {
    let req = request_host.trim_end_matches('.');
    let rule = rule_host.trim_matches('.');
    if req.is_empty() || rule.is_empty() {
        return false;
    }
    if req.eq_ignore_ascii_case(rule) {
        return true;
    }
    req.len() > rule.len()
        && req.as_bytes()[req.len() - rule.len() - 1] == b'.'
        && req[req.len() - rule.len()..].eq_ignore_ascii_case(rule)
}

/// Returns `true` if `left_host` and `right_host` share the same PSL site key (`eTLD+1`).
#[inline]
pub fn are_same_site(left_host: &str, right_host: &str) -> bool {
    let left_key = get_site_key(left_host);
    let right_key = get_site_key(right_host);
    left_key.eq_ignore_ascii_case(&right_key)
}

/// Returns `true` if `host` matches any entry in `KNOWN_REDIRECT_HOSTS`.
#[inline]
pub fn is_known_redirect_host(host: &str) -> bool {
    KNOWN_REDIRECT_HOSTS
        .iter()
        .any(|redirect| host_matches(host, redirect))
}

/// Classifies `host` similarly to `.NET Uri.CheckHostName`.
pub fn check_host_name(host: &str) -> HostNameKind {
    if host.is_empty() || host.len() > 255 {
        return HostNameKind::Unknown;
    }
    if let Some(inner) = host.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        return if Ipv6Addr::from_str(inner).is_ok() {
            HostNameKind::Ipv6
        } else {
            HostNameKind::Unknown
        };
    }
    if let Ok(ip) = IpAddr::from_str(host) {
        return match ip {
            IpAddr::V4(_) => HostNameKind::Ipv4,
            IpAddr::V6(_) => HostNameKind::Ipv6,
        };
    }
    // Check partial/dotted-decimal IPv4 rejected by std::net but matched by Uri.CheckHostName.
    if Ipv4Addr::from_str(host).is_ok() {
        return HostNameKind::Ipv4;
    }
    if host.starts_with('.') || host.ends_with('.') || host.contains("..") {
        return HostNameKind::Unknown;
    }
    for label in host.split('.') {
        if label.is_empty() || label.len() > 63 {
            return HostNameKind::Unknown;
        }
        for ch in label.chars() {
            if !(ch.is_alphanumeric() || ch == '-' || ch == '_') {
                return HostNameKind::Unknown;
            }
        }
    }
    HostNameKind::Dns
}

/// Runs `f` with an ASCII-lowercased slice of `host` (using stack storage when `host.len() <= 256`).
#[inline]
pub fn with_ascii_lower_host<R>(host: &str, f: impl FnOnce(&str) -> R) -> R {
    let trimmed = host.trim_end_matches('.');
    if !trimmed.bytes().any(|b| b.is_ascii_uppercase()) {
        return f(trimmed);
    }
    if trimmed.len() <= 256 && trimmed.is_ascii() {
        let mut buf = [0u8; 256];
        let slice = &mut buf[..trimmed.len()];
        slice.copy_from_slice(trimmed.as_bytes());
        slice.make_ascii_lowercase();
        // SAFETY-FREE UTF-8: input is ASCII and `make_ascii_lowercase` preserves ASCII.
        if let Ok(lower) = std::str::from_utf8(slice) {
            return f(lower);
        }
    }
    let lower = trimmed.to_ascii_lowercase();
    f(&lower)
}
