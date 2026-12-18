//! MV2/MV3 `manifest.json` parser, capability extraction, icon/popup/options resolution, and
//! public key injection.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use misha_policy::sanitize_single_line;
use serde_json::{Map, Value};

use crate::archive::{
    normalize_extension_relative_file_path, normalize_extension_relative_path,
    resolve_safe_extension_file_path,
};
use crate::error::ExtensionError;

/// Maximum manifest file size (`2 MiB`).
pub const MAXIMUM_MANIFEST_BYTES: u64 = 2 * 1024 * 1024;
/// Maximum capability entries extracted from or retained per extension.
pub const MAXIMUM_MANIFEST_CAPABILITIES: usize = 4_096;
/// Maximum UTF-16 length of a single capability value.
pub const MAXIMUM_MANIFEST_CAPABILITY_CHARACTERS: usize = 4_096;
/// Maximum UTF-8 byte length of a single capability value.
pub const MAXIMUM_MANIFEST_CAPABILITY_BYTES: usize = 16 * 1024;
/// Maximum total UTF-8 byte length of retained capabilities per extension.
pub const MAXIMUM_RETAINED_CAPABILITY_BYTES_PER_EXTENSION: usize = 512 * 1024;

/// Parsed Chrome extension manifest metadata (MV2 / MV3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionManifest {
    pub manifest_version: i64,
    pub name: String,
    pub version: String,
    pub launch_path: Option<String>,
    pub requested_capabilities: Vec<String>,
    pub popup_path: Option<String>,
    pub options_path: Option<String>,
    pub description: Option<String>,
    pub icon_path: Option<String>,
    pub raw_root: Map<String, Value>,
}

/// Locates the directory containing `manifest.json` under `extraction_path`.
/// Uses `extraction_path` directly if present; otherwise allows a single nested `manifest.json`.
pub fn locate_manifest_root(extraction_path: &Path) -> Result<PathBuf, ExtensionError> {
    let direct = extraction_path.join("manifest.json");
    if direct.is_file() {
        return Ok(extraction_path.to_path_buf());
    }

    let mut found = Vec::new();
    collect_manifest_files(extraction_path, &mut found, 2)?;
    if found.len() != 1 {
        return Err(ExtensionError::InvalidManifest(
            "The package must contain one extension manifest.json file",
        ));
    }
    found[0]
        .parent()
        .map(Path::to_path_buf)
        .ok_or(ExtensionError::InvalidManifest(
            "The package must contain one extension manifest.json file",
        ))
}

fn collect_manifest_files(
    dir: &Path,
    found: &mut Vec<PathBuf>,
    limit: usize,
) -> Result<(), ExtensionError> {
    for entry_res in fs::read_dir(dir)? {
        if found.len() >= limit {
            break;
        }
        let entry = entry_res?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            collect_manifest_files(&path, found, limit)?;
        } else if meta.is_file() && entry.file_name().to_string_lossy() == "manifest.json" {
            found.push(path);
        }
    }
    Ok(())
}

/// Reads and validates `manifest.json` from `extension_root`.
pub fn read_manifest(extension_root: &Path) -> Result<ExtensionManifest, ExtensionError> {
    let manifest_path = extension_root.join("manifest.json");
    let meta = fs::metadata(&manifest_path).map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            ExtensionError::InvalidManifest("The selected folder does not contain manifest.json")
        } else {
            ExtensionError::Io(err)
        }
    })?;
    if !meta.is_file() {
        return Err(ExtensionError::InvalidManifest(
            "The selected folder does not contain manifest.json",
        ));
    }
    if meta.len() > MAXIMUM_MANIFEST_BYTES {
        return Err(ExtensionError::LimitExceeded(
            "The extension manifest is too large",
        ));
    }
    let text = fs::read_to_string(&manifest_path)?;
    parse_manifest_str(Some(extension_root), &text)
}

