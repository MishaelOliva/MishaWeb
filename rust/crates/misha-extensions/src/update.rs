//! Dotted version comparison, extension update evaluation, and extension metadata records.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::error::ExtensionError;
use crate::manifest::MAXIMUM_MANIFEST_CAPABILITIES;

/// Staged/prepared extension package ready for activation in the runtime.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreparedBrowserExtension {
    pub folder_path: String,
    pub name: String,
    pub version: String,
    pub store_id: Option<String>,
    pub launch_path: Option<String>,
    pub requested_capabilities: Vec<String>,
    pub is_managed: bool,
    pub popup_path: Option<String>,
    pub options_path: Option<String>,
    pub description: Option<String>,
    pub icon_path: Option<String>,
}

/// Persisted record in `managed-extensions.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedBrowserExtension {
    pub id: String,
    pub folder_path: String,
    pub name: String,
    pub version: String,
    pub store_id: Option<String>,
    pub launch_path: Option<String>,
    #[serde(default)]
    pub requested_capabilities: Option<Vec<String>>,
    #[serde(default)]
    pub popup_path: Option<String>,
    #[serde(default)]
    pub options_path: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub icon_path: Option<String>,
}

/// Prepared update paired with the currently installed extension and newly added capabilities.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedBrowserExtensionUpdate {
    pub current: ManagedBrowserExtension,
    pub prepared: PreparedBrowserExtension,
    pub added_capabilities: Vec<String>,
}

/// Result of comparing a candidate update against the currently installed extension.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionUpdateEvaluation {
    pub is_update: bool,
    pub added_capabilities: Vec<String>,
}

/// Compares two Chrome dotted extension versions (1 to 4 `u16` parts), returning `-1`, `0`, or `1`.
pub fn compare_dotted_versions(left: &str, right: &str) -> Result<i32, ExtensionError> {
    let left_parts = parse_dotted_version(left)?;
    let right_parts = parse_dotted_version(right)?;
    for i in 0..4 {
        match left_parts[i].cmp(&right_parts[i]) {
            std::cmp::Ordering::Less => return Ok(-1),
            std::cmp::Ordering::Greater => return Ok(1),
            std::cmp::Ordering::Equal => {}
        }
    }
    Ok(0)
}

/// Evaluates whether `prepared` is a valid strictly-newer Store update for `current` and
/// computes newly added capabilities sorted case-insensitively.
pub fn evaluate_extension_update(
    current: &ManagedBrowserExtension,
    prepared: &PreparedBrowserExtension,
    current_capabilities: &[String],
) -> Result<ExtensionUpdateEvaluation, ExtensionError> {
    let (Some(current_store_id), Some(prepared_store_id)) = (&current.store_id, &prepared.store_id)
    else {
        return Err(ExtensionError::InvalidPackage(
            "The downloaded update did not match the installed Chrome Web Store extension",
        ));
    };

    if !prepared.is_managed
        || !current.id.eq_ignore_ascii_case(current_store_id)
        || !current_store_id.eq_ignore_ascii_case(prepared_store_id)
    {
        return Err(ExtensionError::InvalidPackage(
            "The downloaded update did not match the installed Chrome Web Store extension",
        ));
    }

    if compare_dotted_versions(&prepared.version, &current.version)? <= 0 {
        return Ok(ExtensionUpdateEvaluation {
            is_update: false,
            added_capabilities: Vec::new(),
        });
    }

    let existing: HashSet<String> = current_capabilities
        .iter()
        .take(MAXIMUM_MANIFEST_CAPABILITIES)
        .filter(|v| !v.trim().is_empty())
        .map(|v| v.to_lowercase())
        .collect();

    let mut seen_added = HashSet::<String>::new();
    let mut added = Vec::<String>::new();
    for value in prepared
        .requested_capabilities
        .iter()
        .take(MAXIMUM_MANIFEST_CAPABILITIES)
    {
        if value.trim().is_empty() {
            continue;
        }
        let lower = value.to_lowercase();
        if existing.contains(&lower) || !seen_added.insert(lower) {
            continue;
        }
        added.push(value.clone());
    }
    added.sort_by_key(|v| v.to_lowercase());

    Ok(ExtensionUpdateEvaluation {
        is_update: true,
        added_capabilities: added,
    })
}

fn parse_dotted_version(value: &str) -> Result<[u16; 4], ExtensionError> {
    let trimmed = value.trim();
    let utf16_len = trimmed.encode_utf16().count();
    if utf16_len == 0 || utf16_len > 64 {
        return Err(ExtensionError::InvalidVersion(
            "The extension version is not a bounded dotted version",
        ));
    }
    let raw_parts: Vec<&str> = trimmed.split('.').collect();
    if !(1..=4).contains(&raw_parts.len()) {
        return Err(ExtensionError::InvalidVersion(
            "The extension version must contain one to four numeric parts",
        ));
    }
    let mut parsed = [0u16; 4];
    for (idx, part) in raw_parts.iter().enumerate() {
        if part.is_empty() || part.len() > 5 || !part.bytes().all(|b| b.is_ascii_digit()) {
            return Err(ExtensionError::InvalidVersion(
                "The extension version contains an invalid numeric part",
            ));
        }
        parsed[idx] = part.parse::<u16>().map_err(|_| {
            ExtensionError::InvalidVersion("The extension version contains an invalid numeric part")
        })?;
    }
    Ok(parsed)
}
