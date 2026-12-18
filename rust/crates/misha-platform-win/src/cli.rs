//! Startup, restart, and live-probe CLI argument parsing and address resolution.

use std::collections::HashSet;

use misha_policy::resolve_address;
pub use misha_policy::{StartupArguments, parse_startup_arguments};
use url::Url;

use crate::PlatformError;

pub const PRIVATE_PROBE_ARGUMENT: &str = "--private-probe";
pub const PRIVATE_CHURN_PROBE_ARGUMENT: &str = "--private-churn-probe";
pub const NORMAL_PROFILE_ARGUMENT: &str = "--normal-profile";
pub const MULTI_VIEW_ARGUMENT: &str = "--multi-view";

pub const CHURN_MIN_CYCLES: u32 = 3;
pub const CHURN_MAX_CYCLES: u32 = 32;
pub const CHURN_MIN_BATCH_SIZE: u32 = 1;
pub const CHURN_MAX_BATCH_SIZE: u32 = 4;
pub const CHURN_MIN_DWELL_MS: u64 = 250;
pub const CHURN_MAX_DWELL_MS: u64 = 5_000;
pub const MULTI_VIEW_MIN: u32 = 2;
pub const MULTI_VIEW_MAX: u32 = 4;

/// Configuration for `--private-churn-probe`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrivateChurnConfig {
    pub startup_url: String,
    pub cycles: u32,
    pub batch_size: u32,
    pub dwell_ms: u64,
}

/// Launch mode derived from `ProbeLaunchContract.mjs` flags.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeLaunchMode {
    Normal,
    PrivateProbe { startup_url: Option<String> },
    PrivateChurnProbe(PrivateChurnConfig),
    NormalProfile { startup_url: Option<String> },
}

/// Parsed probe and profile flags separated from generic navigation arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeLaunchArgs {
    pub mode: ProbeLaunchMode,
    pub multi_view: Option<u32>,
    pub user_data_dir: Option<String>,
    pub remaining_navigation_arguments: Vec<String>,
}

/// Resolves the initial navigation address from already-separated navigation arguments,
/// matching C# `Program.ResolveStartupAddressCandidates`.
pub fn resolve_startup_address<S: AsRef<str>>(nav_args: &[S]) -> Option<String> {
    if nav_args.is_empty() {
        return None;
    }

    if nav_args.len() == 1 {
        let single = nav_args[0].as_ref();
        if single.is_empty() || single.starts_with(['-', '/']) {
            return None;
        }
        let normalized = single.trim().trim_matches(['"', '\'']);
        if normalized.is_empty() || normalized.starts_with(['-', '/']) {
            return None;
        }
        return if resolve_address(normalized).error.is_none() {
            Some(normalized.to_owned())
        } else {
            None
        };
    }

    let non_switch_args: Vec<&str> = nav_args
        .iter()
        .map(AsRef::as_ref)
        .filter(|arg| !arg.starts_with(['-', '/']))
        .collect();
    if non_switch_args.is_empty() {
        return None;
    }

    let mut seen = HashSet::new();
    let mut candidates = Vec::new();

    let full = non_switch_args.join(" ");
    let full_trimmed = full.trim().to_owned();
    if !full_trimmed.is_empty() && seen.insert(full_trimmed.clone()) {
        candidates.push(full_trimmed);
    }

    for start in 0..non_switch_args.len() {
        let tail = non_switch_args[start..].join(" ");
        let tail_trimmed = tail.trim().to_owned();
        if !tail_trimmed.is_empty() && seen.insert(tail_trimmed.clone()) {
            candidates.push(tail_trimmed);
        }
    }

    for arg in &non_switch_args {
        let trimmed = arg.trim().to_owned();
        if !trimmed.is_empty() && seen.insert(trimmed.clone()) {
            candidates.push(trimmed);
        }
    }

    for candidate in candidates {
        let normalized = candidate.trim().trim_matches(['"', '\'']);
        if normalized.is_empty() || normalized.starts_with(['-', '/']) {
            continue;
        }
        if resolve_address(normalized).error.is_none() {
            return Some(normalized.to_owned());
        }
    }

    None
}

/// Parses raw process arguments (consuming restart flags) and resolves the startup address.
pub fn resolve_startup_address_from_args<S: AsRef<str>>(raw_args: &[S]) -> Option<String> {
    misha_policy::resolve_startup_address(raw_args)
}

