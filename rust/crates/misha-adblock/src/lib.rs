//! Pure-Rust bounded ABP/uBO network and cosmetic filter engine with zero-copy `rkyv` snapshots.
#![deny(unsafe_code)]

pub mod fallback;
pub mod matcher;
pub mod model;
pub mod parser;
pub mod preprocessor;
pub mod snapshot;
pub mod types;
pub mod url_slice;

use std::path::Path;
use std::sync::{Arc, LazyLock};

pub use misha_policy::AdBlockResourceType;

pub use fallback::{
    BUILT_IN_FALLBACK_RULES, FALLBACK_RULES, FilterListSourceDescriptor,
    default_filter_list_sources, exclude_top_level_document,
};
pub use matcher::{CompiledRuleSet, MappedRuleSet};
pub use parser::{
    VALUELESS_OPTION_FLAGS, get_bad_filter_target, get_rule_identity, is_recognized_bare_option,
    is_supported_regex_rule, split_filter_options, try_extract_mandatory_regex_literal,
    try_get_regex_pattern,
};
pub use preprocessor::preprocess_lines;
pub use snapshot::{
    COMPILED_SNAPSHOT_FILE_NAME, COMPILED_SNAPSHOT_MAGIC, COMPILED_SNAPSHOT_VERSION,
    CompiledSnapshot, FILTER_PARSER_FINGERPRINT_VERSION, LEGACY_SNAPSHOT_FILE_NAME,
    compute_fnv1a_64, compute_sources_fingerprint, compute_tagged_lines_fingerprint,
};
pub use types::{
    AdBlockCategory, AdBlockCompileDiagnostics, AdBlockError, AdBlockMatchResult, AdBlockRuleKind,
    FilterSourceCategory, map_resource_type, parse_resource_type,
};
pub use url_slice::{KNOWN_REDIRECT_HOSTS, ParsedUrl, is_known_redirect_host};

static DEFAULT_BASELINE_RULE_SET: LazyLock<Arc<CompiledRuleSet>> = LazyLock::new(|| {
    Arc::new(CompiledRuleSet::from_tagged_lines(
        BUILT_IN_FALLBACK_RULES
            .iter()
            .map(|&line| (line, FilterSourceCategory::Fallback)),
    ))
});

