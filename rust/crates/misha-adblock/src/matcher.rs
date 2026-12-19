//! Rule-set compiler, zero-alloc candidate matching, glob matcher, and cosmetic CSS compiler.

use std::cell::RefCell;
use std::sync::OnceLock;

use misha_policy::AdBlockResourceType;
use regex_automata::meta::Regex;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::model::{
    ArchivedCompiledRuleSetData, CompiledRuleSetData, CosmeticRuleData, CosmeticRuleSetData,
    CosmeticRuleView, CosmeticSetView, DomainScopeView, GenericCssChunk, NetworkRuleView,
    RegexPatternEntry, RuleIndexBuilder, RuleIndexView, RuleSetView, build_cosmetic_domain_table,
};
use crate::parser::{
    FLAG_FIRST_PARTY_ONLY, FLAG_HAS_INCLUDED_TYPES, FLAG_HOST_ANCHORED,
    FLAG_HOST_MATCH_GUARANTEED_BY_INDEX, FLAG_IMPORTANT, FLAG_MATCH_CASE, FLAG_THIRD_PARTY_ONLY,
    FLAG_USE_HOST_AND_PATH_TARGET, HIDE_DISABLE_FLAGS_MASK, HIDE_DISABLE_FLAGS_SHIFT,
    MAXIMUM_COSMETIC_RULES, MAXIMUM_FILTER_LINE_CHARACTERS, MAXIMUM_HIDE_DISABLE_RULES,
    MAXIMUM_MATERIALIZED_RULES, MAXIMUM_REGEX_PATTERN_CHARACTERS, MAXIMUM_REGEX_RULES,
    MAXIMUM_UNINDEXED_GENERIC_REGEX_BLOCK_RULES, MAXIMUM_UNINDEXED_GENERIC_REGEX_EXCEPTION_RULES,
    MAXIMUM_UNINDEXED_SOURCE_SCOPED_REGEX_BLOCK_RULES,
    MAXIMUM_UNINDEXED_SOURCE_SCOPED_REGEX_EXCEPTION_RULES, ParsedCosmeticRule,
    compile_bounded_regex, get_bad_filter_target, get_rule_identity, parse_cosmetic_rule,
    parse_hide_disable_rule, parse_network_rule, raw_pattern_prefix, resource_mask,
    to_lower_ascii_byte, try_get_regex_pattern,
};
use crate::preprocessor::preprocess_lines;
use crate::types::{
    AdBlockCategory, AdBlockCompileDiagnostics, AdBlockMatchResult, AdBlockRuleKind,
    FilterSourceCategory,
};
use crate::url_slice::{ParsedUrl, are_same_site, host_matches, with_ascii_lower_host};

const COSMETIC_MAXIMUM_STYLE_BYTES: usize = 512 * 1024;
const COSMETIC_MAXIMUM_SELECTORS_PER_PAGE: usize = 12_000;
const COSMETIC_SELECTOR_BATCH_SIZE: usize = 256;
const HIDE_DECLARATION_SUFFIX: &str =
    "{display:none!important;visibility:hidden!important;min-height:0!important;}\n";

const TRACKER_SIGNALS: &[&str] = &[
    "analytics",
    "telemetry",
    "beacon",
    "tracker",
    "tracking",
    "pixel",
    "metrics",
    "scorecardresearch",
    "quantserve",
];

const AD_SIGNALS: &[&str] = &[
    "doubleclick",
    "googlesyndication",
    "googleadservices",
    "pagead",
    "adservice",
    "adsystem",
    "adsense",
    "adserver",
    "adroll",
    "criteo",
    "taboola",
    "outbrain",
    "popads",
    "popcash",
    "adsterra",
    "adnxs",
    "adform",
    "pubmatic",
    "rubiconproject",
    "openx",
    "moatads",
    "banner",
    "popup",
    "popunder",
    "advert",
    "adunit",
    "://ads.",
    ".ads.",
    "/ads/",
    "/ads.",
    "/ads?",
    "/ad/",
    "&ads=",
];

thread_local! {
    static REUSABLE_INDEX_KEYS: RefCell<FxHashSet<u32>> = RefCell::new(FxHashSet::default());
}

struct SeenKeysGuard<'a> {
    set: std::cell::RefMut<'a, FxHashSet<u32>>,
}

impl Drop for SeenKeysGuard<'_> {
    fn drop(&mut self) {
        self.set.clear();
        if self.set.capacity() > 4_096 {
            self.set.shrink_to(256);
        }
    }
}

/// Thread-safe lazy regex cache indexed by `regex_slot`.
#[derive(Debug, Default)]
pub(crate) struct RegexCache {
    slots: Vec<OnceLock<Option<Regex>>>,
}

impl RegexCache {
    pub fn new(count: usize) -> Self {
        let mut slots = Vec::with_capacity(count);
        for _ in 0..count {
            slots.push(OnceLock::new());
        }
        Self { slots }
    }

    pub fn is_match<R: RuleSetView>(&self, store: &R, slot: u32, text: &str) -> bool {
        let idx = slot as usize;
        let Some(cell) = self.slots.get(idx) else {
            return false;
        };
        let compiled = cell.get_or_init(|| {
            let (pattern, match_case) = store.regex_entry(idx)?;
            compile_bounded_regex(pattern, match_case)
        });
        compiled.as_ref().is_some_and(|re| re.is_match(text))
    }

    #[cfg(test)]
    pub(crate) fn initialized_count(&self) -> usize {
        self.slots.iter().filter(|cell| cell.get().is_some()).count()
    }
}

/// Owned, compiled ABP/uBO rule set.
#[derive(Debug)]
pub struct CompiledRuleSet {
    pub(crate) data: CompiledRuleSetData,
    pub(crate) regex_cache: RegexCache,
}

impl CompiledRuleSet {
    pub(crate) fn from_data(data: CompiledRuleSetData) -> Self {
        let regex_cache = RegexCache::new(data.regex_patterns.len());
        Self { data, regex_cache }
    }

    /// Compiles plain filter lines (running `!#if` preprocessor by default).
    #[must_use]
    pub fn from_lines<'a, I>(lines: I) -> Self
    where
        I: IntoIterator<Item = &'a str>,
    {
        Self::from_lines_with_preprocess(lines, true)
    }

    /// Compiles plain filter lines with configurable `!#if` preprocessing.
    #[must_use]
    pub fn from_lines_with_preprocess<'a, I>(lines: I, preprocess: bool) -> Self
    where
        I: IntoIterator<Item = &'a str>,
    {
        if preprocess {
            let preprocessed = preprocess_lines(lines);
            Self::from_tagged_lines(
                preprocessed
                    .into_iter()
                    .map(|line| (line, FilterSourceCategory::Unknown)),
            )
        } else {
            Self::from_tagged_lines(
                lines
                    .into_iter()
                    .map(|line| (line, FilterSourceCategory::Unknown)),
            )
        }
    }

