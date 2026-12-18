//! Generation-guarded document-start script builder and Chrome Web Store install channel
//! verification, aligning `desktop/MainForm.AdBlock.cs:105-425` and
//! `desktop/MainForm.Extensions.cs:14-61`.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use misha_extensions::{
    ExtensionError, create_chrome_web_store_install_bridge, is_chrome_web_store_origin,
    match_chrome_web_store_install_request, parse_chrome_web_store_listing_extension_id,
};
use misha_policy::normalize_exact_host;
pub use misha_scripts::{
    NO_MOTION_SCRIPT, READER_MODE_TOGGLE as READER_MODE_TOGGLE_SCRIPT, RESTORE_MOTION_SCRIPT,
    SITE_RESPONSIVENESS_SCRIPT, UNIVERSAL_BOOTSTRAP_SOURCE as ADBLOCK_UNIVERSAL_BOOTSTRAP,
    YOUTUBE_HOST_MARKERS,
};
use serde::{Deserialize, Serialize};

/// Non-throwing page-side memory trim script executed on demand for idle/background tabs.
pub const MEMORY_TRIM_SCRIPT: &str = "(() => { try { if (typeof window.gc === 'function') window.gc(); return true; } catch (_) { return false; } })();";

/// Lightweight page-side reader-mode eligibility probe matching `reader-mode-toggle.js` thresholds.
pub const READER_MODE_DETECTION_SCRIPT: &str = "(() => { try { if (!document.body || !document.documentElement) return false; if (document.getElementById('__misha_reader_overlay')) return true; const selectors = ['article', 'main', '[role=\"main\"]', '[itemprop=\"articleBody\"]', '.article-body', '.post-content', '.entry-content', '.story-body', '#content', '#main']; for (const selector of selectors) { const el = document.querySelector(selector); if (el && (el.textContent || '').trim().length >= 320) return true; } return (document.body.textContent || '').trim().length >= 320; } catch (_) { return false; } })();";

static CHANNEL_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Returns the static YouTube-only document runtime template (containing the control channel placeholder).
#[must_use]
pub fn adblock_youtube_runtime_source() -> &'static str {
    misha_scripts::youtube_runtime_source()
}

/// Returns the compact AdBlock universal bootstrap script bound to `control_channel`.
#[must_use]
pub fn adblock_universal_bootstrap(control_channel: &str) -> String {
    misha_scripts::universal_bootstrap_with_channel(control_channel)
}

/// Returns the YouTube-only AdBlock document runtime script bound to `control_channel`.
#[must_use]
pub fn adblock_youtube_runtime(control_channel: &str) -> String {
    misha_scripts::youtube_runtime_with_channel(control_channel)
}

/// Returns `true` when `host` is a YouTube domain or subdomain covered by `YOUTUBE_HOST_MARKERS`
/// (including `youtu.be` shortlinks).
#[must_use]
pub fn is_youtube_host(host: &str) -> bool {
    let Some(normalized) = normalize_exact_host(Some(host)) else {
        return false;
    };
    if normalized == "youtu.be" || normalized.ends_with(".youtu.be") {
        return true;
    }
    YOUTUBE_HOST_MARKERS.iter().any(|marker| {
        normalized == *marker
            || (normalized.len() > marker.len()
                && normalized.ends_with(marker)
                && normalized.as_bytes()[normalized.len() - marker.len() - 1] == b'.')
    })
}

/// Builds the document-start AdBlock policy exception script matching
/// `desktop/MainForm.AdBlock.cs:105-147`.
///
/// Returns `None` when `exception_hosts` contains no valid hostnames.
#[must_use]
pub fn build_adblock_policy_exception_script(exception_hosts: &[String]) -> Option<String> {
    if exception_hosts.is_empty() {
        return None;
    }

    let mut seen = HashSet::new();
    let mut normalized_hosts = Vec::with_capacity(exception_hosts.len());
    for raw in exception_hosts {
        if let Some(host) = normalize_exact_host(Some(raw.as_str()))
            && seen.insert(host.clone())
        {
            normalized_hosts.push(host);
        }
    }

    if normalized_hosts.is_empty() {
        return None;
    }

    let exception_json = serde_json::to_string(&normalized_hosts).ok()?;
    Some(format!(
        "(() => {{ const hosts = new Set({exception_json}); let topHost=location.hostname.toLowerCase();\
         try {{ topHost=top.location.hostname.toLowerCase(); }} catch (_) {{\
         try {{ topHost=new URL(document.referrer).hostname.toLowerCase(); }} catch (_) {{}} }}\
         if (hosts.has(location.hostname.toLowerCase()) || hosts.has(topHost)) \
         window.__mishaAdBlockEnabled = false; }})();"
    ))
}

