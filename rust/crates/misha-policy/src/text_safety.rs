//! Display text sanitization, credential redaction, and surrogate-safe truncation.

use std::borrow::Cow;

use url::Url;

use crate::browser_policy::starts_with_ignore_ascii_case;

/// Maximum URL input length parsed for display formatting.
pub const MAXIMUM_URL_INPUT_CHARACTERS_TO_PARSE: usize = 4_096;

/// Unicode Format (`Cf`) scalar ranges at or above U+00AD, matching .NET `UnicodeCategory.Format`.
const FORMAT_CHAR_RANGES: &[(u32, u32)] = &[
    (0x00AD, 0x00AD),
    (0x0600, 0x0605),
    (0x061C, 0x061C),
    (0x06DD, 0x06DD),
    (0x070F, 0x070F),
    (0x0890, 0x0891),
    (0x08E2, 0x08E2),
    (0x180E, 0x180E),
    (0x200B, 0x200F),
    (0x202A, 0x202E),
    (0x2060, 0x2064),
    (0x2066, 0x206F),
    (0xFEFF, 0xFEFF),
    (0xFFF9, 0xFFFB),
    (0x110BD, 0x110BD),
    (0x110CD, 0x110CD),
    (0x13430, 0x1343F),
    (0x1BCA0, 0x1BCA3),
    (0x1D173, 0x1D17A),
    (0xE0001, 0xE0001),
    (0xE0020, 0xE007F),
];

/// Normalizes `value` into a single trimmed line bounded to `maximum_length` UTF-16 code units.
pub fn sanitize_single_line(value: Option<&str>, maximum_length: usize) -> String {
    let Some(value) = value else {
        return String::new();
    };
    if value.is_empty() || maximum_length == 0 {
        return String::new();
    }

    let total_utf16 = utf16_len(value);
    if total_utf16 <= maximum_length {
        if is_already_clean_single_line(value) {
            return value.to_owned();
        }
    } else if !value.chars().next().is_some_and(char::is_whitespace)
        && is_clean_single_line_prefix(value, maximum_length)
    {
        if maximum_length == 1 {
            return "…".to_owned();
        }
        let prefix = truncate(value, maximum_length - 1).trim_end();
        return if prefix.is_empty() {
            "…".to_owned()
        } else {
            format!("{prefix}…")
        };
    }

    let max_inspected_utf16 = total_utf16.min(maximum_length.saturating_mul(2).saturating_add(2));
    let mut builder = String::with_capacity(value.len().min(max_inspected_utf16.saturating_mul(3)));
    let mut builder_utf16 = 0usize;
    let mut inspected_utf16 = 0usize;
    let mut truncated = max_inspected_utf16 < total_utf16;

    for ch in value.chars() {
        let ch_utf16 = ch.len_utf16();
        if inspected_utf16 + ch_utf16 > max_inspected_utf16 {
            truncated = true;
            break;
        }
        inspected_utf16 += ch_utf16;

        if ch == '\u{FFFD}' {
            continue;
        }

        if builder_utf16 + ch_utf16 > maximum_length {
            truncated = true;
            break;
        }

        let mapped = if ch.is_control() || is_unicode_format_char(ch) {
            ' '
        } else {
            ch
        };
        builder.push(mapped);
        builder_utf16 += ch_utf16;
    }

    let single_line = builder.trim();
    if !truncated {
        return single_line.to_owned();
    }
    if maximum_length == 1 {
        return "…".to_owned();
    }
    let prefix = truncate(single_line, maximum_length - 1).trim_end();
    if prefix.is_empty() {
        "…".to_owned()
    } else {
        format!("{prefix}…")
    }
}

/// Formats a URL safely for UI display, redacting embedded credentials.
pub fn format_url_for_display(value: Option<&str>, maximum_length: usize) -> String {
    let Some(value) = value else {
        return String::new();
    };
    if value.is_empty() || maximum_length == 0 {
        return String::new();
    }
    if utf16_len(value) > MAXIMUM_URL_INPUT_CHARACTERS_TO_PARSE {
        return sanitize_single_line(Some("Address too long to display"), maximum_length);
    }

    let Ok(uri) = Url::parse(value) else {
        return format_unparsed_url_for_display(value, maximum_length);
    };
    if !matches!(uri.scheme(), "http" | "https") {
        return format_unparsed_url_for_display(value, maximum_length);
    }

    let Some(host) = uri.host_str() else {
        return format_unparsed_url_for_display(value, maximum_length);
    };
    let mut canonical = String::with_capacity(value.len());
    canonical.push_str(&uri.scheme().to_ascii_lowercase());
    canonical.push_str("://");
    canonical.push_str(host);
    if let Some(port) = uri.port() {
        canonical.push(':');
        canonical.push_str(&port.to_string());
    }
    canonical.push_str(uri.path());
    if let Some(query) = uri.query() {
        canonical.push('?');
        canonical.push_str(query);
    }
    if let Some(fragment) = uri.fragment() {
        canonical.push('#');
        canonical.push_str(fragment);
    }

    let canonical = sanitize_single_line(Some(&canonical), maximum_length);
    let has_userinfo = !uri.username().is_empty() || uri.password().is_some();
    let display = if has_userinfo {
        format!("⚠ credentials hidden · {canonical}")
    } else {
        canonical
    };
    truncate_with_ellipsis(&display, maximum_length)
}

