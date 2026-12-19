//! Lightweight Windows-native WinHTTP transport for background filter list
//! synchronization (`misha_filters_net::FilterFetcher`) and privacy-filtered
//! live omnibox suggestions (`misha_suggest::SuggestFetcher`).
//!
//! Uses Windows' built-in WinHTTP stack (zero extra TLS/HTTP crate bloat) and
//! must only be invoked from background threads, never the GPUI UI thread.

use std::ffi::c_void;
use std::sync::OnceLock;

use jiff::Timestamp;
use jiff::fmt::rfc2822;
use misha_filters_net::{
    FilterFetchError, FilterFetchRequest, FilterFetchResponse, FilterFetcher,
    resolve_redirect_url, validate_filter_url,
};
use misha_suggest::{
    MAXIMUM_RESPONSE_BYTES, SuggestFetchError, SuggestFetchResponse, SuggestFetcher,
};
use url::Url;
use windows::Win32::Networking::WinHttp::{
    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ADDREQ_FLAG_ADD, WINHTTP_ADDREQ_FLAG_REPLACE,
    WINHTTP_DISABLE_REDIRECTS, WINHTTP_FLAG_SECURE, WINHTTP_OPTION_DISABLE_FEATURE,
    WINHTTP_QUERY_CONTENT_LENGTH, WINHTTP_QUERY_ETAG, WINHTTP_QUERY_FLAG_NUMBER,
    WINHTTP_QUERY_LAST_MODIFIED, WINHTTP_QUERY_LOCATION, WINHTTP_QUERY_STATUS_CODE,
    WinHttpAddRequestHeaders, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest,
    WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
    WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts,
};
use windows::core::PCWSTR;

const USER_AGENT: &str = "MishaWeb/3.0 (Windows NT 10.0; Win64; x64)";

struct SharedWinHttpSession(*mut c_void);
// SAFETY: A WinHTTP session handle (`WinHttpOpen`) is explicitly thread-safe for concurrent
// `WinHttpConnect` / `WinHttpOpenRequest` calls across background threads per Microsoft WinHTTP docs.
unsafe impl Send for SharedWinHttpSession {}
// SAFETY: Same as `Send` above; the session handle is never mutated or closed while shared.
unsafe impl Sync for SharedWinHttpSession {}

fn shared_session() -> Result<*mut c_void, RawHttpError> {
    static SESSION: OnceLock<Option<SharedWinHttpSession>> = OnceLock::new();
    let entry = SESSION.get_or_init(|| {
        let agent_w = to_wide_null(USER_AGENT);
        // SAFETY: Opens a process-wide WinHTTP session handle retained for the lifetime of the process
        // to preserve TCP keep-alive, TLS session, and proxy caches.
        let raw = unsafe {
            WinHttpOpen(
                PCWSTR(agent_w.as_ptr()),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            )
        };
        if raw.is_null() {
            None
        } else {
            Some(SharedWinHttpSession(raw))
        }
    });
    entry
        .as_ref()
        .map(|s| s.0)
        .ok_or_else(|| RawHttpError::Transport("WinHttpOpen failed".to_owned()))
}

struct WinHttpHandle(*mut c_void);

impl WinHttpHandle {
    fn new(raw: *mut c_void) -> Option<Self> {
        if raw.is_null() {
            None
        } else {
            Some(Self(raw))
        }
    }

    fn raw(&self) -> *mut c_void {
        self.0
    }
}

impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Valid WinHTTP handle owned exclusively by this wrapper.
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn format_http_date(unix_secs: i64) -> Option<String> {
    let ts = Timestamp::from_second(unix_secs).ok()?;
    let zoned = ts.to_zoned(jiff::tz::TimeZone::UTC);
    // RFC 7231 IMF-fixdate: "Sun, 06 Nov 1994 08:49:37 GMT"
    Some(zoned.strftime("%a, %d %b %Y %H:%M:%S GMT").to_string())
}

fn parse_http_date(value: &str) -> Option<i64> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    rfc2822::parse(trimmed)
        .ok()
        .map(|z| z.timestamp().as_second())
}

