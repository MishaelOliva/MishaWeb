//! Chrome Web Store URL, extension ID, download URI, and install-bridge helpers.

use sha2::{Digest, Sha256};
use url::Url;

use crate::error::ExtensionError;

const CHROME_WEB_STORE_HOST_NEW: &str = "chromewebstore.google.com";
const CHROME_WEB_STORE_HOST_OLD: &str = "chrome.google.com";
const CHROME_WEB_STORE_DOWNLOAD_HOST: &str = "clients2.google.com";
const CHROME_WEB_STORE_DOWNLOAD_PATH: &str = "/service/update2/crx";
const MAXIMUM_DOWNLOAD_URL_UTF16_LEN: usize = 16_384;
const MAXIMUM_BRIDGE_CHANNEL_UTF16_LEN: usize = 128;

/// Returns `true` if `value` is a valid 32-character Chrome extension ID (`[a-pA-P]{32}`).
pub fn is_chrome_extension_id(value: &str) -> bool {
    value.len() == 32
        && value
            .bytes()
            .all(|b| matches!(b, b'a'..=b'p' | b'A'..=b'P'))
}

/// Computes the 32-character lowercase Chrome extension ID (`a`..`p`) from a DER SPKI public key.
pub fn compute_extension_id(public_key: &[u8]) -> String {
    let digest = Sha256::digest(public_key);
    convert_id_bytes(&digest[..16])
}

/// Converts raw 16-byte extension ID bytes into a 32-character `a`..`p` string.
pub(crate) fn convert_id_bytes(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(char::from(b'a' + (byte >> 4)));
        out.push(char::from(b'a' + (byte & 0x0f)));
    }
    out
}

/// Parses either a raw 32-character Chrome extension ID or a Chrome Web Store URL containing one.
pub fn parse_chrome_web_store_extension_id(value: Option<&str>) -> Option<String> {
    let trimmed = value?.trim();
    if trimmed.is_empty() {
        return None;
    }
    if is_chrome_extension_id(trimmed) {
        return Some(trimmed.to_ascii_lowercase());
    }

    let uri = parse_https_default_port_no_userinfo(trimmed)?;
    let host = uri.host_str()?;
    if !is_store_host(host) {
        return None;
    }

    for segment in uri.path().split('/').filter(|s| !s.is_empty()).rev() {
        if is_chrome_extension_id(segment) {
            return Some(segment.to_ascii_lowercase());
        }
    }
    None
}

/// Returns `true` if `value` is an exact HTTPS Chrome Web Store origin (default port, no userinfo).
pub fn is_chrome_web_store_origin(value: Option<&str>) -> bool {
    let Some(value) = value else {
        return false;
    };
    let Some(uri) = parse_https_default_port_no_userinfo(value) else {
        return false;
    };
    uri.host_str().is_some_and(is_store_host)
}

/// Parses an extension ID from a Chrome Web Store detail listing URL:
/// `/detail/<slug>/<id>` or `/webstore/detail/<slug>/<id>`.
pub fn parse_chrome_web_store_listing_extension_id(value: Option<&str>) -> Option<String> {
    let value = value?;
    if !is_chrome_web_store_origin(Some(value)) {
        return None;
    }
    let uri = Url::parse(value.trim()).ok()?;
    let segments: Vec<&str> = uri.path().split('/').filter(|s| !s.is_empty()).collect();
    let candidate = match segments.as_slice() {
        [detail, _, id] if detail.eq_ignore_ascii_case("detail") => *id,
        [webstore, detail, _, id]
            if webstore.eq_ignore_ascii_case("webstore")
                && detail.eq_ignore_ascii_case("detail") =>
        {
            *id
        }
        _ => return None,
    };
    if is_chrome_extension_id(candidate) {
        Some(candidate.to_ascii_lowercase())
    } else {
        None
    }
}

