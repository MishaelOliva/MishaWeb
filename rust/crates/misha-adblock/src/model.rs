//! Serializable `rkyv` data structures, deterministic hash tables, and unified store traits.

use rustc_hash::FxHashMap;

use crate::parser::{
    FLAG_HOST_MATCH_GUARANTEED_BY_INDEX, MAXIMUM_INDEXED_RULES, MAXIMUM_UNINDEXED_RULES,
    ParsedCosmeticRule, ParsedNetworkRule,
};
use crate::types::AdBlockCompileDiagnostics;
use crate::url_slice::host_matches;

/// Deterministic 64-bit FNV-1a hash for lowercase ASCII/UTF-8 host keys in open-addressed tables.
#[inline]
pub(crate) fn deterministic_hash_bytes(bytes: &[u8]) -> u64 {
    let mut state = 14_695_981_039_346_656_037u64;
    for &b in bytes {
        state ^= u64::from(b);
        state = state.wrapping_mul(1_099_511_628_211);
    }
    state
}

#[inline]
pub(crate) const fn deterministic_hash_u32(key: u32) -> usize {
    (key.wrapping_mul(0x9E37_79B9) ^ (key >> 16)) as usize
}

/// Archived/owned domain scope for a compiled network rule.
#[derive(Debug, Clone, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct DomainScopeData {
    pub included_domains: Vec<String>,
    pub excluded_domains: Vec<String>,
    pub included_target_domains: Vec<String>,
    pub excluded_target_domains: Vec<String>,
}

/// Archived/owned compiled network filter rule.
#[derive(Debug, Clone, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct CompiledRuleData {
    pub index_host: Option<String>,
    pub match_pattern: Option<String>,
    pub regex_slot: Option<u32>,
    pub scope: Option<DomainScopeData>,
    pub included_types: u32,
    pub excluded_types: u32,
    pub flags: u16,
}

/// Slot in an open-addressed host hash table. `rule_len == 0` marks an empty slot.
#[derive(Debug, Clone, Copy, Default, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct HostBucketSlot {
    pub hash: u64,
    pub key_start: u32,
    pub key_len: u32,
    pub rule_start: u32,
    pub rule_len: u32,
}

/// Deterministic zero-copy open-addressed hash table mapping lowercase host strings to rule slices.
#[derive(Debug, Clone, Default, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct HostHashTable {
    pub slots: Vec<HostBucketSlot>,
    pub key_bytes: Vec<u8>,
}

/// Slot in an open-addressed `u32` (3-byte or 4-byte literal key) hash table.
#[derive(Debug, Clone, Copy, Default, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct U32BucketSlot {
    pub key: u32,
    pub rule_start: u32,
    pub rule_len: u32,
}

/// Deterministic zero-copy open-addressed hash table mapping `u32` literal keys to rule slices.
#[derive(Debug, Clone, Default, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct U32HashTable {
    pub slots: Vec<U32BucketSlot>,
}

/// Compiled network rule index (host-anchored, 4-byte indexed, 3-byte indexed, unindexed).
#[derive(Debug, Clone, Default, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct RuleIndexData {
    pub host_table: HostHashTable,
    pub indexed4_table: U32HashTable,
    pub indexed3_table: U32HashTable,
    pub unindexed_start: u32,
    pub unindexed_len: u32,
    pub rules: Vec<CompiledRuleData>,
    pub is_empty: bool,
}

/// Compiled cosmetic rule entry.
#[derive(Debug, Clone, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct CosmeticRuleData {
    pub selector: String,
    pub excluded_domains: Vec<String>,
}

/// Precompiled batch of unconditional generic cosmetic CSS selectors.
#[derive(Debug, Clone, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct GenericCssChunk {
    pub css: String,
    pub selector_count: u32,
}

/// Slot in the cosmetic domain open-addressed hash table.
#[derive(Debug, Clone, Copy, Default, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct CosmeticDomainSlot {
    pub hash: u64,
    pub key_start: u32,
    pub key_len: u32,
    pub hiding_start: u32,
    pub hiding_len: u32,
    pub exception_start: u32,
    pub exception_len: u32,
}

/// Deterministic zero-copy open-addressed hash table for domain-scoped cosmetic rules.
#[derive(Debug, Clone, Default, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct CosmeticDomainTable {
    pub slots: Vec<CosmeticDomainSlot>,
    pub key_bytes: Vec<u8>,
    pub hiding_rules: Vec<CosmeticRuleData>,
    pub exception_rules: Vec<CosmeticRuleData>,
}

