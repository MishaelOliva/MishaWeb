//! Ordinal case-insensitive string matching helpers matching .NET `StringComparison.OrdinalIgnoreCase`
//! and `char.ToUpperInvariant` semantics without locale sensitivity.

use std::cmp::Ordering;

/// Returns the number of UTF-16 code units in `value`.
#[inline]
pub(crate) fn utf16_len(value: &str) -> usize {
    if value.is_ascii() {
        value.len()
    } else {
        value.chars().map(char::len_utf16).sum()
    }
}

/// Compares two strings using .NET `OrdinalIgnoreCase` semantics (ASCII fast path + Unicode uppercase fallback).
#[inline]
pub(crate) fn cmp_ignore_case(left: &str, right: &str) -> Ordering {
    if left.is_ascii() && right.is_ascii() {
        let lb = left.as_bytes();
        let rb = right.as_bytes();
        let min_len = lb.len().min(rb.len());
        for i in 0..min_len {
            let l = lb[i].to_ascii_uppercase();
            let r = rb[i].to_ascii_uppercase();
            match l.cmp(&r) {
                Ordering::Equal => {}
                non_eq => return non_eq,
            }
        }
        return lb.len().cmp(&rb.len());
    }

    let mut li = left.chars().flat_map(char::to_uppercase);
    let mut ri = right.chars().flat_map(char::to_uppercase);
    loop {
        match (li.next(), ri.next()) {
            (Some(l), Some(r)) => match l.cmp(&r) {
                Ordering::Equal => {}
                non_eq => return non_eq,
            },
            (None, None) => return Ordering::Equal,
            (Some(_), None) => return Ordering::Greater,
            (None, Some(_)) => return Ordering::Less,
        }
    }
}

/// Returns `true` if `left` and `right` are equal under `OrdinalIgnoreCase`.
#[inline]
pub(crate) fn eq_ignore_case(left: &str, right: &str) -> bool {
    if left.is_ascii() && right.is_ascii() {
        return left.eq_ignore_ascii_case(right);
    }
    cmp_ignore_case(left, right) == Ordering::Equal
}

/// Returns `true` if `haystack` starts with `prefix` under `OrdinalIgnoreCase`.
#[inline]
pub(crate) fn starts_with_ignore_case(haystack: &str, prefix: &str) -> bool {
    if prefix.is_empty() {
        return true;
    }
    if haystack.is_ascii() && prefix.is_ascii() {
        return haystack
            .get(..prefix.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(prefix));
    }
    let mut hi = haystack.chars().flat_map(char::to_uppercase);
    let mut pi = prefix.chars().flat_map(char::to_uppercase);
    loop {
        match pi.next() {
            None => return true,
            Some(pc) => match hi.next() {
                Some(hc) if hc == pc => {}
                _ => return false,
            },
        }
    }
}

/// Returns `true` if `haystack` contains `needle` under `OrdinalIgnoreCase`.
#[inline]
pub(crate) fn contains_ignore_case(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    if haystack.is_ascii() && needle.is_ascii() {
        let nb = needle.as_bytes();
        return haystack
            .as_bytes()
            .windows(nb.len())
            .any(|w| w.eq_ignore_ascii_case(nb));
    }
    haystack
        .char_indices()
        .any(|(idx, _)| starts_with_ignore_case(&haystack[idx..], needle))
}

/// Returns `true` if `needle` starts at a non-alphanumeric word boundary inside `haystack`.
#[inline]
pub(crate) fn has_word_prefix(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    if haystack.is_ascii() && needle.is_ascii() {
        let hb = haystack.as_bytes();
        let nb = needle.as_bytes();
        if hb.len() <= nb.len() {
            return false;
        }
        for index in 1..=hb.len() - nb.len() {
            if hb[index - 1].is_ascii_alphanumeric() {
                continue;
            }
            if hb[index..index + nb.len()].eq_ignore_ascii_case(nb) {
                return true;
            }
        }
        return false;
    }

    let mut iter = haystack.char_indices();
    let Some((_, mut prev_ch)) = iter.next() else {
        return false;
    };
    for (idx, ch) in iter {
        if !prev_ch.is_alphanumeric() && starts_with_ignore_case(&haystack[idx..], needle) {
            return true;
        }
        prev_ch = ch;
    }
    false
}

/// Returns `true` if every character of `query` appears in order in `value` (case-insensitive).
#[inline]
pub(crate) fn is_subsequence(query: &str, value: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    if query.is_ascii() && value.is_ascii() {
        let qb = query.as_bytes();
        let vb = value.as_bytes();
        if qb.len() > vb.len() {
            return false;
        }
        let mut qi = 0usize;
        let mut target = qb[0].to_ascii_uppercase();
        let mut vi = 0usize;
        while vi < vb.len() && (vb.len() - vi) >= (qb.len() - qi) {
            if vb[vi].to_ascii_uppercase() == target {
                qi += 1;
                if qi == qb.len() {
                    return true;
                }
                target = qb[qi].to_ascii_uppercase();
            }
            vi += 1;
        }
        return false;
    }

    let q_upper: Vec<char> = query.chars().flat_map(char::to_uppercase).collect();
    if q_upper.is_empty() {
        return true;
    }
    let mut qi = 0usize;
    for vc in value.chars().flat_map(char::to_uppercase) {
        if vc == q_upper[qi] {
            qi += 1;
            if qi == q_upper.len() {
                return true;
            }
        }
    }
    false
}