/// Convenience constructor compiling category-tagged lines into a `CompiledRuleSet`.
#[must_use]
pub fn from_tagged_lines<'a, I>(lines: I) -> CompiledRuleSet
where
    I: IntoIterator<Item = (&'a str, FilterSourceCategory)>,
{
    CompiledRuleSet::from_tagged_lines(lines)
}

#[derive(Debug, Clone)]
enum RuleSetBacking {
    Owned(Arc<CompiledRuleSet>),
    Mapped(Arc<CompiledSnapshot>),
}

/// High-level ABP/uBO filter engine wrapping either an owned `CompiledRuleSet`
/// or a zero-copy memory-mapped `CompiledSnapshot` (`rkyv`).
#[derive(Debug, Clone)]
pub struct AdBlockEngine {
    backing: RuleSetBacking,
}

impl Default for AdBlockEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl AdBlockEngine {
    /// Creates an engine loaded with the built-in offline `BUILT_IN_FALLBACK_RULES`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            backing: RuleSetBacking::Owned(Arc::clone(&DEFAULT_BASELINE_RULE_SET)),
        }
    }

    /// Creates an engine combining `BUILT_IN_FALLBACK_RULES` with preprocessed `initial_rules`,
    /// matching `new AdBlockEngine(cacheFolder, initialRules)`.
    #[must_use]
    pub fn with_initial_rules<'a, I>(initial_rules: I) -> Self
    where
        I: IntoIterator<Item = &'a str>,
    {
        let preprocessed = preprocess_lines(initial_rules);
        let tagged = BUILT_IN_FALLBACK_RULES
            .iter()
            .map(|&line| (line, FilterSourceCategory::Fallback))
            .chain(
                preprocessed
                    .into_iter()
                    .map(|line| (line, FilterSourceCategory::Unknown)),
            );
        Self {
            backing: RuleSetBacking::Owned(Arc::new(CompiledRuleSet::from_tagged_lines(tagged))),
        }
    }

    /// Creates an engine combining `BUILT_IN_FALLBACK_RULES` with pre-tagged filter lines
    /// (for example, downloaded EasyList / EasyPrivacy / uBO lists).
    #[must_use]
    pub fn with_fallback_and_tagged_lines<'a, I>(tagged_lines: I) -> Self
    where
        I: IntoIterator<Item = (&'a str, FilterSourceCategory)>,
    {
        let tagged = BUILT_IN_FALLBACK_RULES
            .iter()
            .map(|&line| (line, FilterSourceCategory::Fallback))
            .chain(tagged_lines);
        Self {
            backing: RuleSetBacking::Owned(Arc::new(CompiledRuleSet::from_tagged_lines(tagged))),
        }
    }

    /// Wraps an already compiled `CompiledRuleSet`.
    #[must_use]
    pub fn from_rule_set(rule_set: CompiledRuleSet) -> Self {
        Self {
            backing: RuleSetBacking::Owned(Arc::new(rule_set)),
        }
    }

    /// Wraps a validated memory-mapped [`CompiledSnapshot`] for zero-copy evaluation.
    #[must_use]
    pub fn from_snapshot(snapshot: CompiledSnapshot) -> Self {
        Self::from_snapshot_arc(Arc::new(snapshot))
    }

    /// Wraps a shared validated memory-mapped [`CompiledSnapshot`] for zero-copy evaluation.
    #[must_use]
    pub fn from_snapshot_arc(snapshot: Arc<CompiledSnapshot>) -> Self {
        Self {
            backing: RuleSetBacking::Mapped(snapshot),
        }
    }

    /// Returns `true` when this engine evaluates directly against a zero-copy `rkyv` mmap snapshot.
    #[must_use]
    pub fn is_mapped(&self) -> bool {
        matches!(self.backing, RuleSetBacking::Mapped(_))
    }

    /// Returns a reference to the owned `CompiledRuleSet`, or `None` when backed by a zero-copy mmap.
    #[must_use]
    pub fn rule_set(&self) -> Option<&CompiledRuleSet> {
        match &self.backing {
            RuleSetBacking::Owned(rs) => Some(rs),
            RuleSetBacking::Mapped(_) => None,
        }
    }

    /// Replaces the active rule set with an owned `CompiledRuleSet`.
    pub fn replace_rule_set(&mut self, rule_set: CompiledRuleSet) {
        self.backing = RuleSetBacking::Owned(Arc::new(rule_set));
    }

    /// Replaces the active rule set with a zero-copy `CompiledSnapshot`.
    pub fn replace_snapshot(&mut self, snapshot: CompiledSnapshot) {
        self.backing = RuleSetBacking::Mapped(Arc::new(snapshot));
    }

    /// Returns compilation diagnostics for the active rule set.
    #[must_use]
    pub fn diagnostics(&self) -> AdBlockCompileDiagnostics {
        match &self.backing {
            RuleSetBacking::Owned(rs) => rs.diagnostics(),
            RuleSetBacking::Mapped(snap) => snap
                .rule_set()
                .map(|rs| rs.diagnostics())
                .unwrap_or_else(|_| DEFAULT_BASELINE_RULE_SET.diagnostics()),
        }
    }

    /// Evaluates whether a network request should be blocked (zero-alloc on ASCII HTTP/HTTPS URLs).
    #[must_use]
    pub fn should_block(
        &self,
        request_url: &str,
        source_url: Option<&str>,
        resource_type: AdBlockResourceType,
    ) -> bool {
        match &self.backing {
            RuleSetBacking::Owned(rs) => rs.should_block(request_url, source_url, resource_type),
            RuleSetBacking::Mapped(snap) => snap
                .rule_set()
                .map(|rs| rs.should_block(request_url, source_url, resource_type))
                .unwrap_or_else(|_| {
                    DEFAULT_BASELINE_RULE_SET.should_block(request_url, source_url, resource_type)
                }),
        }
    }

    /// Evaluates a network request and returns detailed block category, host, and rule kind.
    #[must_use]
    pub fn evaluate_request(
        &self,
        request_url: &str,
        source_url: Option<&str>,
        resource_type: AdBlockResourceType,
    ) -> AdBlockMatchResult {
        match &self.backing {
            RuleSetBacking::Owned(rs) => {
                rs.evaluate_request(request_url, source_url, resource_type)
            }
            RuleSetBacking::Mapped(snap) => snap
                .rule_set()
                .map(|rs| rs.evaluate_request(request_url, source_url, resource_type))
                .unwrap_or_else(|_| {
                    DEFAULT_BASELINE_RULE_SET.evaluate_request(
                        request_url,
                        source_url,
                        resource_type,
                    )
                }),
        }
    }

    /// Evaluates a network request using a string resource-type name.
    #[must_use]
    pub fn evaluate_request_str(
        &self,
        request_url: &str,
        source_url: Option<&str>,
        resource_type: &str,
    ) -> AdBlockMatchResult {
        let mapped = parse_resource_type(Some(resource_type));
        self.evaluate_request(request_url, source_url, mapped)
    }

    /// Compiles cosmetic element-hiding CSS for `page_url`.
    #[must_use]
    pub fn get_cosmetic_css(&self, page_url: &str) -> String {
        match &self.backing {
            RuleSetBacking::Owned(rs) => rs.get_cosmetic_css(page_url),
            RuleSetBacking::Mapped(snap) => snap
                .rule_set()
                .map(|rs| rs.get_cosmetic_css(page_url))
                .unwrap_or_else(|_| DEFAULT_BASELINE_RULE_SET.get_cosmetic_css(page_url)),
        }
    }

    /// Evaluates whether a top-level navigation to `target_url` from `source_url` should be blocked.
    #[must_use]
    pub fn should_block_navigation(
        &self,
        target_url: &str,
        source_url: Option<&str>,
        apply_redirect_host_heuristics: bool,
    ) -> bool {
        let Some(target) = ParsedUrl::parse(target_url) else {
            return false;
        };
        let src = source_url.and_then(ParsedUrl::parse);
        let mut fake_type_blocked = false;
        if self.should_block(
            target_url,
            src.as_ref().map(|s| s.absolute_uri.as_ref()),
            AdBlockResourceType::Document,
        ) {
            fake_type_blocked = true;
        }
        if fake_type_blocked {
            return true;
        }
        apply_redirect_host_heuristics && is_known_redirect_host(target.host.as_ref())
    }

    /// Evaluates whether a popup navigation to `target_url` from `source_url` should be blocked.
    #[must_use]
    pub fn should_block_popup(&self, target_url: &str, source_url: Option<&str>) -> bool {
        if target_url.eq_ignore_ascii_case("about:blank") {
            return false;
        }
        if ParsedUrl::parse(target_url).is_none() {
            return true;
        }
        self.should_block_navigation(target_url, source_url, true)
    }

    /// Atomically saves the active rule set to `cache_dir/compiled-rules-v2.rkyv`.
    pub fn save_snapshot_to_dir(
        &self,
        cache_dir: &Path,
        fingerprint: u64,
    ) -> Result<(), AdBlockError> {
        let path = cache_dir.join(COMPILED_SNAPSHOT_FILE_NAME);
        match &self.backing {
            RuleSetBacking::Owned(rs) => rs.save_snapshot(&path, fingerprint),
            RuleSetBacking::Mapped(snap) => snap.to_owned_rule_set()?.save_snapshot(&path, fingerprint),
        }
    }

    /// Attempts to load `cache_dir/compiled-rules-v2.rkyv` zero-copy (cleanly ignoring legacy
    /// `compiled-rules-v1.bin`). Returns `true` if loaded, `false` if absent or mismatched/corrupt.
    pub fn try_load_snapshot_from_dir(
        &mut self,
        cache_dir: &Path,
        expected_fingerprint: Option<u64>,
    ) -> bool {
        let path = cache_dir.join(COMPILED_SNAPSHOT_FILE_NAME);
        if !path.is_file() {
            return false;
        }
        match CompiledSnapshot::open(&path, expected_fingerprint) {
            Ok(snapshot) => {
                self.backing = RuleSetBacking::Mapped(Arc::new(snapshot));
                true
            }
            Err(_) => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;

    use super::*;

    #[test]
    fn built_in_fallback_rules_match_exclude_top_level_transform() {
        assert_eq!(FALLBACK_RULES.len(), BUILT_IN_FALLBACK_RULES.len());
        for (&raw, &expected) in FALLBACK_RULES.iter().zip(BUILT_IN_FALLBACK_RULES.iter()) {
            assert_eq!(exclude_top_level_document(raw), expected);
        }
    }

    #[test]
    fn parsed_url_ascii_fast_path_is_zero_alloc_borrowed() {
        let parsed = ParsedUrl::parse("https://ads.example.com/assets/banner.js?v=42#top")
            .expect("valid https url");
        assert!(matches!(parsed.host, Cow::Borrowed("ads.example.com")));
        assert!(matches!(
            parsed.path_and_query,
            Cow::Borrowed("/assets/banner.js?v=42")
        ));
        assert!(matches!(
            parsed.absolute_uri,
            Cow::Borrowed("https://ads.example.com/assets/banner.js?v=42#top")
        ));

        let no_frag =
            ParsedUrl::parse("http://tracker.example/pixel.gif?a=1").expect("valid http url");
        assert!(matches!(no_frag.host, Cow::Borrowed("tracker.example")));
        assert!(matches!(
            no_frag.path_and_query,
            Cow::Borrowed("/pixel.gif?a=1")
        ));
        assert!(matches!(
            no_frag.host_and_path,
            Some(Cow::Borrowed("tracker.example/pixel.gif?a=1"))
        ));

        // ws:// and wss:// are rejected by HTTP(S) request evaluation parity
        assert!(ParsedUrl::parse("wss://ws-block.example/socket").is_none());
        assert!(ParsedUrl::parse("ws://ws-block.example/socket").is_none());
    }

    #[test]
    fn preprocessor_handles_nested_and_boolean_expressions() {
        let lines = [
            "!#if env_chromium && !env_firefox",
            "||kept-and.example^",
            "!#if env_firefox || !env_chromium",
            "||skipped-nested.example^",
            "!#else",
            "||kept-nested-else.example^",
            "!#endif",
            "!#endif",
            "!#include other.txt",
        ];
        let out = preprocess_lines(lines);
        assert_eq!(
            out,
            vec!["||kept-and.example^", "||kept-nested-else.example^"]
        );
    }

    #[test]
    fn split_filter_options_preserves_denyallow_continuations() {
        let opts = split_filter_options("script,denyallow=a.example,b.example,10.0.0.0/8,3p");
        assert_eq!(
            opts,
            vec!["script", "denyallow=a.example|b.example|10.0.0.0/8", "3p"]
        );
        assert!(is_recognized_bare_option("3p"));
        assert!(is_recognized_bare_option("~script"));
        assert!(!is_recognized_bare_option("b.example"));
    }

    #[test]
    fn host_and_path_subdomain_glob_and_match_case_and_to_option() {
        let rules = CompiledRuleSet::from_lines([
            "||ads.sub*/banner^$image",
            "|https://exact.example/CaseSensitive$match-case,script",
            "||target-only.example^$to=target-only.example|mirror.example,xhr",
            "~excluded.example,example##.ad-box",
            "@@||exempt-cosmetic.example^$generichide",
        ]);

        // Host-and-path non-host-anchored fallback ("||ads.sub*/banner^") matches subdomain dot boundary
        assert!(rules.should_block(
            "https://cdn.ads.sub.example/banner?x=1",
            Some("https://site.example/"),
            AdBlockResourceType::Image
        ));

        // $match-case check
        assert!(rules.should_block(
            "https://exact.example/CaseSensitive",
            Some("https://site.example/"),
            AdBlockResourceType::Script
        ));
        assert!(!rules.should_block(
            "https://exact.example/casesensitive",
            Some("https://site.example/"),
            AdBlockResourceType::Script
        ));

        // $to= pipe-separated target domain restriction
        assert!(rules.should_block(
            "https://sub.target-only.example/api",
            Some("https://news.example/"),
            AdBlockResourceType::Fetch
        ));

        // Cosmetic excluded domain (~excluded.example) vs included (example)
        assert_eq!(rules.get_cosmetic_css("https://excluded.example/"), "");
        assert!(
            rules
                .get_cosmetic_css("https://news.example/")
                .contains(".ad-box{display:none!important;")
        );
    }

    #[test]
    fn badfilter_order_insensitive_and_regex_exception_budget_priority() {
        let lines = [
            "||victim.example/ad.js$script,domain=a.example|b.example",
            "||victim.example/ad.js$domain=a.example|b.example,script,badfilter",
        ];
        let set = CompiledRuleSet::from_lines(lines);
        assert_eq!(set.diagnostics().disabled_rules, 2);
        assert!(!set.should_block(
            "https://victim.example/ad.js",
            Some("https://a.example/"),
            AdBlockResourceType::Script
        ));

        // Verify unindexed generic regex exceptions survive even if >64 unindexed generic block regexes follow
        let mut regex_flood: Vec<String> = (0..80)
            .map(|i| format!("/(?:ad|bk){i}[0-9]+/$script"))
            .collect();
        regex_flood.push("@@/(?:ad|bk)79[0-9]+/$script".to_owned());
        let flood_refs: Vec<&str> = regex_flood.iter().map(String::as_str).collect();
        let flood_set = CompiledRuleSet::from_lines(flood_refs);
        assert!(flood_set.diagnostics().dropped_regex_rules > 0);
        assert!(!flood_set.should_block(
            "https://cdn.example/ad7912",
            Some("https://site.example/"),
            AdBlockResourceType::Script
        ));
    }

    #[test]
    fn badfilter_target_and_redirect_heuristics() {
        assert_eq!(
            get_bad_filter_target("||a.com^$script,badfilter,3p").as_deref(),
            Some("||a.com^$script,3p")
        );
        assert_eq!(get_bad_filter_target("||a.com^$script"), None);

        let engine = AdBlockEngine::new();
        assert!(engine.should_block_navigation(
            "https://adf.ly/12345",
            Some("https://news.example/"),
            true
        ));
        assert!(!engine.should_block_navigation(
            "https://adf.ly/12345",
            Some("https://news.example/"),
            false
        ));
        assert!(engine.should_block_popup("javascript:alert(1)", Some("https://news.example/")));
    }

    #[test]
    fn from_snapshot_matches_from_rule_set_for_network_and_cosmetic_rules() {
        let rules = [
            ("||ads.example.net^$script", FilterSourceCategory::Ad),
            ("@@||ads.example.net/allow.js$script", FilterSourceCategory::Ad),
            ("||tracker.example.org^$3p", FilterSourceCategory::Privacy),
            ("example.com##.promo-banner", FilterSourceCategory::Ad),
            ("example.com#@#.keep-banner", FilterSourceCategory::Ad),
            ("###global-ad-slot", FilterSourceCategory::Ad),
        ];
        let rule_set = CompiledRuleSet::from_tagged_lines(rules);
        let owned_engine = AdBlockEngine::from_rule_set(rule_set);
        assert!(!owned_engine.is_mapped());

        let temp_dir = std::env::temp_dir().join(format!(
            "misha_adblock_zero_copy_test_{}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&temp_dir);
        let fp = 0x51A0_0001_u64;
        owned_engine
            .save_snapshot_to_dir(&temp_dir, fp)
            .expect("save snapshot");

        let snapshot_path = temp_dir.join(COMPILED_SNAPSHOT_FILE_NAME);
        let snapshot = CompiledSnapshot::open(&snapshot_path, Some(fp)).expect("open snapshot");
        let mapped_engine = AdBlockEngine::from_snapshot(snapshot);
        assert!(mapped_engine.is_mapped());
        assert_eq!(mapped_engine.diagnostics(), owned_engine.diagnostics());

        let cases = [
            (
                "https://ads.example.net/banner.js",
                Some("https://example.com/"),
                AdBlockResourceType::Script,
            ),
            (
                "https://ads.example.net/allow.js",
                Some("https://example.com/"),
                AdBlockResourceType::Script,
            ),
            (
                "https://tracker.example.org/pixel.gif",
                Some("https://example.com/"),
                AdBlockResourceType::Image,
            ),
            (
                "https://tracker.example.org/pixel.gif",
                Some("https://tracker.example.org/"),
                AdBlockResourceType::Image,
            ),
            (
                "https://cdn.example.com/app.js",
                Some("https://example.com/"),
                AdBlockResourceType::Script,
            ),
        ];
        for (req, src, ty) in cases {
            assert_eq!(
                mapped_engine.should_block(req, src, ty),
                owned_engine.should_block(req, src, ty),
                "should_block mismatch for {req}"
            );
            assert_eq!(
                mapped_engine.evaluate_request(req, src, ty),
                owned_engine.evaluate_request(req, src, ty),
                "evaluate_request mismatch for {req}"
            );
        }

        assert_eq!(
            mapped_engine.get_cosmetic_css("https://example.com/page"),
            owned_engine.get_cosmetic_css("https://example.com/page")
        );
        assert_eq!(
            mapped_engine.get_cosmetic_css("https://other.org/"),
            owned_engine.get_cosmetic_css("https://other.org/")
        );

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn snapshot_persists_regex_cache_across_evaluations() {
        let rules = [(r"/^https:\/\/re\.example\.com\/ad-[0-9]+\.js$/", FilterSourceCategory::Ad)];
        let rule_set = CompiledRuleSet::from_tagged_lines(rules);
        let owned = AdBlockEngine::from_rule_set(rule_set);

        let temp_dir = std::env::temp_dir().join(format!(
            "misha_adblock_regex_cache_test_{}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&temp_dir);
        let fp = 0x51A0_0002_u64;
        owned.save_snapshot_to_dir(&temp_dir, fp).expect("save snapshot");

        let snapshot = CompiledSnapshot::open(&temp_dir.join(COMPILED_SNAPSHOT_FILE_NAME), Some(fp))
            .expect("open snapshot");
        assert_eq!(snapshot.regex_cache_initialized_count(), 0);
        let snap_arc = Arc::new(snapshot);
        let mapped = AdBlockEngine::from_snapshot_arc(Arc::clone(&snap_arc));

        assert!(mapped.should_block(
            "https://re.example.com/ad-42.js",
            Some("https://news.example/"),
            AdBlockResourceType::Script
        ));
        assert_eq!(snap_arc.regex_cache_initialized_count(), 1);

        assert!(!mapped.should_block(
            "https://re.example.com/main.js",
            Some("https://news.example/"),
            AdBlockResourceType::Script
        ));
        assert_eq!(snap_arc.regex_cache_initialized_count(), 1);

        let _ = std::fs::remove_dir_all(&temp_dir);
    }
}