/// Compiled cosmetic filter set (domain-scoped, conditional generic, precompiled generic, hide-disable).
#[derive(Debug, Clone, Default, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct CosmeticRuleSetData {
    pub domain_table: CosmeticDomainTable,
    pub conditional_generic_hiding: Vec<CosmeticRuleData>,
    pub conditional_generic_exceptions: Vec<CosmeticRuleData>,
    pub hide_disable_index: RuleIndexData,
    pub precompiled_generic_chunks: Vec<GenericCssChunk>,
    pub precompiled_generic_css: String,
    pub precompiled_generic_selector_count: u32,
}

/// Validated regex rule metadata stored in the snapshot (compiled lazily on first candidate hit).
#[derive(Debug, Clone, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct RegexPatternEntry {
    pub pattern: String,
    pub match_case: bool,
}

/// Complete compiled rule set payload persisted inside `compiled-rules-v2.rkyv`.
#[derive(Debug, Clone, Default, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct CompiledRuleSetData {
    pub diagnostics: AdBlockCompileDiagnostics,
    pub blocks: RuleIndexData,
    pub important_blocks: RuleIndexData,
    pub exceptions: RuleIndexData,
    pub generic_block_index: RuleIndexData,
    pub cosmetics: CosmeticRuleSetData,
    pub regex_patterns: Vec<RegexPatternEntry>,
}

/// Mutable builder for `RuleIndexData` during compilation.
#[derive(Default)]
pub(crate) struct RuleIndexBuilder {
    host_rules: FxHashMap<String, Vec<CompiledRuleData>>,
    indexed4_rules: FxHashMap<u32, Vec<CompiledRuleData>>,
    indexed3_rules: FxHashMap<u32, Vec<CompiledRuleData>>,
    unindexed_rules: Vec<CompiledRuleData>,
    indexed_rule_count: usize,
    is_empty: bool,
}

impl RuleIndexBuilder {
    pub fn new() -> Self {
        Self {
            host_rules: FxHashMap::default(),
            indexed4_rules: FxHashMap::default(),
            indexed3_rules: FxHashMap::default(),
            unindexed_rules: Vec::new(),
            indexed_rule_count: 0,
            is_empty: true,
        }
    }

    pub fn add(
        &mut self,
        parsed: ParsedNetworkRule,
        regex_patterns: &mut Vec<RegexPatternEntry>,
    ) -> bool {
        let match_case = parsed.is_match_case();
        let mut flags = parsed.flags;
        let has_index_key = parsed.has_index_key();
        let is_four_byte = parsed.is_four_byte_index();
        let index_key = parsed.index_key;

        let regex_slot = parsed.regex_pattern.map(|pattern| {
            let slot = regex_patterns.len() as u32;
            regex_patterns.push(RegexPatternEntry {
                pattern,
                match_case,
            });
            slot
        });

        let scope = if !parsed.included_domains.is_empty()
            || !parsed.excluded_domains.is_empty()
            || !parsed.included_target_domains.is_empty()
            || !parsed.excluded_target_domains.is_empty()
        {
            Some(DomainScopeData {
                included_domains: parsed.included_domains,
                excluded_domains: parsed.excluded_domains,
                included_target_domains: parsed.included_target_domains,
                excluded_target_domains: parsed.excluded_target_domains,
            })
        } else {
            None
        };

        if let Some(host) = parsed.index_host {
            flags |= FLAG_HOST_MATCH_GUARANTEED_BY_INDEX;
            let compiled = CompiledRuleData {
                index_host: None,
                match_pattern: parsed.match_pattern,
                regex_slot,
                scope,
                included_types: parsed.included_types,
                excluded_types: parsed.excluded_types,
                flags,
            };
            self.host_rules.entry(host).or_default().push(compiled);
            self.is_empty = false;
            return true;
        }

        let compiled = CompiledRuleData {
            index_host: None,
            match_pattern: parsed.match_pattern,
            regex_slot,
            scope,
            included_types: parsed.included_types,
            excluded_types: parsed.excluded_types,
            flags,
        };

        if has_index_key && self.indexed_rule_count < MAXIMUM_INDEXED_RULES {
            let table = if is_four_byte {
                &mut self.indexed4_rules
            } else {
                &mut self.indexed3_rules
            };
            table.entry(index_key).or_default().push(compiled);
            self.indexed_rule_count += 1;
            self.is_empty = false;
            return true;
        }

        if self.unindexed_rules.len() < MAXIMUM_UNINDEXED_RULES {
            self.unindexed_rules.push(compiled);
            self.is_empty = false;
            return true;
        }

        false
    }

