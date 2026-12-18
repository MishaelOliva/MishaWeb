//! Address resolution, URL safety checks, host normalization, and URL comparison.

use std::net::{IpAddr, Ipv6Addr};
use std::path::{Component, Path, PathBuf};
use std::str::FromStr;

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use url::{Host, Url};

/// Maximum URL length accepted by navigation and safety validators.
pub const MAXIMUM_URL_LENGTH: usize = 4_096;
/// Default search provider identifier.
pub const DEFAULT_SEARCH_PROVIDER_ID: &str = "google";
/// Default search provider display name.
pub const SEARCH_PROVIDER_NAME: &str = "Google";
/// Host name for the built-in start page.
pub const START_PAGE_HOST_NAME: &str = "misha.test";
/// Canonical internal URL for the built-in start page.
pub const START_PAGE_URL: &str = "https://misha.test/newtab.html";

/// RFC 3986 unreserved characters left unencoded by .NET `Uri.EscapeDataString`.
const ESCAPE_DATA_STRING_SET: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

const HIGH_RISK_DOWNLOAD_EXTENSIONS: &[&str] = &[
    ".exe", ".msi", ".msp", ".msix", ".appx", ".bat", ".cmd", ".ps1", ".psm1", ".psd1", ".vbs",
    ".vbe", ".js", ".jse", ".wsf", ".wsh", ".hta", ".lnk", ".url", ".scf", ".scr", ".pif", ".com",
    ".cpl", ".reg", ".dll", ".sys", ".drv", ".ocx", ".jar", ".iso", ".img", ".vhd", ".vhdx",
];

/// Configured search provider metadata.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchProviderOption {
    pub id: &'static str,
    pub display_name: &'static str,
    pub endpoint: &'static str,
}

/// Supported search providers.
pub const AVAILABLE_SEARCH_PROVIDERS: &[SearchProviderOption] = &[SearchProviderOption {
    id: DEFAULT_SEARCH_PROVIDER_ID,
    display_name: SEARCH_PROVIDER_NAME,
    endpoint: "https://www.google.com/search?q=",
}];

/// Outcome of resolving user-entered omnibox or startup input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavigationResolution {
    pub url: Option<String>,
    pub is_start_page: bool,
    pub error: Option<String>,
}

impl NavigationResolution {
    /// Resolves to the internal start page.
    pub fn start_page() -> Self {
        Self {
            url: None,
            is_start_page: true,
            error: None,
        }
    }

    /// Resolves to a navigable URL.
    pub fn navigate(url: impl Into<String>) -> Self {
        Self {
            url: Some(url.into()),
            is_start_page: false,
            error: None,
        }
    }

    /// Rejects the input with a user-facing error message.
    pub fn reject(message: impl Into<String>) -> Self {
        Self {
            url: None,
            is_start_page: false,
            error: Some(message.into()),
        }
    }
}

/// Normalizes a search provider id, falling back to `DEFAULT_SEARCH_PROVIDER_ID`.
pub fn normalize_search_provider_id(provider_id: Option<&str>) -> &'static str {
    if let Some(id) = provider_id {
        for provider in AVAILABLE_SEARCH_PROVIDERS {
            if provider.id.eq_ignore_ascii_case(id) {
                return provider.id;
            }
        }
    }
    DEFAULT_SEARCH_PROVIDER_ID
}

/// Returns the display name for `provider_id`.
pub fn get_search_provider_name(provider_id: Option<&str>) -> &'static str {
    let normalized = normalize_search_provider_id(provider_id);
    AVAILABLE_SEARCH_PROVIDERS
        .iter()
        .find(|provider| provider.id == normalized)
        .map_or(SEARCH_PROVIDER_NAME, |provider| provider.display_name)
}

/// Builds a search URL for `query` using the requested or default search provider.
pub fn create_search_url(query: &str, provider_id: Option<&str>) -> String {
    let normalized = normalize_search_provider_id(provider_id);
    let endpoint = AVAILABLE_SEARCH_PROVIDERS
        .iter()
        .find(|provider| provider.id == normalized)
        .map_or(AVAILABLE_SEARCH_PROVIDERS[0].endpoint, |provider| {
            provider.endpoint
        });
    let encoded = utf8_percent_encode(query.trim(), ESCAPE_DATA_STRING_SET);
    format!("{endpoint}{encoded}")
}