    /// Compiles category-tagged filter lines (performing deduplication, `$badfilter` removal,
    /// regex-exception-first ordering, and bounded index construction).
    #[must_use]
    pub fn from_tagged_lines<'a, I>(lines: I) -> Self
    where
        I: IntoIterator<Item = (&'a str, FilterSourceCategory)>,
    {
        let mut materialized_order: Vec<(String, FilterSourceCategory)> = Vec::new();
        let mut materialized_index: FxHashMap<String, usize> = FxHashMap::default();

        for (raw_line, category) in lines {
            let trimmed = raw_line.trim();
            if trimmed.is_empty()
                || trimmed.starts_with('!')
                || trimmed.starts_with('[')
                || trimmed.encode_utf16().count() > MAXIMUM_FILTER_LINE_CHARACTERS
            {
                continue;
            }
            if let Some(&idx) = materialized_index.get(trimmed) {
                let existing = materialized_order[idx].1;
                if matches!(
                    existing,
                    FilterSourceCategory::Unknown | FilterSourceCategory::Fallback
                ) && !matches!(
                    category,
                    FilterSourceCategory::Unknown | FilterSourceCategory::Fallback
                ) {
                    materialized_order[idx].1 = category;
                }
                continue;
            }
            let idx = materialized_order.len();
            let owned = trimmed.to_owned();
            materialized_index.insert(owned.clone(), idx);
            materialized_order.push((owned, category));
            if materialized_order.len() >= MAXIMUM_MATERIALIZED_RULES {
                break;
            }
        }
        drop(materialized_index);

        let mut disabled_rules: FxHashSet<String> = FxHashSet::default();
        let mut disabled_raw_prefixes: FxHashSet<String> = FxHashSet::default();
        for (line, _) in &materialized_order {
            if let Some(disabled) = get_bad_filter_target(line) {
                disabled_rules.insert(get_rule_identity(&disabled).to_lowercase());
                disabled_raw_prefixes.insert(raw_pattern_prefix(&disabled).to_lowercase());
            }
        }

        let materialized_count = materialized_order.len();
        let mut disabled_rule_count = 0usize;
        let mut active_ordered: Vec<(&str, FilterSourceCategory)> =
            Vec::with_capacity(materialized_count);

        // Pass 1: regex exceptions first so bounded regex budget isn't exhausted by block rules.
        // Pass 2: all remaining rules.
        for pass_regex_exceptions in [true, false] {
            for (line, category) in &materialized_order {
                let is_regex_exception =
                    line.starts_with("@@") && try_get_regex_pattern(line).is_some();
                if is_regex_exception != pass_regex_exceptions {
                    continue;
                }
                if !disabled_rules.is_empty() {
                    let prefix_lower = raw_pattern_prefix(line).to_lowercase();
                    if disabled_raw_prefixes.contains(&prefix_lower)
                        && (get_bad_filter_target(line).is_some()
                            || disabled_rules.contains(&get_rule_identity(line).to_lowercase()))
                    {
                        disabled_rule_count += 1;
                        continue;
                    }
                }
                active_ordered.push((line.as_str(), *category));
            }
        }

        Self::build_from_active_ordered_entries(
            &active_ordered,
            materialized_count,
            disabled_rule_count,
        )
    }

    fn build_from_active_ordered_entries(
        active_ordered: &[(&str, FilterSourceCategory)],
        materialized_count: usize,
        disabled_rule_count: usize,
    ) -> Self {
        let mut blocks = RuleIndexBuilder::new();
        let mut important_blocks = RuleIndexBuilder::new();
        let mut exceptions = RuleIndexBuilder::new();
        let mut generic_block_index = RuleIndexBuilder::new();
        let mut cosmetics = CosmeticBuilder::new();
        let mut regex_patterns: Vec<RegexPatternEntry> = Vec::new();

        let mut network_rule_count = 0usize;
        let mut cosmetic_rule_count = 0usize;
        let mut hide_disable_rule_count = 0usize;
        let mut unsupported_rule_candidate_count = 0usize;
        let mut capacity_dropped_network_rule_count = 0usize;
        let mut regex_rule_count = 0usize;
        let mut indexed_regex_rule_count = 0usize;
        let mut unindexed_generic_regex_block_count = 0usize;
        let mut unindexed_generic_regex_exception_count = 0usize;
        let mut unindexed_source_scoped_regex_block_count = 0usize;
        let mut unindexed_source_scoped_regex_exception_count = 0usize;
        let mut dropped_regex_rule_count = 0usize;

        for &(line, category) in active_ordered {
            if let Some(mut hide_disable) = parse_hide_disable_rule(line) {
                if hide_disable_rule_count >= MAXIMUM_HIDE_DISABLE_RULES {
                    unsupported_rule_candidate_count += 1;
                    continue;
                }
                hide_disable_rule_count += 1;
                let generic_matcher = if hide_disable.disable_generic_blocking {
                    Some(hide_disable.matcher.clone())
                } else {
                    None
                };
                cosmetics.add_disable(&mut hide_disable, &mut regex_patterns);
                if let Some(matcher) = generic_matcher {
                    generic_block_index.add(matcher, &mut regex_patterns);
                }
                continue;
            }

            if let Some(cosmetic) = parse_cosmetic_rule(line) {
                if cosmetic_rule_count >= MAXIMUM_COSMETIC_RULES {
                    unsupported_rule_candidate_count += 1;
                    continue;
                }
                cosmetic_rule_count += 1;
                cosmetics.add(cosmetic);
                continue;
            }

            if let Some(regex_pattern) = try_get_regex_pattern(line)
                && (regex_pattern.encode_utf16().count() > MAXIMUM_REGEX_PATTERN_CHARACTERS
                    || regex_rule_count >= MAXIMUM_REGEX_RULES)
            {
                dropped_regex_rule_count += 1;
                continue;
            }

            let Some(rule) = parse_network_rule(line, category) else {
                if !line.is_empty() && !line.starts_with('!') && !line.starts_with('[') {
                    unsupported_rule_candidate_count += 1;
                }
                continue;
            };

            if rule.is_regex() {
                let has_index = rule.has_regex_index();
                let source_scoped = rule.has_restrictive_source_domain_scope();
                let is_exc = rule.is_exception();

                if !has_index
                    && source_scoped
                    && (if is_exc {
                        unindexed_source_scoped_regex_exception_count
                            >= MAXIMUM_UNINDEXED_SOURCE_SCOPED_REGEX_EXCEPTION_RULES
                    } else {
                        unindexed_source_scoped_regex_block_count
                            >= MAXIMUM_UNINDEXED_SOURCE_SCOPED_REGEX_BLOCK_RULES
                    })
                {
                    dropped_regex_rule_count += 1;
                    continue;
                }
                if !has_index
                    && !source_scoped
                    && (if is_exc {
                        unindexed_generic_regex_exception_count
                            >= MAXIMUM_UNINDEXED_GENERIC_REGEX_EXCEPTION_RULES
                    } else {
                        unindexed_generic_regex_block_count
                            >= MAXIMUM_UNINDEXED_GENERIC_REGEX_BLOCK_RULES
                    })
                {
                    dropped_regex_rule_count += 1;
                    continue;
                }

                regex_rule_count += 1;
                if has_index {
                    indexed_regex_rule_count += 1;
                } else if source_scoped {
                    if is_exc {
                        unindexed_source_scoped_regex_exception_count += 1;
                    } else {
                        unindexed_source_scoped_regex_block_count += 1;
                    }
                } else if is_exc {
                    unindexed_generic_regex_exception_count += 1;
                } else {
                    unindexed_generic_regex_block_count += 1;
                }
            }

            let target_index = if rule.is_exception() {
                &mut exceptions
            } else if rule.is_important() {
                &mut important_blocks
            } else {
                &mut blocks
            };

            if target_index.add(rule, &mut regex_patterns) {
                network_rule_count += 1;
            } else {
                capacity_dropped_network_rule_count += 1;
            }
        }

        let diagnostics = AdBlockCompileDiagnostics {
            unique_lines: materialized_count,
            network_rules: network_rule_count,
            cosmetic_rules: cosmetic_rule_count,
            hide_disable_rules: hide_disable_rule_count,
            disabled_rules: disabled_rule_count,
            unsupported_rule_candidates: unsupported_rule_candidate_count,
            capacity_dropped_network_rules: capacity_dropped_network_rule_count,
            regex_rules: regex_rule_count,
            indexed_regex_rules: indexed_regex_rule_count,
            unindexed_source_scoped_regex_rules: unindexed_source_scoped_regex_block_count
                + unindexed_source_scoped_regex_exception_count,
            unindexed_generic_regex_rules: unindexed_generic_regex_block_count
                + unindexed_generic_regex_exception_count,
            dropped_regex_rules: dropped_regex_rule_count,
        };

        let data = CompiledRuleSetData {
            diagnostics,
            blocks: blocks.build(),
            important_blocks: important_blocks.build(),
            exceptions: exceptions.build(),
            generic_block_index: generic_block_index.build(),
            cosmetics: cosmetics.build(),
            regex_patterns,
        };

        Self::from_data(data)
    }

    /// Returns compilation diagnostics for this rule set.
    #[must_use]
    pub fn diagnostics(&self) -> AdBlockCompileDiagnostics {
        self.data.diagnostics
    }

    /// Evaluates whether a request should be blocked (zero allocations on ASCII HTTP/HTTPS URLs).
    #[must_use]
    pub fn should_block(
        &self,
        request_url: &str,
        source_url: Option<&str>,
        resource_type: AdBlockResourceType,
    ) -> bool {
        let Some(req) = ParsedUrl::parse(request_url) else {
            return false;
        };
        let src = source_url.and_then(ParsedUrl::parse);
        should_block_parsed(
            &self.data,
            &self.regex_cache,
            &req,
            src.as_ref(),
            resource_type,
        )
    }

    /// Evaluates a request and returns detailed category, host, and rule-kind metadata.
    #[must_use]
    pub fn evaluate_request(
        &self,
        request_url: &str,
        source_url: Option<&str>,
        resource_type: AdBlockResourceType,
    ) -> AdBlockMatchResult {
        let Some(req) = ParsedUrl::parse(request_url) else {
            return AdBlockMatchResult::none();
        };
        let src = source_url.and_then(ParsedUrl::parse);
        evaluate_parsed(
            &self.data,
            &self.regex_cache,
            &req,
            src.as_ref(),
            resource_type,
        )
    }

    /// Compiles element-hiding CSS for `page_url` respecting `$elemhide`, `$generichide`,
    /// `$specifichide`, and `#@#` exceptions.
    #[must_use]
    pub fn get_cosmetic_css(&self, page_url: &str) -> String {
        let Some(page) = ParsedUrl::parse(page_url) else {
            return String::new();
        };
        get_cosmetic_css_parsed(&self.data, &self.regex_cache, &page)
    }
}

/// Zero-copy view over a memory-mapped `rkyv` (`compiled-rules-v2.rkyv`) snapshot.
pub struct MappedRuleSet<'a> {
    archived: &'a ArchivedCompiledRuleSetData,
    regex_cache: &'a RegexCache,
}

