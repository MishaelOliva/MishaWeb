//! Zero-copy `rkyv` (`0.8`) compiled snapshot persistence (`compiled-rules-v2.rkyv`)
//! using `memmap2::Mmap` and FNV-1a source fingerprinting.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use memmap2::Mmap;

use crate::fallback::BUILT_IN_FALLBACK_RULES;
use crate::matcher::{CompiledRuleSet, MappedRuleSet, RegexCache};
use crate::model::{ArchivedCompiledRuleSetData, CompiledRuleSetData};
use crate::types::{AdBlockError, FilterSourceCategory};

/// Canonical `rkyv` compiled snapshot file name.
pub const COMPILED_SNAPSHOT_FILE_NAME: &str = "compiled-rules-v2.rkyv";

/// Legacy C# binary snapshot file name (explicitly ignored by Rust snapshot loading).
pub const LEGACY_SNAPSHOT_FILE_NAME: &str = "compiled-rules-v1.bin";

/// 4-byte file header magic (`"MWAB"`).
pub const COMPILED_SNAPSHOT_MAGIC: [u8; 4] = *b"MWAB";

/// Snapshot format version (`2` for zero-copy `rkyv` payload).
pub const COMPILED_SNAPSHOT_VERSION: u32 = 2;

/// Parser fingerprint version mixed into FNV-1a cache fingerprints.
pub const FILTER_PARSER_FINGERPRINT_VERSION: u64 = 2;

const SNAPSHOT_HEADER_BYTES: usize = 16;
const MAXIMUM_SNAPSHOT_BYTES: usize = 64 * 1024 * 1024;
const FNV_OFFSET_BASIS: u64 = 14_695_981_039_346_656_037;
const FNV_PRIME: u64 = 1_099_511_628_211;

#[inline]
const fn mix_u64(state: &mut u64, value: u64) {
    *state ^= value;
    *state = state.wrapping_mul(FNV_PRIME);
}

/// Computes a 64-bit FNV-1a hash over raw bytes.
#[must_use]
pub const fn compute_fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash = FNV_OFFSET_BASIS;
    let mut i = 0;
    while i < bytes.len() {
        hash ^= bytes[i] as u64;
        hash = hash.wrapping_mul(FNV_PRIME);
        i += 1;
    }
    hash
}

/// Computes the deterministic FNV-1a fingerprint of a list of filter source files,
/// matching `AdBlockEngine.ComputeSourcesFingerprint`. Returns `0` if empty or unreadable.
#[must_use]
pub fn compute_sources_fingerprint(sources: &[(&Path, FilterSourceCategory)]) -> u64 {
    if sources.is_empty() {
        return 0;
    }

    let mut hash = FNV_OFFSET_BASIS;
    mix_u64(&mut hash, FILTER_PARSER_FINGERPRINT_VERSION);
    mix_u64(&mut hash, BUILT_IN_FALLBACK_RULES.len() as u64);
    for rule in BUILT_IN_FALLBACK_RULES {
        mix_u64(&mut hash, rule.encode_utf16().count() as u64);
        for unit in rule.encode_utf16() {
            mix_u64(&mut hash, u64::from(unit));
        }
    }

    mix_u64(&mut hash, sources.len() as u64);
    for &(path, category) in sources {
        let Ok(meta) = fs::metadata(path) else {
            return 0;
        };
        let len = meta.len();
        if !meta.is_file() || len == 0 {
            return 0;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            return 0;
        };
        for ch in name.chars() {
            for lc in ch.to_lowercase() {
                mix_u64(&mut hash, u64::from(lc));
            }
        }
        mix_u64(&mut hash, u64::from(category as u8));
        mix_u64(&mut hash, len);
        let modified_ns = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0u64, |d| d.as_nanos() as u64);
        mix_u64(&mut hash, modified_ns);
    }

    if hash == 0 { 1 } else { hash }
}