/// Logical category of a WebView document script.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum DocumentScriptKind {
    SiteResponsiveness,
    NoMotion,
    AdBlockPolicyException,
    AdBlockUniversalBootstrap,
    AdBlockYouTubeRuntime,
    ChromeStoreInstallBridge,
    UserScript,
    MemoryTrim,
    ReaderModeDetection,
}

/// A concrete script payload prepared for `AddScriptToExecuteOnDocumentCreated` under a generation guard.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentScriptEntry {
    pub kind: DocumentScriptKind,
    pub key: Option<String>,
    pub generation: u64,
    pub source: String,
}

/// Tracks asynchronous document-start script registration generations per tab so stale
/// completions after navigation/teardown/toggle are rejected and removed cleanly.
#[derive(Debug, Clone, Default)]
pub struct ScriptGenerationGuard {
    generation: u64,
    registered_ids: HashMap<(DocumentScriptKind, Option<String>), String>,
}

impl ScriptGenerationGuard {
    /// Creates a new guard starting at generation `0`.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the current script registration generation.
    #[must_use]
    pub const fn generation(&self) -> u64 {
        self.generation
    }

    /// Bumps the generation and drains all previously registered WebView2 script IDs
    /// so the caller can remove them via `remove_script_to_execute_on_document_created`.
    pub fn advance(&mut self) -> (u64, Vec<String>) {
        self.generation = self.generation.saturating_add(1);
        let stale_ids = self.registered_ids.drain().map(|(_, id)| id).collect();
        (self.generation, stale_ids)
    }

    /// Returns `true` when `expected_generation` still matches the active generation.
    #[must_use]
    pub const fn is_current(&self, expected_generation: u64) -> bool {
        self.generation == expected_generation
    }

    /// Commits a newly created WebView2 `script_id` if `expected_generation` is still current.
    ///
    /// Returns `Ok(replaced_previous_id)` on commit, or `Err(script_id)` if the generation is stale
    /// so the caller can immediately remove the leaked `script_id`.
    pub fn commit_script_id(
        &mut self,
        kind: DocumentScriptKind,
        key: Option<String>,
        expected_generation: u64,
        script_id: String,
    ) -> Result<Option<String>, String> {
        if !self.is_current(expected_generation) {
            return Err(script_id);
        }
        Ok(self.registered_ids.insert((kind, key), script_id))
    }

    /// Removes and returns the registered `script_id` for `(kind, key)` if present.
    pub fn remove(&mut self, kind: DocumentScriptKind, key: Option<&str>) -> Option<String> {
        self.registered_ids.remove(&(kind, key.map(str::to_owned)))
    }

    /// Returns the number of currently tracked registered scripts.
    #[must_use]
    pub fn len(&self) -> usize {
        self.registered_ids.len()
    }

    /// Returns `true` when no script IDs are currently tracked.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.registered_ids.is_empty()
    }
}

/// Inputs for [`build_document_start_scripts`].
#[derive(Debug, Clone)]
pub struct DocumentStartScriptOptions<'a> {
    pub generation: u64,
    pub is_private: bool,
    pub target_url: Option<&'a str>,
    pub reduce_website_motion: bool,
    pub adblock_enabled: bool,
    pub adblock_control_channel: Option<&'a str>,
    pub adblock_exception_hosts: &'a [String],
    pub chrome_store_channel: Option<&'a ChromeStoreInstallChannel>,
    pub user_scripts: &'a [(&'a str, &'a str)],
}

