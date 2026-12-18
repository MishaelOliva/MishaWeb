//! ABP/uBO filter line parser, `$badfilter` identity resolution, cosmetic/hide-disable rules,
//! and bounded regex literal extraction.

use std::collections::HashSet;

use crate::types::FilterSourceCategory;
use crate::url_slice::{HostNameKind, check_host_name};

pub const MAXIMUM_FILTER_LINE_CHARACTERS: usize = 64 * 1024;
pub const MAXIMUM_MATERIALIZED_RULES: usize = 400_000;
pub const MAXIMUM_COSMETIC_RULES: usize = 100_000;
pub const MAXIMUM_HIDE_DISABLE_RULES: usize = 20_000;
pub const MAXIMUM_REGEX_RULES: usize = 512;
pub const MAXIMUM_UNINDEXED_GENERIC_REGEX_BLOCK_RULES: usize = 64;
pub const MAXIMUM_UNINDEXED_GENERIC_REGEX_EXCEPTION_RULES: usize = 128;
pub const MAXIMUM_UNINDEXED_SOURCE_SCOPED_REGEX_BLOCK_RULES: usize = 256;
pub const MAXIMUM_UNINDEXED_SOURCE_SCOPED_REGEX_EXCEPTION_RULES: usize = 256;
pub const MAXIMUM_REGEX_PATTERN_CHARACTERS: usize = 2_048;
pub const MAXIMUM_UNINDEXED_RULES: usize = 4_000;
pub const MAXIMUM_INDEXED_RULES: usize = 100_000;

pub const FLAG_MATCH_CASE: u16 = 1 << 0;
pub const FLAG_HOST_ANCHORED: u16 = 1 << 1;
pub const FLAG_HOST_MATCH_GUARANTEED_BY_INDEX: u16 = 1 << 2;
pub const FLAG_USE_HOST_AND_PATH_TARGET: u16 = 1 << 3;
pub const FLAG_IS_FOUR_BYTE_INDEX: u16 = 1 << 4;
pub const FLAG_HAS_INDEX_KEY: u16 = 1 << 5;
pub const FLAG_HAS_INCLUDED_TYPES: u16 = 1 << 6;
pub const FLAG_EXCEPTION: u16 = 1 << 7;
pub const FLAG_IMPORTANT: u16 = 1 << 8;
pub const FLAG_THIRD_PARTY_ONLY: u16 = 1 << 9;
pub const FLAG_FIRST_PARTY_ONLY: u16 = 1 << 10;
pub const SOURCE_CATEGORY_SHIFT: u16 = 11;
pub const SOURCE_CATEGORY_MASK: u16 = 0x7 << SOURCE_CATEGORY_SHIFT;
pub const HIDE_DISABLE_FLAGS_SHIFT: u16 = 14;
pub const HIDE_DISABLE_FLAGS_MASK: u16 = 0x3 << HIDE_DISABLE_FLAGS_SHIFT;

pub const VALUELESS_OPTION_FLAGS: &[&str] = &[
    "important",
    "match-case",
    "~match-case",
    "third-party",
    "3p",
    "strict3p",
    "~third-party",
    "1p",
    "first-party",
    "strict1p",
    "~first-party",
    "all",
    "empty",
    "mp4",
    "generichide",
    "specifichide",
    "elemhide",
    "genericblock",
    "badfilter",
    "redirect",
    "redirect-rule",
    "priority",
];

const UNSUPPORTED_SELECTOR_PARTS: &[&str] = &[
    ":has-text(",
    ":-abp-",
    ":matches-css(",
    ":matches-css-before(",
    ":matches-css-after(",
    ":xpath(",
    ":upward(",
    ":remove(",
    ":style(",
    ":watch-attr(",
    ":matches-attr(",
    ":matches-property(",
    ":matches-path(",
    ":min-text-length(",
    ":remove-attr(",
    ":remove-class(",
    ":matches-media(",
    ":others(",
    ":contains(",
];

/// Parsed network filter rule prior to index insertion.
#[derive(Debug, Clone)]
pub struct ParsedNetworkRule {
    pub index_host: Option<String>,
    pub match_pattern: Option<String>,
    pub regex_pattern: Option<String>,
    pub included_domains: Vec<String>,
    pub excluded_domains: Vec<String>,
    pub included_target_domains: Vec<String>,
    pub excluded_target_domains: Vec<String>,
    pub included_types: u32,
    pub excluded_types: u32,
    pub index_key: u32,
    pub flags: u16,
}

impl ParsedNetworkRule {
    #[must_use]
    pub fn has_index_key(&self) -> bool {
        (self.flags & FLAG_HAS_INDEX_KEY) != 0
    }

    #[must_use]
    pub fn is_four_byte_index(&self) -> bool {
        (self.flags & FLAG_IS_FOUR_BYTE_INDEX) != 0
    }

    #[must_use]
    pub fn is_exception(&self) -> bool {
        (self.flags & FLAG_EXCEPTION) != 0
    }

    #[must_use]
    pub fn is_important(&self) -> bool {
        (self.flags & FLAG_IMPORTANT) != 0
    }

    #[must_use]
    pub fn is_regex(&self) -> bool {
        self.regex_pattern.is_some()
    }