/// Resolves an address bar input using the default search provider.
pub fn resolve_address(input: &str) -> NavigationResolution {
    resolve_address_with_provider(input, None)
}

/// Resolves an address bar input using `provider_id`.
pub fn resolve_address_with_provider(
    input: &str,
    provider_id: Option<&str>,
) -> NavigationResolution {
    let value = input.trim();
    if value.is_empty()
        || value.eq_ignore_ascii_case("about:blank")
        || value.eq_ignore_ascii_case(START_PAGE_URL)
    {
        return NavigationResolution::start_page();
    }

    if value.encode_utf16().count() > MAXIMUM_URL_LENGTH {
        return NavigationResolution::reject("That address is too long");
    }

    if starts_with_http_scheme(value) {
        if let Some(http_url) = parse_http_url_string(value) {
            return if http_url.encode_utf16().count() <= MAXIMUM_URL_LENGTH {
                NavigationResolution::navigate(http_url)
            } else {
                NavigationResolution::reject("That address is too long")
            };
        }
        return NavigationResolution::reject("That address uses an unsupported or unsafe scheme");
    }

    if let Some(local_file_url) = try_resolve_existing_local_path(value) {
        return NavigationResolution::navigate(local_file_url);
    }

    if let Ok(absolute_uri) = parse_absolute_url(value) {
        if absolute_uri.scheme() == "file" {
            return match try_normalize_local_file_url(Some(absolute_uri.as_str())) {
                Some(local_file_url) => NavigationResolution::navigate(local_file_url),
                None => NavigationResolution::reject("Network file locations are not allowed"),
            };
        }

        if matches!(absolute_uri.scheme(), "http" | "https") {
            let formatted = absolute_uri.as_str();
            return if formatted.encode_utf16().count() <= MAXIMUM_URL_LENGTH {
                NavigationResolution::navigate(formatted)
            } else {
                NavigationResolution::reject("That address is too long")
            };
        }

        if let Some(host_url) = looks_like_host(value) {
            return if host_url.encode_utf16().count() <= MAXIMUM_URL_LENGTH {
                NavigationResolution::navigate(host_url)
            } else {
                NavigationResolution::reject("That address is too long")
            };
        }

        return NavigationResolution::reject("That address uses an unsupported or unsafe scheme");
    }

    if value.contains("://")
        || starts_with_ignore_ascii_case(value, "javascript:")
        || starts_with_ignore_ascii_case(value, "data:")
        || starts_with_ignore_ascii_case(value, "vbscript:")
    {
        return NavigationResolution::reject("That address uses an unsupported or unsafe scheme");
    }

    if let Some(host_url) = looks_like_host(value) {
        return if host_url.encode_utf16().count() <= MAXIMUM_URL_LENGTH {
            NavigationResolution::navigate(host_url)
        } else {
            NavigationResolution::reject("That address is too long")
        };
    }

    let search_url = create_search_url(value, provider_id);
    if search_url.encode_utf16().count() <= MAXIMUM_URL_LENGTH {
        NavigationResolution::navigate(search_url)
    } else {
        NavigationResolution::reject("That search is too long")
    }
}

/// Returns `true` if `input` is a recognized HTTP(S), local `file:`, local path, or host address.
pub fn is_recognized_address_input(input: &str) -> bool {
    let value = input.trim();
    if value.is_empty() {
        return false;
    }

    if starts_with_http_scheme(value) {
        return parse_http_url(value).is_some();
    }

    if try_resolve_existing_local_path(value).is_some() {
        return true;
    }

    if let Ok(absolute_uri) = parse_absolute_url(value) {
        if (absolute_uri.scheme() == "file"
            && try_normalize_local_file_url(Some(absolute_uri.as_str())).is_some())
            || matches!(absolute_uri.scheme(), "http" | "https")
        {
            return true;
        }
        return looks_like_host(value).is_some();
    }

    looks_like_host(value).is_some()
}