fn query_header_u32(request: *mut c_void, info_level: u32) -> Option<u32> {
    let mut value: u32 = 0;
    let mut size: u32 = std::mem::size_of::<u32>() as u32;
    // SAFETY: `value` is a valid stack `u32` matching `WINHTTP_QUERY_FLAG_NUMBER`.
    let ok = unsafe {
        WinHttpQueryHeaders(
            request,
            info_level | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&mut value as *mut u32).cast::<c_void>()),
            &mut size,
            std::ptr::null_mut(),
        )
    };
    ok.is_ok().then_some(value)
}

fn query_header_string(request: *mut c_void, info_level: u32) -> Option<String> {
    let mut byte_len: u32 = 0;
    // SAFETY: First call queries required buffer size in bytes.
    let _ = unsafe {
        WinHttpQueryHeaders(
            request,
            info_level,
            PCWSTR::null(),
            None,
            &mut byte_len,
            std::ptr::null_mut(),
        )
    };
    if byte_len == 0 || byte_len > 16 * 1024 {
        return None;
    }
    let word_len = (byte_len as usize).div_ceil(2);
    let mut buf = vec![0u16; word_len];
    let mut actual_bytes = (word_len * 2) as u32;
    // SAFETY: `buf` has capacity `actual_bytes` for UTF-16 header text.
    let ok = unsafe {
        WinHttpQueryHeaders(
            request,
            info_level,
            PCWSTR::null(),
            Some(buf.as_mut_ptr().cast::<c_void>()),
            &mut actual_bytes,
            std::ptr::null_mut(),
        )
    };
    if ok.is_err() {
        return None;
    }
    let used_words = (actual_bytes as usize / 2).min(buf.len());
    let text = String::from_utf16_lossy(&buf[..used_words]);
    let trimmed = text.trim_end_matches('\0').trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

struct RawHttpResponse {
    status: u16,
    location: Option<String>,
    etag: Option<String>,
    last_modified: Option<String>,
    body: Vec<u8>,
}

enum RawHttpError {
    PayloadTooLarge { actual: usize, max: usize },
    Timeout,
    Transport(String),
}

fn execute_single_get(
    url: &Url,
    extra_headers: &str,
    max_bytes: usize,
    timeout_ms: i32,
) -> Result<RawHttpResponse, RawHttpError> {
    let host = url
        .host_str()
        .ok_or_else(|| RawHttpError::Transport("missing URL host".to_owned()))?;
    let port = url.port_or_known_default().unwrap_or(443);
    let is_https = url.scheme().eq_ignore_ascii_case("https");
    let mut path_and_query = url.path().to_owned();
    if path_and_query.is_empty() {
        path_and_query.push('/');
    }
    if let Some(q) = url.query() {
        path_and_query.push('?');
        path_and_query.push_str(q);
    }

    let host_w = to_wide_null(host);
    let verb_w = to_wide_null("GET");
    let path_w = to_wide_null(&path_and_query);

    let session_raw = shared_session()?;

    // SAFETY: `session_raw` is a valid process-wide WinHTTP session handle; `connect` is owned by `WinHttpHandle`.
    let connect = WinHttpHandle::new(unsafe {
        WinHttpConnect(session_raw, PCWSTR(host_w.as_ptr()), port, 0)
    })
    .ok_or_else(|| RawHttpError::Transport("WinHttpConnect failed".to_owned()))?;

    let flags = if is_https {
        WINHTTP_FLAG_SECURE
    } else {
        Default::default()
    };
    let request = WinHttpHandle::new(unsafe {
        WinHttpOpenRequest(
            connect.raw(),
            PCWSTR(verb_w.as_ptr()),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            flags,
        )
    })
    .ok_or_else(|| RawHttpError::Transport("WinHttpOpenRequest failed".to_owned()))?;

    // Set per-request timeouts on the request handle so concurrent callers don't clobber the shared session.
    // SAFETY: `request.raw()` is a valid WinHTTP request handle owned by `WinHttpHandle`.
    let _ = unsafe {
        WinHttpSetTimeouts(request.raw(), timeout_ms, timeout_ms, timeout_ms, timeout_ms)
    };

    // Disable automatic redirects so caller validates every redirect hop.
    let disable_redirects = WINHTTP_DISABLE_REDIRECTS.to_ne_bytes();
    let _ = unsafe {
        WinHttpSetOption(
            Some(request.raw()),
            WINHTTP_OPTION_DISABLE_FEATURE,
            Some(&disable_redirects),
        )
    };

    if !extra_headers.is_empty() {
        let headers_w: Vec<u16> = extra_headers.encode_utf16().collect();
        let _ = unsafe {
            WinHttpAddRequestHeaders(
                request.raw(),
                &headers_w,
                WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
            )
        };
    }

    if let Err(err) = unsafe { WinHttpSendRequest(request.raw(), None, None, 0, 0, 0) } {
        let msg = err.to_string();
        if msg.contains("12002") || msg.to_ascii_lowercase().contains("timed out") {
            return Err(RawHttpError::Timeout);
        }
        return Err(RawHttpError::Transport(format!("WinHttpSendRequest: {msg}")));
    }

    if let Err(err) = unsafe { WinHttpReceiveResponse(request.raw(), std::ptr::null_mut()) } {
        let msg = err.to_string();
        if msg.contains("12002") || msg.to_ascii_lowercase().contains("timed out") {
            return Err(RawHttpError::Timeout);
        }
        return Err(RawHttpError::Transport(format!(
            "WinHttpReceiveResponse: {msg}"
        )));
    }

    let status = query_header_u32(request.raw(), WINHTTP_QUERY_STATUS_CODE).unwrap_or(0) as u16;
    let location = query_header_string(request.raw(), WINHTTP_QUERY_LOCATION);
    let etag = query_header_string(request.raw(), WINHTTP_QUERY_ETAG);
    let last_modified = query_header_string(request.raw(), WINHTTP_QUERY_LAST_MODIFIED);
    let content_length = query_header_string(request.raw(), WINHTTP_QUERY_CONTENT_LENGTH)
        .and_then(|s| s.parse::<u64>().ok());

    if let Some(len) = content_length
        && len > max_bytes as u64
    {
        return Err(RawHttpError::PayloadTooLarge {
            actual: len as usize,
            max: max_bytes,
        });
    }

    // Do not read body for 304 or 3xx redirects.
    if status == 304 || matches!(status, 301 | 302 | 303 | 307 | 308) {
        return Ok(RawHttpResponse {
            status,
            location,
            etag,
            last_modified,
            body: Vec::new(),
        });
    }

    let mut body = Vec::new();
    let mut chunk = vec![0u8; 16 * 1024];
    loop {
        let mut available: u32 = 0;
        if let Err(err) = unsafe { WinHttpQueryDataAvailable(request.raw(), &mut available) } {
            return Err(RawHttpError::Transport(format!(
                "WinHttpQueryDataAvailable: {err}"
            )));
        }
        if available == 0 {
            break;
        }
        let to_read = (available as usize).min(chunk.len());
        let mut read_bytes: u32 = 0;
        if let Err(err) = unsafe {
            WinHttpReadData(
                request.raw(),
                chunk.as_mut_ptr().cast::<c_void>(),
                to_read as u32,
                &mut read_bytes,
            )
        } {
            return Err(RawHttpError::Transport(format!("WinHttpReadData: {err}")));
        }
        if read_bytes == 0 {
            break;
        }
        let new_len = body.len().saturating_add(read_bytes as usize);
        if new_len > max_bytes {
            return Err(RawHttpError::PayloadTooLarge {
                actual: new_len,
                max: max_bytes,
            });
        }
        body.extend_from_slice(&chunk[..read_bytes as usize]);
    }

    Ok(RawHttpResponse {
        status,
        location,
        etag,
        last_modified,
        body,
    })
}

/// Windows-native [`FilterFetcher`] backed by WinHTTP with strict HTTPS,
/// redirect-chain validation, conditional `ETag`/`Last-Modified`, and byte caps.
#[derive(Debug, Default, Clone, Copy)]
pub struct WinHttpFilterFetcher;

impl FilterFetcher for WinHttpFilterFetcher {
    fn fetch(&self, request: &FilterFetchRequest) -> Result<FilterFetchResponse, FilterFetchError> {
        let mut current_url = validate_filter_url(&request.url)?;
        let mut redirects = 0usize;

        let mut headers = String::new();
        if let Some(etag) = request.etag.as_deref()
            && !etag.is_empty()
        {
            headers.push_str("If-None-Match: ");
            headers.push_str(etag);
            headers.push_str("\r\n");
        }
        if let Some(ts) = request.last_modified_unix
            && let Some(imf) = format_http_date(ts)
        {
            headers.push_str("If-Modified-Since: ");
            headers.push_str(&imf);
            headers.push_str("\r\n");
        }

        loop {
            let resp = execute_single_get(&current_url, &headers, request.max_bytes, 15_000)
                .map_err(|err| match err {
                    RawHttpError::PayloadTooLarge { actual, max } => {
                        FilterFetchError::PayloadTooLarge {
                            actual_bytes: actual,
                            max_bytes: max,
                        }
                    }
                    RawHttpError::Timeout => {
                        FilterFetchError::Transport("WinHTTP request timed out".to_owned())
                    }
                    RawHttpError::Transport(msg) => FilterFetchError::Transport(msg),
                })?;

            if matches!(resp.status, 301 | 302 | 303 | 307 | 308) {
                redirects += 1;
                if redirects > request.max_redirects {
                    return Err(FilterFetchError::TooManyRedirects {
                        max_redirects: request.max_redirects,
                        actual: redirects,
                    });
                }
                let loc = resp
                    .location
                    .as_deref()
                    .ok_or(FilterFetchError::MissingRedirectLocation)?;
                current_url = resolve_redirect_url(&current_url, loc, redirects - 1)?;
                continue;
            }

            if resp.status == 304 {
                return Ok(FilterFetchResponse::NotModified);
            }

            if resp.status == 200 {
                let last_modified_unix = resp.last_modified.as_deref().and_then(parse_http_date);
                return Ok(FilterFetchResponse::Modified {
                    bytes: resp.body,
                    etag: resp.etag,
                    last_modified_unix,
                });
            }

            return Err(FilterFetchError::HttpStatus {
                status: resp.status,
                message: format!("HTTP {} from {}", resp.status, current_url),
            });
        }
    }
}

/// Windows-native [`SuggestFetcher`] backed by WinHTTP with a strict 64 KiB cap
/// and fast 3-second timeout for live omnibox suggestions.
#[derive(Debug, Default, Clone, Copy)]
pub struct WinHttpSuggestFetcher;

impl SuggestFetcher for WinHttpSuggestFetcher {
    fn fetch(&self, endpoint_url: &str) -> Result<SuggestFetchResponse, SuggestFetchError> {
        let parsed = Url::parse(endpoint_url)
            .map_err(|e| SuggestFetchError::Transport(format!("invalid suggest URL: {e}")))?;
        if !parsed.scheme().eq_ignore_ascii_case("https") {
            return Err(SuggestFetchError::Transport(
                "suggest endpoint must use HTTPS".to_owned(),
            ));
        }

        let resp = execute_single_get(&parsed, "", MAXIMUM_RESPONSE_BYTES, 3_000).map_err(
            |err| match err {
                RawHttpError::PayloadTooLarge { .. } => {
                    SuggestFetchError::ResponseTooLarge(MAXIMUM_RESPONSE_BYTES)
                }
                RawHttpError::Timeout => SuggestFetchError::Timeout,
                RawHttpError::Transport(msg) => SuggestFetchError::Transport(msg),
            },
        )?;

        Ok(SuggestFetchResponse::with_status(resp.status, resp.body))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn http_date_roundtrips_rfc7231_format() {
        let ts = 1_700_000_000_i64;
        let formatted = format_http_date(ts).expect("format_http_date");
        assert!(formatted.ends_with(" GMT"));
        assert_eq!(parse_http_date(&formatted), Some(ts));
    }
}
