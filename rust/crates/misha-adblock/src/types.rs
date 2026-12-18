//! Core public types, diagnostics, resource-type mapping, and error definitions.

use std::fmt;

use misha_policy::AdBlockResourceType;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Origin category of a filter list rule, matching `AdBlockEngine.FilterSourceCategory`.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    Default,
    Serialize,
    Deserialize,
    rkyv::Archive,
    rkyv::Serialize,
    rkyv::Deserialize,
)]
#[repr(u8)]
pub enum FilterSourceCategory {
    #[default]
    Unknown = 0,
    Fallback = 1,
    Ad = 2,
    Privacy = 3,
    ScriptAbuse = 4,
    Unbreak = 5,
}

impl FilterSourceCategory {
    /// Converts a raw byte into `FilterSourceCategory`, returning `Unknown` for invalid values.
    #[must_use]
    pub const fn from_u8(value: u8) -> Self {
        match value {
            1 => Self::Fallback,
            2 => Self::Ad,
            3 => Self::Privacy,
            4 => Self::ScriptAbuse,
            5 => Self::Unbreak,
            _ => Self::Unknown,
        }
    }
}

/// Compilation diagnostics reported by `CompiledRuleSet` / `AdBlockEngine`.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Default,
    Serialize,
    Deserialize,
    rkyv::Archive,
    rkyv::Serialize,
    rkyv::Deserialize,
)]
#[serde(rename_all = "camelCase")]
pub struct AdBlockCompileDiagnostics {
    pub unique_lines: usize,
    pub network_rules: usize,
    pub cosmetic_rules: usize,
    pub hide_disable_rules: usize,
    pub disabled_rules: usize,
    pub unsupported_rule_candidates: usize,
    pub capacity_dropped_network_rules: usize,
    pub regex_rules: usize,
    pub indexed_regex_rules: usize,
    pub unindexed_source_scoped_regex_rules: usize,
    pub unindexed_generic_regex_rules: usize,
    pub dropped_regex_rules: usize,
}

/// Block classification category returned by `evaluate_request`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum AdBlockCategory {
    #[default]
    None,
    Ad,
    Tracker,
    Privacy,
    Script,
    Network,
}

impl AdBlockCategory {
    /// Returns the canonical string label matching `AdBlockEngine.cs` and golden fixtures.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::Ad => "Ad",
            Self::Tracker => "Tracker",
            Self::Privacy => "Privacy",
            Self::Script => "Script",
            Self::Network => "Network",
        }
    }
}

impl fmt::Display for AdBlockCategory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Matched rule kind returned by `evaluate_request`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum AdBlockRuleKind {
    #[default]
    None,
    HostAnchored,
    Pattern,
    Regex,
    Exception,
}

impl AdBlockRuleKind {
    /// Returns the canonical string label matching `AdBlockEngine.cs` and golden fixtures.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::HostAnchored => "HostAnchored",
            Self::Pattern => "Pattern",
            Self::Regex => "Regex",
            Self::Exception => "Exception",
        }
    }
}

impl fmt::Display for AdBlockRuleKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Detailed result of evaluating a request URL against compiled filter rules.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdBlockMatchResult {
    pub blocked: bool,
    pub category: AdBlockCategory,
    pub host: String,
    pub rule_kind: AdBlockRuleKind,
}

impl AdBlockMatchResult {
    /// Returns a non-blocked result with `None` category/kind and empty host.
    #[must_use]
    pub const fn none() -> Self {
        Self {
            blocked: false,
            category: AdBlockCategory::None,
            host: String::new(),
            rule_kind: AdBlockRuleKind::None,
        }
    }
}

/// Errors produced when saving or loading compiled `rkyv` rule snapshots.
#[derive(Debug, Error)]
pub enum AdBlockError {
    #[error("snapshot I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid snapshot header or corrupted data: {0}")]
    InvalidSnapshot(&'static str),
    #[error("snapshot fingerprint mismatch: expected {expected:#x}, found {actual:#x}")]
    FingerprintMismatch { expected: u64, actual: u64 },
    #[error("rkyv serialization/validation error: {0}")]
    Rkyv(String),
}

/// Maps WebView2 `CoreWebView2WebResourceContext` names and optional Fetch destination
/// to `AdBlockResourceType`, matching `AdBlockEngine.MapResourceType`.
#[must_use]
pub fn map_resource_type(
    web_view_context: Option<&str>,
    fetch_destination: Option<&str>,
) -> AdBlockResourceType {
    match web_view_context {
        Some("Document") => {
            if let Some(dest) = fetch_destination
                && (dest.eq_ignore_ascii_case("iframe") || dest.eq_ignore_ascii_case("frame"))
            {
                AdBlockResourceType::SubDocument
            } else {
                AdBlockResourceType::Document
            }
        }
        Some("Stylesheet") => AdBlockResourceType::Stylesheet,
        Some("Image" | "Favicon") => AdBlockResourceType::Image,
        Some("Media" | "TextTrack") => AdBlockResourceType::Media,
        Some("Font") => AdBlockResourceType::Font,
        Some("Script") => AdBlockResourceType::Script,
        Some("XmlHttpRequest" | "EventSource") => AdBlockResourceType::XmlHttpRequest,
        Some("Fetch") => AdBlockResourceType::Fetch,
        Some("Websocket" | "WebSocket") => AdBlockResourceType::WebSocket,
        Some("Ping" | "CspViolationReport") => AdBlockResourceType::Ping,
        _ => AdBlockResourceType::Other,
    }
}

/// Parses a resource-type string (case-insensitive aliases), matching `AdBlockEngine.ParseResourceType`.
#[must_use]
pub fn parse_resource_type(resource_type: Option<&str>) -> AdBlockResourceType {
    let Some(raw) = resource_type else {
        return AdBlockResourceType::Other;
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return AdBlockResourceType::Other;
    }

    let mapped = map_resource_type(Some(trimmed), None);
    if mapped != AdBlockResourceType::Other {
        return mapped;
    }

    match trimmed.to_ascii_lowercase().as_str() {
        "document" => AdBlockResourceType::Document,
        "subdocument" | "sub_frame" | "iframe" | "frame" => AdBlockResourceType::SubDocument,
        "stylesheet" | "css" => AdBlockResourceType::Stylesheet,
        "image" | "img" | "favicon" => AdBlockResourceType::Image,
        "media" | "texttrack" => AdBlockResourceType::Media,
        "font" => AdBlockResourceType::Font,
        "script" => AdBlockResourceType::Script,
        "xmlhttprequest" | "xhr" | "eventsource" => AdBlockResourceType::XmlHttpRequest,
        "fetch" => AdBlockResourceType::Fetch,
        "websocket" => AdBlockResourceType::WebSocket,
        "ping" | "beacon" | "cspviolationreport" => AdBlockResourceType::Ping,
        _ => AdBlockResourceType::Other,
    }
}
