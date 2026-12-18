//! URL/redirect validation and abstract [`FilterFetcher`] trait for remote filter lists.

use std::fmt;

use thiserror::Error;
use url::Url;

/// Maximum number of HTTP redirects allowed for a single filter list request.
pub const MAXIMUM_FILTER_REDIRECTS: usize = 5;

/// Request passed to [`FilterFetcher::fetch`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilterFetchRequest {
    pub url: String,
    pub etag: Option<String>,
    pub last_modified_unix: Option<i64>,
    pub max_bytes: usize,
    pub max_redirects: usize,
}

/// Result returned by [`FilterFetcher::fetch`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FilterFetchResponse {
    /// Server responded with HTTP 304 Not Modified; cached payload remains valid.
    NotModified,
    /// Server responded with HTTP 200 OK and a fresh filter list payload.
    Modified {
        bytes: Vec<u8>,
        etag: Option<String>,
        last_modified_unix: Option<i64>,
    },
}

/// Errors returned by URL/redirect validation, HTTP cache metadata checks, or [`FilterFetcher`].
#[derive(Debug, Error)]
pub enum FilterFetchError {
    #[error("invalid filter list URL: {0}")]
    InvalidUrl(String),
    #[error("filter list URL must use HTTPS: {0}")]
    InsecureScheme(String),
    #[error("filter list URL must not contain userinfo/credentials: {0}")]
    CredentialsRejected(String),
    #[error("filter list exceeded the maximum redirect limit ({max_redirects}): {actual}")]
    TooManyRedirects { max_redirects: usize, actual: usize },
    #[error("filter list redirect did not include a Location target")]
    MissingRedirectLocation,
    #[error("filter list exceeded size limit ({actual_bytes} > {max_bytes} bytes)")]
    PayloadTooLarge {
        actual_bytes: usize,
        max_bytes: usize,
    },
    #[error("filter list aggregate cache budget exceeded ({actual_bytes} > {max_bytes} bytes)")]
    AggregateBudgetExceeded {
        actual_bytes: usize,
        max_bytes: usize,
    },
    #[error("downloaded content was empty or not a valid filter list: {0}")]
    InvalidPayload(&'static str),
    #[error("HTTP cache metadata exceeded {max_bytes} byte limit ({actual_bytes} bytes)")]
    MetadataTooLarge {
        actual_bytes: usize,
        max_bytes: usize,
    },
    #[error("invalid HTTP ETag: {0}")]
    InvalidEntityTag(&'static str),
    #[error("unexpected HTTP status {status}: {message}")]
    HttpStatus { status: u16, message: String },
    #[error("filter fetch transport error: {0}")]
    Transport(String),
    #[error("filter cache I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Abstract synchronous filter list fetcher implemented by the host networking layer or test mocks.
pub trait FilterFetcher: Send + Sync {
    /// Fetches the filter list described by `request`, respecting conditional validators and bounds.
    fn fetch(&self, request: &FilterFetchRequest) -> Result<FilterFetchResponse, FilterFetchError>;
}

/// Validates that `raw_url` is a clean `https://` URL without userinfo/credentials or control chars.
pub fn validate_filter_url(raw_url: &str) -> Result<Url, FilterFetchError> {
    if raw_url.is_empty() || raw_url.chars().any(char::is_control) {
        return Err(FilterFetchError::InvalidUrl(
            "URL is empty or contains control characters".to_owned(),
        ));
    }

    let trimmed = raw_url.trim();
    if trimmed.len() != raw_url.len() {
        return Err(FilterFetchError::InvalidUrl(
            "URL contains leading or trailing whitespace".to_owned(),
        ));
    }

    let parsed = Url::parse(raw_url)
        .map_err(|err| FilterFetchError::InvalidUrl(format!("{raw_url}: {err}")))?;

    if !parsed.scheme().eq_ignore_ascii_case("https") {
        return Err(FilterFetchError::InsecureScheme(raw_url.to_owned()));
    }

    if parsed.cannot_be_a_base() || parsed.host_str().is_none_or(str::is_empty) {
        return Err(FilterFetchError::InvalidUrl(format!(
            "missing host in {raw_url}"
        )));
    }

    if !parsed.username().is_empty() || parsed.password().is_some() || authority_has_at(raw_url) {
        return Err(FilterFetchError::CredentialsRejected(raw_url.to_owned()));
    }

    Ok(parsed)
}

/// Returns `true` if `raw_url` satisfies [`validate_filter_url`].
#[must_use]
pub fn is_allowed_filter_url(raw_url: &str) -> bool {
    validate_filter_url(raw_url).is_ok()
}

/// Validates a sequence of URLs representing `[initial_url, redirect_1, ..., redirect_n]`.
///
/// Enforces that every hop is a valid HTTPS URL without credentials and that the number of
/// redirects (`urls.len() - 1`) does not exceed [`MAXIMUM_FILTER_REDIRECTS`] (`5`).
pub fn validate_redirect_chain<I, S>(urls: I) -> Result<Url, FilterFetchError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut iter = urls.into_iter();
    let Some(first) = iter.next() else {
        return Err(FilterFetchError::InvalidUrl(
            "redirect chain is empty".to_owned(),
        ));
    };

    let mut current = validate_filter_url(first.as_ref())?;
    let mut redirects = 0usize;

    for hop in iter {
        redirects += 1;
        if redirects > MAXIMUM_FILTER_REDIRECTS {
            return Err(FilterFetchError::TooManyRedirects {
                max_redirects: MAXIMUM_FILTER_REDIRECTS,
                actual: redirects,
            });
        }
        current = validate_filter_url(hop.as_ref())?;
    }

    Ok(current)
}

/// Resolves a `Location` redirect header against `current_url`, enforcing the redirect limit and
/// HTTPS-only / credential-free constraints.
pub fn resolve_redirect_url(
    current_url: &Url,
    location: &str,
    redirects_so_far: usize,
) -> Result<Url, FilterFetchError> {
    let next_redirect_count = redirects_so_far + 1;
    if next_redirect_count > MAXIMUM_FILTER_REDIRECTS {
        return Err(FilterFetchError::TooManyRedirects {
            max_redirects: MAXIMUM_FILTER_REDIRECTS,
            actual: next_redirect_count,
        });
    }

    let trimmed_location = location.trim();
    if trimmed_location.is_empty() || location.chars().any(char::is_control) {
        return Err(FilterFetchError::MissingRedirectLocation);
    }

    let resolved = current_url
        .join(trimmed_location)
        .map_err(|err| FilterFetchError::InvalidUrl(format!("{trimmed_location}: {err}")))?;

    validate_filter_url(resolved.as_str())
}

fn authority_has_at(raw_url: &str) -> bool {
    let Some(after_scheme) = raw_url.find("://").map(|idx| &raw_url[idx + 3..]) else {
        return false;
    };
    let authority_end = after_scheme
        .find(['/', '?', '#'])
        .unwrap_or(after_scheme.len());
    after_scheme[..authority_end].contains('@')
}

/// Convenience helper for displaying validated URLs without exposing credentials (already forbidden).
#[allow(dead_code)]
fn _assert_error_is_display<T: fmt::Display>(_: &T) {}