/// Parses an MV2/MV3 manifest JSON (with optional JSONC comments and trailing commas).
pub fn parse_manifest_str(
    extension_root: Option<&Path>,
    raw_json: &str,
) -> Result<ExtensionManifest, ExtensionError> {
    let stripped = strip_jsonc_comments_and_trailing_commas(raw_json);
    let root_value: Value = serde_json::from_str(&stripped)?;
    let Value::Object(manifest) = root_value else {
        return Err(ExtensionError::InvalidManifest(
            "The extension manifest must be a JSON object",
        ));
    };

    let name = read_required_manifest_string(&manifest, "name")?;
    let version = read_required_manifest_string(&manifest, "version")?;
    let manifest_version = manifest
        .get("manifest_version")
        .and_then(Value::as_i64)
        .filter(|v| *v == 2 || *v == 3)
        .ok_or(ExtensionError::InvalidManifest(
            "Only Manifest V2 and Manifest V3 extensions are supported",
        ))?;

    let popup_path = read_popup_path(&manifest);
    let options_path = read_options_path(&manifest);
    let launch_path = popup_path.clone().or_else(|| options_path.clone());
    let description = read_description(&manifest);
    let icon_path = extension_root.and_then(|root| read_best_icon_path(root, &manifest));
    let requested_capabilities = read_requested_capabilities(&manifest)?;

    Ok(ExtensionManifest {
        manifest_version,
        name,
        version,
        launch_path,
        requested_capabilities,
        popup_path,
        options_path,
        description,
        icon_path,
        raw_root: manifest,
    })
}

/// Extracts and deduplicates capability declarations from an MV2/MV3 manifest object.
pub fn read_requested_capabilities(
    manifest: &Map<String, Value>,
) -> Result<Vec<String>, ExtensionError> {
    let mut seen_lower = HashSet::<String>::new();
    let mut capabilities = Vec::<String>::new();
    let mut retained_bytes = 0usize;

    add_manifest_array(
        manifest.get("permissions"),
        "Permission",
        &mut seen_lower,
        &mut capabilities,
        &mut retained_bytes,
        true,
    )?;
    add_manifest_array(
        manifest.get("host_permissions"),
        "Site access",
        &mut seen_lower,
        &mut capabilities,
        &mut retained_bytes,
        false,
    )?;
    add_manifest_array(
        manifest.get("optional_permissions"),
        "Optional permission",
        &mut seen_lower,
        &mut capabilities,
        &mut retained_bytes,
        true,
    )?;
    add_manifest_array(
        manifest.get("optional_host_permissions"),
        "Optional site access",
        &mut seen_lower,
        &mut capabilities,
        &mut retained_bytes,
        false,
    )?;

    if let Some(Value::Array(content_scripts)) = manifest.get("content_scripts") {
        for script in content_scripts {
            let Some(script_obj) = script.as_object() else {
                continue;
            };
            if capabilities.len() >= MAXIMUM_MANIFEST_CAPABILITIES {
                return Err(ExtensionError::LimitExceeded(
                    "The extension manifest declares too many capabilities to review safely",
                ));
            }
            add_manifest_array(
                script_obj.get("matches"),
                "Runs on",
                &mut seen_lower,
                &mut capabilities,
                &mut retained_bytes,
                false,
            )?;
        }
    }

    if let Some(Value::Object(externally_connectable)) = manifest.get("externally_connectable") {
        add_manifest_array(
            externally_connectable.get("matches"),
            "Accepts connections from",
            &mut seen_lower,
            &mut capabilities,
            &mut retained_bytes,
            false,
        )?;
    }

    capabilities.sort_by_key(|a| a.to_lowercase());
    Ok(capabilities)
}