    #[must_use]
    pub fn has_regex_index(&self) -> bool {
        self.is_regex() && self.has_index_key()
    }

    #[must_use]
    pub fn has_restrictive_source_domain_scope(&self) -> bool {
        !self.included_domains.is_empty()
    }

    #[must_use]
    pub fn is_match_case(&self) -> bool {
        (self.flags & FLAG_MATCH_CASE) != 0
    }

    pub fn set_hide_disable_flags(&mut self, value: u8) {
        self.flags = (self.flags & !HIDE_DISABLE_FLAGS_MASK)
            | ((u16::from(value) & 0x3) << HIDE_DISABLE_FLAGS_SHIFT);
    }
}

/// Parsed cosmetic hiding or exception rule (`##selector` or `#@#selector`).
#[derive(Debug, Clone)]
pub struct ParsedCosmeticRule {
    pub selector: String,
    pub exception: bool,
    pub included_domains: Vec<String>,
    pub excluded_domains: Vec<String>,
}

/// Parsed `@@...$elemhide`/`generichide`/`specifichide`/`genericblock` rule.
#[derive(Debug, Clone)]
pub struct ParsedHideDisableRule {
    pub matcher: ParsedNetworkRule,
    pub disable_generic_hiding: bool,
    pub disable_specific_hiding: bool,
    pub disable_generic_blocking: bool,
}

/// Finds the byte offset of the `$` option separator in a filter line, accounting for
/// `@@` prefix and `/regex/$options` patterns.
#[must_use]
pub fn find_option_index(line: &str) -> Option<usize> {
    let search_start = if line.starts_with("@@") { 2 } else { 0 };
    if search_start < line.len() && line.as_bytes()[search_start] == b'/' {
        if line.len() > search_start + 2 && line.ends_with('/') {
            return None;
        }
        if let Some(regex_opt_sep) = line.rfind("/$")
            && regex_opt_sep > search_start
        {
            return Some(regex_opt_sep + 1);
        }
        return line.rfind('$').filter(|&idx| idx >= search_start);
    }
    line[search_start..].find('$').map(|rel| search_start + rel)
}

/// Returns the raw pattern prefix before `$options` (trimmed).
#[must_use]
pub fn raw_pattern_prefix(line: &str) -> &str {
    match find_option_index(line) {
        Some(idx) => line[..idx].trim(),
        None => line.trim(),
    }
}

/// Computes the canonical, order-insensitive rule identity used for `$badfilter` matching,
/// matching `CompiledRuleSet.GetRuleIdentity`.
#[must_use]
pub fn get_rule_identity(line: &str) -> String {
    let Some(option_index) = find_option_index(line) else {
        return line.trim().to_owned();
    };
    let pattern = line[..option_index].trim();
    let mut options: Vec<String> = line[option_index + 1..]
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase)
        .collect();

    if options.is_empty() {
        return pattern.to_owned();
    }
    if options.len() == 1 {
        return format!("{pattern}|{}", options[0]);
    }
    options.sort();
    let mut out = String::with_capacity(pattern.len() + options.len() * 12 + 8);
    out.push_str(pattern);
    for option in &options {
        out.push('|');
        out.push_str(option);
    }
    out
}

/// Extracts the target rule string for a `$badfilter` rule by stripping `badfilter` from options,
/// matching `CompiledRuleSet.GetBadFilterTarget`.
#[must_use]
pub fn get_bad_filter_target(line: &str) -> Option<String> {
    if !contains_ignore_ascii_case(line, "badfilter") {
        return None;
    }
    let option_index = find_option_index(line)?;
    let options = &line[option_index + 1..];
    if !contains_bad_filter_option(options) {
        return None;
    }

    let mut target = String::with_capacity(line.len());
    target.push_str(&line[..option_index]);
    let mut wrote_option = false;
    for raw in options.split(',') {
        let option = raw.trim();
        if !option.is_empty() && !option.eq_ignore_ascii_case("badfilter") {
            target.push(if wrote_option { ',' } else { '$' });
            target.push_str(option);
            wrote_option = true;
        }
    }
    Some(target)
}

fn contains_bad_filter_option(options: &str) -> bool {
    options
        .split(',')
        .map(str::trim)
        .any(|opt| opt.eq_ignore_ascii_case("badfilter"))
}

/// Extracts the regex body if `input` is a `/pattern/` regex rule (with optional `@@` and `$options`).
#[must_use]
pub fn try_get_regex_pattern(input: &str) -> Option<&str> {
    let mut line = input.trim();
    if line.is_empty() {
        return None;
    }
    if let Some(rest) = line.strip_prefix("@@") {
        line = rest;
    }
    let pattern = match find_option_index(line) {
        Some(idx) => &line[..idx],
        None => line,
    };
    if pattern.len() <= 2 || !pattern.starts_with('/') || !pattern.ends_with('/') {
        return None;
    }
    Some(&pattern[1..pattern.len() - 1])
}

/// Returns `true` if `line` parses as a supported regex network filter rule.
#[must_use]
pub fn is_supported_regex_rule(line: &str) -> bool {
    parse_network_rule(line, FilterSourceCategory::Unknown)
        .is_some_and(|rule| rule.regex_pattern.is_some())
}