/// Compares two URLs using scheme, IDN host, port, userinfo, path/query, and fragment.
pub fn url_equals(left: &str, right: &str) -> bool {
    let (Ok(left_uri), Ok(right_uri)) = (parse_absolute_url(left), parse_absolute_url(right))
    else {
        return left == right;
    };

    left_uri.scheme().eq_ignore_ascii_case(right_uri.scheme())
        && host_eq_ignore_ascii_case(&left_uri, &right_uri)
        && left_uri.port_or_known_default() == right_uri.port_or_known_default()
        && left_uri.username() == right_uri.username()
        && left_uri.password() == right_uri.password()
        && left_uri.path() == right_uri.path()
        && left_uri.query() == right_uri.query()
        && left_uri.fragment() == right_uri.fragment()
}

/// Fast-path safety validation for HTTP(S) URLs, falling back to `is_safe_top_level_url`.
pub fn is_safe_http_url_fast(url: &str) -> bool {
    if url.is_empty() || url.encode_utf16().count() > MAXIMUM_URL_LENGTH {
        return false;
    }

    let authority_start = if starts_with_ignore_ascii_case(url, "https://") {
        8
    } else if starts_with_ignore_ascii_case(url, "http://") {
        7
    } else {
        return false;
    };

    if authority_start >= url.len() {
        return false;
    }

    let bytes = url.as_bytes();
    let mut authority_end = url.len();
    for (idx, &b) in bytes.iter().enumerate().skip(authority_start) {
        if matches!(b, b'/' | b'?' | b'#') {
            authority_end = idx;
            break;
        }
    }

    let authority = &url[authority_start..authority_end];
    if authority.is_empty() {
        return false;
    }

    let host = if let Some(colon_index) = authority.find(':') {
        let port_str = &authority[colon_index + 1..];
        if port_str.is_empty() || port_str.len() > 5 {
            return is_safe_top_level_url(url, false);
        }
        let mut port = 0u32;
        for b in port_str.bytes() {
            if !b.is_ascii_digit() {
                return is_safe_top_level_url(url, false);
            }
            port = (port * 10) + u32::from(b - b'0');
        }
        if port > 65_535 {
            return is_safe_top_level_url(url, false);
        }
        &authority[..colon_index]
    } else {
        authority
    };

    if !is_fast_ascii_dns_host(host).0 {
        return is_safe_top_level_url(url, false);
    }

    let mut i = authority_end;
    while i < bytes.len() {
        let b = bytes[i];
        if b <= 0x20
            || b >= 0x7F
            || matches!(
                b,
                b'\\' | b'<' | b'>' | b'"' | b'{' | b'}' | b'|' | b'^' | b'`'
            )
        {
            return is_safe_top_level_url(url, false);
        }
        if b == b'%' {
            if i + 2 >= bytes.len()
                || !bytes[i + 1].is_ascii_hexdigit()
                || !bytes[i + 2].is_ascii_hexdigit()
            {
                return is_safe_top_level_url(url, false);
            }
            i += 3;
            continue;
        }
        i += 1;
    }

    true
}

/// Validates whether `url` is safe for top-level tab navigation.
pub fn is_safe_top_level_url(url: &str, allow_file_scheme: bool) -> bool {
    if url.trim().is_empty()
        || url.encode_utf16().count() > MAXIMUM_URL_LENGTH
        || contains_control_chars(url)
    {
        return false;
    }

    if allow_file_scheme && try_normalize_local_file_url(Some(url)).is_some() {
        return true;
    }

    parse_http_url(url).is_some()
}

/// Validates transient popup bootstrap URLs (`about:blank` and HTTP(S)-backed `blob:` URLs).
pub fn is_popup_bootstrap_url(url: Option<&str>) -> bool {
    let Some(url) = url else {
        return false;
    };
    if url.trim().is_empty()
        || url.encode_utf16().count() > MAXIMUM_URL_LENGTH
        || contains_control_chars(url)
    {
        return false;
    }

    if url.eq_ignore_ascii_case("about:blank") {
        return true;
    }
    if !starts_with_ignore_ascii_case(url, "blob:") {
        return false;
    }

    let inner_url = &url[5..];
    parse_http_url(inner_url).is_some_and(|inner| inner.path().len() > 1)
}

