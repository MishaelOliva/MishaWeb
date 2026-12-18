//! Shared, audited JavaScript payloads injected into browser documents.
//!
//! Zero Win32 and zero UI dependencies so desktop, mobile, and WASM targets can
//! consume the exact same canonical `.js` sources as the legacy C# host.

use std::sync::LazyLock;

/// Domains the injected runtime treats as YouTube.
pub const YOUTUBE_HOST_MARKERS: [&str; 3] = [
    "youtube.com",
    "youtube-nocookie.com",
    "youtubekids.com",
];

/// Placeholder replaced with a per-tab random control channel before injection.
pub const CONTROL_CHANNEL_PLACEHOLDER: &str = "__MISHA_ADBLOCK_CONTROL_CHANNEL__";

const fn strip_trailing_line_ending(s: &str) -> &str {
    let bytes = s.as_bytes();
    let mut len = bytes.len();
    if len > 0 && bytes[len - 1] == b'\n' {
        len -= 1;
        if len > 0 && bytes[len - 1] == b'\r' {
            len -= 1;
        }
    }
    let (prefix, _) = bytes.split_at(len);
    match core::str::from_utf8(prefix) {
        Ok(valid) => valid,
        Err(_) => unreachable!(),
    }
}

fn normalize_newlines(s: &str) -> String {
    let normalized = if s.contains("\r\n") {
        s.replace("\r\n", "\n")
    } else {
        s.to_owned()
    };
    normalized
        .strip_suffix('\n')
        .unwrap_or(&normalized)
        .to_owned()
}

pub const UNIVERSAL_BOOTSTRAP_SOURCE: &str = strip_trailing_line_ending(include_str!(
    "../../../../shared/scripts/adblock-universal-bootstrap.js"
));

const YOUTUBE_PREFIX: &str = strip_trailing_line_ending(include_str!(
    "../../../../shared/scripts/adblock-youtube-prefix.js"
));

const SOURCE_HEADER: &str = strip_trailing_line_ending(include_str!(
    "../../../../shared/scripts/adblock-source-header.js"
));

const YOUTUBE_RUNTIME_HEADER: &str = strip_trailing_line_ending(include_str!(
    "../../../../shared/scripts/adblock-youtube-runtime-header.js"
));

const YOUTUBE_BODY: &str = strip_trailing_line_ending(include_str!(
    "../../../../shared/scripts/adblock-youtube-body.js"
));

const YOUTUBE_TRAILER: &str = strip_trailing_line_ending(include_str!(
    "../../../../shared/scripts/adblock-youtube-trailer.js"
));

pub const READER_MODE_TOGGLE: &str = strip_trailing_line_ending(include_str!(
    "../../../../shared/scripts/reader-mode-toggle.js"
));

pub const NO_MOTION_SCRIPT: &str = strip_trailing_line_ending(include_str!(
    "../../../../shared/scripts/no-motion.js"
));

pub const RESTORE_MOTION_SCRIPT: &str = strip_trailing_line_ending(include_str!(
    "../../../../shared/scripts/restore-motion.js"
));

pub const SITE_RESPONSIVENESS_SCRIPT: &str = strip_trailing_line_ending(include_str!(
    "../../../../shared/scripts/site-responsiveness.js"
));

static COMBINED_SOURCE: LazyLock<String> = LazyLock::new(|| {
    let prefix = normalize_newlines(YOUTUBE_PREFIX);
    let header = normalize_newlines(SOURCE_HEADER);
    let body = normalize_newlines(YOUTUBE_BODY);
    let trailer = normalize_newlines(YOUTUBE_TRAILER);
    format!("(() => {{\n{prefix}\n{header}\n{body}\n{trailer}")
});

static COMBINED_YOUTUBE_RUNTIME_SOURCE: LazyLock<String> = LazyLock::new(|| {
    let prefix = normalize_newlines(YOUTUBE_PREFIX);
    let header = normalize_newlines(YOUTUBE_RUNTIME_HEADER);
    let body = normalize_newlines(YOUTUBE_BODY);
    let trailer = normalize_newlines(YOUTUBE_TRAILER);
    format!("(() => {{\n{prefix}\n{header}\n{body}\n{trailer}")
});

/// Returns the combined AdBlock document script (universal shield + YouTube runtime).
#[must_use]
pub fn source() -> &'static str {
    &COMBINED_SOURCE
}

/// Returns the YouTube-only document runtime script.
#[must_use]
pub fn youtube_runtime_source() -> &'static str {
    &COMBINED_YOUTUBE_RUNTIME_SOURCE
}

/// Returns the combined AdBlock document script bound to `channel`.
#[must_use]
pub fn document_script_with_channel(channel: &str) -> String {
    source().replace(CONTROL_CHANNEL_PLACEHOLDER, channel)
}

/// Returns the compact universal bootstrap script bound to `channel`.
#[must_use]
pub fn universal_bootstrap_with_channel(channel: &str) -> String {
    normalize_newlines(UNIVERSAL_BOOTSTRAP_SOURCE).replace(CONTROL_CHANNEL_PLACEHOLDER, channel)
}

/// Returns the YouTube-only runtime script bound to `channel`.
#[must_use]
pub fn youtube_runtime_with_channel(channel: &str) -> String {
    if channel.is_empty() {
        youtube_runtime_source().to_owned()
    } else {
        youtube_runtime_source().replace(CONTROL_CHANNEL_PLACEHOLDER, channel)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn universal_bootstrap_respects_3kb_budget_and_excludes_youtube_selectors() {
        assert!(
            UNIVERSAL_BOOTSTRAP_SOURCE.len() <= 3_000,
            "UNIVERSAL_BOOTSTRAP_SOURCE exceeded 3000-byte budget ({} bytes)",
            UNIVERSAL_BOOTSTRAP_SOURCE.len()
        );
        assert!(!UNIVERSAL_BOOTSTRAP_SOURCE.contains("ytd-ad-slot-renderer"));
        assert!(!UNIVERSAL_BOOTSTRAP_SOURCE.contains("[id*=\"-ad-\"]"));
        assert!(!UNIVERSAL_BOOTSTRAP_SOURCE.contains("[class*=\"advert\"]"));
    }

    #[test]
    fn control_channel_is_substituted_cleanly() {
        let ch = "__test_channel_123";
        let universal = universal_bootstrap_with_channel(ch);
        assert!(universal.contains(ch));
        assert!(!universal.contains(CONTROL_CHANNEL_PLACEHOLDER));

        let full = document_script_with_channel(ch);
        assert!(full.contains(ch));
        assert!(!full.contains(CONTROL_CHANNEL_PLACEHOLDER));

        let yt = youtube_runtime_with_channel(ch);
        assert!(yt.contains(ch));
        assert!(!yt.contains(CONTROL_CHANNEL_PLACEHOLDER));
        assert!(!yt.contains("__mishaStopYouTubeRuntime"));
    }

    #[test]
    fn embedded_scripts_are_non_empty() {
        assert!(!source().is_empty());
        assert!(!youtube_runtime_source().is_empty());
        assert!(!READER_MODE_TOGGLE.is_empty());
        assert!(!NO_MOTION_SCRIPT.is_empty());
        assert!(!RESTORE_MOTION_SCRIPT.is_empty());
        assert!(!SITE_RESPONSIVENESS_SCRIPT.is_empty());
    }
}