    pub fn build(self) -> RuleIndexData {
        if self.is_empty {
            return RuleIndexData {
                is_empty: true,
                ..RuleIndexData::default()
            };
        }

        let total_rules: usize = self.host_rules.values().map(Vec::len).sum::<usize>()
            + self.indexed4_rules.values().map(Vec::len).sum::<usize>()
            + self.indexed3_rules.values().map(Vec::len).sum::<usize>()
            + self.unindexed_rules.len();
        let mut rules = Vec::with_capacity(total_rules);

        let host_table = if self.host_rules.is_empty() {
            HostHashTable::default()
        } else {
            let mut entries: Vec<(String, Vec<CompiledRuleData>)> =
                self.host_rules.into_iter().collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));

            let cap = (entries.len() * 2).next_power_of_two().max(8);
            let mask = cap - 1;
            let mut slots = vec![HostBucketSlot::default(); cap];
            let mut key_bytes = Vec::new();

            for (host, bucket) in entries {
                let hash = deterministic_hash_bytes(host.as_bytes());
                let key_start = key_bytes.len() as u32;
                key_bytes.extend_from_slice(host.as_bytes());
                let key_len = host.len() as u32;
                let rule_start = rules.len() as u32;
                let rule_len = bucket.len() as u32;
                rules.extend(bucket);

                let mut slot_idx = (hash as usize) & mask;
                while slots[slot_idx].rule_len != 0 {
                    slot_idx = (slot_idx + 1) & mask;
                }
                slots[slot_idx] = HostBucketSlot {
                    hash,
                    key_start,
                    key_len,
                    rule_start,
                    rule_len,
                };
            }
            HostHashTable { slots, key_bytes }
        };

        let indexed4_table = build_u32_table(self.indexed4_rules, &mut rules);
        let indexed3_table = build_u32_table(self.indexed3_rules, &mut rules);

        let unindexed_start = rules.len() as u32;
        let unindexed_len = self.unindexed_rules.len() as u32;
        rules.extend(self.unindexed_rules);

        RuleIndexData {
            host_table,
            indexed4_table,
            indexed3_table,
            unindexed_start,
            unindexed_len,
            rules,
            is_empty: false,
        }
    }
}

fn build_u32_table(
    map: FxHashMap<u32, Vec<CompiledRuleData>>,
    rules: &mut Vec<CompiledRuleData>,
) -> U32HashTable {
    if map.is_empty() {
        return U32HashTable::default();
    }
    let mut entries: Vec<(u32, Vec<CompiledRuleData>)> = map.into_iter().collect();
    entries.sort_by_key(|(k, _)| *k);

    let cap = (entries.len() * 2).next_power_of_two().max(8);
    let mask = cap - 1;
    let mut slots = vec![U32BucketSlot::default(); cap];

    for (key, bucket) in entries {
        let rule_start = rules.len() as u32;
        let rule_len = bucket.len() as u32;
        rules.extend(bucket);

        let mut slot_idx = deterministic_hash_u32(key) & mask;
        while slots[slot_idx].rule_len != 0 {
            slot_idx = (slot_idx + 1) & mask;
        }
        slots[slot_idx] = U32BucketSlot {
            key,
            rule_start,
            rule_len,
        };
    }

    U32HashTable { slots }
}

pub(crate) fn build_cosmetic_domain_table(
    domain_rules: FxHashMap<String, Vec<ParsedCosmeticRule>>,
) -> CosmeticDomainTable {
    if domain_rules.is_empty() {
        return CosmeticDomainTable::default();
    }
    let mut entries: Vec<(String, Vec<ParsedCosmeticRule>)> = domain_rules.into_iter().collect();
    entries.sort_by(|a, b| a.0.cmp(&b.0));

    let cap = (entries.len() * 2).next_power_of_two().max(8);
    let mask = cap - 1;
    let mut slots = vec![CosmeticDomainSlot::default(); cap];
    let mut key_bytes = Vec::new();
    let mut hiding_rules = Vec::new();
    let mut exception_rules = Vec::new();

    for (domain, bucket) in entries {
        let hash = deterministic_hash_bytes(domain.as_bytes());
        let key_start = key_bytes.len() as u32;
        key_bytes.extend_from_slice(domain.as_bytes());
        let key_len = domain.len() as u32;

        let hiding_start = hiding_rules.len() as u32;
        let mut hiding_len = 0u32;
        let exception_start = exception_rules.len() as u32;
        let mut exception_len = 0u32;

        for rule in bucket {
            let compiled = CosmeticRuleData {
                selector: rule.selector,
                excluded_domains: rule.excluded_domains,
            };
            if rule.exception {
                exception_rules.push(compiled);
                exception_len += 1;
            } else {
                hiding_rules.push(compiled);
                hiding_len += 1;
            }
        }

        let mut slot_idx = (hash as usize) & mask;
        while slots[slot_idx].key_len != 0 {
            slot_idx = (slot_idx + 1) & mask;
        }
        slots[slot_idx] = CosmeticDomainSlot {
            hash,
            key_start,
            key_len,
            hiding_start,
            hiding_len,
            exception_start,
            exception_len,
        };
    }

    CosmeticDomainTable {
        slots,
        key_bytes,
        hiding_rules,
        exception_rules,
    }
}