impl std::fmt::Debug for MappedRuleSet<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MappedRuleSet")
            .field("diagnostics", &self.diagnostics())
            .field("regex_count", &self.archived.regex_patterns.len())
            .finish()
    }
}

impl<'a> MappedRuleSet<'a> {
    pub(crate) fn new(
        archived: &'a ArchivedCompiledRuleSetData,
        regex_cache: &'a RegexCache,
    ) -> Self {
        Self {
            archived,
            regex_cache,
        }
    }

    /// Returns compilation diagnostics from the archived snapshot.
    #[must_use]
    pub fn diagnostics(&self) -> AdBlockCompileDiagnostics {
        self.archived.diagnostics()
    }

    /// Evaluates whether a request should be blocked directly against archived zero-copy tables.
    #[must_use]
    pub fn should_block(
        &self,
        request_url: &str,
        source_url: Option<&str>,
        resource_type: AdBlockResourceType,
    ) -> bool {
        let Some(req) = ParsedUrl::parse(request_url) else {
            return false;
        };
        let src = source_url.and_then(ParsedUrl::parse);
        should_block_parsed(
            self.archived,
            self.regex_cache,
            &req,
            src.as_ref(),
            resource_type,
        )
    }

    /// Evaluates a request directly against archived zero-copy tables.
    #[must_use]
    pub fn evaluate_request(
        &self,
        request_url: &str,
        source_url: Option<&str>,
        resource_type: AdBlockResourceType,
    ) -> AdBlockMatchResult {
        let Some(req) = ParsedUrl::parse(request_url) else {
            return AdBlockMatchResult::none();
        };
        let src = source_url.and_then(ParsedUrl::parse);
        evaluate_parsed(
            self.archived,
            self.regex_cache,
            &req,
            src.as_ref(),
            resource_type,
        )
    }

    /// Compiles element-hiding CSS directly from archived zero-copy cosmetic tables.
    #[must_use]
    pub fn get_cosmetic_css(&self, page_url: &str) -> String {
        let Some(page) = ParsedUrl::parse(page_url) else {
            return String::new();
        };
        get_cosmetic_css_parsed(self.archived, self.regex_cache, &page)
    }
}

struct CosmeticBuilder {
    generic_rules: Vec<ParsedCosmeticRule>,
    domain_rules: FxHashMap<String, Vec<ParsedCosmeticRule>>,
    excepted_selectors: FxHashSet<String>,
    hide_disable_index: RuleIndexBuilder,
}

impl CosmeticBuilder {
    fn new() -> Self {
        Self {
            generic_rules: Vec::new(),
            domain_rules: FxHashMap::default(),
            excepted_selectors: FxHashSet::default(),
            hide_disable_index: RuleIndexBuilder::new(),
        }
    }