/// Splits a rule's option text on commas while keeping `$denyallow=` multi-value continuations intact.
#[must_use]
pub fn split_filter_options(option_text: &str) -> Vec<String> {
    let mut options = Vec::with_capacity(4);
    let tokens: Vec<&str> = option_text
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();

    let mut index = 0;
    while index < tokens.len() {
        let token = tokens[index];
        if !starts_with_ignore_ascii_case(token, "denyallow=") {
            options.push(token.to_owned());
            index += 1;
            continue;
        }
        let mut value = String::from(&token[10..]);
        let mut consumed = index;
        for (next_idx, &next_tok) in tokens.iter().enumerate().skip(index + 1) {
            if !is_deny_allow_value_continuation(next_tok) {
                break;
            }
            value.push('|');
            value.push_str(next_tok);
            consumed = next_idx;
        }
        options.push(format!("denyallow={value}"));
        index = consumed + 1;
    }
    options
}

/// Returns `true` when `token` is a recognized option flag, resource type, or `name=value` option.
#[must_use]
pub fn is_recognized_bare_option(token: &str) -> bool {
    if token.is_empty() {
        return false;
    }
    if token.contains('=') {
        return true;
    }
    if VALUELESS_OPTION_FLAGS
        .iter()
        .any(|&flag| flag.eq_ignore_ascii_case(token))
    {
        return true;
    }
    if is_supported_resource_type_name(token) {
        return true;
    }
    token
        .strip_prefix('~')
        .is_some_and(is_supported_resource_type_name)
}

fn is_deny_allow_value_continuation(token: &str) -> bool {
    !token.is_empty() && !is_recognized_bare_option(token)
}

fn is_supported_resource_type_name(name: &str) -> bool {
    let mut probe = 0u32;
    add_mapped_types(&name.to_ascii_lowercase(), &mut probe)
}

/// Parses a `@@...$elemhide|generichide|specifichide|genericblock` rule.
#[must_use]
pub fn parse_hide_disable_rule(line: &str) -> Option<ParsedHideDisableRule> {
    if !line.starts_with("@@") {
        return None;
    }
    let option_index = find_option_index(line)?;
    let options: Vec<&str> = line[option_index + 1..]
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();

    let disable_all_hiding = options
        .iter()
        .any(|opt| opt.eq_ignore_ascii_case("elemhide"));
    let disable_generic_hiding = disable_all_hiding
        || options
            .iter()
            .any(|opt| opt.eq_ignore_ascii_case("generichide"));
    let disable_specific_hiding = disable_all_hiding
        || options
            .iter()
            .any(|opt| opt.eq_ignore_ascii_case("specifichide"));
    let disable_generic_blocking = options
        .iter()
        .any(|opt| opt.eq_ignore_ascii_case("genericblock"));

    if !disable_generic_hiding && !disable_specific_hiding && !disable_generic_blocking {
        return None;
    }

    let remaining: Vec<&str> = options
        .into_iter()
        .filter(|opt| {
            !opt.eq_ignore_ascii_case("elemhide")
                && !opt.eq_ignore_ascii_case("generichide")
                && !opt.eq_ignore_ascii_case("specifichide")
                && !opt.eq_ignore_ascii_case("genericblock")
        })
        .collect();

    let mut normalized = String::from(&line[..option_index]);
    if !remaining.is_empty() {
        normalized.push('$');
        normalized.push_str(&remaining.join(","));
    }

    let matcher = parse_network_rule(&normalized, FilterSourceCategory::Unknown)?;
    Some(ParsedHideDisableRule {
        matcher,
        disable_generic_hiding,
        disable_specific_hiding,
        disable_generic_blocking,
    })
}

/// Parses a cosmetic rule (`##selector` or `#@#selector`), validating CSS safety.
#[must_use]
pub fn parse_cosmetic_rule(line: &str) -> Option<ParsedCosmeticRule> {
    let exception_index = line.find("#@#");
    let hide_index = line.find("##");
    let (exception, delimiter_index, delimiter_len) = if let Some(idx) = exception_index {
        (true, idx, 3usize)
    } else {
        let idx = hide_index?;
        (false, idx, 2usize)
    };

    let selector = line[delimiter_index + delimiter_len..].trim();
    if !is_safe_css_selector(selector) {
        return None;
    }

    let domain_text = line[..delimiter_index].trim();
    let (included_domains, excluded_domains) = if domain_text.is_empty() {
        (Vec::new(), Vec::new())
    } else {
        let mut inc = HashSet::new();
        let mut exc = HashSet::new();
        if !parse_domain_list(domain_text, ',', &mut inc, &mut exc) {
            return None;
        }
        (inc.into_iter().collect(), exc.into_iter().collect())
    };

    Some(ParsedCosmeticRule {
        selector: selector.to_owned(),
        exception,
        included_domains,
        excluded_domains,
    })
}