// ---------------------------------------------------------------------------
// Unified read-only traits implemented for both owned & rkyv-archived types
// ---------------------------------------------------------------------------

pub(crate) trait DomainScopeView {
    fn has_included_domains(&self) -> bool;
    fn has_excluded_domains(&self) -> bool;
    fn matches_included_domain(&self, host: &str) -> bool;
    fn matches_excluded_domain(&self, host: &str) -> bool;
    fn has_included_target_domains(&self) -> bool;
    fn matches_included_target_domain(&self, host: &str) -> bool;
    fn has_excluded_target_domains(&self) -> bool;
    fn matches_excluded_target_domain(&self, host: &str) -> bool;
}

impl DomainScopeView for DomainScopeData {
    fn has_included_domains(&self) -> bool {
        !self.included_domains.is_empty()
    }
    fn has_excluded_domains(&self) -> bool {
        !self.excluded_domains.is_empty()
    }
    fn matches_included_domain(&self, host: &str) -> bool {
        self.included_domains.iter().any(|d| host_matches(host, d))
    }
    fn matches_excluded_domain(&self, host: &str) -> bool {
        self.excluded_domains.iter().any(|d| host_matches(host, d))
    }
    fn has_included_target_domains(&self) -> bool {
        !self.included_target_domains.is_empty()
    }
    fn matches_included_target_domain(&self, host: &str) -> bool {
        self.included_target_domains
            .iter()
            .any(|d| host_matches(host, d))
    }
    fn has_excluded_target_domains(&self) -> bool {
        !self.excluded_target_domains.is_empty()
    }
    fn matches_excluded_target_domain(&self, host: &str) -> bool {
        self.excluded_target_domains
            .iter()
            .any(|d| host_matches(host, d))
    }
}

impl DomainScopeView for ArchivedDomainScopeData {
    fn has_included_domains(&self) -> bool {
        !self.included_domains.is_empty()
    }
    fn has_excluded_domains(&self) -> bool {
        !self.excluded_domains.is_empty()
    }
    fn matches_included_domain(&self, host: &str) -> bool {
        self.included_domains
            .iter()
            .any(|d| host_matches(host, d.as_str()))
    }
    fn matches_excluded_domain(&self, host: &str) -> bool {
        self.excluded_domains
            .iter()
            .any(|d| host_matches(host, d.as_str()))
    }
    fn has_included_target_domains(&self) -> bool {
        !self.included_target_domains.is_empty()
    }
    fn matches_included_target_domain(&self, host: &str) -> bool {
        self.included_target_domains
            .iter()
            .any(|d| host_matches(host, d.as_str()))
    }
    fn has_excluded_target_domains(&self) -> bool {
        !self.excluded_target_domains.is_empty()
    }
    fn matches_excluded_target_domain(&self, host: &str) -> bool {
        self.excluded_target_domains
            .iter()
            .any(|d| host_matches(host, d.as_str()))
    }
}

pub(crate) trait NetworkRuleView {
    type Scope: DomainScopeView;
    fn flags(&self) -> u16;
    fn included_types(&self) -> u32;
    fn excluded_types(&self) -> u32;
    fn index_host(&self) -> Option<&str>;
    fn match_pattern(&self) -> Option<&str>;
    fn regex_slot(&self) -> Option<u32>;
    fn domain_scope(&self) -> Option<&Self::Scope>;
}

impl NetworkRuleView for CompiledRuleData {
    type Scope = DomainScopeData;
    #[inline]
    fn flags(&self) -> u16 {
        self.flags
    }
    #[inline]
    fn included_types(&self) -> u32 {
        self.included_types
    }
    #[inline]
    fn excluded_types(&self) -> u32 {
        self.excluded_types
    }
    #[inline]
    fn index_host(&self) -> Option<&str> {
        self.index_host.as_deref()
    }
    #[inline]
    fn match_pattern(&self) -> Option<&str> {
        self.match_pattern.as_deref()
    }
    #[inline]
    fn regex_slot(&self) -> Option<u32> {
        self.regex_slot
    }
    #[inline]
    fn domain_scope(&self) -> Option<&Self::Scope> {
        self.scope.as_ref()
    }
}