/// Builds the ordered generation-tagged list of document-start scripts for a tab.
#[must_use]
pub fn build_document_start_scripts(
    options: &DocumentStartScriptOptions<'_>,
) -> Vec<DocumentScriptEntry> {
    let mut entries = Vec::with_capacity(4 + options.user_scripts.len());

    entries.push(DocumentScriptEntry {
        kind: DocumentScriptKind::SiteResponsiveness,
        key: None,
        generation: options.generation,
        source: SITE_RESPONSIVENESS_SCRIPT.to_owned(),
    });

    if options.reduce_website_motion {
        entries.push(DocumentScriptEntry {
            kind: DocumentScriptKind::NoMotion,
            key: None,
            generation: options.generation,
            source: NO_MOTION_SCRIPT.to_owned(),
        });
    }

    if options.adblock_enabled {
        if let Some(policy_script) =
            build_adblock_policy_exception_script(options.adblock_exception_hosts)
        {
            entries.push(DocumentScriptEntry {
                kind: DocumentScriptKind::AdBlockPolicyException,
                key: None,
                generation: options.generation,
                source: policy_script,
            });
        }

        let control_channel = options
            .adblock_control_channel
            .filter(|ch| !ch.trim().is_empty())
            .unwrap_or("__misha_adblock_control_default");

        entries.push(DocumentScriptEntry {
            kind: DocumentScriptKind::AdBlockUniversalBootstrap,
            key: None,
            generation: options.generation,
            source: adblock_universal_bootstrap(control_channel),
        });

        if let Some(url) = options.target_url
            && should_attach_youtube_runtime(
                url,
                options.adblock_enabled,
                options.adblock_exception_hosts,
            )
        {
            entries.push(DocumentScriptEntry {
                kind: DocumentScriptKind::AdBlockYouTubeRuntime,
                key: None,
                generation: options.generation,
                source: adblock_youtube_runtime(control_channel),
            });
        }
    }

    if !options.is_private {
        if let Some(channel) = options.chrome_store_channel
            && let Some(Ok(bridge)) = channel.build_install_bridge_script(options.target_url)
        {
            entries.push(DocumentScriptEntry {
                kind: DocumentScriptKind::ChromeStoreInstallBridge,
                key: None,
                generation: options.generation,
                source: bridge,
            });
        }

        for &(script_key, script_source) in options.user_scripts {
            entries.push(DocumentScriptEntry {
                kind: DocumentScriptKind::UserScript,
                key: Some(script_key.to_owned()),
                generation: options.generation,
                source: script_source.to_owned(),
            });
        }
    }

    entries
}

fn extract_http_host(url: &str) -> Option<String> {
    let parsed = misha_adblock::ParsedUrl::parse(url)?;
    Some(parsed.host.into_owned())
}

/// Returns `true` if `host` matches or is a subdomain of any entry in `exception_hosts`.
#[must_use]
pub fn is_host_in_exception_list(host: &str, exception_hosts: &[String]) -> bool {
    let normalized = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if normalized.is_empty() {
        return false;
    }
    exception_hosts.iter().any(|entry| {
        let ex = entry.trim().trim_end_matches('.').to_ascii_lowercase();
        if ex.is_empty() {
            return false;
        }
        normalized == ex
            || (normalized.len() > ex.len()
                && normalized.ends_with(&ex)
                && normalized.as_bytes()[normalized.len() - ex.len() - 1] == b'.')
    })
}

/// Returns `true` when `AdBlockYouTubeRuntime` should be active for `target_url`.
#[must_use]
pub fn should_attach_youtube_runtime(
    target_url: &str,
    adblock_enabled: bool,
    adblock_exception_hosts: &[String],
) -> bool {
    if !adblock_enabled {
        return false;
    }
    let Some(host) = extract_http_host(target_url) else {
        return false;
    };
    is_youtube_host(&host) && !is_host_in_exception_list(&host, adblock_exception_hosts)
}

