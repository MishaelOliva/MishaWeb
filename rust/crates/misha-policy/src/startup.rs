//! Process startup argument parsing and initial navigation resolution.

use std::collections::HashSet;

use crate::browser_policy::resolve_address;

const RESTART_AFTER_PID_ARGUMENT: &str = "--restart-after-pid";
const RESTART_AFTER_START_TICKS_ARGUMENT: &str = "--restart-wait-start-ticks";

/// Parsed process startup arguments separating restart handoff switches from navigation arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartupArguments {
    pub restart_after_process_id: Option<u32>,
    pub navigation_arguments: Vec<String>,
    pub restart_after_start_time_utc_ticks: Option<i64>,
}

/// Parses command-line startup arguments, consuming internal restart handoff flags.
pub fn parse_startup_arguments<S: AsRef<str>>(args: &[S]) -> StartupArguments {
    let mut restart_after_process_id: Option<u32> = None;
    let mut restart_after_start_time_utc_ticks: Option<i64> = None;
    let mut navigation_arguments = Vec::with_capacity(args.len());
    let current_pid = std::process::id();

    let mut index = 0usize;
    while index < args.len() {
        let argument = args[index].as_ref();
        if argument == RESTART_AFTER_PID_ARGUMENT {
            // Always consume the value paired with this internal switch so a malformed
            // PID never becomes a search or navigation request.
            if index + 1 >= args.len() {
                index += 1;
                continue;
            }
            index += 1;
            let pid_text = args[index].as_ref();
            if restart_after_process_id.is_none()
                && let Some(pid) = parse_non_negative_u32(pid_text)
                && pid > 0
                && pid != current_pid
            {
                restart_after_process_id = Some(pid);
            }
            index += 1;
            continue;
        }

        if argument == RESTART_AFTER_START_TICKS_ARGUMENT {
            if index + 1 >= args.len() {
                index += 1;
                continue;
            }
            index += 1;
            let ticks_text = args[index].as_ref();
            if restart_after_start_time_utc_ticks.is_none()
                && let Ok(ticks) = ticks_text.parse::<i64>()
                && ticks > 0
            {
                restart_after_start_time_utc_ticks = Some(ticks);
            }
            index += 1;
            continue;
        }

        navigation_arguments.push(argument.to_owned());
        index += 1;
    }

    StartupArguments {
        restart_after_process_id,
        navigation_arguments,
        restart_after_start_time_utc_ticks,
    }
}

/// Resolves the initial navigation address from raw startup arguments, if any.
pub fn resolve_startup_address<S: AsRef<str>>(args: &[S]) -> Option<String> {
    let parsed = parse_startup_arguments(args);
    resolve_startup_address_candidates(&parsed.navigation_arguments)
}

fn resolve_startup_address_candidates(args: &[String]) -> Option<String> {
    if args.is_empty() {
        return None;
    }

    if args.len() == 1 {
        let single = &args[0];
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

    let non_switch_args: Vec<&str> = args
        .iter()
        .map(String::as_str)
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

fn parse_non_negative_u32(text: &str) -> Option<u32> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse::<u32>().ok()
}