/// Returns `true` if `url` is a bounded, control-free HTTP or HTTPS URL with a valid host.
pub fn is_http_url(url: &str) -> bool {
    !url.trim().is_empty()
        && url.encode_utf16().count() <= MAXIMUM_URL_LENGTH
        && !contains_control_chars(url)
        && parse_http_url(url).is_some()
}

/// Validates whether `url` is safe as a download source (`http`, `https`, `blob`, or `data`).
pub fn is_safe_download_uri(url: Option<&str>) -> bool {
    let Some(url) = url else {
        return false;
    };
    if url.trim().is_empty()
        || url.encode_utf16().count() > MAXIMUM_URL_LENGTH
        || contains_control_chars(url)
    {
        return false;
    }

    let Ok(uri) = parse_absolute_url(url) else {
        return false;
    };

    if matches!(uri.scheme(), "http" | "https") {
        return has_non_empty_host(&uri);
    }

    if uri.scheme().eq_ignore_ascii_case("blob") {
        let inner_url = &url[5..];
        return parse_http_url(inner_url).is_some_and(|inner| inner.path().len() > 1);
    }

    uri.scheme().eq_ignore_ascii_case("data")
}

/// Returns `true` if `file_path_or_name` has a high-risk executable or script extension.
pub fn is_high_risk_download_extension(file_path_or_name: Option<&str>) -> bool {
    let Some(raw) = file_path_or_name else {
        return false;
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }

    let file_name = trimmed.rsplit(['\\', '/']).next().unwrap_or(trimmed);
    let Some(dot_idx) = file_name.rfind('.') else {
        return false;
    };
    let ext = &file_name[dot_idx..];
    HIGH_RISK_DOWNLOAD_EXTENSIONS
        .iter()
        .any(|candidate| candidate.eq_ignore_ascii_case(ext))
}

/// Returns `true` if `url` normalizes to a non-UNC local `file://` URL.
pub fn is_local_file_url(url: Option<&str>) -> bool {
    try_normalize_local_file_url(url).is_some()
}

/// Normalizes a local non-UNC `file://` URL, rejecting network shares and oversized URLs.
pub fn try_normalize_local_file_url(value: Option<&str>) -> Option<String> {
    let value = value?;
    if value.trim().is_empty()
        || value.encode_utf16().count() > MAXIMUM_URL_LENGTH
        || contains_control_chars(value)
    {
        return None;
    }

    let uri = parse_absolute_url(value).ok()?;
    if uri.scheme() != "file" || uri.host_str().is_some_and(|h| !h.is_empty()) {
        return None;
    }

    let file_path = uri.to_file_path().ok()?;
    if is_unc_path(&file_path) {
        return None;
    }

    let normalized_path = normalize_lexical_path(&file_path);
    let normalized_uri = Url::from_file_path(&normalized_path).ok()?;
    if normalized_uri.scheme() != "file" || normalized_uri.host_str().is_some_and(|h| !h.is_empty())
    {
        return None;
    }

    let mut result = normalized_uri.to_string();
    if let Some(query) = uri.query() {
        result.push('?');
        result.push_str(query);
    }
    if let Some(fragment) = uri.fragment() {
        result.push('#');
        result.push_str(fragment);
    }

    if result.encode_utf16().count() <= MAXIMUM_URL_LENGTH {
        Some(result)
    } else {
        None
    }
}

/// Returns `true` if `url` is a legacy DuckDuckGo root search URL.
pub fn is_legacy_duckduckgo_search_url(url: &str) -> bool {
    let Ok(uri) = parse_absolute_url(url) else {
        return false;
    };
    let Some(host) = uri.host_str() else {
        return false;
    };
    if !host.eq_ignore_ascii_case("duckduckgo.com") || uri.path() != "/" {
        return false;
    }

    let Some(query) = uri.query() else {
        return false;
    };
    starts_with_ignore_ascii_case(query, "q=") || contains_ignore_ascii_case(query, "&q=")
}

