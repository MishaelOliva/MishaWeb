//! Userscript `@match` / `@exclude` metadata parser, compiler, URL matcher, and scoped
//! wrapper generator.

use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::time::UNIX_EPOCH;

use misha_policy::normalize_exact_host;
use url::Url;

/// Maximum size of a single `.js` userscript (`512 KiB`).
pub const MAXIMUM_SCRIPT_BYTES: usize = 512 * 1024;
/// Maximum number of userscripts loaded from a directory.
pub const MAXIMUM_USER_SCRIPTS: usize = 32;
/// Maximum combined size of loaded userscripts (`2 MiB`).
pub const MAXIMUM_USER_SCRIPT_BYTES: u64 = 2 * 1024 * 1024;

const MAXIMUM_METADATA_LINES: usize = 256;
const DOTNET_UNIX_EPOCH_TICKS: i64 = 621_355_968_000_000_000;

/// Compiled `@match` or `@exclude` URL pattern.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledUserScriptPattern {
    is_all_urls: bool,
    any_scheme: bool,
    scheme: Option<String>,
    any_host: bool,
    subdomain_wildcard: bool,
    host: Option<String>,
    any_path: bool,
    path_pattern: Option<String>,
}

impl CompiledUserScriptPattern {
    /// Compiles a validated userscript match pattern (`<all_urls>` or `scheme://host/path`).
    pub fn try_compile(pattern: &str) -> Option<Self> {
        if pattern.eq_ignore_ascii_case("<all_urls>") {
            return Some(Self {
                is_all_urls: true,
                any_scheme: true,
                scheme: None,
                any_host: true,
                subdomain_wildcard: false,
                host: None,
                any_path: true,
                path_pattern: None,
            });
        }

        let delimiter = pattern.find("://")?;
        if delimiter < 1 {
            return None;
        }
        let scheme_part = &pattern[..delimiter];
        let rest = &pattern[delimiter + 3..];
        let slash_idx = rest.find('/')?;

        let any_scheme = scheme_part == "*";
        let scheme = if any_scheme {
            None
        } else {
            Some(scheme_part.to_ascii_lowercase())
        };

        let host_part = &rest[..slash_idx];
        let path_part = &rest[slash_idx..];
        let any_host = host_part == "*";
        let subdomain_wildcard = !any_host && host_part.starts_with("*.");
        let host = if any_host {
            None
        } else if subdomain_wildcard {
            Some(host_part[2..].to_ascii_lowercase())
        } else {
            Some(host_part.to_ascii_lowercase())
        };

        let any_path = path_part == "/*";
        Some(Self {
            is_all_urls: false,
            any_scheme,
            scheme,
            any_host,
            subdomain_wildcard,
            host,
            any_path,
            path_pattern: if any_path {
                None
            } else {
                Some(path_part.to_owned())
            },
        })
    }

    /// Evaluates this pattern against a parsed HTTP(S) URL.
    pub fn matches(&self, uri: &Url, lower_host: &str) -> bool {
        if self.is_all_urls {
            return true;
        }

        let scheme = uri.scheme();
        if self.any_scheme {
            if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
                return false;
            }
        } else if let Some(ref target_scheme) = self.scheme
            && !scheme.eq_ignore_ascii_case(target_scheme)
        {
            return false;
        }

        if !self.any_host {
            let target_host = self.host.as_deref().unwrap_or("");
            if self.subdomain_wildcard {
                let matches_sub = lower_host.len() > target_host.len() + 1
                    && lower_host.as_bytes()[lower_host.len() - target_host.len() - 1] == b'.'
                    && lower_host.ends_with(target_host);
                if lower_host != target_host && !matches_sub {
                    return false;
                }
            } else if lower_host != target_host {
                return false;
            }
        }

        if self.any_path {
            return true;
        }
        let path_pattern = self.path_pattern.as_deref().unwrap_or("");
        let mut full_path = String::from(uri.path());
        if let Some(query) = uri.query() {
            full_path.push('?');
            full_path.push_str(query);
        }
        if let Some(fragment) = uri.fragment() {
            full_path.push('#');
            full_path.push_str(fragment);
        }
        wildcard_path_matches(path_pattern, &full_path)
    }
}

/// One compiled, origin-scoped userscript entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserScriptEntry {
    pub length: u64,
    pub last_write_ticks: i64,
    pub script_key: String,
    pub wrapped_content: String,
    pub matches: Vec<CompiledUserScriptPattern>,
    pub excludes: Vec<CompiledUserScriptPattern>,
}

impl UserScriptEntry {
    /// Returns `true` if this script should run on `url`.
    pub fn matches_url(&self, url: &str) -> bool {
        let Some(uri) = parse_http_or_https(url) else {
            return false;
        };
        self.matches_parsed_uri(&uri)
    }