    fn add(&mut self, mut rule: ParsedCosmeticRule) {
        if rule.exception {
            self.excepted_selectors.insert(rule.selector.clone());
        }
        if rule.included_domains.is_empty() {
            self.generic_rules.push(rule);
            return;
        }
        let domains = std::mem::take(&mut rule.included_domains);
        for domain in domains {
            self.domain_rules
                .entry(domain)
                .or_default()
                .push(rule.clone());
        }
    }

    fn add_disable(
        &mut self,
        rule: &mut crate::parser::ParsedHideDisableRule,
        regex_patterns: &mut Vec<RegexPatternEntry>,
    ) {
        if !rule.disable_generic_hiding && !rule.disable_specific_hiding {
            return;
        }
        let flags =
            u8::from(rule.disable_generic_hiding) | (u8::from(rule.disable_specific_hiding) << 1);
        let mut matcher = rule.matcher.clone();
        matcher.set_hide_disable_flags(flags);
        self.hide_disable_index.add(matcher, regex_patterns);
    }

    fn build(self) -> CosmeticRuleSetData {
        let domain_table = build_cosmetic_domain_table(self.domain_rules);
        let hide_disable_index = self.hide_disable_index.build();

        let mut conditional_generic = Vec::new();
        let mut seen_generic_selectors: FxHashSet<String> = FxHashSet::default();
        let mut chunks: Vec<GenericCssChunk> = Vec::new();
        let mut all_generic_css = String::new();
        let mut batch: Vec<String> = Vec::with_capacity(COSMETIC_SELECTOR_BATCH_SIZE);
        let mut batch_text_len = 0usize;
        let mut total_selectors = 0usize;

        let flush_batch = |batch: &mut Vec<String>,
                           batch_text_len: &mut usize,
                           all_css: &mut String,
                           chunks: &mut Vec<GenericCssChunk>,
                           total_selectors: &mut usize| {
            if batch.is_empty() {
                return;
            }
            let estimated_len = *batch_text_len + batch.len() + HIDE_DECLARATION_SUFFIX.len();
            if all_css.len() + estimated_len > COSMETIC_MAXIMUM_STYLE_BYTES {
                batch.clear();
                *batch_text_len = 0;
                return;
            }
            let mut chunk_css = String::with_capacity(estimated_len);
            for (idx, selector) in batch.iter().enumerate() {
                if idx > 0 {
                    chunk_css.push(',');
                }
                chunk_css.push_str(selector);
            }
            chunk_css.push_str(HIDE_DECLARATION_SUFFIX);
            let count = batch.len();
            all_css.push_str(&chunk_css);
            chunks.push(GenericCssChunk {
                css: chunk_css,
                selector_count: count as u32,
            });
            *total_selectors += count;
            batch.clear();
            *batch_text_len = 0;
        };

        for rule in self.generic_rules {
            if rule.exception
                || !rule.excluded_domains.is_empty()
                || self.excepted_selectors.contains(&rule.selector)
            {
                conditional_generic.push(rule);
                continue;
            }
            if total_selectors + batch.len() >= COSMETIC_MAXIMUM_SELECTORS_PER_PAGE {
                continue;
            }
            if !seen_generic_selectors.insert(rule.selector.clone()) {
                continue;
            }
            let projected_bytes =
                batch_text_len + batch.len() + rule.selector.len() + HIDE_DECLARATION_SUFFIX.len();
            if all_generic_css.len() + projected_bytes > COSMETIC_MAXIMUM_STYLE_BYTES {
                flush_batch(
                    &mut batch,
                    &mut batch_text_len,
                    &mut all_generic_css,
                    &mut chunks,
                    &mut total_selectors,
                );
                break;
            }
            batch_text_len += rule.selector.len();
            batch.push(rule.selector);
            if batch.len() >= COSMETIC_SELECTOR_BATCH_SIZE {
                flush_batch(
                    &mut batch,
                    &mut batch_text_len,
                    &mut all_generic_css,
                    &mut chunks,
                    &mut total_selectors,
                );
            }
        }

        flush_batch(
            &mut batch,
            &mut batch_text_len,
            &mut all_generic_css,
            &mut chunks,
            &mut total_selectors,
        );

        let mut conditional_generic_hiding = Vec::new();
        let mut conditional_generic_exceptions = Vec::new();
        for rule in conditional_generic {
            let compiled = CosmeticRuleData {
                selector: rule.selector,
                excluded_domains: rule.excluded_domains,
            };
            if rule.exception {
                conditional_generic_exceptions.push(compiled);
            } else {
                conditional_generic_hiding.push(compiled);
            }
        }

        CosmeticRuleSetData {
            domain_table,
            conditional_generic_hiding,
            conditional_generic_exceptions,
            hide_disable_index,
            precompiled_generic_chunks: chunks,
            precompiled_generic_css: all_generic_css,
            precompiled_generic_selector_count: total_selectors as u32,
        }
    }
}

// ---------------------------------------------------------------------------
// Generic evaluation engine shared by CompiledRuleSet and MappedRuleSet<'_>
// ---------------------------------------------------------------------------

struct EvalEvalResult<R> {
    blocked: bool,
    matched_rule: Option<R>,
    matched_exception: bool,
}

fn should_block_parsed<S: RuleSetView>(
    store: &S,
    regex_cache: &RegexCache,
    req: &ParsedUrl<'_>,
    src: Option<&ParsedUrl<'_>>,
    resource_type: AdBlockResourceType,
) -> bool {
    let mut third_party_state = -1i8;
    evaluate_core(
        store,
        regex_cache,
        req,
        src,
        resource_type,
        &mut third_party_state,
    )
    .blocked
}

fn evaluate_parsed<S: RuleSetView>(
    store: &S,
    regex_cache: &RegexCache,
    req: &ParsedUrl<'_>,
    src: Option<&ParsedUrl<'_>>,
    resource_type: AdBlockResourceType,
) -> AdBlockMatchResult {
    let mut third_party_state = -1i8;
    let outcome = evaluate_core(
        store,
        regex_cache,
        req,
        src,
        resource_type,
        &mut third_party_state,
    );
    let host = req.host.as_ref().to_owned();
    let Some(rule) = outcome.matched_rule else {
        return AdBlockMatchResult {
            blocked: false,
            category: AdBlockCategory::None,
            host,
            rule_kind: if outcome.matched_exception {
                AdBlockRuleKind::Exception
            } else {
                AdBlockRuleKind::None
            },
        };
    };

    if !outcome.blocked {
        return AdBlockMatchResult {
            blocked: false,
            category: AdBlockCategory::None,
            host,
            rule_kind: if outcome.matched_exception {
                AdBlockRuleKind::Exception
            } else {
                AdBlockRuleKind::None
            },
        };
    }

    let flags = rule.flags();
    let rule_kind = if rule.regex_slot().is_some() {
        AdBlockRuleKind::Regex
    } else if (flags & FLAG_HOST_ANCHORED) != 0 {
        AdBlockRuleKind::HostAnchored
    } else {
        AdBlockRuleKind::Pattern
    };

    let source_category = FilterSourceCategory::from_u8(((flags >> 11) & 0x7) as u8);
    let category =
        classify_block_category(source_category, req.absolute_uri.as_ref(), resource_type);

    AdBlockMatchResult {
        blocked: true,
        category,
        host,
        rule_kind,
    }
}