fn is_safe_css_selector(selector: &str) -> bool {
    let utf16_len = selector.encode_utf16().count();
    if utf16_len == 0
        || utf16_len > 2_048
        || selector.starts_with('^')
        || selector.starts_with(',')
        || selector.ends_with(',')
        || selector.contains('$')
        || starts_with_ignore_ascii_case(selector, "+js(")
        || selector.contains('{')
        || selector.contains('}')
        || selector.contains(';')
        || selector.contains('@')
        || selector.contains("/*")
        || selector.contains("*/")
        || contains_ignore_ascii_case(selector, "url(")
        || selector.chars().any(char::is_control)
    {
        return false;
    }
    if UNSUPPORTED_SELECTOR_PARTS
        .iter()
        .any(|part| contains_ignore_ascii_case(selector, part))
    {
        return false;
    }

    let mut paren_depth = 0i32;
    let mut bracket_depth = 0i32;
    let mut quote: Option<u8> = None;
    let bytes = selector.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() {
        let b = bytes[index];
        if let Some(q) = quote {
            if b == b'\\' {
                if index + 1 >= bytes.len() {
                    return false;
                }
                index += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
            index += 1;
            continue;
        }

        if b == b'\\' {
            if index + 1 >= bytes.len() {
                return false;
            }
            index += 2;
            continue;
        }
        match b {
            b'\'' | b'"' => quote = Some(b),
            b'(' => paren_depth += 1,
            b')' => {
                paren_depth -= 1;
                if paren_depth < 0 {
                    return false;
                }
            }
            b'[' => bracket_depth += 1,
            b']' => {
                bracket_depth -= 1;
                if bracket_depth < 0 {
                    return false;
                }
            }
            _ => {}
        }
        index += 1;
    }

    quote.is_none() && paren_depth == 0 && bracket_depth == 0
}

/// Parses a network filter line into a `ParsedNetworkRule`, rejecting cosmetic and
/// unsupported response-rewrite directives (`$redirect=`, `$redirect-rule=`, `$empty`,
/// `$mp4`, `$all`, `$priority=`).
#[must_use]
pub fn parse_network_rule(
    input: &str,
    source_category: FilterSourceCategory,
) -> Option<ParsedNetworkRule> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut line = trimmed;
    if line.starts_with('!')
        || line.starts_with('[')
        || line.contains("##")
        || line.contains("#@#")
        || line.contains("#?#")
        || line.contains("#$#")
        || line.contains("#%#")
    {
        return None;
    }

    let exception = if let Some(rest) = line.strip_prefix("@@") {
        line = rest;
        true
    } else {
        false
    };

    let option_index = find_option_index(line);
    let (pattern, option_text) = match option_index {
        Some(idx) => (&line[..idx], &line[idx + 1..]),
        None => (line, ""),
    };
    if pattern.is_empty() {
        return None;
    }

    let mut included_type_mask = 0u32;
    let mut excluded_type_mask = 0u32;
    let mut included_domains: HashSet<String> = HashSet::new();
    let mut excluded_domains: HashSet<String> = HashSet::new();
    let mut included_target_domains: HashSet<String> = HashSet::new();
    let mut excluded_target_domains: HashSet<String> = HashSet::new();
    let mut third_party_only = false;
    let mut first_party_only = false;
    let mut important = false;
    let mut match_case = false;

    for raw_option in split_filter_options(option_text) {
        let option = raw_option.to_lowercase();
        if matches!(
            option.as_str(),
            "badfilter" | "generichide" | "specifichide" | "elemhide" | "genericblock"
        ) {
            return None;
        }
        if matches!(
            option.as_str(),
            "third-party" | "3p" | "strict3p" | "~first-party"
        ) {
            third_party_only = true;
            continue;
        }
        if matches!(
            option.as_str(),
            "~third-party" | "1p" | "first-party" | "strict1p"
        ) {
            first_party_only = true;
            continue;
        }
        if option == "important" {
            important = true;
            continue;
        }
        if option == "match-case" {
            match_case = true;
            continue;
        }
        if option == "~match-case" {
            continue;
        }
        if option.starts_with("domain=") {
            if !parse_domain_list(
                &raw_option[7..],
                '|',
                &mut included_domains,
                &mut excluded_domains,
            ) {
                return None;
            }
            continue;
        }
        if option.starts_with("from=") {
            if !parse_domain_list(
                &raw_option[5..],
                '|',
                &mut included_domains,
                &mut excluded_domains,
            ) {
                return None;
            }
            continue;
        }
        if option.starts_with("to=") {
            if !parse_domain_list(
                &raw_option[3..],
                '|',
                &mut included_target_domains,
                &mut excluded_target_domains,
            ) {
                return None;
            }
            continue;
        }
        if option.starts_with("denyallow=") {
            let mut deny_included = HashSet::new();
            let mut deny_excluded = HashSet::new();
            let filtered: Vec<&str> = raw_option[10..]
                .split('|')
                .map(str::trim)
                .filter(|entry| !entry.is_empty() && !entry.contains('/'))
                .collect();
            let joined = filtered.join("|");
            if !parse_domain_list(&joined, '|', &mut deny_included, &mut deny_excluded) {
                return None;
            }
            for domain in deny_included {
                excluded_target_domains.insert(domain);
            }
            continue;
        }
        if option.starts_with("redirect-rule=")
            || option.starts_with("redirect=")
            || option.starts_with("priority=")
            || matches!(option.as_str(), "empty" | "mp4" | "all")
        {
            return None;
        }

        if let Some(name) = option.strip_prefix('~') {
            if !add_mapped_types(name, &mut excluded_type_mask) {
                return None;
            }
        } else if !add_mapped_types(&option, &mut included_type_mask) {
            return None;
        }
    }

    let mut flags = ((source_category as u16) & 0x7) << SOURCE_CATEGORY_SHIFT;
    if match_case {
        flags |= FLAG_MATCH_CASE;
    }
    if exception {
        flags |= FLAG_EXCEPTION;
    }
    if important {
        flags |= FLAG_IMPORTANT;
    }
    if third_party_only {
        flags |= FLAG_THIRD_PARTY_ONLY;
    }
    if first_party_only {
        flags |= FLAG_FIRST_PARTY_ONLY;
    }
    if included_type_mask != 0 {
        flags |= FLAG_HAS_INCLUDED_TYPES;
    }

    let (index_host, pattern_host_end) = extract_host(pattern)
        .map(|(h, end)| (Some(h), end))
        .unwrap_or((None, 0));
    if index_host.is_some() {
        flags |= FLAG_HOST_ANCHORED;
    }

    let included_domains_vec: Vec<String> = included_domains.into_iter().collect();
    let excluded_domains_vec: Vec<String> = excluded_domains.into_iter().collect();
    let included_target_domains_vec: Vec<String> = included_target_domains.into_iter().collect();
    let excluded_target_domains_vec: Vec<String> = excluded_target_domains.into_iter().collect();

    if pattern.len() > 2 && pattern.starts_with('/') && pattern.ends_with('/') {
        let regex_pattern = &pattern[1..pattern.len() - 1];
        let mut index_key = 0u32;
        if let Some(literal) = try_extract_mandatory_regex_literal(regex_pattern) {
            let lit_bytes = literal.as_bytes();
            flags |= FLAG_HAS_INDEX_KEY;
            if lit_bytes.len() >= 4 {
                let best_offset = select_best_four_char_offset(lit_bytes);
                index_key = pack_index_key4(lit_bytes, best_offset);
                flags |= FLAG_IS_FOUR_BYTE_INDEX;
            } else {
                index_key = pack_index_key3(lit_bytes, 0);
            }
        }

        // Validate regex syntax and `regex-automata` buildability immediately.
        compile_bounded_regex(regex_pattern, match_case)?;

        return Some(ParsedNetworkRule {
            index_host,
            match_pattern: None,
            regex_pattern: Some(regex_pattern.to_owned()),
            included_domains: included_domains_vec,
            excluded_domains: excluded_domains_vec,
            included_target_domains: included_target_domains_vec,
            excluded_target_domains: excluded_target_domains_vec,
            included_types: included_type_mask,
            excluded_types: excluded_type_mask,
            index_key,
            flags,
        });
    }

    let mut index_key = 0u32;
    if let Some((key, is_four_byte)) = extract_index_key(pattern) {
        index_key = key;
        flags |= FLAG_HAS_INDEX_KEY;
        if is_four_byte {
            flags |= FLAG_IS_FOUR_BYTE_INDEX;
        }
    }

    let mut normalized_pattern = pattern;
    let host_anchored = normalized_pattern.starts_with("||");
    if host_anchored {
        normalized_pattern = &normalized_pattern[2..];
    }

    let match_pattern = if index_host.is_some() {
        let host_span_end = pattern_host_end
            .saturating_sub(2)
            .min(normalized_pattern.len());
        let remainder = &normalized_pattern[host_span_end..];
        if remainder.is_empty() || remainder == "^" {
            None
        } else {
            let (body, end_anchored) = if let Some(stripped) = remainder.strip_suffix('|') {
                (stripped, true)
            } else {
                (remainder, false)
            };
            let compiled = if end_anchored {
                body.to_owned()
            } else {
                format!("{body}*")
            };
            Some(if match_case {
                compiled
            } else {
                compiled.to_lowercase()
            })
        }
    } else {
        if host_anchored {
            flags |= FLAG_USE_HOST_AND_PATH_TARGET;
        }
        let start_anchored = host_anchored || normalized_pattern.starts_with('|');
        if let Some(stripped) = normalized_pattern.strip_prefix('|') {
            normalized_pattern = stripped;
        }
        let (body, end_anchored) = if let Some(stripped) = normalized_pattern.strip_suffix('|') {
            (stripped, true)
        } else {
            (normalized_pattern, false)
        };
        let mut compiled = String::with_capacity(body.len() + 2);
        if !start_anchored {
            compiled.push('*');
        }
        compiled.push_str(body);
        if !end_anchored {
            compiled.push('*');
        }
        Some(if match_case {
            compiled
        } else {
            compiled.to_lowercase()
        })
    };

    Some(ParsedNetworkRule {
        index_host,
        match_pattern,
        regex_pattern: None,
        included_domains: included_domains_vec,
        excluded_domains: excluded_domains_vec,
        included_target_domains: included_target_domains_vec,
        excluded_target_domains: excluded_target_domains_vec,
        included_types: included_type_mask,
        excluded_types: excluded_type_mask,
        index_key,
        flags,
    })
}