/// Validates a `--private-churn-probe` URL matching `ProbeLaunchContract.mjs`:
/// `http://127.0.0.1[:port]/probe?token=<uuid>` with no userinfo.
pub fn validate_private_churn_url(url_str: &str) -> Result<(), PlatformError> {
    let parsed = Url::parse(url_str).map_err(|_| {
        PlatformError::InvalidArgument(
            "Private churn requires an absolute loopback fixture URL".to_owned(),
        )
    })?;

    let token = parsed
        .query_pairs()
        .find(|(k, _)| k == "token")
        .map(|(_, v)| v.into_owned())
        .unwrap_or_default();

    if parsed.scheme() != "http"
        || parsed.host_str() != Some("127.0.0.1")
        || parsed.path() != "/probe"
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || !is_uuid_v4_shape(&token)
    {
        return Err(PlatformError::InvalidArgument(
            "Private churn requires tokenized http://127.0.0.1 loopback fixture URL".to_owned(),
        ));
    }

    Ok(())
}

/// Extracts `--user-data-dir=<path>` from a full Windows command line, matching
/// `ProbeLaunchContract.mjs` (`"--user-data-dir=..."`, `--user-data-dir="..."`, or unquoted).
pub fn extract_web_view_user_data_folder(command_line: &str) -> Option<String> {
    if command_line.is_empty() {
        return None;
    }

    let bytes = command_line.as_bytes();
    let lower = command_line.to_ascii_lowercase();
    let needle = "--user-data-dir=";

    let mut search_from = 0usize;
    while let Some(rel_idx) = lower[search_from..].find(needle) {
        let flag_idx = search_from + rel_idx;
        let preceded_by_space_or_start = flag_idx == 0 || bytes[flag_idx - 1].is_ascii_whitespace();
        let preceded_by_quote_at_token_start = flag_idx > 0
            && bytes[flag_idx - 1] == b'"'
            && (flag_idx == 1 || bytes[flag_idx - 2].is_ascii_whitespace());

        let value_start = flag_idx + needle.len();
        if preceded_by_quote_at_token_start {
            // Pattern: `"--user-data-dir=..."`
            if let Some(end_rel) = command_line[value_start..].find('"') {
                let value = &command_line[value_start..value_start + end_rel];
                if !value.is_empty() {
                    return Some(value.to_owned());
                }
            }
        } else if preceded_by_space_or_start {
            if command_line[value_start..].starts_with('"') {
                // Pattern: `--user-data-dir="..."`
                let inner_start = value_start + 1;
                if let Some(end_rel) = command_line[inner_start..].find('"') {
                    let value = &command_line[inner_start..inner_start + end_rel];
                    if !value.is_empty() {
                        return Some(value.to_owned());
                    }
                }
            } else {
                // Pattern: `--user-data-dir=unquoted`
                let rest = &command_line[value_start..];
                let end = rest
                    .find(|c: char| c.is_ascii_whitespace() || c == '"')
                    .unwrap_or(rest.len());
                let value = &rest[..end];
                if !value.is_empty() {
                    return Some(value.to_owned());
                }
            }
        }

        search_from = value_start;
    }

    None
}