    pub(crate) fn matches_parsed_uri(&self, uri: &Url) -> bool {
        let Some(host) = uri.host_str() else {
            return false;
        };
        let lower_host = host.to_ascii_lowercase();
        if lower_host == "chromewebstore.google.com"
            || lower_host == "chrome.google.com"
            || lower_host.ends_with(".chrome.google.com")
        {
            return false;
        }

        let matched = self
            .matches
            .iter()
            .any(|pattern| pattern.matches(uri, &lower_host));
        if !matched {
            return false;
        }

        !self
            .excludes
            .iter()
            .any(|pattern| pattern.matches(uri, &lower_host))
    }
}

/// Collection of compiled userscripts loaded under bounded count and byte limits.
#[derive(Debug, Default, Clone)]
pub struct UserScriptEngine {
    entries: Vec<UserScriptEntry>,
}

impl UserScriptEngine {
    /// Loads and compiles up to `32` (`<= 512 KiB` each, `<= 2 MiB` total) `.js` userscripts
    /// from `folder`, ordered case-insensitively by path.
    pub fn load_from_dir(folder: &Path) -> Self {
        if !folder.is_dir() {
            return Self::default();
        }
        let Ok(read_dir) = fs::read_dir(folder) else {
            return Self::default();
        };

        let mut paths: Vec<_> = read_dir
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.is_file()
                    && p.extension()
                        .and_then(|ext| ext.to_str())
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("js"))
            })
            .collect();
        paths.sort_by_key(|p| p.to_string_lossy().to_lowercase());

        let mut entries = Vec::with_capacity(paths.len().min(MAXIMUM_USER_SCRIPTS));
        let mut loaded_bytes = 0u64;

        for path in paths {
            let Ok(meta) = fs::metadata(&path) else {
                continue;
            };
            let len = meta.len();
            if len > MAXIMUM_SCRIPT_BYTES as u64
                || entries.len() >= MAXIMUM_USER_SCRIPTS
                || loaded_bytes.saturating_add(len) > MAXIMUM_USER_SCRIPT_BYTES
            {
                continue;
            }
            let Ok(content) = fs::read_to_string(&path) else {
                continue;
            };
            if content.trim().is_empty() {
                continue;
            }
            let ticks = meta
                .modified()
                .ok()
                .and_then(|st| st.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| DOTNET_UNIX_EPOCH_TICKS + (d.as_nanos() / 100) as i64);
            let path_str = path.to_string_lossy();
            if let Some(entry) = compile_user_script(&path_str, len, ticks, &content) {
                loaded_bytes += len;
                entries.push(entry);
            }
        }

        Self { entries }
    }

    /// Constructs an engine directly from pre-compiled entries.
    pub fn from_entries(entries: Vec<UserScriptEntry>) -> Self {
        Self { entries }
    }

    pub fn entries(&self) -> &[UserScriptEntry] {
        &self.entries
    }

    /// Returns `(script_key, wrapped_script)` pairs matching `url`.
    pub fn get_scripts_for_url(&self, url: &str) -> Vec<(&str, &str)> {
        let Some(uri) = parse_http_or_https(url) else {
            return Vec::new();
        };
        self.entries
            .iter()
            .filter(|entry| entry.matches_parsed_uri(&uri))
            .map(|entry| (entry.script_key.as_str(), entry.wrapped_content.as_str()))
            .collect()
    }
}

/// Parses `@match` or `@exclude` directives from a userscript header block (up to 256 lines).
/// Returns `None` if any declared pattern is unsafe/invalid.
pub fn try_read_user_script_patterns(content: &str, directive: &str) -> Option<Vec<String>> {
    let mut seen_lower = HashSet::<String>::new();
    let mut patterns = Vec::<String>::new();
    let mut in_metadata_block = false;

    for raw_line in content.split('\n').take(MAXIMUM_METADATA_LINES) {
        let line = raw_line.trim().trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }
        if !line.starts_with("//") {
            break;
        }
        let body = line[2..].trim_start();
        if body == "==UserScript==" {
            in_metadata_block = true;
            seen_lower.clear();
            patterns.clear();
            continue;
        }
        if in_metadata_block && body == "==/UserScript==" {
            break;
        }
        if body.len() <= directive.len()
            || !body
                .get(..directive.len())
                .is_some_and(|head| head.eq_ignore_ascii_case(directive))
        {
            continue;
        }
        let remainder = &body[directive.len()..];
        if !remainder.chars().next().is_some_and(char::is_whitespace) {
            continue;
        }
        let pattern = remainder.trim();
        if !is_safe_user_script_pattern(pattern) {
            return None;
        }
        if seen_lower.insert(pattern.to_lowercase()) {
            patterns.push(pattern.to_owned());
        }
    }

    patterns.sort_by_key(|v| v.to_lowercase());
    Some(patterns)
}