/// Compiles a bounded `regex-automata` meta regex matching `match_case` semantics.
pub(crate) fn compile_bounded_regex(
    pattern: &str,
    match_case: bool,
) -> Option<regex_automata::meta::Regex> {
    regex_automata::meta::Builder::new()
        .configure(
            regex_automata::meta::Config::new()
                .match_kind(regex_automata::MatchKind::LeftmostFirst)
                .nfa_size_limit(Some(4 * 1024 * 1024))
                .dfa_size_limit(Some(4 * 1024 * 1024)),
        )
        .syntax(regex_automata::util::syntax::Config::new().case_insensitive(!match_case))
        .build(pattern)
        .ok()
}

fn add_mapped_types(option: &str, output: &mut u32) -> bool {
    use misha_policy::AdBlockResourceType as R;
    match option {
        "document" | "doc" | "popup" | "popunder" | "main_frame" => {
            *output |= resource_mask(R::Document);
            true
        }
        "subdocument" | "sub_frame" | "frame" => {
            *output |= resource_mask(R::SubDocument);
            true
        }
        "script" => {
            *output |= resource_mask(R::Script);
            true
        }
        "image" | "image-set" => {
            *output |= resource_mask(R::Image);
            true
        }
        "stylesheet" | "css" => {
            *output |= resource_mask(R::Stylesheet);
            true
        }
        "media" | "texttrack" => {
            *output |= resource_mask(R::Media);
            true
        }
        "eventsource" => {
            *output |= resource_mask(R::XmlHttpRequest);
            true
        }
        "font" => {
            *output |= resource_mask(R::Font);
            true
        }
        "xmlhttprequest" | "xhr" => {
            *output |= resource_mask(R::XmlHttpRequest) | resource_mask(R::Fetch);
            true
        }
        "fetch" => {
            *output |= resource_mask(R::Fetch);
            true
        }
        "websocket" => {
            *output |= resource_mask(R::WebSocket);
            true
        }
        "ping" | "beacon" => {
            *output |= resource_mask(R::Ping);
            true
        }
        "object" | "object-subrequest" | "other" => {
            *output |= resource_mask(R::Other);
            true
        }
        _ => false,
    }
}