impl NetworkRuleView for ArchivedCompiledRuleData {
    type Scope = ArchivedDomainScopeData;
    #[inline]
    fn flags(&self) -> u16 {
        self.flags.to_native()
    }
    #[inline]
    fn included_types(&self) -> u32 {
        self.included_types.to_native()
    }
    #[inline]
    fn excluded_types(&self) -> u32 {
        self.excluded_types.to_native()
    }
    #[inline]
    fn index_host(&self) -> Option<&str> {
        self.index_host.as_ref().map(|s| s.as_str())
    }
    #[inline]
    fn match_pattern(&self) -> Option<&str> {
        self.match_pattern.as_ref().map(|s| s.as_str())
    }
    #[inline]
    fn regex_slot(&self) -> Option<u32> {
        self.regex_slot.as_ref().map(|v| v.to_native())
    }
    #[inline]
    fn domain_scope(&self) -> Option<&Self::Scope> {
        self.scope.as_ref()
    }
}

pub(crate) trait RuleIndexView {
    type Rule: NetworkRuleView;
    fn is_empty(&self) -> bool;
    fn has_host_rules(&self) -> bool;
    fn has_indexed4(&self) -> bool;
    fn has_indexed3(&self) -> bool;
    fn lookup_host(&self, host_lower: &str) -> &[Self::Rule];
    fn lookup_indexed4(&self, key: u32) -> &[Self::Rule];
    fn lookup_indexed3(&self, key: u32) -> &[Self::Rule];
    fn unindexed_rules(&self) -> &[Self::Rule];
}

impl RuleIndexView for RuleIndexData {
    type Rule = CompiledRuleData;
    #[inline]
    fn is_empty(&self) -> bool {
        self.is_empty
    }
    #[inline]
    fn has_host_rules(&self) -> bool {
        !self.host_table.slots.is_empty()
    }
    #[inline]
    fn has_indexed4(&self) -> bool {
        !self.indexed4_table.slots.is_empty()
    }
    #[inline]
    fn has_indexed3(&self) -> bool {
        !self.indexed3_table.slots.is_empty()
    }
    fn lookup_host(&self, host_lower: &str) -> &[Self::Rule] {
        let slots = &self.host_table.slots;
        if slots.is_empty() {
            return &[];
        }
        let hash = deterministic_hash_bytes(host_lower.as_bytes());
        let mask = slots.len() - 1;
        let mut idx = (hash as usize) & mask;
        loop {
            let slot = &slots[idx];
            if slot.rule_len == 0 {
                return &[];
            }
            if slot.hash == hash && slot.key_len as usize == host_lower.len() {
                let start = slot.key_start as usize;
                let end = start + slot.key_len as usize;
                if &self.host_table.key_bytes[start..end] == host_lower.as_bytes() {
                    let r_start = slot.rule_start as usize;
                    let r_end = r_start + slot.rule_len as usize;
                    return &self.rules[r_start..r_end];
                }
            }
            idx = (idx + 1) & mask;
        }
    }
    fn lookup_indexed4(&self, key: u32) -> &[Self::Rule] {
        lookup_u32_slice(&self.indexed4_table.slots, &self.rules, key)
    }
    fn lookup_indexed3(&self, key: u32) -> &[Self::Rule] {
        lookup_u32_slice(&self.indexed3_table.slots, &self.rules, key)
    }
    #[inline]
    fn unindexed_rules(&self) -> &[Self::Rule] {
        let start = self.unindexed_start as usize;
        let end = start + self.unindexed_len as usize;
        &self.rules[start..end]
    }
}

fn lookup_u32_slice<'a>(
    slots: &[U32BucketSlot],
    rules: &'a [CompiledRuleData],
    key: u32,
) -> &'a [CompiledRuleData] {
    if slots.is_empty() {
        return &[];
    }
    let mask = slots.len() - 1;
    let mut idx = deterministic_hash_u32(key) & mask;
    loop {
        let slot = &slots[idx];
        if slot.rule_len == 0 {
            return &[];
        }
        if slot.key == key {
            let start = slot.rule_start as usize;
            let end = start + slot.rule_len as usize;
            return &rules[start..end];
        }
        idx = (idx + 1) & mask;
    }
}

