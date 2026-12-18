//! HTTP cache validator sidecars (`list-*.txt.http-cache`) in exact 3-line v1 UTF-8 format.

use std::fs;
use std::path::{Path, PathBuf};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;

use crate::fetcher::FilterFetchError;
use crate::fs_util::atomic_write_bytes;

/// Maximum serialized byte size allowed for a `.http-cache` sidecar file (`4 KiB`).
pub const MAXIMUM_HTTP_CACHE_METADATA_BYTES: usize = 4 * 1024;

/// Maximum character length allowed for a cached HTTP `ETag` validator.
pub const MAXIMUM_ENTITY_TAG_CHARACTERS: usize = 1024;

/// Format version tag on line 1 of `.http-cache` sidecar files.
pub const HTTP_CACHE_VERSION: &str = "v1";

/// Suffix appended to filter list paths for HTTP validator metadata.
pub const HTTP_CACHE_SUFFIX: &str = ".http-cache";

/// Conditional HTTP request validators stored alongside a cached filter list.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HttpCacheValidators {
    pub etag: Option<String>,
    pub last_modified_unix: Option<i64>,
}

impl HttpCacheValidators {
    /// Returns `true` when neither `etag` nor `last_modified_unix` is present.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.etag.is_none() && self.last_modified_unix.is_none()
    }
}

/// Computes the `.http-cache` sidecar path for `filter_path` (e.g. `list-0.txt.http-cache`).
#[must_use]
pub fn http_cache_metadata_path(filter_path: &Path) -> PathBuf {
    let mut os = filter_path.as_os_str().to_os_string();
    os.push(HTTP_CACHE_SUFFIX);
    PathBuf::from(os)
}

/// Validates an HTTP ETag string against length (`<= 1024`) and control-character/newline rules.
pub fn validate_entity_tag(etag: &str) -> Result<&str, FilterFetchError> {
    if etag.chars().any(char::is_control) {
        return Err(FilterFetchError::InvalidEntityTag(
            "ETag contains control or newline characters",
        ));
    }
    let trimmed = etag.trim();
    if trimmed.is_empty() {
        return Err(FilterFetchError::InvalidEntityTag("ETag is empty"));
    }
    if trimmed.chars().count() > MAXIMUM_ENTITY_TAG_CHARACTERS {
        return Err(FilterFetchError::InvalidEntityTag(
            "ETag exceeded 1024 character limit",
        ));
    }
    Ok(trimmed)
}

/// Encodes `validators` into the exact 3-line v1 UTF-8 format (`v1`, base64 ETag, Unix seconds).
pub fn encode_http_cache_metadata(
    validators: &HttpCacheValidators,
) -> Result<String, FilterFetchError> {
    let encoded_etag = match validators.etag.as_deref() {
        Some(raw) => {
            let valid = validate_entity_tag(raw)?;
            BASE64_STANDARD.encode(valid.as_bytes())
        }
        None => String::new(),
    };
    let modified_seconds = validators
        .last_modified_unix
        .map_or_else(String::new, |ts| ts.to_string());

    let serialized = format!("{HTTP_CACHE_VERSION}\n{encoded_etag}\n{modified_seconds}\n");
    if serialized.len() > MAXIMUM_HTTP_CACHE_METADATA_BYTES {
        return Err(FilterFetchError::MetadataTooLarge {
            actual_bytes: serialized.len(),
            max_bytes: MAXIMUM_HTTP_CACHE_METADATA_BYTES,
        });
    }
    Ok(serialized)
}

/// Parses raw bytes of a `.http-cache` sidecar file, enforcing size, format, and ETag bounds.
pub fn decode_http_cache_metadata(raw: &[u8]) -> Result<HttpCacheValidators, FilterFetchError> {
    if raw.is_empty() {
        return Err(FilterFetchError::InvalidPayload(
            "empty http-cache metadata",
        ));
    }
    if raw.len() > MAXIMUM_HTTP_CACHE_METADATA_BYTES {
        return Err(FilterFetchError::MetadataTooLarge {
            actual_bytes: raw.len(),
            max_bytes: MAXIMUM_HTTP_CACHE_METADATA_BYTES,
        });
    }

    let text = std::str::from_utf8(raw)
        .map_err(|_| FilterFetchError::InvalidPayload("http-cache metadata is not valid UTF-8"))?;
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(text);

    let lines: Vec<&str> = text.lines().collect();
    if lines.len() != 3 || lines[0] != HTTP_CACHE_VERSION {
        return Err(FilterFetchError::InvalidPayload(
            "http-cache metadata must have exact 3-line v1 header",
        ));
    }

    let etag = if lines[1].is_empty() {
        None
    } else {
        let decoded_bytes = BASE64_STANDARD
            .decode(lines[1])
            .map_err(|_| FilterFetchError::InvalidEntityTag("invalid base64 in ETag line"))?;
        let decoded = String::from_utf8(decoded_bytes)
            .map_err(|_| FilterFetchError::InvalidEntityTag("decoded ETag is not valid UTF-8"))?;
        let validated = validate_entity_tag(&decoded)?;
        Some(validated.to_owned())
    };

    let last_modified_unix = if lines[2].is_empty() {
        None
    } else {
        let ts = lines[2].parse::<i64>().map_err(|_| {
            FilterFetchError::InvalidPayload("invalid Unix timestamp in http-cache metadata")
        })?;
        Some(ts)
    };

    Ok(HttpCacheValidators {
        etag,
        last_modified_unix,
    })
}

/// Reads `.http-cache` validators for `filter_path`, falling back gracefully to empty defaults
/// when the file is missing, oversized, or corrupt.
#[must_use]
pub fn read_http_cache_validators(filter_path: &Path) -> HttpCacheValidators {
    let metadata_path = http_cache_metadata_path(filter_path);
    let Ok(meta) = fs::metadata(&metadata_path) else {
        return HttpCacheValidators::default();
    };
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAXIMUM_HTTP_CACHE_METADATA_BYTES as u64 {
        return HttpCacheValidators::default();
    }
    let Ok(bytes) = fs::read(&metadata_path) else {
        return HttpCacheValidators::default();
    };
    decode_http_cache_metadata(&bytes).unwrap_or_default()
}

/// Atomically writes `.http-cache` validators for `filter_path`, or deletes any stale sidecar if
/// both validators are empty.
pub fn write_http_cache_validators(
    filter_path: &Path,
    validators: &HttpCacheValidators,
) -> Result<(), FilterFetchError> {
    let metadata_path = http_cache_metadata_path(filter_path);
    if validators.is_empty() {
        match fs::remove_file(&metadata_path) {
            Ok(()) => return Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(err.into()),
        }
    }

    let serialized = encode_http_cache_metadata(validators)?;
    atomic_write_bytes(&metadata_path, serialized.as_bytes())?;
    Ok(())
}