#[inline]
pub const fn resource_mask(resource_type: misha_policy::AdBlockResourceType) -> u32 {
    1u32 << (resource_type as u32)
}

fn parse_domain_list(
    input: &str,
    separator: char,
    included: &mut HashSet<String>,
    excluded: &mut HashSet<String>,
) -> bool {
    for raw_domain in input
        .split(separator)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let (is_excluded, domain_slice) = if let Some(rest) = raw_domain.strip_prefix('~') {
            (true, rest)
        } else {
            (false, raw_domain)
        };
        let domain = domain_slice.trim_matches('.');
        if domain == "*" {
            continue;
        }
        if domain.is_empty()
            || domain.contains('*')
            || (check_host_name(domain) == HostNameKind::Unknown
                && !domain.eq_ignore_ascii_case("localhost"))
        {
            return false;
        }
        let lower = domain.to_lowercase();
        if is_excluded {
            excluded.insert(lower);
        } else {
            included.insert(lower);
        }
    }
    true
}

/// Extracts `(normalized_lowercase_host, pattern_host_end)` for a `||host` anchor rule.
pub fn extract_host(pattern: &str) -> Option<(String, usize)> {
    if !pattern.starts_with("||") {
        return None;
    }
    let rel_end = pattern[2..].find(['/', '^', '*', '|', '?', '$'])?;
    let end = 2 + rel_end;
    if !matches!(pattern.as_bytes()[end], b'/' | b'^' | b'|') {
        return None;
    }
    let raw_host = &pattern[2..end];
    if raw_host.ends_with('.') {
        return None;
    }
    let host = raw_host.trim_matches('.');
    if host.is_empty() {
        return None;
    }
    let kind = check_host_name(host);
    if !matches!(kind, HostNameKind::Dns | HostNameKind::Basic) {
        return None;
    }
    Some((host.to_lowercase(), end))
}

#[inline]
const fn is_index_literal_byte(b: u8) -> bool {
    matches!(
        b,
        b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' | b'%' | b'.' | b'-'
    )
}

#[inline]
const fn is_index_literal_char(ch: char) -> bool {
    ch.is_ascii() && is_index_literal_byte(ch as u8)
}

#[inline]
pub const fn to_lower_ascii_byte(b: u8) -> u8 {
    if b.is_ascii_uppercase() { b + 32 } else { b }
}

#[inline]
pub const fn pack_index_key4(bytes: &[u8], offset: usize) -> u32 {
    ((to_lower_ascii_byte(bytes[offset]) as u32) << 24)
        | ((to_lower_ascii_byte(bytes[offset + 1]) as u32) << 16)
        | ((to_lower_ascii_byte(bytes[offset + 2]) as u32) << 8)
        | (to_lower_ascii_byte(bytes[offset + 3]) as u32)
}

#[inline]
pub const fn pack_index_key3(bytes: &[u8], offset: usize) -> u32 {
    ((to_lower_ascii_byte(bytes[offset]) as u32) << 16)
        | ((to_lower_ascii_byte(bytes[offset + 1]) as u32) << 8)
        | (to_lower_ascii_byte(bytes[offset + 2]) as u32)
}