/// Parses probe-launch and WebView2 `--user-data-dir` arguments from an argument slice.
pub fn parse_probe_launch_args<S: AsRef<str>>(
    args: &[S],
) -> Result<ProbeLaunchArgs, PlatformError> {
    let mut is_private_probe = false;
    let mut is_normal_profile = false;
    let mut churn_config: Option<PrivateChurnConfig> = None;
    let mut multi_view: Option<u32> = None;
    let mut user_data_dir: Option<String> = None;
    let mut remaining = Vec::new();

    let mut index = 0usize;
    while index < args.len() {
        let arg = args[index].as_ref();

        if let Some(dir) = extract_user_data_dir_from_arg(arg) {
            user_data_dir = Some(dir);
            index += 1;
            continue;
        }

        if arg == PRIVATE_PROBE_ARGUMENT {
            is_private_probe = true;
            index += 1;
            continue;
        }

        if arg == NORMAL_PROFILE_ARGUMENT {
            is_normal_profile = true;
            index += 1;
            continue;
        }

        if arg == PRIVATE_CHURN_PROBE_ARGUMENT {
            if index + 4 >= args.len() {
                return Err(PlatformError::InvalidArgument(format!(
                    "{PRIVATE_CHURN_PROBE_ARGUMENT} requires <url> <cycles> <batch> <dwell_ms>"
                )));
            }
            let url = args[index + 1].as_ref();
            validate_private_churn_url(url)?;
            let cycles = parse_bounded_u32(
                args[index + 2].as_ref(),
                "churn.cycles",
                CHURN_MIN_CYCLES,
                CHURN_MAX_CYCLES,
            )?;
            let batch_size = parse_bounded_u32(
                args[index + 3].as_ref(),
                "churn.batchSize",
                CHURN_MIN_BATCH_SIZE,
                CHURN_MAX_BATCH_SIZE,
            )?;
            let dwell_ms = parse_bounded_u64(
                args[index + 4].as_ref(),
                "churn.dwellMs",
                CHURN_MIN_DWELL_MS,
                CHURN_MAX_DWELL_MS,
            )?;
            churn_config = Some(PrivateChurnConfig {
                startup_url: url.to_owned(),
                cycles,
                batch_size,
                dwell_ms,
            });
            index += 5;
            continue;
        }

        if arg == MULTI_VIEW_ARGUMENT {
            if index + 1 >= args.len() {
                return Err(PlatformError::InvalidArgument(format!(
                    "{MULTI_VIEW_ARGUMENT} requires an integer from {MULTI_VIEW_MIN} through {MULTI_VIEW_MAX}"
                )));
            }
            let value = parse_bounded_u32(
                args[index + 1].as_ref(),
                "multiView",
                MULTI_VIEW_MIN,
                MULTI_VIEW_MAX,
            )?;
            multi_view = Some(value);
            index += 2;
            continue;
        }

        remaining.push(arg.to_owned());
        index += 1;
    }

    if is_normal_profile && churn_config.is_some() {
        return Err(PlatformError::InvalidArgument(
            "Private churn cannot run against the normal profile".to_owned(),
        ));
    }
    if is_private_probe && is_normal_profile {
        return Err(PlatformError::InvalidArgument(
            "Cannot combine --private-probe with --normal-profile".to_owned(),
        ));
    }
    if is_private_probe && churn_config.is_some() {
        return Err(PlatformError::InvalidArgument(
            "Cannot combine --private-probe with --private-churn-probe".to_owned(),
        ));
    }

    let mode = if let Some(churn) = churn_config {
        ProbeLaunchMode::PrivateChurnProbe(churn)
    } else if is_private_probe {
        ProbeLaunchMode::PrivateProbe {
            startup_url: resolve_startup_address(&remaining),
        }
    } else if is_normal_profile {
        ProbeLaunchMode::NormalProfile {
            startup_url: resolve_startup_address(&remaining),
        }
    } else {
        ProbeLaunchMode::Normal
    };

    Ok(ProbeLaunchArgs {
        mode,
        multi_view,
        user_data_dir,
        remaining_navigation_arguments: remaining,
    })
}

fn extract_user_data_dir_from_arg(arg: &str) -> Option<String> {
    let trimmed = arg.trim_matches('"');
    let prefix = "--user-data-dir=";
    if trimmed.len() <= prefix.len() || !trimmed[..prefix.len()].eq_ignore_ascii_case(prefix) {
        return None;
    }
    let value = trimmed[prefix.len()..].trim_matches('"');
    if value.trim().is_empty() {
        return None;
    }
    Some(value.to_owned())
}

fn parse_bounded_u32(text: &str, name: &str, min: u32, max: u32) -> Result<u32, PlatformError> {
    let parsed = text.parse::<u32>().map_err(|_| {
        PlatformError::InvalidArgument(format!(
            "{name} must be an integer from {min} through {max}"
        ))
    })?;
    if parsed < min || parsed > max {
        return Err(PlatformError::InvalidArgument(format!(
            "{name} must be an integer from {min} through {max}"
        )));
    }
    Ok(parsed)
}

fn parse_bounded_u64(text: &str, name: &str, min: u64, max: u64) -> Result<u64, PlatformError> {
    let parsed = text.parse::<u64>().map_err(|_| {
        PlatformError::InvalidArgument(format!(
            "{name} must be an integer from {min} through {max}"
        ))
    })?;
    if parsed < min || parsed > max {
        return Err(PlatformError::InvalidArgument(format!(
            "{name} must be an integer from {min} through {max}"
        )));
    }
    Ok(parsed)
}

fn is_uuid_v4_shape(token: &str) -> bool {
    let bytes = token.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    for (i, &b) in bytes.iter().enumerate() {
        match i {
            8 | 13 | 18 | 23 => {
                if b != b'-' {
                    return false;
                }
            }
            _ => {
                if !b.is_ascii_hexdigit() {
                    return false;
                }
            }
        }
    }
    true
}