fn evaluate_core<'a, S: RuleSetView>(
    store: &'a S,
    regex_cache: &RegexCache,
    req: &ParsedUrl<'_>,
    src: Option<&ParsedUrl<'_>>,
    resource_type: AdBlockResourceType,
    third_party_state: &mut i8,
) -> EvalEvalResult<&'a <S::Index as RuleIndexView>::Rule> {
    let suppress_generic_blocking = is_generic_blocking_suppressed(store, regex_cache, src);
    let mut matched_important_block = false;
    let mut matched_rule: Option<&<S::Index as RuleIndexView>::Rule> = None;

    if !store.important_blocks().is_empty() {
        matched_rule = find_first_matching_rule(
            store,
            regex_cache,
            store.important_blocks(),
            req,
            src,
            resource_type,
            third_party_state,
            |rule| !suppress_generic_blocking || !is_rule_generic(rule),
        );
        if matched_rule.is_some() {
            matched_important_block = true;
        }
    }

    if matched_rule.is_none() && !store.blocks().is_empty() {
        matched_rule = find_first_matching_rule(
            store,
            regex_cache,
            store.blocks(),
            req,
            src,
            resource_type,
            third_party_state,
            |rule| !suppress_generic_blocking || !is_rule_generic(rule),
        );
    }

    let Some(block_rule) = matched_rule else {
        return EvalEvalResult {
            blocked: false,
            matched_rule: None,
            matched_exception: false,
        };
    };

    if !store.exceptions().is_empty()
        && let Some(exc_rule) = find_first_matching_rule(
            store,
            regex_cache,
            store.exceptions(),
            req,
            src,
            resource_type,
            third_party_state,
            |rule| !matched_important_block || (rule.flags() & FLAG_IMPORTANT) != 0,
        )
    {
        return EvalEvalResult {
            blocked: false,
            matched_rule: Some(exc_rule),
            matched_exception: true,
        };
    }

    EvalEvalResult {
        blocked: true,
        matched_rule: Some(block_rule),
        matched_exception: false,
    }
}

fn is_generic_blocking_suppressed<S: RuleSetView>(
    store: &S,
    regex_cache: &RegexCache,
    src: Option<&ParsedUrl<'_>>,
) -> bool {
    let Some(src_uri) = src else {
        return false;
    };
    let index = store.generic_block_index();
    if index.is_empty() {
        return false;
    }
    let mut page_third_party = 0i8;
    find_first_matching_rule(
        store,
        regex_cache,
        index,
        src_uri,
        Some(src_uri),
        AdBlockResourceType::Document,
        &mut page_third_party,
        |_| true,
    )
    .is_some()
}

#[inline]
fn is_rule_generic<R: NetworkRuleView>(rule: &R) -> bool {
    match rule.domain_scope() {
        None => true,
        Some(scope) => !scope.has_included_domains() && !scope.has_excluded_domains(),
    }
}

#[allow(clippy::too_many_arguments)]
fn find_first_matching_rule<'a, S: RuleSetView>(
    store: &S,
    regex_cache: &RegexCache,
    index: &'a S::Index,
    req: &ParsedUrl<'_>,
    src: Option<&ParsedUrl<'_>>,
    resource_type: AdBlockResourceType,
    third_party_state: &mut i8,
    mut predicate: impl FnMut(&'a <S::Index as RuleIndexView>::Rule) -> bool,
) -> Option<&'a <S::Index as RuleIndexView>::Rule> {
    if index.is_empty() {
        return None;
    }

    // Phase 0: Host suffixes (full host -> TLD)
    if index.has_host_rules() {
        let matched = with_ascii_lower_host(req.host.as_ref(), |host_lower| {
            let mut start = 0usize;
            while start < host_lower.len() {
                let suffix = &host_lower[start..];
                for rule in index.lookup_host(suffix) {
                    if predicate(rule)
                        && rule_matches(
                            store,
                            regex_cache,
                            rule,
                            req,
                            src,
                            resource_type,
                            third_party_state,
                        )
                    {
                        return Some(rule);
                    }
                }
                let Some(dot) = suffix.find('.') else {
                    break;
                };
                start += dot + 1;
            }
            None
        });
        if matched.is_some() {
            return matched;
        }
    }

    // Phases 1 & 2: 4-byte and 3-byte literal index rolling scan over `absolute_uri`
    let has4 = index.has_indexed4();
    let has3 = index.has_indexed3();
    if has4 || has3 {
        let target_bytes = req.absolute_uri.as_bytes();
        let matched = REUSABLE_INDEX_KEYS.with(|cell| {
            if let Ok(borrow) = cell.try_borrow_mut() {
                let mut guard = SeenKeysGuard { set: borrow };
                scan_indexed_rules(
                    store,
                    regex_cache,
                    index,
                    target_bytes,
                    has4,
                    has3,
                    &mut guard.set,
                    req,
                    src,
                    resource_type,
                    third_party_state,
                    &mut predicate,
                )
            } else {
                let mut fallback_set = FxHashSet::default();
                scan_indexed_rules(
                    store,
                    regex_cache,
                    index,
                    target_bytes,
                    has4,
                    has3,
                    &mut fallback_set,
                    req,
                    src,
                    resource_type,
                    third_party_state,
                    &mut predicate,
                )
            }
        });
        if matched.is_some() {
            return matched;
        }
    }

    // Phase 3: Unindexed rules
    index.unindexed_rules().iter().find(|&rule| {
        predicate(rule)
            && rule_matches(
                store,
                regex_cache,
                rule,
                req,
                src,
                resource_type,
                third_party_state,
            )
    })
}

#[allow(clippy::too_many_arguments)]
fn scan_indexed_rules<'a, S: RuleSetView>(
    store: &S,
    regex_cache: &RegexCache,
    index: &'a S::Index,
    target_bytes: &[u8],
    has4: bool,
    has3: bool,
    seen_keys: &mut FxHashSet<u32>,
    req: &ParsedUrl<'_>,
    src: Option<&ParsedUrl<'_>>,
    resource_type: AdBlockResourceType,
    third_party_state: &mut i8,
    predicate: &mut impl FnMut(&'a <S::Index as RuleIndexView>::Rule) -> bool,
) -> Option<&'a <S::Index as RuleIndexView>::Rule> {
    if has4 {
        let mut rolling = 0u32;
        let mut ascii_run = 0usize;
        for &b in target_bytes {
            if b > 0x7F {
                rolling = 0;
                ascii_run = 0;
                continue;
            }
            rolling = (rolling << 8) | u32::from(to_lower_ascii_byte(b));
            if ascii_run < 4 {
                ascii_run += 1;
                if ascii_run < 4 {
                    continue;
                }
            }
            let bucket = index.lookup_indexed4(rolling);
            if !bucket.is_empty() && seen_keys.insert(rolling) {
                for rule in bucket {
                    if predicate(rule)
                        && rule_matches(
                            store,
                            regex_cache,
                            rule,
                            req,
                            src,
                            resource_type,
                            third_party_state,
                        )
                    {
                        return Some(rule);
                    }
                }
            }
        }
    }

    if has3 {
        let mut rolling = 0u32;
        let mut ascii_run = 0usize;
        for &b in target_bytes {
            if b > 0x7F {
                rolling = 0;
                ascii_run = 0;
                continue;
            }
            rolling = ((rolling << 8) | u32::from(to_lower_ascii_byte(b))) & 0x00FF_FFFF;
            if ascii_run < 3 {
                ascii_run += 1;
                if ascii_run < 3 {
                    continue;
                }
            }
            let bucket = index.lookup_indexed3(rolling);
            if !bucket.is_empty() && seen_keys.insert(rolling) {
                for rule in bucket {
                    if predicate(rule)
                        && rule_matches(
                            store,
                            regex_cache,
                            rule,
                            req,
                            src,
                            resource_type,
                            third_party_state,
                        )
                    {
                        return Some(rule);
                    }
                }
            }
        }
    }

    None
}