fn extract_index_key(pattern: &str) -> Option<(u32, bool)> {
    let bytes = pattern.as_bytes();
    let scheme_prefix_len = if starts_with_ignore_ascii_case(pattern, "https://") {
        5usize
    } else if starts_with_ignore_ascii_case(pattern, "http://") {
        4usize
    } else {
        0usize
    };

    let mut longest_start: Option<usize> = None;
    let mut longest_len = 0usize;
    let mut best_three_start: Option<usize> = None;
    let mut best_four_start: Option<usize> = None;
    let mut best_four_score = i32::MIN;

    let mut index = 0usize;
    while index < bytes.len() {
        if !is_index_literal_byte(bytes[index]) {
            index += 1;
            continue;
        }
        let start = index;
        index += 1;
        while index < bytes.len() && is_index_literal_byte(bytes[index]) {
            index += 1;
        }
        if start == 0 && scheme_prefix_len > 0 && index - start == scheme_prefix_len {
            continue;
        }
        let length = index - start;
        if length >= 4 {
            let run = &bytes[start..index];
            let offset = select_best_four_char_offset(run);
            let score = (length as i32 * 16) + score_four_char_token(&run[offset..offset + 4]);
            if score > best_four_score {
                best_four_score = score;
                best_four_start = Some(start + offset);
            }
        }
        if length >= 3 && length > longest_len {
            longest_start = Some(start);
            longest_len = length;
            best_three_start = Some(start);
        }
    }

    if let Some(pos) = best_four_start {
        return Some((pack_index_key4(bytes, pos), true));
    }
    if best_three_start.is_none() && scheme_prefix_len >= 4 {
        return Some((pack_index_key4(bytes, 0), true));
    }
    if best_three_start.is_none() && scheme_prefix_len >= 3 {
        return Some((pack_index_key3(bytes, 0), false));
    }
    if longest_start.is_some()
        && let Some(pos) = best_three_start
    {
        return Some((pack_index_key3(bytes, pos), false));
    }
    None
}

fn select_best_four_char_offset(literal: &[u8]) -> usize {
    if literal.len() <= 4 {
        return 0;
    }
    let mut best_offset = 0usize;
    let mut best_score = i32::MIN;
    for offset in 0..=literal.len() - 4 {
        let score = score_four_char_token(&literal[offset..offset + 4]);
        if score > best_score {
            best_score = score;
            best_offset = offset;
        }
    }
    best_offset
}

fn score_four_char_token(window: &[u8]) -> i32 {
    let mut alpha_num_count = 0i32;
    for &b in window {
        if b.is_ascii_alphanumeric() {
            alpha_num_count += 1;
        }
    }
    let mut score = alpha_num_count * 4;
    let lower = [
        to_lower_ascii_byte(window[0]),
        to_lower_ascii_byte(window[1]),
        to_lower_ascii_byte(window[2]),
        to_lower_ascii_byte(window[3]),
    ];
    if matches!(
        &lower,
        b"www."
            | b".com"
            | b".net"
            | b".org"
            | b"http"
            | b"html"
            | b"ttps"
            | b".php"
            | b"cdn."
            | b"ads."
    ) {
        score -= 100;
    }
    score
}