/// Normalizes a hostname or URL host into canonical lowercase ASCII / IP form.
pub fn normalize_exact_host(value: Option<&str>) -> Option<String> {
    let value = value?;
    if value.trim().is_empty() {
        return None;
    }

    let trimmed = value.trim().trim_end_matches('.');
    if !trimmed.is_empty() {
        let (is_fast, has_uppercase) = is_fast_ascii_dns_host(trimmed);
        if is_fast {
            return Some(if !has_uppercase && trimmed.len() == value.len() {
                value.to_owned()
            } else if !has_uppercase {
                trimmed.to_owned()
            } else {
                trimmed.to_ascii_lowercase()
            });
        }
    }

    let parsed_host: String;
    let mut candidate = value.trim();
    if candidate.contains("://") {
        let parsed = parse_absolute_url(candidate).ok()?;
        parsed_host = parsed.host_str()?.to_owned();
        candidate = &parsed_host;
    }

    let candidate = candidate
        .trim()
        .trim_end_matches('.')
        .trim_matches(|c| c == '[' || c == ']');
    if candidate.is_empty() || candidate.chars().any(char::is_whitespace) {
        return None;
    }

    if let Ok(ip) = IpAddr::from_str(candidate) {
        return Some(ip.to_string().to_ascii_lowercase());
    }

    if candidate.contains(['/', '?', '#', ':']) {
        return None;
    }

    let ascii = idna::domain_to_ascii(candidate).ok()?;
    let probe = format!("https://{ascii}");
    let host_uri = Url::parse(&probe).ok()?;
    let normalized = host_uri
        .host_str()?
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if normalized.is_empty() {
        None
    } else {
        Some(normalized)
    }
}

/// Returns `true` if `value` and `expected_host` normalize to the same exact host.
pub fn is_exact_host(value: Option<&str>, expected_host: Option<&str>) -> bool {
    let Some(actual) = normalize_exact_host(value) else {
        return false;
    };
    let Some(expected) = normalize_exact_host(expected_host) else {
        return false;
    };
    actual.eq_ignore_ascii_case(&expected)
}

fn is_fast_ascii_dns_host(host: &str) -> (bool, bool) {
    let bytes = host.as_bytes();
    if bytes.is_empty() || bytes.len() > 253 {
        return (false, false);
    }

    let mut has_uppercase = false;
    let mut label_start = 0usize;
    let mut last_label_start = 0usize;

    for (i, &b) in bytes.iter().enumerate() {
        if b == b'.' {
            let label_len = i - label_start;
            if label_len == 0 || label_len > 63 || bytes[i - 1] == b'-' {
                return (false, false);
            }
            label_start = i + 1;
            last_label_start = label_start;
        } else if b.is_ascii_lowercase() {
        } else if b.is_ascii_uppercase() {
            has_uppercase = true;
        } else if b.is_ascii_digit() {
        } else if b == b'-' {
            if i == label_start {
                return (false, false);
            }
        } else {
            return (false, false);
        }
    }

    let final_label_len = bytes.len() - label_start;
    if final_label_len == 0 || final_label_len > 63 || bytes[bytes.len() - 1] == b'-' {
        return (false, false);
    }

    if !bytes[last_label_start].is_ascii_alphabetic() {
        return (false, false);
    }

    if contains_ignore_ascii_case(host, "xn--") {
        return (false, false);
    }

    (true, has_uppercase)
}