fn rule_matches<S: RuleSetView>(
    store: &S,
    regex_cache: &RegexCache,
    rule: &<S::Index as RuleIndexView>::Rule,
    req: &ParsedUrl<'_>,
    src: Option<&ParsedUrl<'_>>,
    resource_type: AdBlockResourceType,
    third_party_state: &mut i8,
) -> bool {
    let flags = rule.flags();
    let res_mask = resource_mask(resource_type);
    if (flags & FLAG_HAS_INCLUDED_TYPES) != 0 && (rule.included_types() & res_mask) == 0 {
        return false;
    }
    if (rule.excluded_types() & res_mask) != 0 {
        return false;
    }

    if (flags & (FLAG_THIRD_PARTY_ONLY | FLAG_FIRST_PARTY_ONLY)) != 0 {
        if *third_party_state < 0 {
            let third_party = match src {
                None => true,
                Some(s) => !are_same_site(req.host.as_ref(), s.host.as_ref()),
            };
            *third_party_state = i8::from(third_party);
        }
        let third_party = *third_party_state == 1;
        if (flags & FLAG_THIRD_PARTY_ONLY) != 0 && !third_party {
            return false;
        }
        if (flags & FLAG_FIRST_PARTY_ONLY) != 0 && third_party {
            return false;
        }
    }

    if let Some(scope) = rule.domain_scope() {
        if scope.has_included_domains() {
            let Some(s) = src else {
                return false;
            };
            if !scope.matches_included_domain(s.host.as_ref()) {
                return false;
            }
        }
        if let Some(s) = src
            && scope.has_excluded_domains()
            && scope.matches_excluded_domain(s.host.as_ref())
        {
            return false;
        }
        if scope.has_included_target_domains()
            && !scope.matches_included_target_domain(req.host.as_ref())
        {
            return false;
        }
        if scope.has_excluded_target_domains()
            && scope.matches_excluded_target_domain(req.host.as_ref())
        {
            return false;
        }
    }

    if let Some(slot) = rule.regex_slot() {
        return regex_cache.is_match(store, slot, req.absolute_uri.as_ref());
    }

    let match_case = (flags & FLAG_MATCH_CASE) != 0;
    if (flags & FLAG_HOST_ANCHORED) != 0 {
        if (flags & FLAG_HOST_MATCH_GUARANTEED_BY_INDEX) == 0 {
            let Some(index_host) = rule.index_host() else {
                return false;
            };
            if !host_matches(req.host.as_ref(), index_host) {
                return false;
            }
        }
        let Some(pattern) = rule.match_pattern() else {
            return true;
        };
        return glob_matches(pattern, req.path_and_query.as_ref(), match_case);
    }

    let Some(pattern) = rule.match_pattern() else {
        return true;
    };

    if (flags & FLAG_USE_HOST_AND_PATH_TARGET) != 0 {
        let (host_and_path, host_end) = req.host_and_path_parts();
        let hap = host_and_path.as_ref();
        if glob_matches(pattern, hap, match_case) {
            return true;
        }
        let hap_bytes = hap.as_bytes();
        for (idx, &b) in hap_bytes.iter().enumerate().take(host_end) {
            if b == b'.' && idx + 1 < host_end && glob_matches(pattern, &hap[idx + 1..], match_case)
            {
                return true;
            }
        }
        return false;
    }

    glob_matches(pattern, req.absolute_uri.as_ref(), match_case)
}

fn classify_block_category(
    source_category: FilterSourceCategory,
    absolute_uri: &str,
    resource_type: AdBlockResourceType,
) -> AdBlockCategory {
    match source_category {
        FilterSourceCategory::Privacy => {
            if resource_type == AdBlockResourceType::Ping || has_tracker_signal(absolute_uri) {
                AdBlockCategory::Tracker
            } else {
                AdBlockCategory::Privacy
            }
        }
        FilterSourceCategory::ScriptAbuse => AdBlockCategory::Script,
        FilterSourceCategory::Ad => AdBlockCategory::Ad,
        _ => {
            if has_ad_signal(absolute_uri) {
                return AdBlockCategory::Ad;
            }
            if resource_type == AdBlockResourceType::Ping || has_tracker_signal(absolute_uri) {
                return AdBlockCategory::Tracker;
            }
            if resource_type == AdBlockResourceType::Script {
                return AdBlockCategory::Script;
            }
            if source_category == FilterSourceCategory::Fallback {
                AdBlockCategory::Ad
            } else {
                AdBlockCategory::Network
            }
        }
    }
}

#[inline]
fn has_tracker_signal(uri: &str) -> bool {
    TRACKER_SIGNALS
        .iter()
        .any(|sig| crate::parser::contains_ignore_ascii_case(uri, sig))
}

#[inline]
fn has_ad_signal(uri: &str) -> bool {
    AD_SIGNALS
        .iter()
        .any(|sig| crate::parser::contains_ignore_ascii_case(uri, sig))
}

fn get_cosmetic_css_parsed<S: RuleSetView>(
    store: &S,
    regex_cache: &RegexCache,
    page: &ParsedUrl<'_>,
) -> String {
    let cosmetics = store.cosmetics();
    let mut disable_generic = false;
    let mut disable_specific = false;

    let hide_disable_index = cosmetics.hide_disable_index();
    if !hide_disable_index.is_empty() {
        let mut third_party_state = 0i8;
        find_first_matching_rule(
            store,
            regex_cache,
            hide_disable_index,
            page,
            Some(page),
            AdBlockResourceType::Document,
            &mut third_party_state,
            |matcher| {
                let flags =
                    ((matcher.flags() & HIDE_DISABLE_FLAGS_MASK) >> HIDE_DISABLE_FLAGS_SHIFT) as u8;
                if (flags & 1) != 0 {
                    disable_generic = true;
                }
                if (flags & 2) != 0 {
                    disable_specific = true;
                }
                // Stop scanning as soon as both flags are active.
                disable_generic && disable_specific
            },
        );
    }

    if disable_generic && disable_specific {
        return String::new();
    }

    compile_cosmetic_css(
        cosmetics,
        page.host.as_ref(),
        disable_generic,
        disable_specific,
    )
}