/// Extracts the longest mandatory ASCII literal (>= 3 chars) from a regex pattern body,
/// matching `FilterRule.TryExtractMandatoryRegexLiteral`.
#[must_use]
pub fn try_extract_mandatory_regex_literal(pattern: &str) -> Option<String> {
    let chars: Vec<char> = pattern.chars().collect();
    let mut current = String::new();
    let mut best = String::new();
    let mut group_depth = 0usize;
    let mut in_char_class = false;
    let mut last_top_level_atom_was_literal = false;
    let mut last_token_was_quantifier = false;

    let commit_current = |cur: &str, best_str: &mut String| {
        if cur.len() > best_str.len() {
            best_str.clear();
            best_str.push_str(cur);
        }
    };
    let break_current =
        |cur: &mut String, best_str: &mut String, last_lit: &mut bool, last_quant: &mut bool| {
            commit_current(cur, best_str);
            cur.clear();
            *last_lit = false;
            *last_quant = false;
        };

    let mut index = 0usize;
    while index < chars.len() {
        let value = chars[index];
        if in_char_class {
            if value == '\\' && index + 1 < chars.len() {
                index += 2;
            } else {
                if value == ']' {
                    in_char_class = false;
                }
                index += 1;
            }
            continue;
        }

        if value == '[' {
            if group_depth == 0 {
                break_current(
                    &mut current,
                    &mut best,
                    &mut last_top_level_atom_was_literal,
                    &mut last_token_was_quantifier,
                );
            }
            in_char_class = true;
            index += 1;
            continue;
        }
        if value == '(' {
            if group_depth == 0 {
                break_current(
                    &mut current,
                    &mut best,
                    &mut last_top_level_atom_was_literal,
                    &mut last_token_was_quantifier,
                );
            }
            group_depth += 1;
            index += 1;
            continue;
        }
        if value == ')' {
            group_depth = group_depth.saturating_sub(1);
            if group_depth == 0 {
                break_current(
                    &mut current,
                    &mut best,
                    &mut last_top_level_atom_was_literal,
                    &mut last_token_was_quantifier,
                );
            }
            index += 1;
            continue;
        }
        if group_depth > 0 {
            if value == '\\' && index + 1 < chars.len() {
                index += 2;
            } else {
                index += 1;
            }
            continue;
        }
        if value == '|' {
            return None;
        }

        if value == '\\' {
            if index + 1 >= chars.len() {
                return None;
            }
            let escape_type = chars[index + 1];
            if escape_type.is_ascii_digit() || matches!(escape_type, 'c' | 'p' | 'P' | 'k') {
                return None;
            }
            if matches!(
                escape_type,
                'd' | 'D'
                    | 's'
                    | 'S'
                    | 'w'
                    | 'W'
                    | 'b'
                    | 'B'
                    | 'A'
                    | 'Z'
                    | 'z'
                    | 'G'
                    | 'a'
                    | 'e'
                    | 'f'
                    | 'n'
                    | 'r'
                    | 't'
                    | 'v'
            ) {
                index += 2;
                break_current(
                    &mut current,
                    &mut best,
                    &mut last_top_level_atom_was_literal,
                    &mut last_token_was_quantifier,
                );
                continue;
            }
            let Some(escaped) = try_read_regex_literal_escape(&chars, &mut index) else {
                index += 1;
                break_current(
                    &mut current,
                    &mut best,
                    &mut last_top_level_atom_was_literal,
                    &mut last_token_was_quantifier,
                );
                continue;
            };
            if !is_index_literal_char(escaped) {
                index += 1;
                break_current(
                    &mut current,
                    &mut best,
                    &mut last_top_level_atom_was_literal,
                    &mut last_token_was_quantifier,
                );
                continue;
            }
            current.push(escaped);
            last_top_level_atom_was_literal = true;
            last_token_was_quantifier = false;
            index += 1;
            continue;
        }

        if matches!(value, '?' | '*') {
            if value == '?' && last_token_was_quantifier {
                last_token_was_quantifier = false;
                last_top_level_atom_was_literal = false;
                index += 1;
                continue;
            }
            if last_top_level_atom_was_literal && !current.is_empty() {
                current.pop();
            }
            break_current(
                &mut current,
                &mut best,
                &mut last_top_level_atom_was_literal,
                &mut last_token_was_quantifier,
            );
            last_token_was_quantifier = true;
            index += 1;
            continue;
        }
        if value == '+' {
            break_current(
                &mut current,
                &mut best,
                &mut last_top_level_atom_was_literal,
                &mut last_token_was_quantifier,
            );
            last_token_was_quantifier = true;
            index += 1;
            continue;
        }
        if value == '{' {
            let Some(rel_close) = chars[index + 1..].iter().position(|&c| c == '}') else {
                break_current(
                    &mut current,
                    &mut best,
                    &mut last_top_level_atom_was_literal,
                    &mut last_token_was_quantifier,
                );
                index += 1;
                continue;
            };
            let closing_brace = index + 1 + rel_close;
            let quant_slice = &chars[index + 1..closing_brace];
            let min_slice = match quant_slice.iter().position(|&c| c == ',') {
                Some(comma) => &quant_slice[..comma],
                None => quant_slice,
            };
            let min_str: String = min_slice.iter().collect();
            let Ok(minimum) = min_str.parse::<u32>() else {
                break_current(
                    &mut current,
                    &mut best,
                    &mut last_top_level_atom_was_literal,
                    &mut last_token_was_quantifier,
                );
                index = closing_brace + 1;
                continue;
            };
            if minimum == 0 && last_top_level_atom_was_literal && !current.is_empty() {
                current.pop();
            }
            break_current(
                &mut current,
                &mut best,
                &mut last_top_level_atom_was_literal,
                &mut last_token_was_quantifier,
            );
            last_token_was_quantifier = true;
            index = closing_brace + 1;
            continue;
        }

        if !is_index_literal_char(value) || value == '.' {
            break_current(
                &mut current,
                &mut best,
                &mut last_top_level_atom_was_literal,
                &mut last_token_was_quantifier,
            );
            index += 1;
            continue;
        }

        current.push(value);
        last_top_level_atom_was_literal = true;
        last_token_was_quantifier = false;
        index += 1;
    }

    commit_current(&current, &mut best);
    if best.len() < 3 { None } else { Some(best) }
}

fn try_read_regex_literal_escape(chars: &[char], index: &mut usize) -> Option<char> {
    *index += 1;
    if *index >= chars.len() {
        return None;
    }
    let escaped = chars[*index];
    if escaped == 'x' && *index + 2 < chars.len() {
        let hex: String = chars[*index + 1..*index + 3].iter().collect();
        if let Ok(byte) = u8::from_str_radix(&hex, 16) {
            *index += 2;
            return Some(byte as char);
        }
    }
    if escaped == 'u' && *index + 4 < chars.len() {
        let hex: String = chars[*index + 1..*index + 5].iter().collect();
        if let Ok(code) = u32::from_str_radix(&hex, 16)
            && let Some(ch) = char::from_u32(code)
        {
            *index += 4;
            return Some(ch);
        }
    }
    if escaped.is_alphanumeric() {
        return None;
    }
    Some(escaped)
}

#[inline]
pub(crate) fn starts_with_ignore_ascii_case(haystack: &str, needle: &str) -> bool {
    haystack.len() >= needle.len() && haystack[..needle.len()].eq_ignore_ascii_case(needle)
}

#[inline]
pub(crate) fn contains_ignore_ascii_case(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.len() > h.len() {
        return false;
    }
    h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n))
}
