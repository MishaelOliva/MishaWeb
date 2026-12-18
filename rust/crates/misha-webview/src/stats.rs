//! Per-host categorized adblock statistics aggregator matching
//! `desktop/MainForm.AdBlock.cs:807-868` and `desktop/MainForm.BrowserTab.cs:183-237`.

use std::collections::BTreeMap;

use misha_adblock::{AdBlockCategory, AdBlockMatchResult, ParsedUrl};
use misha_policy::normalize_exact_host;
use serde::{Deserialize, Serialize};

const MAXIMUM_RECENT_BLOCKED_HOSTS: usize = 20;

/// Categorized blocked request counters for a host or session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct HostBlockCounts {
    pub ads: u64,
    pub trackers: u64,
    pub privacy: u64,
    pub scripts: u64,
    pub other: u64,
}

impl HostBlockCounts {
    /// Returns the total number of blocked requests across all categories.
    #[must_use]
    pub const fn total(self) -> u64 {
        self.ads
            .saturating_add(self.trackers)
            .saturating_add(self.privacy)
            .saturating_add(self.scripts)
            .saturating_add(self.other)
    }

    /// Increments the counter corresponding to `category`.
    pub fn record_category(&mut self, category: AdBlockCategory) {
        match category {
            AdBlockCategory::Ad => self.ads = self.ads.saturating_add(1),
            AdBlockCategory::Tracker => self.trackers = self.trackers.saturating_add(1),
            AdBlockCategory::Privacy => self.privacy = self.privacy.saturating_add(1),
            AdBlockCategory::Script => self.scripts = self.scripts.saturating_add(1),
            AdBlockCategory::Network | AdBlockCategory::None => {
                self.other = self.other.saturating_add(1);
            }
        }
    }
}

/// Aggregates categorized block counts per top-level host from `misha_adblock::AdBlockMatchResult`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct HostBlockStatsTracker {
    per_host: BTreeMap<String, HostBlockCounts>,
    totals: HostBlockCounts,
    recent_blocked_hosts: Vec<String>,
}

impl HostBlockStatsTracker {
    /// Creates an empty tracker.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Records a `misha_adblock::AdBlockMatchResult` attributed to `top_level_host_or_url`.
    ///
    /// Non-blocked results (`!result.blocked`) are ignored and return `false`.
    pub fn record(&mut self, top_level_host_or_url: &str, result: &AdBlockMatchResult) -> bool {
        if !result.blocked {
            return false;
        }

        self.totals.record_category(result.category);
        if let Some(host_key) = normalize_top_level_host(top_level_host_or_url) {
            self.per_host
                .entry(host_key)
                .or_default()
                .record_category(result.category);
        }

        self.record_recent_blocked_host(&result.host);
        true
    }

    /// Returns the aggregated counts for `host_or_url` (or zeros if unseen).
    #[must_use]
    pub fn counts_for_host(&self, host_or_url: &str) -> HostBlockCounts {
        let Some(host_key) = normalize_top_level_host(host_or_url) else {
            return HostBlockCounts::default();
        };
        self.per_host.get(&host_key).copied().unwrap_or_default()
    }

    /// Returns the session-wide totals across all top-level hosts.
    #[must_use]
    pub const fn totals(&self) -> HostBlockCounts {
        self.totals
    }

    /// Returns the map of normalized top-level host to categorized block counts.
    #[must_use]
    pub const fn per_host(&self) -> &BTreeMap<String, HostBlockCounts> {
        &self.per_host
    }

    /// Returns the bounded MRU list (up to 20) of blocked third-party/resource hosts.
    #[must_use]
    pub fn recent_blocked_hosts(&self) -> &[String] {
        &self.recent_blocked_hosts
    }

    /// Clears recorded counts for a specific top-level host without resetting session totals.
    pub fn reset_host(&mut self, host_or_url: &str) -> Option<HostBlockCounts> {
        let host_key = normalize_top_level_host(host_or_url)?;
        self.per_host.remove(&host_key)
    }

    /// Clears all per-host counts, totals, and recent blocked hosts.
    pub fn clear(&mut self) {
        self.per_host.clear();
        self.totals = HostBlockCounts::default();
        self.recent_blocked_hosts.clear();
    }