impl RuleIndexView for ArchivedRuleIndexData {
    type Rule = ArchivedCompiledRuleData;
    #[inline]
    fn is_empty(&self) -> bool {
        self.is_empty
    }
    #[inline]
    fn has_host_rules(&self) -> bool {
        !self.host_table.slots.is_empty()
    }
    #[inline]
    fn has_indexed4(&self) -> bool {
        !self.indexed4_table.slots.is_empty()
    }
    #[inline]
    fn has_indexed3(&self) -> bool {
        !self.indexed3_table.slots.is_empty()
    }
    fn lookup_host(&self, host_lower: &str) -> &[Self::Rule] {
        let slots = self.host_table.slots.as_slice();
        if slots.is_empty() {
            return &[];
        }
        let hash = deterministic_hash_bytes(host_lower.as_bytes());
        let mask = slots.len() - 1;
        let mut idx = (hash as usize) & mask;
        let key_bytes = self.host_table.key_bytes.as_slice();
        let rules = self.rules.as_slice();
        loop {
            let slot = &slots[idx];
            let rule_len = slot.rule_len.to_native();
            if rule_len == 0 {
                return &[];
            }
            if slot.hash.to_native() == hash
                && slot.key_len.to_native() as usize == host_lower.len()
            {
                let start = slot.key_start.to_native() as usize;
                let end = start + slot.key_len.to_native() as usize;
                if &key_bytes[start..end] == host_lower.as_bytes() {
                    let r_start = slot.rule_start.to_native() as usize;
                    let r_end = r_start + rule_len as usize;
                    return &rules[r_start..r_end];
                }
            }
            idx = (idx + 1) & mask;
        }
    }
    fn lookup_indexed4(&self, key: u32) -> &[Self::Rule] {
        lookup_archived_u32_slice(
            self.indexed4_table.slots.as_slice(),
            self.rules.as_slice(),
            key,
        )
    }
    fn lookup_indexed3(&self, key: u32) -> &[Self::Rule] {
        lookup_archived_u32_slice(
            self.indexed3_table.slots.as_slice(),
            self.rules.as_slice(),
            key,
        )
    }
    #[inline]
    fn unindexed_rules(&self) -> &[Self::Rule] {
        let start = self.unindexed_start.to_native() as usize;
        let end = start + self.unindexed_len.to_native() as usize;
        &self.rules.as_slice()[start..end]
    }
}

fn lookup_archived_u32_slice<'a>(
    slots: &[ArchivedU32BucketSlot],
    rules: &'a [ArchivedCompiledRuleData],
    key: u32,
) -> &'a [ArchivedCompiledRuleData] {
    if slots.is_empty() {
        return &[];
    }
    let mask = slots.len() - 1;
    let mut idx = deterministic_hash_u32(key) & mask;
    loop {
        let slot = &slots[idx];
        let rule_len = slot.rule_len.to_native();
        if rule_len == 0 {
            return &[];
        }
        if slot.key.to_native() == key {
            let start = slot.rule_start.to_native() as usize;
            let end = start + rule_len as usize;
            return &rules[start..end];
        }
        idx = (idx + 1) & mask;
    }
}

pub(crate) trait CosmeticRuleView {
    fn selector(&self) -> &str;
    fn matches_host(&self, host: &str) -> bool;
}

impl CosmeticRuleView for CosmeticRuleData {
    #[inline]
    fn selector(&self) -> &str {
        &self.selector
    }
    #[inline]
    fn matches_host(&self, host: &str) -> bool {
        self.excluded_domains.is_empty()
            || !self.excluded_domains.iter().any(|d| host_matches(host, d))
    }
}

impl CosmeticRuleView for ArchivedCosmeticRuleData {
    #[inline]
    fn selector(&self) -> &str {
        self.selector.as_str()
    }
    #[inline]
    fn matches_host(&self, host: &str) -> bool {
        self.excluded_domains.is_empty()
            || !self
                .excluded_domains
                .iter()
                .any(|d| host_matches(host, d.as_str()))
    }
}

pub(crate) trait CosmeticSetView {
    type Rule: CosmeticRuleView;
    type Index: RuleIndexView;
    fn has_domain_rules(&self) -> bool;
    fn lookup_domain(&self, domain_lower: &str) -> (&[Self::Rule], &[Self::Rule]);
    fn conditional_generic_hiding(&self) -> &[Self::Rule];
    fn conditional_generic_exceptions(&self) -> &[Self::Rule];
    fn hide_disable_index(&self) -> &Self::Index;
    fn precompiled_generic_css(&self) -> &str;
    fn precompiled_generic_selector_count(&self) -> usize;
    fn precompiled_generic_chunks_len(&self) -> usize;
    fn precompiled_generic_chunk(&self, idx: usize) -> (&str, usize);
}

