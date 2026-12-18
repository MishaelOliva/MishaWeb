//! Safe path resolution, zip-slip/symlink-proof ZIP extraction, and bounded directory copying.

use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};

use zip::ZipArchive;

use crate::error::ExtensionError;

/// Maximum extension package file size (`128 MiB`).
pub const MAXIMUM_PACKAGE_BYTES: u64 = 128 * 1024 * 1024;
/// Maximum total extracted extension payload size (`256 MiB`).
pub const MAXIMUM_EXTRACTED_BYTES: u64 = 256 * 1024 * 1024;
/// Maximum single extracted file size (`96 MiB`).
pub const MAXIMUM_SINGLE_FILE_BYTES: u64 = 96 * 1024 * 1024;
/// Maximum number of entries in an extension archive or unpacked directory.
pub const MAXIMUM_ARCHIVE_ENTRIES: usize = 8_192;
/// Maximum subdirectory nesting depth.
pub const MAXIMUM_DIRECTORY_DEPTH: usize = 64;

const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
const UNIX_IFMT_MASK: u32 = 0o17_0000;
const UNIX_IFLNK: u32 = 0o12_0000;

/// Resolves `relative_path` safely inside `extension_root`, returning `None` for traversal,
/// drive/UNC/rooted paths, invalid filename characters, or symlinked descendants.
pub fn resolve_safe_extension_file_path(
    extension_root: &Path,
    relative_path: Option<&str>,
) -> Option<PathBuf> {
    let root_str = extension_root.as_os_str();
    if root_str.is_empty() || extension_root.to_str().is_some_and(|s| s.trim().is_empty()) {
        return None;
    }

    let normalized = normalize_extension_relative_file_path(relative_path)?;
    let root_abs = lexical_absolute(extension_root).ok()?;
    let mut candidate = root_abs.clone();
    for segment in normalized.split('/') {
        candidate.push(segment);
        if let Ok(meta) = fs::symlink_metadata(&candidate)
            && is_reparse_point(&meta)
        {
            return None;
        }
    }

    if is_descendant_path(&root_abs, &candidate) {
        Some(candidate)
    } else {
        None
    }
}

/// Normalizes a relative file path inside an extension package, rejecting traversal, drive
/// letters, NUL bytes, empty segments, and Windows-invalid filename characters.
pub(crate) fn normalize_extension_relative_file_path(path: Option<&str>) -> Option<String> {
    let path = path?;
    let trimmed = path.trim().trim_start_matches(['/', '\\']);
    if trimmed.is_empty()
        || trimmed.encode_utf16().count() > 1_024
        || trimmed.contains(':')
        || trimmed.contains('\0')
    {
        return None;
    }

    let normalized = trimmed.replace('\\', "/");
    let segments: Vec<&str> = normalized.split('/').collect();
    if segments
        .iter()
        .any(|segment| !is_safe_file_segment(segment))
    {
        return None;
    }
    Some(segments.join("/"))
}

/// Normalizes a relative HTML/route path (URL-encoding each segment like C#
/// `NormalizeExtensionRelativePath`).
pub(crate) fn normalize_extension_relative_path(path: Option<&str>) -> Option<String> {
    let path = path?;
    let trimmed = path.trim().trim_start_matches(['/', '\\']);
    if trimmed.is_empty()
        || trimmed.encode_utf16().count() > 1_024
        || trimmed.contains(':')
        || trimmed.contains('\0')
    {
        return None;
    }

    let normalized = trimmed.replace('\\', "/");
    let segments: Vec<&str> = normalized.split('/').collect();
    if segments
        .iter()
        .any(|segment| segment.is_empty() || *segment == "." || *segment == "..")
    {
        return None;
    }

    let encoded: Vec<String> = segments
        .into_iter()
        .map(crate::store::escape_data_string)
        .collect();
    Some(encoded.join("/"))
}