fn compile_cosmetic_css<C: CosmeticSetView>(
    cosmetics: &C,
    host: &str,
    disable_generic: bool,
    disable_specific: bool,
) -> String {
    let check_specific = !disable_specific && !host.is_empty() && cosmetics.has_domain_rules();
    let mut exceptions: FxHashSet<&str> = FxHashSet::default();

    if check_specific {
        with_ascii_lower_host(host, |host_lower| {
            let mut start = 0usize;
            while start < host_lower.len() {
                let suffix = &host_lower[start..];
                let (_, exc_rules) = cosmetics.lookup_domain(suffix);
                for exc in exc_rules {
                    if exc.matches_host(host) {
                        exceptions.insert(exc.selector());
                    }
                }
                let Some(dot) = suffix.find('.') else {
                    break;
                };
                start += dot + 1;
            }
        });
    }

    if !disable_generic {
        for exc in cosmetics.conditional_generic_exceptions() {
            if exc.matches_host(host) {
                exceptions.insert(exc.selector());
            }
        }
    }

    let mut dynamic_css = String::new();
    let mut seen_selectors: FxHashSet<&str> = FxHashSet::default();
    let mut batch: Vec<&str> = Vec::with_capacity(COSMETIC_SELECTOR_BATCH_SIZE);
    let mut count = 0usize;
    let mut stopped_by_cap = false;

    if check_specific {
        with_ascii_lower_host(host, |host_lower| {
            let mut start = 0usize;
            while start < host_lower.len() && !stopped_by_cap {
                let suffix = &host_lower[start..];
                let (hiding_rules, _) = cosmetics.lookup_domain(suffix);
                if !hiding_rules.is_empty() {
                    emit_hiding_rules(
                        hiding_rules,
                        host,
                        &exceptions,
                        &mut batch,
                        &mut dynamic_css,
                        &mut seen_selectors,
                        &mut count,
                        &mut stopped_by_cap,
                    );
                }
                let Some(dot) = suffix.find('.') else {
                    break;
                };
                start += dot + 1;
            }
        });
    }

    if !stopped_by_cap && !disable_generic && !cosmetics.conditional_generic_hiding().is_empty() {
        emit_hiding_rules(
            cosmetics.conditional_generic_hiding(),
            host,
            &exceptions,
            &mut batch,
            &mut dynamic_css,
            &mut seen_selectors,
            &mut count,
            &mut stopped_by_cap,
        );
    }

    flush_dynamic_cosmetic_batch(&mut batch, &mut dynamic_css);

    let precompiled = cosmetics.precompiled_generic_css();
    if disable_generic || precompiled.is_empty() {
        return dynamic_css;
    }

    let precompiled_count = cosmetics.precompiled_generic_selector_count();
    if dynamic_css.is_empty()
        && precompiled_count <= COSMETIC_MAXIMUM_SELECTORS_PER_PAGE
        && precompiled.len() <= COSMETIC_MAXIMUM_STYLE_BYTES
    {
        return precompiled.to_owned();
    }

    if count + precompiled_count <= COSMETIC_MAXIMUM_SELECTORS_PER_PAGE
        && dynamic_css.len() + precompiled.len() <= COSMETIC_MAXIMUM_STYLE_BYTES
    {
        dynamic_css.push_str(precompiled);
        return dynamic_css;
    }

    for idx in 0..cosmetics.precompiled_generic_chunks_len() {
        let (chunk_css, chunk_count) = cosmetics.precompiled_generic_chunk(idx);
        if count + chunk_count > COSMETIC_MAXIMUM_SELECTORS_PER_PAGE
            || dynamic_css.len() + chunk_css.len() > COSMETIC_MAXIMUM_STYLE_BYTES
        {
            break;
        }
        dynamic_css.push_str(chunk_css);
        count += chunk_count;
    }

    dynamic_css
}

fn flush_dynamic_cosmetic_batch(batch: &mut Vec<&str>, out: &mut String) {
    if batch.is_empty() {
        return;
    }
    let sep_bytes = batch.len() - 1;
    let raw_bytes: usize = batch.iter().map(|s| s.len()).sum();
    if out.len() + raw_bytes + sep_bytes + HIDE_DECLARATION_SUFFIX.len()
        > COSMETIC_MAXIMUM_STYLE_BYTES
    {
        batch.clear();
        return;
    }
    for (idx, selector) in batch.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        out.push_str(selector);
    }
    out.push_str(HIDE_DECLARATION_SUFFIX);
    batch.clear();
}