    fn record_recent_blocked_host(&mut self, raw_host: &str) {
        let trimmed = raw_host.trim();
        if trimmed.is_empty() {
            return;
        }
        let normalized = normalize_exact_host(Some(trimmed)).unwrap_or_else(|| trimmed.to_owned());

        if let Some(pos) = self
            .recent_blocked_hosts
            .iter()
            .position(|existing| existing.eq_ignore_ascii_case(&normalized))
        {
            if pos == 0 {
                return;
            }
            let item = self.recent_blocked_hosts.remove(pos);
            self.recent_blocked_hosts.insert(0, item);
            return;
        }

        if self.recent_blocked_hosts.len() >= MAXIMUM_RECENT_BLOCKED_HOSTS {
            self.recent_blocked_hosts.pop();
        }
        self.recent_blocked_hosts.insert(0, normalized);
    }
}

fn normalize_top_level_host(input: &str) -> Option<String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(parsed) = ParsedUrl::parse(trimmed) {
        return normalize_exact_host(Some(parsed.host.as_ref()));
    }
    normalize_exact_host(Some(trimmed))
}

#[cfg(test)]
mod tests {
    use misha_adblock::AdBlockRuleKind;

    use super::*;

    fn blocked(category: AdBlockCategory, host: &str) -> AdBlockMatchResult {
        AdBlockMatchResult {
            blocked: true,
            category,
            host: host.to_owned(),
            rule_kind: AdBlockRuleKind::HostAnchored,
        }
    }

    #[test]
    fn aggregates_all_categories_per_normalized_host_and_ignores_allowed() {
        let mut tracker = HostBlockStatsTracker::new();

        assert!(!tracker.record("https://Example.COM/page", &AdBlockMatchResult::none()));
        assert_eq!(tracker.totals().total(), 0);

        assert!(tracker.record(
            "https://Example.COM/article",
            &blocked(AdBlockCategory::Ad, "ads.doubleclick.net")
        ));
        assert!(tracker.record(
            "example.com.",
            &blocked(AdBlockCategory::Tracker, "analytics.example.net")
        ));
        assert!(tracker.record(
            "example.com",
            &blocked(AdBlockCategory::Privacy, "pixel.example.net")
        ));
        assert!(tracker.record(
            "example.com",
            &blocked(AdBlockCategory::Script, "miner.example.net")
        ));
        assert!(tracker.record(
            "example.com",
            &blocked(AdBlockCategory::Network, "cdn.bad.example")
        ));
        assert!(tracker.record(
            "other.example",
            &blocked(AdBlockCategory::Ad, "ads.doubleclick.net")
        ));

        let counts = tracker.counts_for_host("EXAMPLE.com");
        assert_eq!(
            counts,
            HostBlockCounts {
                ads: 1,
                trackers: 1,
                privacy: 1,
                scripts: 1,
                other: 1,
            }
        );
        assert_eq!(counts.total(), 5);
        assert_eq!(tracker.totals().ads, 2);
        assert_eq!(tracker.totals().total(), 6);

        // Most recently blocked host moves to index 0 without duplicates.
        assert_eq!(
            tracker.recent_blocked_hosts(),
            &[
                "ads.doubleclick.net",
                "cdn.bad.example",
                "miner.example.net",
                "pixel.example.net",
                "analytics.example.net",
            ]
        );
    }

    #[test]
    fn recent_blocked_hosts_is_bounded_and_reset_works() {
        let mut tracker = HostBlockStatsTracker::new();
        for i in 0..25 {
            let host = format!("blocked-{i}.example");
            assert!(tracker.record("site.example", &blocked(AdBlockCategory::Ad, &host)));
        }
        assert_eq!(tracker.recent_blocked_hosts().len(), 20);
        assert_eq!(tracker.recent_blocked_hosts()[0], "blocked-24.example");
        assert_eq!(tracker.recent_blocked_hosts()[19], "blocked-5.example");

        assert!(tracker.reset_host("site.example").is_some());
        assert_eq!(tracker.counts_for_host("site.example").total(), 0);
        tracker.clear();
        assert_eq!(tracker.totals().total(), 0);
        assert!(tracker.recent_blocked_hosts().is_empty());
    }
}