/// Extracts a ZIP archive into `destination_root`, enforcing size/entry/depth limits and
/// rejecting traversal, rooted paths, duplicates, and symlinks/reparse points.
pub fn extract_archive<R: Read + Seek>(
    reader: R,
    destination_root: &Path,
) -> Result<(), ExtensionError> {
    let mut archive = ZipArchive::new(reader)?;
    if archive.len() > MAXIMUM_ARCHIVE_ENTRIES {
        return Err(ExtensionError::LimitExceeded(
            "The extension archive contains too many files",
        ));
    }

    let root_abs = lexical_absolute(destination_root)?;
    let mut total_bytes = 0u64;
    let mut seen_paths: HashSet<String> = HashSet::with_capacity(archive.len());

    for index in 0..archive.len() {
        let mut entry = archive.by_index(index)?;
        let raw_name = entry.name()?.into_owned();
        if raw_name
            .get(..9)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("__macosx/"))
        {
            continue;
        }

        if is_archive_link(&entry) {
            return Err(ExtensionError::UnsafePath);
        }

        let is_dir = entry.is_dir() || raw_name.ends_with('/') || raw_name.ends_with('\\');
        let (destination_path, normalized_key) =
            get_safe_archive_path(&root_abs, &raw_name, is_dir)?;
        if !seen_paths.insert(normalized_key) {
            return Err(ExtensionError::InvalidPackage(
                "The extension archive contains duplicate file paths",
            ));
        }

        let declared_size = entry.size();
        if declared_size > MAXIMUM_SINGLE_FILE_BYTES {
            return Err(ExtensionError::LimitExceeded(
                "The extension archive contains an oversized file",
            ));
        }
        total_bytes =
            total_bytes
                .checked_add(declared_size)
                .ok_or(ExtensionError::LimitExceeded(
                    "The extracted extension is too large",
                ))?;
        if total_bytes > MAXIMUM_EXTRACTED_BYTES {
            return Err(ExtensionError::LimitExceeded(
                "The extracted extension is too large",
            ));
        }

        if is_dir {
            ensure_safe_dir_all(&root_abs, &destination_path)?;
            continue;
        }

        if let Some(parent) = destination_path.parent() {
            ensure_safe_dir_all(&root_abs, parent)?;
        }

        let mut out_file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&destination_path)?;
        let limit = declared_size.min(MAXIMUM_SINGLE_FILE_BYTES);
        copy_bounded(&mut entry, &mut out_file, limit)?;
    }

    Ok(())
}

/// Extracts a ZIP or CRX payload starting at `zip_offset` into `destination_root`.
pub fn extract_archive_at_offset<R: Read + Seek>(
    reader: &mut R,
    zip_offset: u64,
    destination_root: &Path,
) -> Result<(), ExtensionError> {
    let segment = SegmentReader::new(reader, zip_offset)?;
    extract_archive(segment, destination_root)
}

/// Copies an unpacked extension directory into `destination_root`, rejecting symlinks/reparse
/// points and enforcing entry count, depth, single-file, and total-byte bounds.
pub fn copy_directory_bounded(
    source_root: &Path,
    destination_root: &Path,
) -> Result<(), ExtensionError> {
    let mut total_bytes = 0u64;
    let mut entry_count = 1usize;
    let mut pending: Vec<(PathBuf, PathBuf, usize)> =
        vec![(source_root.to_path_buf(), destination_root.to_path_buf(), 0)];

    while let Some((source, destination, depth)) = pending.pop() {
        let source_meta = fs::symlink_metadata(&source)?;
        if is_reparse_point(&source_meta) || !source_meta.is_dir() {
            return Err(ExtensionError::UnsafePath);
        }
        fs::create_dir_all(&destination)?;

        for entry_res in fs::read_dir(&source)? {
            let entry = entry_res?;
            let path = entry.path();
            let file_name = entry.file_name();
            let meta = fs::symlink_metadata(&path)?;
            if is_reparse_point(&meta) {
                return Err(ExtensionError::UnsafePath);
            }

            if meta.is_dir() {
                entry_count += 1;
                if entry_count > MAXIMUM_ARCHIVE_ENTRIES || depth + 1 > MAXIMUM_DIRECTORY_DEPTH {
                    return Err(ExtensionError::LimitExceeded(
                        "The unpacked extension contains too many or too deeply nested folders",
                    ));
                }
                pending.push((path, destination.join(file_name), depth + 1));
            } else if meta.is_file() {
                entry_count += 1;
                if entry_count > MAXIMUM_ARCHIVE_ENTRIES || meta.len() > MAXIMUM_SINGLE_FILE_BYTES {
                    return Err(ExtensionError::LimitExceeded(
                        "The unpacked extension is too large",
                    ));
                }
                let mut src_file = File::open(&path)?;
                let opened_meta = src_file.metadata()?;
                if is_reparse_point(&opened_meta) {
                    return Err(ExtensionError::UnsafePath);
                }
                let mut dst_file = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(destination.join(file_name))?;
                let remaining = MAXIMUM_EXTRACTED_BYTES.saturating_sub(total_bytes);
                let copied = copy_bounded(
                    &mut src_file,
                    &mut dst_file,
                    MAXIMUM_SINGLE_FILE_BYTES.min(remaining),
                )?;
                total_bytes =
                    total_bytes
                        .checked_add(copied)
                        .ok_or(ExtensionError::LimitExceeded(
                            "The unpacked extension is too large",
                        ))?;
                if total_bytes > MAXIMUM_EXTRACTED_BYTES {
                    return Err(ExtensionError::LimitExceeded(
                        "The unpacked extension is too large",
                    ));
                }
            }
        }
    }

    Ok(())
}