/// Compiles a userscript source string into a `UserScriptEntry`, requiring at least one valid
/// `@match` directive and zero invalid `@match`/`@exclude` directives.
pub fn compile_user_script(
    path: &str,
    length: u64,
    last_write_ticks: i64,
    content: &str,
) -> Option<UserScriptEntry> {
    let matches_raw = try_read_user_script_patterns(content, "@match")?;
    if matches_raw.is_empty() {
        return None;
    }
    let excludes_raw = try_read_user_script_patterns(content, "@exclude")?;

    let match_json = serde_json::to_string(&matches_raw).ok()?;
    let exclude_json = serde_json::to_string(&excludes_raw).ok()?;
    let body_json = serde_json::to_string(content).ok()?;

    let wrapped = format!(
        "(() => {{ 'use strict';\
const u=new URL(location.href);\
if(u.protocol!=='http:'&&u.protocol!=='https:')return;\
const h=u.hostname.toLowerCase();\
if(h==='chromewebstore.google.com'||h==='chrome.google.com'||h.endsWith('.chrome.google.com'))return;\
const wild=(p,v)=>{{let pi=0,vi=0,sp=-1,sv=0;while(vi<v.length){{\
if(pi<p.length&&p[pi]==='*'){{sp=pi++;sv=vi;}}\
else if(pi<p.length&&p[pi]===v[vi]){{pi++;vi++;}}\
else if(sp>=0){{pi=sp+1;vi=++sv;}}\
else{{return false;}}}}\
while(pi<p.length&&p[pi]==='*')pi++;return pi===p.length;}};\
const test=(p)=>{{if(p==='<all_urls>')return true;\
const i=p.indexOf('://');if(i<1)return false;const s=p.slice(0,i),r=p.slice(i+3),j=r.indexOf('/');\
if(j<0)return false;const ph=r.slice(0,j).toLowerCase(),pp=r.slice(j);\
if(s!=='*'&&s+':'!==u.protocol)return false;if(s==='*'&&u.protocol!=='http:'&&u.protocol!=='https:')return false;\
if(ph!=='*'){{if(ph.startsWith('*.')){{const b=ph.slice(2);if(h!==b&&!h.endsWith('.'+b))return false;}}else if(h!==ph)return false;}}\
return wild(pp,u.pathname+u.search+u.hash);}};\
const m={match_json},x={exclude_json};\
if(!m.some(test)||x.some(test))return;\
new Function(\"'use strict';\\n\"+{body_json}).call(globalThis);\
}})();"
    );

    let compiled_matches: Vec<CompiledUserScriptPattern> = matches_raw
        .iter()
        .filter_map(|p| CompiledUserScriptPattern::try_compile(p))
        .collect();
    let compiled_excludes: Vec<CompiledUserScriptPattern> = excludes_raw
        .iter()
        .filter_map(|p| CompiledUserScriptPattern::try_compile(p))
        .collect();

    Some(UserScriptEntry {
        length,
        last_write_ticks,
        script_key: format!("{path}|{last_write_ticks}|{length}"),
        wrapped_content: wrapped,
        matches: compiled_matches,
        excludes: compiled_excludes,
    })
}

/// Validates a userscript `@match` / `@exclude` pattern (`<all_urls>` or `(*|http|https)://host/path`).
pub fn is_safe_user_script_pattern(pattern: &str) -> bool {
    if pattern.eq_ignore_ascii_case("<all_urls>") {
        return true;
    }
    let utf16_len = pattern.encode_utf16().count();
    if utf16_len == 0 || utf16_len > 512 || pattern.chars().any(char::is_control) {
        return false;
    }
    let Some(delimiter) = pattern.find("://") else {
        return false;
    };
    if delimiter == 0 {
        return false;
    }
    let scheme = &pattern[..delimiter];
    if !matches!(scheme, "*" | "http" | "https") {
        return false;
    }
    let remainder = &pattern[delimiter + 3..];
    let Some(path_idx) = remainder.find('/') else {
        return false;
    };
    if path_idx == 0 {
        return false;
    }
    let mut host = &remainder[..path_idx];
    let path = &remainder[path_idx..];
    if !path.starts_with('/') || host.contains('@') || host.contains(':') {
        return false;
    }
    if host == "*" {
        return true;
    }
    if let Some(stripped) = host.strip_prefix("*.") {
        host = stripped;
    }
    normalize_exact_host(Some(host)).is_some()
}

/// Backtracking wildcard matcher (`*` matches 0 or more chars), matching C# `WildcardPathMatches`.
pub fn wildcard_path_matches(pattern: &str, value: &str) -> bool {
    let p = pattern.as_bytes();
    let v = value.as_bytes();
    let mut pi = 0usize;
    let mut vi = 0usize;
    let mut star_pi: Option<usize> = None;
    let mut star_vi = 0usize;

    while vi < v.len() {
        if pi < p.len() && p[pi] == b'*' {
            star_pi = Some(pi);
            pi += 1;
            star_vi = vi;
        } else if pi < p.len() && p[pi] == v[vi] {
            pi += 1;
            vi += 1;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_vi += 1;
            vi = star_vi;
        } else {
            return false;
        }
    }

    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}

fn parse_http_or_https(url: &str) -> Option<Url> {
    if url.trim().is_empty() {
        return None;
    }
    let uri = Url::parse(url.trim()).ok()?;
    if matches!(uri.scheme(), "http" | "https") {
        Some(uri)
    } else {
        None
    }
}