/// Action required for `DocumentScriptKind::AdBlockYouTubeRuntime` on a navigation boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum YouTubeRuntimeTransition {
    /// No COM registration change needed (staying within YouTube or staying outside YouTube).
    NoChange,
    /// Crossed into an unexempted YouTube host with AdBlock enabled; register runtime script.
    Attach,
    /// Left YouTube, or AdBlock is disabled/exempted for this host; remove runtime script.
    Detach,
}

/// Computes whether `AdBlockYouTubeRuntime` must be attached, detached, or left unchanged
/// when navigating to `target_url`.
#[must_use]
pub fn compute_youtube_runtime_transition(
    currently_attached: bool,
    target_url: &str,
    adblock_enabled: bool,
    adblock_exception_hosts: &[String],
) -> YouTubeRuntimeTransition {
    let should_attach =
        should_attach_youtube_runtime(target_url, adblock_enabled, adblock_exception_hosts);
    match (currently_attached, should_attach) {
        (false, true) => YouTubeRuntimeTransition::Attach,
        (true, false) => YouTubeRuntimeTransition::Detach,
        _ => YouTubeRuntimeTransition::NoChange,
    }
}

/// Per-tab token channel authenticating Chrome Web Store install bridge messages.
///
/// Disabled completely when `is_private = true` (matches `MainForm.Extensions.cs:57`
/// and `MainForm.Chrome.cs:1603`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChromeStoreInstallChannel {
    is_private: bool,
    token: Option<String>,
}

impl ChromeStoreInstallChannel {
    /// Generates a fresh per-tab Chrome Web Store install channel.
    ///
    /// When `is_private` is `true`, no token is generated and all store-install bridge
    /// operations are disabled.
    #[must_use]
    pub fn new(is_private: bool) -> Self {
        if is_private {
            return Self {
                is_private: true,
                token: None,
            };
        }
        Self {
            is_private: false,
            token: Some(generate_channel_token()),
        }
    }

    /// Wraps an explicit token (primarily for deterministic testing).
    ///
    /// Returns a disabled channel when `is_private` is `true` or `token` is blank.
    #[must_use]
    pub fn with_token(is_private: bool, token: impl Into<String>) -> Self {
        if is_private {
            return Self {
                is_private: true,
                token: None,
            };
        }
        let token = token.into();
        if token.trim().is_empty() {
            Self {
                is_private: false,
                token: None,
            }
        } else {
            Self {
                is_private: false,
                token: Some(token),
            }
        }
    }

    /// Returns `true` when the channel is active (standard profile with a valid token).
    #[must_use]
    pub const fn is_enabled(&self) -> bool {
        !self.is_private && self.token.is_some()
    }

    /// Returns `true` when created for a private window.
    #[must_use]
    pub const fn is_private(&self) -> bool {
        self.is_private
    }

    /// Returns the channel token if enabled.
    #[must_use]
    pub fn token(&self) -> Option<&str> {
        if self.is_private {
            None
        } else {
            self.token.as_deref()
        }
    }

    /// Builds the injected Chrome Web Store bridge script if enabled and `page_url` is a
    /// Chrome Web Store origin.
    #[must_use]
    pub fn build_install_bridge_script(
        &self,
        page_url: Option<&str>,
    ) -> Option<Result<String, ExtensionError>> {
        let token = self.token()?;
        if !is_chrome_web_store_origin(page_url) {
            return None;
        }
        Some(create_chrome_web_store_install_bridge(token))
    }

    /// Verifies a `WebMessageReceived` payload from a Chrome Web Store listing page,
    /// returning the validated 32-character lowercase extension ID.
    ///
    /// Matches `desktop/MainForm.Extensions.cs:14-35`.
    #[must_use]
    pub fn verify_chrome_store_web_message(
        &self,
        page_url: Option<&str>,
        source_origin: Option<&str>,
        message: &str,
    ) -> Option<String> {
        let token = self.token()?;
        if !is_chrome_web_store_origin(source_origin) {
            return None;
        }
        let extension_id = parse_chrome_web_store_listing_extension_id(page_url)?;
        let expected_len = token.len() + 1 + extension_id.len();
        if message.len() != expected_len {
            return None;
        }
        let (msg_token, rest) = message.split_at(token.len());
        let msg_id = rest.strip_prefix(':')?;
        if msg_token == token && msg_id == extension_id {
            Some(extension_id)
        } else {
            None
        }
    }