/// Checks whether `metadata` refers to a symlink or Windows reparse point.
pub(crate) fn is_reparse_point(metadata: &fs::Metadata) -> bool {
    if metadata.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if (metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    false
}

pub(crate) fn is_descendant_path(root: &Path, candidate: &Path) -> bool {
    let root_norm = normalize_path_for_compare(root);
    let cand_norm = normalize_path_for_compare(candidate);
    if cand_norm == root_norm {
        return false;
    }
    let mut prefix = root_norm;
    if !prefix.ends_with('/') {
        prefix.push('/');
    }
    cand_norm.starts_with(&prefix)
}

pub(crate) fn paths_equal(left: &Path, right: &Path) -> bool {
    let Ok(left_abs) = lexical_absolute(left) else {
        return false;
    };
    let Ok(right_abs) = lexical_absolute(right) else {
        return false;
    };
    normalize_path_for_compare(&left_abs) == normalize_path_for_compare(&right_abs)
}

pub(crate) fn lexical_absolute(path: &Path) -> io::Result<PathBuf> {
    let abs = std::path::absolute(path)?;
    Ok(normalize_lexical(&abs))
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => out.push(prefix.as_os_str()),
            Component::RootDir => out.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !matches!(
                    out.components().next_back(),
                    Some(Component::Prefix(_) | Component::RootDir) | None
                ) {
                    out.pop();
                }
            }
            Component::Normal(part) => out.push(part),
        }
    }
    out
}

fn normalize_path_for_compare(path: &Path) -> String {
    let normalized = normalize_lexical(path);
    let raw = normalized.to_string_lossy().replace('\\', "/");
    let trimmed = raw.trim_end_matches('/');
    #[cfg(windows)]
    {
        trimmed.to_lowercase()
    }
    #[cfg(not(windows))]
    {
        trimmed.to_owned()
    }
}