/// Computes an FNV-1a fingerprint over in-memory tagged lines (useful for custom/testing caches).
#[must_use]
pub fn compute_tagged_lines_fingerprint<'a, I>(lines: I) -> u64
where
    I: IntoIterator<Item = (&'a str, FilterSourceCategory)>,
{
    let mut hash = FNV_OFFSET_BASIS;
    mix_u64(&mut hash, FILTER_PARSER_FINGERPRINT_VERSION);
    let mut count = 0u64;
    for (line, category) in lines {
        count += 1;
        mix_u64(&mut hash, u64::from(category as u8));
        mix_u64(&mut hash, line.len() as u64);
        for &b in line.as_bytes() {
            mix_u64(&mut hash, u64::from(b));
        }
    }
    if count == 0 {
        return 0;
    }
    mix_u64(&mut hash, count);
    if hash == 0 { 1 } else { hash }
}

/// Memory-mapped `compiled-rules-v2.rkyv` snapshot providing zero-copy `rkyv::access` views
/// with a persistent lazy [`RegexCache`] shared across all evaluations.
#[derive(Debug)]
pub struct CompiledSnapshot {
    mmap: Mmap,
    fingerprint: u64,
    regex_cache: RegexCache,
}

impl CompiledSnapshot {
    /// Opens and validates `path` (`compiled-rules-v2.rkyv`) via `memmap2::Mmap::map`
    /// and `rkyv::access` bytecheck validation.
    pub fn open(path: &Path, expected_fingerprint: Option<u64>) -> Result<Self, AdBlockError> {
        if path
            .file_name()
            .is_some_and(|n| n == LEGACY_SNAPSHOT_FILE_NAME)
        {
            return Err(AdBlockError::InvalidSnapshot(
                "legacy v1 binary snapshot is ignored",
            ));
        }

        let file = File::open(path)?;
        let meta = file.metadata()?;
        let len = meta.len();
        if len <= SNAPSHOT_HEADER_BYTES as u64 || len > MAXIMUM_SNAPSHOT_BYTES as u64 {
            return Err(AdBlockError::InvalidSnapshot(
                "snapshot length out of bounds",
            ));
        }

        let mmap = map_file_readonly(&file)?;
        if mmap.len() <= SNAPSHOT_HEADER_BYTES {
            return Err(AdBlockError::InvalidSnapshot("truncated snapshot header"));
        }
        if mmap[0..4] != COMPILED_SNAPSHOT_MAGIC {
            return Err(AdBlockError::InvalidSnapshot("invalid MWAB magic"));
        }
        let version = u32::from_le_bytes([mmap[4], mmap[5], mmap[6], mmap[7]]);
        if version != COMPILED_SNAPSHOT_VERSION {
            return Err(AdBlockError::InvalidSnapshot(
                "unsupported snapshot version",
            ));
        }
        let fingerprint = u64::from_le_bytes([
            mmap[8], mmap[9], mmap[10], mmap[11], mmap[12], mmap[13], mmap[14], mmap[15],
        ]);
        if let Some(expected) = expected_fingerprint
            && fingerprint != expected
        {
            return Err(AdBlockError::FingerprintMismatch {
                expected,
                actual: fingerprint,
            });
        }

        // Validate archived bytecheck bounds once up front.
        let archived = rkyv::access::<ArchivedCompiledRuleSetData, rkyv::rancor::Error>(
            &mmap[SNAPSHOT_HEADER_BYTES..],
        )
        .map_err(|err| AdBlockError::Rkyv(err.to_string()))?;
        let regex_cache = RegexCache::new(archived.regex_patterns.len());

        Ok(Self {
            mmap,
            fingerprint,
            regex_cache,
        })
    }

    /// Returns the stored FNV-1a fingerprint from the snapshot header.
    #[must_use]
    pub const fn fingerprint(&self) -> u64 {
        self.fingerprint
    }

    #[cfg(test)]
    pub(crate) fn regex_cache_initialized_count(&self) -> usize {
        self.regex_cache.initialized_count()
    }

    /// Returns a zero-copy `MappedRuleSet` backed directly by the memory-mapped `rkyv` payload.
    #[allow(unsafe_code)]
    pub fn rule_set(&self) -> Result<MappedRuleSet<'_>, AdBlockError> {
        // SAFETY: `CompiledSnapshot::open` validated `self.mmap[SNAPSHOT_HEADER_BYTES..]`
        // with `rkyv::access::<ArchivedCompiledRuleSetData, rkyv::rancor::Error>` up front,
        // and the read-only mapping is immutable for the lifetime of `self`.
        let archived = unsafe {
            rkyv::access_unchecked::<ArchivedCompiledRuleSetData>(
                &self.mmap[SNAPSHOT_HEADER_BYTES..],
            )
        };
        Ok(MappedRuleSet::new(archived, &self.regex_cache))
    }

    /// Deserializes an owned `'static` `CompiledRuleSet` from this validated mmap snapshot.
    #[allow(unsafe_code)]
    pub fn to_owned_rule_set(&self) -> Result<CompiledRuleSet, AdBlockError> {
        // SAFETY: `CompiledSnapshot::open` validated `self.mmap[SNAPSHOT_HEADER_BYTES..]`
        // with `rkyv::access::<ArchivedCompiledRuleSetData, rkyv::rancor::Error>` up front,
        // and the read-only mapping is immutable for the lifetime of `self`.
        let archived = unsafe {
            rkyv::access_unchecked::<ArchivedCompiledRuleSetData>(
                &self.mmap[SNAPSHOT_HEADER_BYTES..],
            )
        };
        let data: CompiledRuleSetData =
            rkyv::deserialize::<CompiledRuleSetData, rkyv::rancor::Error>(archived)
                .map_err(|err| AdBlockError::Rkyv(err.to_string()))?;
        Ok(CompiledRuleSet::from_data(data))
    }
}