/// Parses an extension ID from an official `clients2.google.com/service/update2/crx` download URL.
pub fn parse_chrome_web_store_download_extension_id(value: Option<&str>) -> Option<String> {
    let value = value?;
    if value.trim().is_empty() || value.encode_utf16().count() > MAXIMUM_DOWNLOAD_URL_UTF16_LEN {
        return None;
    }
    let uri = parse_https_default_port_no_userinfo(value)?;
    let host = uri.host_str()?;
    if !host.eq_ignore_ascii_case(CHROME_WEB_STORE_DOWNLOAD_HOST)
        || !uri
            .path()
            .eq_ignore_ascii_case(CHROME_WEB_STORE_DOWNLOAD_PATH)
    {
        return None;
    }

    let query = uri.query()?.trim_start_matches('?');
    for pair in query.split('&').filter(|s| !s.is_empty()) {
        let Some(sep) = pair.find('=') else {
            continue;
        };
        if sep == 0 {
            continue;
        }
        let Some(key) = unescape_data_string(&pair[..sep]) else {
            continue;
        };
        let Some(payload) = unescape_data_string(&pair[sep + 1..]) else {
            continue;
        };
        if !key.eq_ignore_ascii_case("x") {
            continue;
        }

        for item in payload.split('&').filter(|s| !s.is_empty()) {
            let Some(item_sep) = item.find('=') else {
                continue;
            };
            if item_sep == 0 || !item[..item_sep].eq_ignore_ascii_case("id") {
                continue;
            }
            let id = &item[item_sep + 1..];
            if is_chrome_extension_id(id) {
                return Some(id.to_ascii_lowercase());
            }
        }
    }
    None
}

/// Matches a Chrome Web Store listing page URL against an intercepted download request URL.
pub fn match_chrome_web_store_install_request(
    page_url: Option<&str>,
    request_url: Option<&str>,
) -> Option<String> {
    let page_id = parse_chrome_web_store_listing_extension_id(page_url)?;
    let request_id = parse_chrome_web_store_download_extension_id(request_url)?;
    if page_id.eq_ignore_ascii_case(&request_id) {
        Some(page_id)
    } else {
        None
    }
}

/// Builds the official Chrome Web Store CRX download URL for `extension_id` and `browser_version`.
pub fn build_chrome_web_store_download_uri(
    extension_id: &str,
    browser_version: &str,
) -> Result<String, ExtensionError> {
    if !is_chrome_extension_id(extension_id) {
        return Err(ExtensionError::InvalidExtensionId);
    }

    let normalized_version = normalize_browser_version(browser_version);
    let raw_data = format!(
        "id={}&installsource=ondemand&uc",
        extension_id.to_ascii_lowercase()
    );
    let extension_data = escape_data_string(&raw_data);
    let encoded_version = escape_data_string(&normalized_version);
    Ok(format!(
        "https://{CHROME_WEB_STORE_DOWNLOAD_HOST}{CHROME_WEB_STORE_DOWNLOAD_PATH}?response=redirect&prodversion={encoded_version}&acceptformat=crx2,crx3&x={extension_data}"
    ))
}