fn is_archive_link<R: Read>(entry: &zip::read::ZipFile<'_, R>) -> bool {
    if entry.is_symlink() {
        return true;
    }
    if let Some(mode) = entry.unix_mode()
        && (mode & UNIX_IFMT_MASK) == UNIX_IFLNK
    {
        return true;
    }
    let win_attrs = entry.external_attributes() & 0xffff;
    (win_attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0
}

fn get_safe_archive_path(
    root_abs: &Path,
    entry_name: &str,
    is_dir: bool,
) -> Result<(PathBuf, String), ExtensionError> {
    if entry_name.trim().is_empty() || entry_name.contains('\0') || entry_name.contains(':') {
        return Err(ExtensionError::UnsafePath);
    }
    if entry_name.starts_with('/') || entry_name.starts_with('\\') {
        return Err(ExtensionError::UnsafePath);
    }

    let replaced = entry_name.replace('\\', "/");
    let trimmed = if is_dir {
        replaced.trim_end_matches('/')
    } else {
        replaced.as_str()
    };
    if trimmed.is_empty() {
        return Err(ExtensionError::UnsafePath);
    }

    let segments: Vec<&str> = trimmed.split('/').collect();
    let dir_depth = if is_dir {
        segments.len()
    } else {
        segments.len().saturating_sub(1)
    };
    if dir_depth > MAXIMUM_DIRECTORY_DEPTH {
        return Err(ExtensionError::LimitExceeded(
            "The extension archive exceeds maximum directory depth",
        ));
    }
    if segments.iter().any(|seg| !is_safe_file_segment(seg)) {
        return Err(ExtensionError::UnsafePath);
    }

    let mut candidate = root_abs.to_path_buf();
    for seg in &segments {
        candidate.push(seg);
    }
    if !is_descendant_path(root_abs, &candidate) {
        return Err(ExtensionError::UnsafePath);
    }
    let key = normalize_path_for_compare(&candidate);
    Ok((candidate, key))
}

fn is_safe_file_segment(segment: &str) -> bool {
    if segment.is_empty() || segment == "." || segment == ".." {
        return false;
    }
    !segment.chars().any(is_invalid_filename_char)
}

fn is_invalid_filename_char(ch: char) -> bool {
    (ch as u32) < 0x20
        || matches!(
            ch,
            '"' | '<' | '>' | '|' | ':' | '*' | '?' | '/' | '\\' | '\0'
        )
}

fn ensure_safe_dir_all(root_abs: &Path, dir: &Path) -> Result<(), ExtensionError> {
    if !is_descendant_path(root_abs, dir) && !paths_equal(root_abs, dir) {
        return Err(ExtensionError::UnsafePath);
    }
    let rel = dir
        .strip_prefix(root_abs)
        .map_err(|_| ExtensionError::UnsafePath)?;
    let mut cursor = root_abs.to_path_buf();
    for comp in rel.components() {
        cursor.push(comp.as_os_str());
        match fs::symlink_metadata(&cursor) {
            Ok(meta) => {
                if is_reparse_point(&meta) || !meta.is_dir() {
                    return Err(ExtensionError::UnsafePath);
                }
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                fs::create_dir(&cursor)?;
            }
            Err(err) => return Err(err.into()),
        }
    }
    Ok(())
}

fn copy_bounded<R: Read, W: Write>(
    source: &mut R,
    destination: &mut W,
    maximum_bytes: u64,
) -> Result<u64, ExtensionError> {
    let mut buf = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let read = source.read(&mut buf)?;
        if read == 0 {
            return Ok(total);
        }
        total = total
            .checked_add(read as u64)
            .ok_or(ExtensionError::LimitExceeded(
                "An extracted extension file is too large",
            ))?;
        if total > maximum_bytes {
            return Err(ExtensionError::LimitExceeded(
                "An extracted extension file is too large",
            ));
        }
        destination.write_all(&buf[..read])?;
    }
}

/// Bounded read+seek view starting at `origin` bytes into `inner` (like C# `ArchiveSegmentStream`).
struct SegmentReader<R> {
    inner: R,
    origin: u64,
    length: u64,
    position: u64,
}

impl<R: Read + Seek> SegmentReader<R> {
    fn new(mut inner: R, origin: u64) -> Result<Self, ExtensionError> {
        let total_len = inner.seek(SeekFrom::End(0))?;
        if origin > total_len {
            return Err(ExtensionError::InvalidPackage(
                "Archive offset is past end of package",
            ));
        }
        inner.seek(SeekFrom::Start(origin))?;
        Ok(Self {
            inner,
            origin,
            length: total_len - origin,
            position: 0,
        })
    }
}

impl<R: Read + Seek> Read for SegmentReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let remaining = self.length.saturating_sub(self.position);
        if remaining == 0 {
            return Ok(0);
        }
        self.inner
            .seek(SeekFrom::Start(self.origin + self.position))?;
        let to_read = buf.len().min(remaining as usize);
        let n = self.inner.read(&mut buf[..to_read])?;
        self.position += n as u64;
        Ok(n)
    }
}

impl<R: Read + Seek> Seek for SegmentReader<R> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        let target: i64 = match pos {
            SeekFrom::Start(offset) => i64::try_from(offset)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "seek overflow"))?,
            SeekFrom::Current(delta) => (self.position as i64)
                .checked_add(delta)
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "seek overflow"))?,
            SeekFrom::End(delta) => (self.length as i64)
                .checked_add(delta)
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "seek overflow"))?,
        };
        if target < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Attempted to seek before the extension archive",
            ));
        }
        self.position = (target as u64).min(self.length);
        self.inner
            .seek(SeekFrom::Start(self.origin + self.position))?;
        Ok(self.position)
    }
}