impl CompiledRuleSet {
    /// Atomically serializes this compiled rule set to `path` (`compiled-rules-v2.rkyv`).
    pub fn save_snapshot(&self, path: &Path, fingerprint: u64) -> Result<(), AdBlockError> {
        save_snapshot_data(&self.data, path, fingerprint)
    }

    /// Loads an owned `CompiledRuleSet` from `compiled-rules-v2.rkyv` via `memmap2` + `rkyv::access`.
    pub fn load_snapshot(
        path: &Path,
        expected_fingerprint: Option<u64>,
    ) -> Result<Self, AdBlockError> {
        let snapshot = CompiledSnapshot::open(path, expected_fingerprint)?;
        snapshot.to_owned_rule_set()
    }
}

pub(crate) fn save_snapshot_data(
    data: &CompiledRuleSetData,
    path: &Path,
    fingerprint: u64,
) -> Result<(), AdBlockError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    let payload = rkyv::to_bytes::<rkyv::rancor::Error>(data)
        .map_err(|err| AdBlockError::Rkyv(err.to_string()))?;

    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0u128, |d| d.as_nanos());
    let temp_name = format!(
        "{}.{}.{}.tmp",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(COMPILED_SNAPSHOT_FILE_NAME),
        std::process::id(),
        nonce
    );
    let temp_path = path.with_file_name(temp_name);

    let write_result = (|| -> Result<(), AdBlockError> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)?;

        let mut header = [0u8; SNAPSHOT_HEADER_BYTES];
        header[0..4].copy_from_slice(&COMPILED_SNAPSHOT_MAGIC);
        header[4..8].copy_from_slice(&COMPILED_SNAPSHOT_VERSION.to_le_bytes());
        header[8..16].copy_from_slice(&fingerprint.to_le_bytes());
        file.write_all(&header)?;
        file.write_all(&payload)?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(err) = write_result {
        let _ = fs::remove_file(&temp_path);
        return Err(err);
    }

    if let Err(err) = fs::rename(&temp_path, path) {
        let _ = fs::remove_file(&temp_path);
        return Err(err.into());
    }

    Ok(())
}

#[allow(unsafe_code)]
fn map_file_readonly(file: &File) -> Result<Mmap, std::io::Error> {
    // SAFETY: The file handle is opened read-only for an immutable snapshot file
    // (`compiled-rules-v2.rkyv`) that is atomically replaced via temp-file + rename,
    // and callers validate the MWAB header, version, fingerprint, and `rkyv::access`
    // bytecheck bounds before dereferencing any archived bytes.
    unsafe { Mmap::map(file) }
}
