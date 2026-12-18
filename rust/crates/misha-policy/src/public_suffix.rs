//! Offline Public Suffix List lookup compiled at build time into sorted static slices.

use std::borrow::Cow;
use std::net::{IpAddr, Ipv6Addr};
use std::str::FromStr;

use crate::browser_policy::normalize_exact_host;

include!(concat!(env!("OUT_DIR"), "/psl_data.rs"));

/// Returns the registrable site key (eTLD+1) for `host`, borrowing `host`
/// with zero allocations when it is already a clean lowercase ASCII host.
pub fn get_site_key(host: &str) -> Cow<'_, str> {
    let value = host.trim().trim_end_matches('.');
    if value.is_empty() || is_ip_literal(value) {
        return Cow::Borrowed(value);
    }

    let normalized: Cow<'_, str> = if is_clean_lowercase_ascii_host(value) {
        Cow::Borrowed(value)
    } else {
        let owned = normalize_exact_host(Some(value)).unwrap_or_else(|| value.to_lowercase());
        Cow::Owned(owned)
    };

    if !normalized.contains('.') {
        return normalized;
    }

    let bytes = normalized.as_bytes();
    let label_count = 1 + bytes.iter().filter(|&&b| b == b'.').count();
    let mut public_suffix_labels = 1usize;
    let mut current_start = 0usize;

    for index in 0..label_count {
        let suffix = &normalized[current_start..];
        let dot_offset = suffix.find('.');
        let remaining_labels = label_count - index;

        if PSL_EXCEPTIONS.binary_search(&suffix).is_ok() {
            public_suffix_labels = remaining_labels.saturating_sub(1).max(1);
            break;
        }
        if PSL_EXACT.binary_search(&suffix).is_ok() {
            public_suffix_labels = public_suffix_labels.max(remaining_labels);
        }
        if let Some(dot) = dot_offset {
            let wildcard_suffix = &suffix[dot + 1..];
            if PSL_WILDCARDS.binary_search(&wildcard_suffix).is_ok() {
                public_suffix_labels = public_suffix_labels.max(remaining_labels);
            }
            current_start += dot + 1;
        }
    }

    if label_count <= public_suffix_labels {
        return normalized;
    }

    let target_dot_skip = label_count - public_suffix_labels - 1;
    let mut cut_start = 0usize;
    for _ in 0..target_dot_skip {
        let Some(next_dot) = normalized[cut_start..].find('.') else {
            return normalized;
        };
        cut_start += next_dot + 1;
    }

    match normalized {
        Cow::Borrowed(s) => Cow::Borrowed(&s[cut_start..]),
        Cow::Owned(mut s) => {
            s.drain(..cut_start);
            Cow::Owned(s)
        }
    }
}

fn is_ip_literal(value: &str) -> bool {
    if IpAddr::from_str(value).is_ok() {
        return true;
    }
    if let Some(inner) = value.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        let addr_part = inner.split('%').next().unwrap_or(inner);
        return Ipv6Addr::from_str(addr_part).is_ok();
    }
    false
}

fn is_clean_lowercase_ascii_host(host: &str) -> bool {
    let bytes = host.as_bytes();
    if bytes.is_empty() || bytes.len() > 253 {
        return false;
    }

    let mut label_len = 0usize;
    let mut has_letter = false;
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b'.' {
            if label_len == 0 || label_len > 63 || bytes[idx - 1] == b'-' {
                return false;
            }
            label_len = 0;
            continue;
        }
        if b.is_ascii_lowercase() {
            has_letter = true;
        } else if b == b'-' {
            if label_len == 0 {
                return false;
            }
        } else if !b.is_ascii_digit() {
            return false;
        }
        label_len += 1;
    }

    has_letter && label_len > 0 && label_len <= 63 && bytes[bytes.len() - 1] != b'-'
}