fn looks_like_host(value: &str) -> Option<String> {
    if value.chars().any(char::is_whitespace)
        || contains_control_chars(value)
        || value.contains("://")
        || !may_look_like_host_candidate(value)
    {
        return None;
    }

    let candidate_input = format!("http://{value}");
    let candidate = Url::parse(&candidate_input).ok()?;
    let host_str = candidate.host_str()?.trim_end_matches('.');
    if host_str.is_empty() {
        return None;
    }

    let lower_host = host_str.to_ascii_lowercase();
    let is_localhost = lower_host == "localhost" || lower_host.ends_with(".localhost");
    let is_ip_address = matches!(candidate.host(), Some(Host::Ipv4(_) | Host::Ipv6(_)))
        || IpAddr::from_str(host_str).is_ok()
        || host_str
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .is_some_and(|inner| Ipv6Addr::from_str(inner).is_ok());
    let is_domain = matches!(candidate.host(), Some(Host::Domain(_)))
        && (host_str.contains('.') || lower_host.starts_with("www."));

    if !is_localhost && !is_ip_address && !is_domain {
        return None;
    }

    let scheme = if is_localhost || is_ip_address {
        "http"
    } else {
        "https"
    };
    let resolved = Url::parse(&format!("{scheme}://{value}")).ok()?;
    Some(resolved.into())
}

fn may_look_like_host_candidate(value: &str) -> bool {
    value.contains(['.', ':']) || contains_ignore_ascii_case(value, "localhost")
}

fn try_resolve_existing_local_path(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    if value.trim().is_empty()
        || bytes.len() < 3
        || value.encode_utf16().count() > MAXIMUM_URL_LENGTH
        || !bytes[0].is_ascii_alphabetic()
        || bytes[1] != b':'
        || (bytes[2] != b'\\' && bytes[2] != b'/')
        || contains_control_chars(value)
    {
        return None;
    }

    let path = Path::new(value);
    let normalized = normalize_lexical_path(path);
    if is_unc_path(&normalized) {
        return None;
    }

    let target = if normalized.is_file() {
        normalized
    } else if normalized.is_dir() {
        let index_file = normalized.join("index.html");
        if index_file.is_file() {
            index_file
        } else {
            normalized
        }
    } else {
        return None;
    };

    let target_uri = Url::from_file_path(&target).ok()?;
    try_normalize_local_file_url(Some(target_uri.as_str()))
}

fn parse_absolute_url(value: &str) -> Result<Url, url::ParseError> {
    if contains_control_chars(value) {
        return Err(url::ParseError::InvalidDomainCharacter);
    }
    Url::parse(value)
}

fn parse_http_url(value: &str) -> Option<Url> {
    let uri = parse_absolute_url(value).ok()?;
    if matches!(uri.scheme(), "http" | "https") && has_non_empty_host(&uri) {
        Some(uri)
    } else {
        None
    }
}

fn parse_http_url_string(value: &str) -> Option<String> {
    parse_http_url(value).map(Url::into)
}

fn has_non_empty_host(uri: &Url) -> bool {
    uri.host_str().is_some_and(|host| !host.trim().is_empty())
}

fn host_eq_ignore_ascii_case(left: &Url, right: &Url) -> bool {
    match (left.host_str(), right.host_str()) {
        (Some(l), Some(r)) => l.eq_ignore_ascii_case(r),
        (None, None) => true,
        _ => false,
    }
}

fn starts_with_http_scheme(value: &str) -> bool {
    starts_with_ignore_ascii_case(value, "https://")
        || starts_with_ignore_ascii_case(value, "http://")
}

pub(crate) fn starts_with_ignore_ascii_case(haystack: &str, prefix: &str) -> bool {
    haystack
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

fn contains_ignore_ascii_case(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    haystack
        .as_bytes()
        .windows(needle.len())
        .any(|window| window.eq_ignore_ascii_case(needle.as_bytes()))
}

fn contains_control_chars(value: &str) -> bool {
    value.chars().any(char::is_control)
}

fn is_unc_path(path: &Path) -> bool {
    matches!(
        path.components().next(),
        Some(Component::Prefix(prefix))
            if matches!(prefix.kind(), std::path::Prefix::UNC(..) | std::path::Prefix::VerbatimUNC(..))
    )
}

fn normalize_lexical_path(path: &Path) -> PathBuf {
    let mut result = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => result.push(prefix.as_os_str()),
            Component::RootDir => result.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !matches!(
                    result.components().next_back(),
                    Some(Component::Prefix(_) | Component::RootDir) | None
                ) {
                    result.pop();
                }
            }
            Component::Normal(part) => result.push(part),
        }
    }
    result
}