impl CosmeticSetView for CosmeticRuleSetData {
    type Rule = CosmeticRuleData;
    type Index = RuleIndexData;
    #[inline]
    fn has_domain_rules(&self) -> bool {
        !self.domain_table.slots.is_empty()
    }
    fn lookup_domain(&self, domain_lower: &str) -> (&[Self::Rule], &[Self::Rule]) {
        let slots = &self.domain_table.slots;
        if slots.is_empty() {
            return (&[], &[]);
        }
        let hash = deterministic_hash_bytes(domain_lower.as_bytes());
        let mask = slots.len() - 1;
        let mut idx = (hash as usize) & mask;
        loop {
            let slot = &slots[idx];
            if slot.key_len == 0 {
                return (&[], &[]);
            }
            if slot.hash == hash && slot.key_len as usize == domain_lower.len() {
                let start = slot.key_start as usize;
                let end = start + slot.key_len as usize;
                if &self.domain_table.key_bytes[start..end] == domain_lower.as_bytes() {
                    let h_start = slot.hiding_start as usize;
                    let h_end = h_start + slot.hiding_len as usize;
                    let e_start = slot.exception_start as usize;
                    let e_end = e_start + slot.exception_len as usize;
                    return (
                        &self.domain_table.hiding_rules[h_start..h_end],
                        &self.domain_table.exception_rules[e_start..e_end],
                    );
                }
            }
            idx = (idx + 1) & mask;
        }
    }
    #[inline]
    fn conditional_generic_hiding(&self) -> &[Self::Rule] {
        &self.conditional_generic_hiding
    }
    #[inline]
    fn conditional_generic_exceptions(&self) -> &[Self::Rule] {
        &self.conditional_generic_exceptions
    }
    #[inline]
    fn hide_disable_index(&self) -> &Self::Index {
        &self.hide_disable_index
    }
    #[inline]
    fn precompiled_generic_css(&self) -> &str {
        &self.precompiled_generic_css
    }
    #[inline]
    fn precompiled_generic_selector_count(&self) -> usize {
        self.precompiled_generic_selector_count as usize
    }
    #[inline]
    fn precompiled_generic_chunks_len(&self) -> usize {
        self.precompiled_generic_chunks.len()
    }
    #[inline]
    fn precompiled_generic_chunk(&self, idx: usize) -> (&str, usize) {
        let chunk = &self.precompiled_generic_chunks[idx];
        (&chunk.css, chunk.selector_count as usize)
    }
}

impl CosmeticSetView for ArchivedCosmeticRuleSetData {
    type Rule = ArchivedCosmeticRuleData;
    type Index = ArchivedRuleIndexData;
    #[inline]
    fn has_domain_rules(&self) -> bool {
        !self.domain_table.slots.is_empty()
    }
    fn lookup_domain(&self, domain_lower: &str) -> (&[Self::Rule], &[Self::Rule]) {
        let slots = self.domain_table.slots.as_slice();
        if slots.is_empty() {
            return (&[], &[]);
        }
        let hash = deterministic_hash_bytes(domain_lower.as_bytes());
        let mask = slots.len() - 1;
        let mut idx = (hash as usize) & mask;
        let key_bytes = self.domain_table.key_bytes.as_slice();
        let hiding = self.domain_table.hiding_rules.as_slice();
        let exceptions = self.domain_table.exception_rules.as_slice();
        loop {
            let slot = &slots[idx];
            let key_len = slot.key_len.to_native();
            if key_len == 0 {
                return (&[], &[]);
            }
            if slot.hash.to_native() == hash && key_len as usize == domain_lower.len() {
                let start = slot.key_start.to_native() as usize;
                let end = start + key_len as usize;
                if &key_bytes[start..end] == domain_lower.as_bytes() {
                    let h_start = slot.hiding_start.to_native() as usize;
                    let h_end = h_start + slot.hiding_len.to_native() as usize;
                    let e_start = slot.exception_start.to_native() as usize;
                    let e_end = e_start + slot.exception_len.to_native() as usize;
                    return (&hiding[h_start..h_end], &exceptions[e_start..e_end]);
                }
            }
            idx = (idx + 1) & mask;
        }
    }
    #[inline]
    fn conditional_generic_hiding(&self) -> &[Self::Rule] {
        self.conditional_generic_hiding.as_slice()
    }
    #[inline]
    fn conditional_generic_exceptions(&self) -> &[Self::Rule] {
        self.conditional_generic_exceptions.as_slice()
    }
    #[inline]
    fn hide_disable_index(&self) -> &Self::Index {
        &self.hide_disable_index
    }
    #[inline]
    fn precompiled_generic_css(&self) -> &str {
        self.precompiled_generic_css.as_str()
    }
    #[inline]
    fn precompiled_generic_selector_count(&self) -> usize {
        self.precompiled_generic_selector_count.to_native() as usize
    }
    #[inline]
    fn precompiled_generic_chunks_len(&self) -> usize {
        self.precompiled_generic_chunks.len()
    }
    #[inline]
    fn precompiled_generic_chunk(&self, idx: usize) -> (&str, usize) {
        let chunk = &self.precompiled_generic_chunks.as_slice()[idx];
        (
            chunk.css.as_str(),
            chunk.selector_count.to_native() as usize,
        )
    }
}