#[allow(clippy::too_many_arguments)]
fn emit_hiding_rules<'a, R: CosmeticRuleView>(
    rules: &'a [R],
    host: &str,
    exceptions: &FxHashSet<&str>,
    batch: &mut Vec<&'a str>,
    dynamic_css: &mut String,
    seen_selectors: &mut FxHashSet<&'a str>,
    count: &mut usize,
    stopped_by_cap: &mut bool,
) {
    for rule in rules {
        let selector = rule.selector();
        if !rule.matches_host(host)
            || exceptions.contains(selector)
            || !seen_selectors.insert(selector)
        {
            continue;
        }
        if *count >= COSMETIC_MAXIMUM_SELECTORS_PER_PAGE {
            *stopped_by_cap = true;
            return;
        }
        *count += 1;
        batch.push(selector);
        if batch.len() >= COSMETIC_SELECTOR_BATCH_SIZE {
            let prev_len = dynamic_css.len();
            flush_dynamic_cosmetic_batch(batch, dynamic_css);
            if dynamic_css.len() == prev_len {
                *stopped_by_cap = true;
                return;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Glob matching (ASCII byte fast-path + Unicode char fallback)
// ---------------------------------------------------------------------------

#[inline]
pub(crate) fn glob_matches(pattern: &str, text: &str, match_case: bool) -> bool {
    if pattern.is_ascii() && text.is_ascii() {
        glob_matches_ascii(pattern.as_bytes(), text.as_bytes(), match_case)
    } else {
        glob_matches_unicode(pattern, text, match_case)
    }
}

fn glob_matches_ascii(pattern: &[u8], text: &[u8], match_case: bool) -> bool {
    let mut p = 0usize;
    let mut t = 0usize;
    let mut star_idx: Option<usize> = None;
    let mut star_text_idx = 0usize;

    while t < text.len() {
        if p < pattern.len() && pattern[p] == b'*' {
            while p < pattern.len() && pattern[p] == b'*' {
                p += 1;
            }
            if p == pattern.len() {
                return true;
            }
            star_idx = Some(p - 1);
            star_text_idx = t;
            if let Some(done) = try_advance_star_literal_ascii(
                pattern,
                text,
                match_case,
                &mut p,
                &mut t,
                &mut star_text_idx,
            ) {
                return done;
            }
            continue;
        }

        if p < pattern.len() && pattern[p] == b'^' {
            if is_separator_byte(text[t]) {
                p += 1;
                t += 1;
                continue;
            }
        } else if p < pattern.len()
            && pattern[p] != b'|'
            && ascii_char_matches(pattern[p], text[t], match_case)
        {
            p += 1;
            t += 1;
            continue;
        }

        if let Some(s_idx) = star_idx {
            p = s_idx + 1;
            star_text_idx += 1;
            t = star_text_idx;
            if t < text.len()
                && let Some(done) = try_advance_star_literal_ascii(
                    pattern,
                    text,
                    match_case,
                    &mut p,
                    &mut t,
                    &mut star_text_idx,
                )
            {
                return done;
            }
            continue;
        }
        return false;
    }

    while p < pattern.len() && matches!(pattern[p], b'*' | b'^') {
        p += 1;
    }
    p == pattern.len()
}

fn try_advance_star_literal_ascii(
    pattern: &[u8],
    text: &[u8],
    match_case: bool,
    p: &mut usize,
    t: &mut usize,
    star_text_idx: &mut usize,
) -> Option<bool> {
    let lit_start = *p;
    let mut lit_end = lit_start;
    while lit_end < pattern.len() && !matches!(pattern[lit_end], b'*' | b'^' | b'|') {
        lit_end += 1;
    }
    let lit_len = lit_end - lit_start;
    if lit_len == 0 {
        return None;
    }
    let literal = &pattern[lit_start..lit_end];
    if lit_end == pattern.len() {
        let matched = text.len() - *t >= lit_len
            && ascii_slice_matches(&text[text.len() - lit_len..], literal, match_case);
        return Some(matched);
    }

    let found = find_ascii_subslice(&text[*t..], literal, match_case);
    let Some(rel_pos) = found else {
        return Some(false);
    };
    *star_text_idx = *t + rel_pos;
    *t = *star_text_idx + lit_len;
    *p = lit_end;
    None
}

#[inline]
fn ascii_char_matches(compiled_pat_byte: u8, text_byte: u8, match_case: bool) -> bool {
    if match_case {
        compiled_pat_byte == text_byte
    } else {
        compiled_pat_byte == to_lower_ascii_byte(text_byte)
    }
}

#[inline]
fn ascii_slice_matches(text: &[u8], literal: &[u8], match_case: bool) -> bool {
    if match_case {
        text == literal
    } else {
        text.eq_ignore_ascii_case(literal)
    }
}

#[inline]
fn find_ascii_subslice(haystack: &[u8], needle: &[u8], match_case: bool) -> Option<usize> {
    if needle.len() > haystack.len() {
        return None;
    }
    if match_case {
        haystack.windows(needle.len()).position(|w| w == needle)
    } else {
        let first = needle[0];
        let mut i = 0usize;
        let limit = haystack.len() - needle.len();
        while i <= limit {
            if to_lower_ascii_byte(haystack[i]) == first
                && haystack[i..i + needle.len()].eq_ignore_ascii_case(needle)
            {
                return Some(i);
            }
            i += 1;
        }
        None
    }
}

#[inline]
const fn is_separator_byte(b: u8) -> bool {
    !(b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'%'))
}

fn glob_matches_unicode(pattern: &str, text: &str, match_case: bool) -> bool {
    let pat_chars: Vec<char> = pattern.chars().collect();
    let txt_chars: Vec<char> = text.chars().collect();
    let mut p = 0usize;
    let mut t = 0usize;
    let mut star_idx: Option<usize> = None;
    let mut star_text_idx = 0usize;

    while t < txt_chars.len() {
        if p < pat_chars.len() && pat_chars[p] == '*' {
            while p < pat_chars.len() && pat_chars[p] == '*' {
                p += 1;
            }
            if p == pat_chars.len() {
                return true;
            }
            star_idx = Some(p - 1);
            star_text_idx = t;
            if let Some(done) = try_advance_star_literal_unicode(
                &pat_chars,
                &txt_chars,
                match_case,
                &mut p,
                &mut t,
                &mut star_text_idx,
            ) {
                return done;
            }
            continue;
        }

        if p < pat_chars.len() && pat_chars[p] == '^' {
            if is_separator_char(txt_chars[t]) {
                p += 1;
                t += 1;
                continue;
            }
        } else if p < pat_chars.len()
            && pat_chars[p] != '|'
            && unicode_char_matches(pat_chars[p], txt_chars[t], match_case)
        {
            p += 1;
            t += 1;
            continue;
        }

        if let Some(s_idx) = star_idx {
            p = s_idx + 1;
            star_text_idx += 1;
            t = star_text_idx;
            if t < txt_chars.len()
                && let Some(done) = try_advance_star_literal_unicode(
                    &pat_chars,
                    &txt_chars,
                    match_case,
                    &mut p,
                    &mut t,
                    &mut star_text_idx,
                )
            {
                return done;
            }
            continue;
        }
        return false;
    }

    while p < pat_chars.len() && matches!(pat_chars[p], '*' | '^') {
        p += 1;
    }
    p == pat_chars.len()
}

fn try_advance_star_literal_unicode(
    pattern: &[char],
    text: &[char],
    match_case: bool,
    p: &mut usize,
    t: &mut usize,
    star_text_idx: &mut usize,
) -> Option<bool> {
    let lit_start = *p;
    let mut lit_end = lit_start;
    while lit_end < pattern.len() && !matches!(pattern[lit_end], '*' | '^' | '|') {
        lit_end += 1;
    }
    let lit_len = lit_end - lit_start;
    if lit_len == 0 {
        return None;
    }
    let literal = &pattern[lit_start..lit_end];
    if lit_end == pattern.len() {
        let tail_start = text.len().checked_sub(lit_len)?;
        if tail_start < *t {
            return Some(false);
        }
        let matched = text[tail_start..]
            .iter()
            .zip(literal.iter())
            .all(|(&tc, &pc)| unicode_char_matches(pc, tc, match_case));
        return Some(matched);
    }

    if lit_len > text.len() - *t {
        return Some(false);
    }
    let found = text[*t..].windows(lit_len).position(|w| {
        w.iter()
            .zip(literal.iter())
            .all(|(&tc, &pc)| unicode_char_matches(pc, tc, match_case))
    });
    let Some(rel_pos) = found else {
        return Some(false);
    };
    *star_text_idx = *t + rel_pos;
    *t = *star_text_idx + lit_len;
    *p = lit_end;
    None
}

#[inline]
fn unicode_char_matches(compiled_pat_char: char, text_char: char, match_case: bool) -> bool {
    if match_case {
        compiled_pat_char == text_char
    } else if text_char.is_ascii() {
        compiled_pat_char == to_lower_ascii_byte(text_char as u8) as char
    } else {
        text_char
            .to_lowercase()
            .next()
            .is_some_and(|lc| lc == compiled_pat_char)
    }
}

#[inline]
fn is_separator_char(ch: char) -> bool {
    !ch.is_alphanumeric() && !matches!(ch, '_' | '-' | '.' | '%')
}