/// Resolves the best existing relative icon path declared in `manifest` inside `extension_root`.
pub fn read_best_icon_path(extension_root: &Path, manifest: &Map<String, Value>) -> Option<String> {
    let mut candidates: Vec<&str> = Vec::new();
    if let Some(Value::Object(icons)) = manifest.get("icons") {
        for preferred in ["48", "128", "32", "64", "16"] {
            if let Some(val) = icons.get(preferred).and_then(Value::as_str) {
                candidates.push(val);
            }
        }
        for val in icons.values().filter_map(Value::as_str) {
            candidates.push(val);
        }
    }

    let action_icon = manifest
        .get("action")
        .and_then(|v| v.get("default_icon"))
        .or_else(|| {
            manifest
                .get("browser_action")
                .and_then(|v| v.get("default_icon"))
        });

    match action_icon {
        Some(Value::Object(action_icons)) => {
            for preferred in ["48", "32", "16"] {
                if let Some(val) = action_icons.get(preferred).and_then(Value::as_str) {
                    candidates.push(val);
                }
            }
            for val in action_icons.values().filter_map(Value::as_str) {
                candidates.push(val);
            }
        }
        Some(Value::String(single)) => candidates.push(single.as_str()),
        _ => {}
    }

    for candidate in candidates {
        if candidate.trim().is_empty() {
            continue;
        }
        let Some(normalized) = normalize_extension_relative_file_path(Some(candidate)) else {
            continue;
        };
        if let Some(full) = resolve_safe_extension_file_path(extension_root, Some(&normalized))
            && full.is_file()
        {
            return Some(normalized);
        }
    }
    None
}

/// Writes the base64-encoded SPKI `public_key` into `manifest.json["key"]` if not already equal.
pub fn add_manifest_key(
    extension_root: &Path,
    manifest: &mut Map<String, Value>,
    public_key: &[u8],
) -> Result<(), ExtensionError> {
    let encoded_key = BASE64_STANDARD.encode(public_key);
    if manifest
        .get("key")
        .and_then(Value::as_str)
        .is_some_and(|existing| existing == encoded_key)
    {
        return Ok(());
    }
    manifest.insert("key".to_owned(), Value::String(encoded_key));
    let json = serde_json::to_string_pretty(manifest)?;
    fs::write(extension_root.join("manifest.json"), json.as_bytes())?;
    Ok(())
}

fn add_manifest_array(
    node: Option<&Value>,
    label: &str,
    seen_lower: &mut HashSet<String>,
    destination: &mut Vec<String>,
    retained_bytes: &mut usize,
    classify_hosts: bool,
) -> Result<(), ExtensionError> {
    let Some(Value::Array(values)) = node else {
        return Ok(());
    };
    for item in values {
        if destination.len() >= MAXIMUM_MANIFEST_CAPABILITIES {
            return Err(ExtensionError::LimitExceeded(
                "The extension manifest declares too many capabilities to review safely",
            ));
        }
        let Some(raw) = item.as_str() else {
            continue;
        };
        let value = raw.trim();
        if value.is_empty() {
            continue;
        }
        if value.encode_utf16().count() > MAXIMUM_MANIFEST_CAPABILITY_CHARACTERS
            || value.len() > MAXIMUM_MANIFEST_CAPABILITY_BYTES
        {
            return Err(ExtensionError::LimitExceeded(
                "The extension manifest contains a capability that is too large to review safely",
            ));
        }
        let effective_label = if classify_hosts && is_manifest_host_pattern(value) {
            replace_permission_with_site_access(label)
        } else {
            label
        };
        let capability = format!("{effective_label}: {value}");
        let key = capability.to_lowercase();
        if !seen_lower.insert(key) {
            continue;
        }
        *retained_bytes =
            retained_bytes
                .checked_add(capability.len())
                .ok_or(ExtensionError::LimitExceeded(
                    "The extension manifest declares too much capability data to review safely",
                ))?;
        if *retained_bytes > MAXIMUM_RETAINED_CAPABILITY_BYTES_PER_EXTENSION {
            return Err(ExtensionError::LimitExceeded(
                "The extension manifest declares too much capability data to review safely",
            ));
        }
        destination.push(capability);
    }
    Ok(())
}

fn replace_permission_with_site_access(label: &str) -> &'static str {
    if label.eq_ignore_ascii_case("Permission") {
        "Site access"
    } else if label.eq_ignore_ascii_case("Optional permission") {
        "Optional site access"
    } else {
        "Site access"
    }
}