    /// Matches an intercepted CRX download request against the active Chrome Web Store
    /// listing page URL, returning the extension ID when valid and enabled.
    ///
    /// Disabled (returns `None`) when `is_private = true`.
    #[must_use]
    pub fn match_chrome_store_download(
        &self,
        page_url: Option<&str>,
        download_uri: Option<&str>,
    ) -> Option<String> {
        if !self.is_enabled() {
            return None;
        }
        match_chrome_web_store_install_request(page_url, download_uri)
    }
}

fn generate_channel_token() -> String {
    let seq = CHANNEL_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0_u128, |d| d.as_nanos());
    let pid = u64::from(std::process::id());
    let mut s1 = splitmix64(seq ^ pid.rotate_left(17) ^ (nanos as u64));
    let mut s2 = splitmix64(s1 ^ ((nanos >> 64) as u64) ^ seq.wrapping_mul(0x9E37_79B9_7F4A_7C15));
    s1 = splitmix64(s1 ^ 0xA076_1D64_78BD_642F);
    s2 = splitmix64(s2 ^ 0xE703_7ED1_A0B4_28DB);
    format!("{s1:016x}{s2:016x}")
}

const fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn static_scripts_and_channel_substitution_work() {
        assert!(!ADBLOCK_UNIVERSAL_BOOTSTRAP.is_empty());
        assert!(!NO_MOTION_SCRIPT.is_empty());
        assert!(!RESTORE_MOTION_SCRIPT.is_empty());
        assert!(!SITE_RESPONSIVENESS_SCRIPT.is_empty());
        assert!(!READER_MODE_TOGGLE_SCRIPT.is_empty());
        assert!(!MEMORY_TRIM_SCRIPT.is_empty());
        assert!(!READER_MODE_DETECTION_SCRIPT.is_empty());

        let universal = adblock_universal_bootstrap("__ch_abc");
        assert!(universal.contains("__ch_abc"));
        assert!(!universal.contains(misha_scripts::CONTROL_CHANNEL_PLACEHOLDER));

        let yt = adblock_youtube_runtime("__ch_abc");
        assert!(yt.contains("__ch_abc"));
        assert!(!adblock_youtube_runtime_source().is_empty());
    }

    #[test]
    fn policy_exception_script_normalizes_and_deduplicates() {
        assert_eq!(build_adblock_policy_exception_script(&[]), None);
        assert_eq!(
            build_adblock_policy_exception_script(&["   ".to_owned(), "bad host".to_owned()]),
            None
        );

        let hosts = vec![
            "Example.COM".to_owned(),
            "example.com.".to_owned(),
            "docs.rs".to_owned(),
        ];
        let script = build_adblock_policy_exception_script(&hosts).expect("valid hosts");
        assert!(script.contains("[\"example.com\",\"docs.rs\"]"));
        assert!(script.contains("window.__mishaAdBlockEnabled = false"));
    }

    #[test]
    fn generation_guard_rejects_stale_commits_and_drains_old_ids() {
        let mut guard = ScriptGenerationGuard::new();
        assert_eq!(guard.generation(), 0);
        assert!(
            guard
                .commit_script_id(
                    DocumentScriptKind::AdBlockUniversalBootstrap,
                    None,
                    0,
                    "id-0".to_owned(),
                )
                .is_ok()
        );

        let (gen1, drained) = guard.advance();
        assert_eq!(gen1, 1);
        assert_eq!(drained, vec!["id-0".to_owned()]);
        assert!(guard.is_empty());

        // Stale async completion from generation 0 is rejected and returned for cleanup.
        let stale = guard.commit_script_id(
            DocumentScriptKind::AdBlockYouTubeRuntime,
            None,
            0,
            "stale-yt-id".to_owned(),
        );
        assert_eq!(stale, Err("stale-yt-id".to_owned()));
        assert!(guard.is_empty());

        // Current generation 1 succeeds.
        assert_eq!(
            guard.commit_script_id(
                DocumentScriptKind::AdBlockYouTubeRuntime,
                None,
                1,
                "yt-id-1".to_owned(),
            ),
            Ok(None)
        );
        assert_eq!(
            guard.remove(DocumentScriptKind::AdBlockYouTubeRuntime, None),
            Some("yt-id-1".to_owned())
        );
    }

    #[test]
    fn document_start_builder_respects_private_mode_and_youtube_scoping() {
        let channel = ChromeStoreInstallChannel::with_token(false, "tok123");
        let exceptions = vec!["news.ycombinator.com".to_owned()];
        let users = [("ext-1:script.js", "console.log('hi');")];

        let standard_yt = build_document_start_scripts(&DocumentStartScriptOptions {
            generation: 3,
            is_private: false,
            target_url: Some("https://www.youtube.com/watch?v=123"),
            reduce_website_motion: true,
            adblock_enabled: true,
            adblock_control_channel: Some("__ch_1"),
            adblock_exception_hosts: &exceptions,
            chrome_store_channel: Some(&channel),
            user_scripts: &users,
        });
        let kinds: Vec<DocumentScriptKind> = standard_yt.iter().map(|e| e.kind).collect();
        assert_eq!(
            kinds,
            vec![
                DocumentScriptKind::SiteResponsiveness,
                DocumentScriptKind::NoMotion,
                DocumentScriptKind::AdBlockPolicyException,
                DocumentScriptKind::AdBlockUniversalBootstrap,
                DocumentScriptKind::AdBlockYouTubeRuntime,
                DocumentScriptKind::UserScript,
            ]
        );

        let store_page = build_document_start_scripts(&DocumentStartScriptOptions {
            generation: 4,
            is_private: false,
            target_url: Some(
                "https://chromewebstore.google.com/detail/ublock/cjpalhdlnbpafiamejdnhcphjbkeiagm",
            ),
            reduce_website_motion: false,
            adblock_enabled: false,
            adblock_control_channel: None,
            adblock_exception_hosts: &[],
            chrome_store_channel: Some(&channel),
            user_scripts: &users,
        });
        assert!(
            store_page
                .iter()
                .any(|e| e.kind == DocumentScriptKind::ChromeStoreInstallBridge)
        );

        // Private mode suppresses Chrome Store bridge and user scripts.
        let private_store = build_document_start_scripts(&DocumentStartScriptOptions {
            generation: 5,
            is_private: true,
            target_url: Some(
                "https://chromewebstore.google.com/detail/ublock/cjpalhdlnbpafiamejdnhcphjbkeiagm",
            ),
            reduce_website_motion: false,
            adblock_enabled: false,
            adblock_control_channel: None,
            adblock_exception_hosts: &[],
            chrome_store_channel: Some(&channel),
            user_scripts: &users,
        });
        assert_eq!(private_store.len(), 1);
        assert_eq!(
            private_store[0].kind,
            DocumentScriptKind::SiteResponsiveness
        );
    }

    #[test]
    fn chrome_store_channel_verifies_messages_and_downloads_and_blocks_private() {
        let ext_id = "cjpalhdlnbpafiamejdnhcphjbkeiagm";
        let page_url = format!("https://chromewebstore.google.com/detail/ublock-origin/{ext_id}");
        let download_url = format!(
            "https://clients2.google.com/service/update2/crx?response=redirect&x=id%3D{ext_id}%26uc"
        );

        let c1 = ChromeStoreInstallChannel::new(false);
        let c2 = ChromeStoreInstallChannel::new(false);
        assert!(c1.is_enabled());
        assert_ne!(c1.token(), c2.token());
        let token = c1.token().expect("token");
        assert_eq!(token.len(), 32);

        let valid_msg = format!("{token}:{ext_id}");
        assert_eq!(
            c1.verify_chrome_store_web_message(
                Some(&page_url),
                Some("https://chromewebstore.google.com"),
                &valid_msg,
            ),
            Some(ext_id.to_owned())
        );

        // Wrong origin, wrong token, or wrong page fails.
        assert_eq!(
            c1.verify_chrome_store_web_message(
                Some(&page_url),
                Some("https://evil.example"),
                &valid_msg,
            ),
            None
        );
        assert_eq!(
            c1.verify_chrome_store_web_message(
                Some(&page_url),
                Some("https://chromewebstore.google.com"),
                &format!("wrong:{ext_id}"),
            ),
            None
        );
        assert_eq!(
            c1.verify_chrome_store_web_message(
                Some("https://example.com/detail/x/cjpalhdlnbpafiamejdnhcphjbkeiagm"),
                Some("https://chromewebstore.google.com"),
                &valid_msg,
            ),
            None
        );

        assert_eq!(
            c1.match_chrome_store_download(Some(&page_url), Some(&download_url)),
            Some(ext_id.to_owned())
        );

        // Private channel disables everything.
        let private = ChromeStoreInstallChannel::new(true);
        assert!(!private.is_enabled());
        assert!(private.is_private());
        assert_eq!(private.token(), None);
        assert!(
            private
                .build_install_bridge_script(Some(&page_url))
                .is_none()
        );
        assert_eq!(
            private.verify_chrome_store_web_message(
                Some(&page_url),
                Some("https://chromewebstore.google.com"),
                &valid_msg,
            ),
            None
        );
        assert_eq!(
            private.match_chrome_store_download(Some(&page_url), Some(&download_url)),
            None
        );
    }

    #[test]
    fn youtube_runtime_transition_tracks_host_boundaries_and_exceptions() {
        let no_exceptions: Vec<String> = Vec::new();
        let mut attached = false;

        // Staying on non-YouTube -> NoChange
        assert_eq!(
            compute_youtube_runtime_transition(
                attached,
                "https://www.google.com/search?q=music",
                true,
                &no_exceptions
            ),
            YouTubeRuntimeTransition::NoChange
        );

        // Clicking a YouTube link from Google -> Attach
        assert_eq!(
            compute_youtube_runtime_transition(
                attached,
                "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
                true,
                &no_exceptions
            ),
            YouTubeRuntimeTransition::Attach
        );
        attached = true;

        // Navigating between YouTube pages -> NoChange (no redundant COM churn)
        assert_eq!(
            compute_youtube_runtime_transition(
                attached,
                "https://m.youtube.com/shorts/abc123",
                true,
                &no_exceptions
            ),
            YouTubeRuntimeTransition::NoChange
        );
        assert_eq!(
            compute_youtube_runtime_transition(
                attached,
                "https://youtu.be/dQw4w9WgXcQ",
                true,
                &no_exceptions
            ),
            YouTubeRuntimeTransition::NoChange
        );

        // Navigating away from YouTube -> Detach
        assert_eq!(
            compute_youtube_runtime_transition(
                attached,
                "https://www.reddit.com/r/rust",
                true,
                &no_exceptions
            ),
            YouTubeRuntimeTransition::Detach
        );
        attached = false;

        // Exception host ("youtube.com") suppresses attachment on www.youtube.com
        let exceptions = vec!["youtube.com".to_owned()];
        assert_eq!(
            compute_youtube_runtime_transition(
                attached,
                "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
                true,
                &exceptions
            ),
            YouTubeRuntimeTransition::NoChange
        );

        // If previously attached and user pauses AdBlock for youtube.com -> Detach
        assert_eq!(
            compute_youtube_runtime_transition(
                true,
                "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
                true,
                &exceptions
            ),
            YouTubeRuntimeTransition::Detach
        );

        // Global AdBlock disabled -> never Attach, always Detach if attached
        assert_eq!(
            compute_youtube_runtime_transition(
                false,
                "https://www.youtube.com/",
                false,
                &no_exceptions
            ),
            YouTubeRuntimeTransition::NoChange
        );
        assert_eq!(
            compute_youtube_runtime_transition(
                true,
                "https://www.youtube.com/",
                false,
                &no_exceptions
            ),
            YouTubeRuntimeTransition::Detach
        );
    }
}