/// Formats a URL's host for compact UI display, stripping a leading `www.`.
pub fn format_host_for_display(value: Option<&str>, maximum_length: usize) -> String {
    let Some(value) = value else {
        return String::new();
    };
    if value.is_empty() || maximum_length == 0 {
        return String::new();
    }
    if utf16_len(value) > MAXIMUM_URL_INPUT_CHARACTERS_TO_PARSE {
        return sanitize_single_line(Some("Address too long to display"), maximum_length);
    }

    let Ok(uri) = Url::parse(value) else {
        return sanitize_single_line(Some("Invalid address"), maximum_length);
    };
    let Some(host) = uri.host_str() else {
        return sanitize_single_line(Some("Invalid address"), maximum_length);
    };
    if host.trim().is_empty() {
        return sanitize_single_line(Some("Invalid address"), maximum_length);
    }

    let display_host = if starts_with_ignore_ascii_case(host, "www.") {
        &host[4..]
    } else {
        host
    };
    sanitize_single_line(Some(display_host), maximum_length)
}

/// Strips replacement characters (`U+FFFD`) originating from unpaired UTF-16 surrogates.
pub fn remove_unpaired_surrogates(value: &str) -> Cow<'_, str> {
    if !value.contains('\u{FFFD}') {
        return Cow::Borrowed(value);
    }
    Cow::Owned(value.chars().filter(|&ch| ch != '\u{FFFD}').collect())
}

/// Decodes a UTF-16 slice into a valid UTF-8 `String`, dropping any unpaired surrogates.
pub fn remove_unpaired_surrogates_utf16(units: &[u16]) -> String {
    let mut out = String::with_capacity(units.len());
    let mut index = 0usize;
    while index < units.len() {
        let unit = units[index];
        if (0xD800..=0xDBFF).contains(&unit) {
            if index + 1 < units.len() && (0xDC00..=0xDFFF).contains(&units[index + 1]) {
                let hi = u32::from(unit - 0xD800);
                let lo = u32::from(units[index + 1] - 0xDC00);
                let scalar = 0x1_0000 + ((hi << 10) | lo);
                if let Some(ch) = char::from_u32(scalar) {
                    out.push(ch);
                }
                index += 2;
                continue;
            }
            index += 1;
            continue;
        }
        if (0xDC00..=0xDFFF).contains(&unit) {
            index += 1;
            continue;
        }
        if let Some(ch) = char::from_u32(u32::from(unit)) {
            out.push(ch);
        }
        index += 1;
    }
    out
}

/// Truncates `value` to at most `maximum_length` UTF-16 code units without splitting multi-unit characters.
pub fn truncate(value: &str, maximum_length: usize) -> &str {
    if maximum_length == 0 {
        return "";
    }

    let mut utf16_count = 0usize;
    for (byte_idx, ch) in value.char_indices() {
        let ch_utf16 = ch.len_utf16();
        if utf16_count + ch_utf16 > maximum_length {
            return &value[..byte_idx];
        }
        utf16_count += ch_utf16;
    }
    value
}

/// Truncates `value` to `maximum_length` UTF-16 code units, appending `…` when shortened.
pub fn truncate_with_ellipsis(value: &str, maximum_length: usize) -> String {
    if utf16_len(value) <= maximum_length {
        return value.to_owned();
    }
    if maximum_length == 0 {
        return String::new();
    }
    if maximum_length == 1 {
        return "…".to_owned();
    }
    let prefix = truncate(value, maximum_length - 1);
    format!("{prefix}…")
}

fn format_unparsed_url_for_display(value: &str, maximum_length: usize) -> String {
    let sanitized = sanitize_single_line(Some(value), MAXIMUM_URL_INPUT_CHARACTERS_TO_PARSE);
    let Some(scheme_delimiter) = sanitized.find("://") else {
        return truncate_with_ellipsis(&sanitized, maximum_length);
    };
    let scheme = &sanitized[..scheme_delimiter];
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return truncate_with_ellipsis(&sanitized, maximum_length);
    }

    let authority_start = scheme_delimiter + 3;
    let authority_end = sanitized[authority_start..]
        .find(['/', '?', '#'])
        .map_or(sanitized.len(), |offset| authority_start + offset);
    let Some(at_offset) = sanitized[authority_start..authority_end].rfind('@') else {
        return truncate_with_ellipsis(&sanitized, maximum_length);
    };
    let user_info_end = authority_start + at_offset;
    let redacted = format!(
        "⚠ credentials hidden · {}{}",
        &sanitized[..authority_start],
        &sanitized[user_info_end + 1..]
    );
    truncate_with_ellipsis(&redacted, maximum_length)
}

fn is_already_clean_single_line(value: &str) -> bool {
    let mut chars = value.chars();
    let Some(first) = chars.next() else {
        return true;
    };
    if first.is_whitespace() || value.chars().next_back().is_some_and(char::is_whitespace) {
        return false;
    }
    is_clean_single_line_chars(value.chars())
}

fn is_clean_single_line_prefix(value: &str, maximum_utf16_len: usize) -> bool {
    let mut utf16_count = 0usize;
    for ch in value.chars() {
        let next = utf16_count + ch.len_utf16();
        if next > maximum_utf16_len {
            break;
        }
        if !is_clean_single_line_char(ch) {
            return false;
        }
        utf16_count = next;
    }
    true
}

fn is_clean_single_line_chars(chars: impl Iterator<Item = char>) -> bool {
    chars.into_iter().all(is_clean_single_line_char)
}

fn is_clean_single_line_char(ch: char) -> bool {
    if (' '..='\x7E').contains(&ch) {
        return true;
    }
    ch != '\u{FFFD}' && !ch.is_control() && !is_unicode_format_char(ch)
}

fn is_unicode_format_char(ch: char) -> bool {
    let code = u32::from(ch);
    if code < 0x00AD {
        return false;
    }
    FORMAT_CHAR_RANGES
        .binary_search_by(|&(start, end)| {
            if code < start {
                std::cmp::Ordering::Greater
            } else if code > end {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .is_ok()
}

fn utf16_len(value: &str) -> usize {
    value.chars().map(char::len_utf16).sum()
}