fn is_manifest_host_pattern(value: &str) -> bool {
    value.eq_ignore_ascii_case("<all_urls>") || value.contains("://")
}

fn read_required_manifest_string(
    manifest: &Map<String, Value>,
    property_name: &str,
) -> Result<String, ExtensionError> {
    let raw = manifest.get(property_name).and_then(Value::as_str);
    let Some(text) = raw else {
        return Err(ExtensionError::InvalidManifest(match property_name {
            "name" => "The extension manifest has an invalid name",
            "version" => "The extension manifest has an invalid version",
            _ => "The extension manifest is missing a required string field",
        }));
    };
    if text.trim().is_empty() || text.encode_utf16().count() > 512 {
        return Err(ExtensionError::InvalidManifest(match property_name {
            "name" => "The extension manifest has an invalid name",
            "version" => "The extension manifest has an invalid version",
            _ => "The extension manifest has an oversized string field",
        }));
    }
    Ok(text.trim().to_owned())
}

fn read_popup_path(manifest: &Map<String, Value>) -> Option<String> {
    let candidates = [
        manifest.get("action").and_then(|v| v.get("default_popup")),
        manifest
            .get("browser_action")
            .and_then(|v| v.get("default_popup")),
        manifest
            .get("page_action")
            .and_then(|v| v.get("default_popup")),
    ];
    for candidate in candidates.into_iter().flatten() {
        let Some(raw) = candidate.as_str() else {
            continue;
        };
        if let Some(norm) = normalize_extension_relative_path(Some(raw)) {
            return Some(norm);
        }
    }
    None
}

fn read_options_path(manifest: &Map<String, Value>) -> Option<String> {
    let candidates = [
        manifest.get("options_ui").and_then(|v| v.get("page")),
        manifest.get("options_page"),
    ];
    for candidate in candidates.into_iter().flatten() {
        let Some(raw) = candidate.as_str() else {
            continue;
        };
        if let Some(norm) = normalize_extension_relative_path(Some(raw)) {
            return Some(norm);
        }
    }
    None
}

fn read_description(manifest: &Map<String, Value>) -> Option<String> {
    let raw = manifest.get("description")?.as_str()?.trim();
    if raw.is_empty() {
        return None;
    }
    let sanitized = sanitize_single_line(Some(raw), 512);
    if sanitized.is_empty() {
        None
    } else {
        Some(sanitized)
    }
}

/// Strips JSONC `//` line comments, `/* ... */` block comments, and trailing commas before `}`/`]`.
fn strip_jsonc_comments_and_trailing_commas(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut no_comments = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    let mut in_string = false;
    let mut escaped = false;

    while i < bytes.len() {
        let b = bytes[i];
        if in_string {
            no_comments.push(b);
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            i += 1;
            continue;
        }

        if b == b'"' {
            in_string = true;
            no_comments.push(b);
            i += 1;
            continue;
        }

        if b == b'/' && i + 1 < bytes.len() {
            if bytes[i + 1] == b'/' {
                i += 2;
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            if bytes[i + 1] == b'*' {
                i += 2;
                while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(bytes.len());
                continue;
            }
        }

        no_comments.push(b);
        i += 1;
    }

    // Remove trailing commas immediately preceding `}` or `]`.
    let mut out = Vec::with_capacity(no_comments.len());
    let mut j = 0usize;
    in_string = false;
    escaped = false;
    while j < no_comments.len() {
        let b = no_comments[j];
        if in_string {
            out.push(b);
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            j += 1;
            continue;
        }
        if b == b'"' {
            in_string = true;
            out.push(b);
            j += 1;
            continue;
        }
        if b == b',' {
            let mut k = j + 1;
            while k < no_comments.len() && no_comments[k].is_ascii_whitespace() {
                k += 1;
            }
            if k < no_comments.len() && (no_comments[k] == b'}' || no_comments[k] == b']') {
                j += 1;
                continue;
            }
        }
        out.push(b);
        j += 1;
    }

    String::from_utf8_lossy(&out).into_owned()
}