/// Builds the document script injected on Chrome Web Store pages to bridge install clicks.
pub fn create_chrome_web_store_install_bridge(channel: &str) -> Result<String, ExtensionError> {
    if channel.trim().is_empty()
        || channel.encode_utf16().count() > MAXIMUM_BRIDGE_CHANNEL_UTF16_LEN
    {
        return Err(ExtensionError::InvalidArgument(
            "A bounded Web Store install channel is required",
        ));
    }

    let encoded_channel = serde_json::to_string(channel)?;
    Ok(format!(
        "(() => {{\
const channel={encoded_channel};\
if(window.top!==window||window.__mishaChromeStoreInstallBridge)return;\
if(location.protocol!=='https:'||!['chromewebstore.google.com','chrome.google.com'].includes(location.hostname))return;\
const postMessage=window.chrome&&chrome.webview&&chrome.webview.postMessage?chrome.webview.postMessage.bind(chrome.webview):null;\
if(!postMessage)return;\
window.__mishaChromeStoreInstallBridge=true;\
const fallbackId='misha-install-in-browser';\
const listingId=()=>{{const parts=location.pathname.split('/').filter(Boolean);\
const value=parts.length===3&&parts[0].toLowerCase()==='detail'?parts[2]:\
parts.length===4&&parts[0].toLowerCase()==='webstore'&&parts[1].toLowerCase()==='detail'?parts[3]:null;\
return value&&/^[a-p]{{32}}$/i.test(value)?value.toLowerCase():null;}};\
const syncFallback=()=>{{const existing=document.getElementById(fallbackId);\
if(!listingId()){{if(existing)existing.remove();return;}}if(existing)return;\
const button=document.createElement('button');button.id=fallbackId;button.type='button';\
button.textContent='Install in MishaWeb';button.setAttribute('aria-label','Install this extension in MishaWeb');\
const restShadow='inset 0 1px 0 rgba(255,255,255,0.42),0 8px 24px rgba(184,36,118,0.42)';\
const hoverShadow='inset 0 1px 0 rgba(255,255,255,0.52),0 12px 28px rgba(226,59,139,0.52)';\
button.style.cssText='position:fixed;right:20px;top:116px;z-index:2147483647;padding:11px 20px;border:1px solid rgba(255,214,234,0.48);border-radius:999px;background:linear-gradient(135deg,#e23b8b 0%,#b82476 100%);color:#fff;font:600 13.5px/1.2 system-ui,-apple-system,\"Segoe UI\",sans-serif;letter-spacing:0.01em;box-shadow:'+restShadow+';backdrop-filter:blur(12px);-webkit-backdrop-filter:blur(12px);cursor:pointer;transition:transform .16s ease,box-shadow .16s ease,opacity .16s ease';\
button.addEventListener('mouseenter',()=>{{button.style.transform='translateY(-1px)';button.style.boxShadow=hoverShadow;}});\
button.addEventListener('mouseleave',()=>{{button.style.transform='';button.style.boxShadow=restShadow;}});\
document.documentElement.appendChild(button);}};\
let feedbackTimer=0;\
const showInstallingFeedback=()=>{{const pill=document.getElementById(fallbackId);if(!pill)return;\
pill.textContent='Installing in MishaWeb\\u2026';pill.style.opacity='0.88';\
clearTimeout(feedbackTimer);feedbackTimer=setTimeout(()=>{{if(pill.isConnected){{pill.textContent='Install in MishaWeb';pill.style.opacity='1';}}}},6000);}};\
let syncPending=false;const scheduleSync=()=>{{if(syncPending)return;syncPending=true;setTimeout(()=>{{syncPending=false;syncFallback();}},50);}};\
const start=()=>{{syncFallback();if(window.navigation&&typeof window.navigation.addEventListener==='function'){{window.navigation.addEventListener('navigatesuccess',scheduleSync);}}}};\
addEventListener('popstate',scheduleSync);addEventListener('hashchange',scheduleSync);\
if(document.readyState==='loading')addEventListener('DOMContentLoaded',start,{{once:true}});else start();\
addEventListener('click',event=>{{\
if(!event.isTrusted||event.button!==0)return;\
const id=listingId();if(!id)return;\
const path=typeof event.composedPath==='function'?event.composedPath():[];\
const button=path.find(node=>node&&node.tagName==='BUTTON');\
if(!button)return;\
const jslog=(button.getAttribute('jslog')||'').split(';')[0].trim();\
const label=(button.getAttribute('aria-label')||button.textContent||'').replace(/\\s+/g,' ').trim();\
if(button.id!==fallbackId&&jslog!=='177592'&&!/^add to chrome$/i.test(label))return;\
event.preventDefault();event.stopImmediatePropagation();event.stopPropagation();\
showInstallingFeedback();\
postMessage(channel+':'+id);\
}},true);\
}})();"
    ))
}

fn parse_https_default_port_no_userinfo(value: &str) -> Option<Url> {
    let uri = Url::parse(value.trim()).ok()?;
    if !uri.scheme().eq_ignore_ascii_case("https") {
        return None;
    }
    if uri.port().is_some() {
        return None;
    }
    if !uri.username().is_empty() || uri.password().is_some() {
        return None;
    }
    Some(uri)
}

fn is_store_host(host: &str) -> bool {
    host.eq_ignore_ascii_case(CHROME_WEB_STORE_HOST_NEW)
        || host.eq_ignore_ascii_case(CHROME_WEB_STORE_HOST_OLD)
}

fn normalize_browser_version(version: &str) -> String {
    let numeric: String = version
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    if let Some(major) = parse_dotnet_version_major(&numeric) {
        format!("{}.0.0.0", major.max(100))
    } else {
        "120.0.0.0".to_owned()
    }
}

fn parse_dotnet_version_major(input: &str) -> Option<i32> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parts: Vec<&str> = trimmed.split('.').collect();
    if !(2..=4).contains(&parts.len()) {
        return None;
    }
    let mut major = 0i32;
    for (idx, part) in parts.iter().enumerate() {
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let val: i32 = part.parse().ok()?;
        if idx == 0 {
            major = val;
        }
    }
    Some(major)
}

pub(crate) fn escape_data_string(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for &b in input.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            use std::fmt::Write;
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

/// Percent-decodes UTF-8 like .NET `Uri.UnescapeDataString` (does not convert `+` to space,
/// rejects malformed `%` sequences).
fn unescape_data_string(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut idx = 0;
    while idx < bytes.len() {
        if bytes[idx] == b'%' {
            if idx + 2 >= bytes.len() {
                return None;
            }
            let hi = hex_nibble(bytes[idx + 1])?;
            let lo = hex_nibble(bytes[idx + 2])?;
            out.push((hi << 4) | lo);
            idx += 3;
        } else {
            out.push(bytes[idx]);
            idx += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}