pub(crate) trait RuleSetView {
    type Index: RuleIndexView;
    type Cosmetics: CosmeticSetView<Index = Self::Index>;
    fn diagnostics(&self) -> AdBlockCompileDiagnostics;
    fn blocks(&self) -> &Self::Index;
    fn important_blocks(&self) -> &Self::Index;
    fn exceptions(&self) -> &Self::Index;
    fn generic_block_index(&self) -> &Self::Index;
    fn cosmetics(&self) -> &Self::Cosmetics;
    fn regex_entry(&self, slot: usize) -> Option<(&str, bool)>;
}

impl RuleSetView for CompiledRuleSetData {
    type Index = RuleIndexData;
    type Cosmetics = CosmeticRuleSetData;
    #[inline]
    fn diagnostics(&self) -> AdBlockCompileDiagnostics {
        self.diagnostics
    }
    #[inline]
    fn blocks(&self) -> &Self::Index {
        &self.blocks
    }
    #[inline]
    fn important_blocks(&self) -> &Self::Index {
        &self.important_blocks
    }
    #[inline]
    fn exceptions(&self) -> &Self::Index {
        &self.exceptions
    }
    #[inline]
    fn generic_block_index(&self) -> &Self::Index {
        &self.generic_block_index
    }
    #[inline]
    fn cosmetics(&self) -> &Self::Cosmetics {
        &self.cosmetics
    }
    #[inline]
    fn regex_entry(&self, slot: usize) -> Option<(&str, bool)> {
        self.regex_patterns
            .get(slot)
            .map(|e| (e.pattern.as_str(), e.match_case))
    }
}

impl RuleSetView for ArchivedCompiledRuleSetData {
    type Index = ArchivedRuleIndexData;
    type Cosmetics = ArchivedCosmeticRuleSetData;
    #[inline]
    fn diagnostics(&self) -> AdBlockCompileDiagnostics {
        AdBlockCompileDiagnostics {
            unique_lines: self.diagnostics.unique_lines.to_native() as usize,
            network_rules: self.diagnostics.network_rules.to_native() as usize,
            cosmetic_rules: self.diagnostics.cosmetic_rules.to_native() as usize,
            hide_disable_rules: self.diagnostics.hide_disable_rules.to_native() as usize,
            disabled_rules: self.diagnostics.disabled_rules.to_native() as usize,
            unsupported_rule_candidates: self.diagnostics.unsupported_rule_candidates.to_native()
                as usize,
            capacity_dropped_network_rules: self
                .diagnostics
                .capacity_dropped_network_rules
                .to_native() as usize,
            regex_rules: self.diagnostics.regex_rules.to_native() as usize,
            indexed_regex_rules: self.diagnostics.indexed_regex_rules.to_native() as usize,
            unindexed_source_scoped_regex_rules: self
                .diagnostics
                .unindexed_source_scoped_regex_rules
                .to_native() as usize,
            unindexed_generic_regex_rules: self
                .diagnostics
                .unindexed_generic_regex_rules
                .to_native() as usize,
            dropped_regex_rules: self.diagnostics.dropped_regex_rules.to_native() as usize,
        }
    }
    #[inline]
    fn blocks(&self) -> &Self::Index {
        &self.blocks
    }
    #[inline]
    fn important_blocks(&self) -> &Self::Index {
        &self.important_blocks
    }
    #[inline]
    fn exceptions(&self) -> &Self::Index {
        &self.exceptions
    }
    #[inline]
    fn generic_block_index(&self) -> &Self::Index {
        &self.generic_block_index
    }
    #[inline]
    fn cosmetics(&self) -> &Self::Cosmetics {
        &self.cosmetics
    }
    #[inline]
    fn regex_entry(&self, slot: usize) -> Option<(&str, bool)> {
        self.regex_patterns
            .as_slice()
            .get(slot)
            .map(|e| (e.pattern.as_str(), e.match_case))
    }
}
