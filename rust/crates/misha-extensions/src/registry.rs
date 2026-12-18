//! Managed extension package storage, `managed-extensions.json` registry, and
//! `.misha-managed` crash reconciliation.

use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};

use crate::archive::{
    MAXIMUM_PACKAGE_BYTES, copy_directory_bounded, extract_archive_at_offset, is_descendant_path,
    is_reparse_point, lexical_absolute, paths_equal,
};
use crate::crx::{read_crx_header, verify_crx_package};
use crate::error::ExtensionError;
use crate::manifest::{
    ExtensionManifest, MAXIMUM_MANIFEST_CAPABILITIES, MAXIMUM_MANIFEST_CAPABILITY_BYTES,
    MAXIMUM_MANIFEST_CAPABILITY_CHARACTERS, MAXIMUM_RETAINED_CAPABILITY_BYTES_PER_EXTENSION,
    add_manifest_key, locate_manifest_root, read_manifest,
};
use crate::store::{compute_extension_id, is_chrome_extension_id};
use crate::update::{ManagedBrowserExtension, PreparedBrowserExtension};

const MANAGED_MARKER_SUFFIX: &str = ".misha-managed";
const LEGACY_MANAGED_MARKER: &str = "MishaWeb managed extension package";
const PREPARED_MARKER_STATE: &str = "prepared";
const INSTALLING_MARKER_STATE: &str = "installing";
const INSTALLED_MARKER_STATE: &str = "installed";
const REGISTRY_FILE_NAME: &str = "managed-extensions.json";
const MAXIMUM_REGISTRY_BYTES: usize = 2 * 1024 * 1024;
const MAXIMUM_MARKER_BYTES: u64 = 16 * 1024;
const MAXIMUM_MANAGED_MARKERS_TO_SCAN: usize = 1_024;
const STALE_PREPARED_HOURS: i64 = 6;

static UNIQUE_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Ownership and lifecycle state stored in `<package-folder>.misha-managed`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedPackageMarker {
    pub format_version: i32,
    pub state: String,
    pub runtime_id: Option<String>,
    pub store_id: Option<String>,
    pub state_changed_utc: Timestamp,
}

#[derive(Debug, Clone)]
struct ManagedPackageMarkerInfo {
    package_folder_path: PathBuf,
    marker: ManagedPackageMarker,
    state_changed_utc: Timestamp,
}

/// Manages MishaWeb's extension packages directory, `managed-extensions.json` registry, and
/// crash-safe `.misha-managed` lifecycle metadata.
#[derive(Debug)]
pub struct ExtensionStore {
    folder_path: PathBuf,
    managed_folder_path: PathBuf,
    registry_path: PathBuf,
    registry_lock: Mutex<()>,
}

impl ExtensionStore {
    /// Creates a store rooted at `folder_path` (`Packages/` and `managed-extensions.json`).
    pub fn new(folder_path: impl AsRef<Path>) -> Self {
        let root = folder_path.as_ref().to_path_buf();
        let managed = root.join("Packages");
        let registry = root.join(REGISTRY_FILE_NAME);
        Self {
            folder_path: root,
            managed_folder_path: managed,
            registry_path: registry,
            registry_lock: Mutex::new(()),
        }
    }

    pub fn folder_path(&self) -> &Path {
        &self.folder_path
    }

    pub fn managed_folder_path(&self) -> &Path {
        &self.managed_folder_path
    }

    pub fn registry_path(&self) -> &Path {
        &self.registry_path
    }

    /// Imports a local `.crx` or `.zip` package into managed storage in `"prepared"` state.
    pub fn import_package(
        &self,
        package_path: impl AsRef<Path>,
        expected_store_id: Option<&str>,
    ) -> Result<PreparedBrowserExtension, ExtensionError> {
        let full_package_path = lexical_absolute(package_path.as_ref())?;
        let meta = fs::metadata(&full_package_path)?;
        if !meta.is_file() {
            return Err(ExtensionError::InvalidPackage(
                "The extension package could not be found",
            ));
        }
        if meta.len() > MAXIMUM_PACKAGE_BYTES {
            return Err(ExtensionError::LimitExceeded(
                "The extension package is too large",
            ));
        }

        fs::create_dir_all(&self.managed_folder_path)?;
        let staging_path = self.create_staging_folder()?;
        let res = self.prepare_package_core(&full_package_path, expected_store_id, &staging_path);
        if res.is_err() {
            self.delete_staging_folder(&staging_path);
        }
        res
    }

    /// Imports an unpacked extension directory into managed storage in `"prepared"` state.
    pub fn import_unpacked(
        &self,
        source_folder_path: impl AsRef<Path>,
    ) -> Result<PreparedBrowserExtension, ExtensionError> {
        let source_folder = lexical_absolute(source_folder_path.as_ref())?;
        if !source_folder.is_dir() {
            return Err(ExtensionError::InvalidPackage(
                "The unpacked extension folder could not be found",
            ));
        }
        let managed_root = lexical_absolute(&self.managed_folder_path)?;
        if paths_equal(&source_folder, &managed_root)
            || is_descendant_path(&source_folder, &managed_root)
            || is_descendant_path(&managed_root, &source_folder)
        {
            return Err(ExtensionError::InvalidPackage(
                "Choose an unpacked extension folder outside MishaWeb's managed extension storage",
            ));
        }

        fs::create_dir_all(&self.managed_folder_path)?;
        let staging_path = self.create_staging_folder()?;
        let extraction_path = staging_path.join("extension");
        fs::create_dir_all(&extraction_path)?;

        let res = (|| {
            copy_directory_bounded(&source_folder, &extraction_path)?;
            let manifest = read_manifest(&extraction_path)?;
            self.finalize_prepared_extension(&staging_path, &extraction_path, manifest, None, None)
        })();
        if res.is_err() {
            self.delete_staging_folder(&staging_path);
        }
        res
    }

    /// Transitions a `"prepared"` package marker to `"installing"` before runtime activation.
    pub fn mark_installation_started(
        &self,
        prepared: &PreparedBrowserExtension,
    ) -> Result<(), ExtensionError> {
        self.validate_prepared_package(prepared)?;
        let _guard = self.registry_lock.lock().expect("registry mutex poisoned");
        let pkg_path = Path::new(&prepared.folder_path);
        let marker = self
            .read_managed_marker(pkg_path)
            .ok_or(ExtensionError::InvalidOwnership(
                "The prepared extension package has invalid ownership metadata",
            ))?;
        if marker.state != PREPARED_MARKER_STATE && marker.state != INSTALLING_MARKER_STATE {
            return Err(ExtensionError::InvalidOwnership(
                "The prepared extension package has invalid ownership metadata",
            ));
        }
        self.write_managed_marker(
            pkg_path,
            &ManagedPackageMarker {
                format_version: marker.format_version,
                state: INSTALLING_MARKER_STATE.to_owned(),
                runtime_id: None,
                store_id: prepared.store_id.clone(),
                state_changed_utc: Timestamp::now(),
            },
        )
    }

    /// Commits a newly activated extension to `managed-extensions.json` and marks it `"installed"`.
    pub fn remember_installed(
        &self,
        runtime_id: &str,
        prepared: &PreparedBrowserExtension,
    ) -> Result<(), ExtensionError> {
        self.validate_prepared_package(prepared)?;
        if !is_chrome_extension_id(runtime_id) {
            return Err(ExtensionError::InvalidExtensionId);
        }
        if let Some(store_id) = &prepared.store_id
            && !store_id.eq_ignore_ascii_case(runtime_id)
        {
            return Err(ExtensionError::InvalidOwnership(
                "The installed extension ID did not match its signed Chrome Web Store package",
            ));
        }

        let normalized_runtime_id = runtime_id.to_ascii_lowercase();
        let record = ManagedBrowserExtension {
            id: normalized_runtime_id.clone(),
            folder_path: prepared.folder_path.clone(),
            name: prepared.name.clone(),
            version: prepared.version.clone(),
            store_id: prepared.store_id.clone(),
            launch_path: prepared.launch_path.clone(),
            requested_capabilities: Some(prepared.requested_capabilities.clone()),
            popup_path: prepared.popup_path.clone(),
            options_path: prepared.options_path.clone(),
            description: prepared.description.clone(),
            icon_path: prepared.icon_path.clone(),
        };
        validate_managed_record(&record)?;

        let previous = {
            let _guard = self.registry_lock.lock().expect("registry mutex poisoned");
            let mut records = self.load_managed_records(true)?;
            let prev = records.get(&normalized_runtime_id).cloned();
            self.write_managed_marker(
                Path::new(&prepared.folder_path),
                &ManagedPackageMarker {
                    format_version: 1,
                    state: INSTALLED_MARKER_STATE.to_owned(),
                    runtime_id: Some(normalized_runtime_id.clone()),
                    store_id: prepared.store_id.clone(),
                    state_changed_utc: Timestamp::now(),
                },
            )?;
            records.insert(normalized_runtime_id, record);
            self.save_managed_records(records.values())?;
            prev
        };

        if let Some(prev) = previous
            && !paths_equal(
                Path::new(&prev.folder_path),
                Path::new(&prepared.folder_path),
            )
        {
            self.delete_owned_package_folder(Path::new(&prev.folder_path));
        }
        Ok(())
    }

    /// Reads one managed extension record by `runtime_id` (case-insensitive).
    pub fn get_managed_extension(&self, runtime_id: &str) -> Option<ManagedBrowserExtension> {
        let _guard = self.registry_lock.lock().expect("registry mutex poisoned");
        let records = self.load_managed_records(false).ok()?;
        records.get(&runtime_id.to_ascii_lowercase()).cloned()
    }

    /// Returns all valid managed extension records keyed by lowercase runtime ID.
    pub fn get_managed_extensions(&self) -> BTreeMap<String, ManagedBrowserExtension> {
        let _guard = self.registry_lock.lock().expect("registry mutex poisoned");
        self.load_managed_records(false).unwrap_or_default()
    }

    /// Removes `runtime_id` from `managed-extensions.json` and deletes its owned package folder.
    pub fn forget_installed(&self, runtime_id: &str) -> Result<(), ExtensionError> {
        let removed = {
            let _guard = self.registry_lock.lock().expect("registry mutex poisoned");
            let mut records = self.load_managed_records(true)?;
            let Some(removed) = records.remove(&runtime_id.to_ascii_lowercase()) else {
                return Ok(());
            };
            self.save_managed_records(records.values())?;
            removed
        };
        self.delete_owned_package_folder(Path::new(&removed.folder_path));
        Ok(())
    }

    /// Reconciles `managed-extensions.json` and `.misha-managed` markers against active runtime IDs.
    pub fn reconcile_managed_extensions<'a>(
        &self,
        runtime_ids: impl IntoIterator<Item = &'a str>,
    ) -> Result<(), ExtensionError> {
        let active_ids: HashSet<String> = runtime_ids
            .into_iter()
            .filter(|id| is_chrome_extension_id(id))
            .map(|id| id.to_ascii_lowercase())
            .collect();
        let mut packages_to_delete: Vec<PathBuf> = Vec::new();

        {
            let _guard = self.registry_lock.lock().expect("registry mutex poisoned");
            let mut records = self.load_managed_records(true)?;
            let markers = self.enumerate_managed_package_markers();
            let mut changed = false;

            for runtime_id in &active_ids {
                if records.contains_key(runtime_id) {
                    continue;
                }
                let mut candidates: Vec<&ManagedPackageMarkerInfo> = markers
                    .iter()
                    .filter(|m| is_marker_candidate_for_runtime(m, runtime_id))
                    .collect();
                candidates.sort_by(|a, b| {
                    get_marker_candidate_rank(b, runtime_id)
                        .cmp(&get_marker_candidate_rank(a, runtime_id))
                        .then_with(|| b.state_changed_utc.cmp(&a.state_changed_utc))
                });
                let Some(candidate) = candidates.first() else {
                    continue;
                };

                let Ok(manifest) = read_manifest(&candidate.package_folder_path) else {
                    continue;
                };
                let candidate_identity = candidate
                    .package_folder_path
                    .parent()
                    .and_then(|p| p.file_name())
                    .map(|n| n.to_string_lossy().into_owned());
                let store_id = if candidate
                    .marker
                    .store_id
                    .as_deref()
                    .is_some_and(|s| s.eq_ignore_ascii_case(runtime_id))
                    || (candidate.marker.store_id.is_none()
                        && candidate_identity.as_deref().is_some_and(|id| {
                            is_chrome_extension_id(id) && id.eq_ignore_ascii_case(runtime_id)
                        })) {
                    Some(runtime_id.clone())
                } else {
                    None
                };

                let adopted = ManagedBrowserExtension {
                    id: runtime_id.clone(),
                    folder_path: candidate.package_folder_path.to_string_lossy().into_owned(),
                    name: manifest.name,
                    version: manifest.version,
                    store_id: store_id.clone(),
                    launch_path: manifest.launch_path,
                    requested_capabilities: Some(manifest.requested_capabilities),
                    popup_path: manifest.popup_path,
                    options_path: manifest.options_path,
                    description: manifest.description,
                    icon_path: manifest.icon_path,
                };
                if validate_managed_record(&adopted).is_err() {
                    continue;
                }
                if (candidate.marker.state != INSTALLED_MARKER_STATE
                    || !candidate
                        .marker
                        .runtime_id
                        .as_deref()
                        .is_some_and(|r| r.eq_ignore_ascii_case(runtime_id))
                    || candidate.marker.format_version != 1)
                    && self
                        .write_managed_marker(
                            &candidate.package_folder_path,
                            &ManagedPackageMarker {
                                format_version: 1,
                                state: INSTALLED_MARKER_STATE.to_owned(),
                                runtime_id: Some(runtime_id.clone()),
                                store_id,
                                state_changed_utc: Timestamp::now(),
                            },
                        )
                        .is_err()
                {
                    continue;
                }
                records.insert(runtime_id.clone(), adopted);
                changed = true;
            }

            let cutoff = Timestamp::now() - SignedDuration::from_hours(STALE_PREPARED_HOURS);
            let referenced: Vec<PathBuf> = records
                .values()
                .filter_map(|r| lexical_absolute(Path::new(&r.folder_path)).ok())
                .collect();

            for marker in &markers {
                let is_referenced = referenced
                    .iter()
                    .any(|ref_path| paths_equal(ref_path, &marker.package_folder_path));
                if is_referenced || marker.state_changed_utc >= cutoff {
                    continue;
                }
                let state = marker.marker.state.as_str();
                if state == PREPARED_MARKER_STATE {
                    packages_to_delete.push(marker.package_folder_path.clone());
                    continue;
                }
                let known_runtime_id = match state {
                    INSTALLED_MARKER_STATE => marker.marker.runtime_id.as_deref(),
                    INSTALLING_MARKER_STATE => marker.marker.store_id.as_deref(),
                    _ => None,
                };
                if let Some(known_id) = known_runtime_id
                    && is_chrome_extension_id(known_id)
                    && !active_ids.contains(&known_id.to_ascii_lowercase())
                {
                    packages_to_delete.push(marker.package_folder_path.clone());
                }
            }

            if changed {
                self.save_managed_records(records.values())?;
            }
        }

        for pkg_path in packages_to_delete {
            self.delete_owned_package_folder(&pkg_path);
        }
        Ok(())
    }

    /// Discards an uncommitted prepared package owned by this store.
    pub fn discard_prepared(&self, prepared: &PreparedBrowserExtension) {
        if prepared.is_managed {
            self.delete_owned_package_folder(Path::new(&prepared.folder_path));
        }
    }

    /// Reclaims stale `"prepared"` packages older than 6 hours (leaving installing/installed/legacy
    /// packages intact).
    pub fn cleanup_stale_prepared_packages(&self) {
        let cutoff = Timestamp::now() - SignedDuration::from_hours(STALE_PREPARED_HOURS);
        for marker in self.enumerate_managed_package_markers() {
            if marker.marker.state == PREPARED_MARKER_STATE && marker.state_changed_utc < cutoff {
                self.delete_owned_package_folder(&marker.package_folder_path);
            }
        }
    }

    fn prepare_package_core(
        &self,
        package_path: &Path,
        expected_store_id: Option<&str>,
        staging_path: &Path,
    ) -> Result<PreparedBrowserExtension, ExtensionError> {
        let extraction_path = staging_path.join("extension");
        fs::create_dir_all(&extraction_path)?;

        let (public_key, package_id) = {
            let mut file = File::open(package_path)?;
            let header = read_crx_header(&mut file)?;
            if let (Some(expected), Some(actual)) = (expected_store_id, &header.extension_id)
                && !expected.eq_ignore_ascii_case(actual)
            {
                return Err(ExtensionError::InvalidPackage(
                    "The downloaded package ID did not match the requested extension",
                ));
            }
            if ((header.version == 2 || header.version == 3)
                && !verify_crx_package(&mut file, &header, expected_store_id.is_some()))
                || (expected_store_id.is_some() && header.version == 0)
            {
                return Err(ExtensionError::InvalidSignature);
            }

            extract_archive_at_offset(&mut file, header.zip_offset, &extraction_path)?;
            (header.public_key, header.extension_id)
        };

        let manifest_root = locate_manifest_root(&extraction_path)?;
        let mut manifest = read_manifest(&manifest_root)?;

        if let Some(ref key_bytes) = public_key {
            let derived_id = compute_extension_id(key_bytes);
            if let Some(ref pkg_id) = package_id
                && !derived_id.eq_ignore_ascii_case(pkg_id)
            {
                return Err(ExtensionError::InvalidPackage(
                    "The extension package key did not match its signed ID",
                ));
            }
            if let Some(expected) = expected_store_id
                && !derived_id.eq_ignore_ascii_case(expected)
            {
                return Err(ExtensionError::InvalidPackage(
                    "The extension package key did not match the store ID",
                ));
            }
            add_manifest_key(&manifest_root, &mut manifest.raw_root, key_bytes)?;
        }

        self.finalize_prepared_extension(
            staging_path,
            &manifest_root,
            manifest,
            expected_store_id,
            public_key.as_deref(),
        )
    }

    fn finalize_prepared_extension(
        &self,
        staging_path: &Path,
        manifest_root: &Path,
        manifest: ExtensionManifest,
        store_id: Option<&str>,
        public_key: Option<&[u8]>,
    ) -> Result<PreparedBrowserExtension, ExtensionError> {
        let computed = public_key.map(compute_extension_id);
        let identity = store_id.or(computed.as_deref());
        let safe_identity = match identity {
            Some(id) if is_chrome_extension_id(id) => id.to_ascii_lowercase(),
            _ => "local".to_owned(),
        };
        let safe_version = sanitize_path_segment(&manifest.version, "unknown");
        let final_parent = self.managed_folder_path.join(&safe_identity);
        fs::create_dir_all(&final_parent)?;
        let suffix = &generate_hex_id()[..8];
        let final_path = final_parent.join(format!("{safe_version}-{suffix}"));
        let final_path_str = final_path.to_string_lossy().into_owned();
        let marker_path = get_managed_marker_path(&final_path);

        let prepared = PreparedBrowserExtension {
            folder_path: final_path_str,
            name: manifest.name,
            version: manifest.version,
            store_id: store_id.map(str::to_ascii_lowercase),
            launch_path: manifest.launch_path,
            requested_capabilities: manifest.requested_capabilities,
            is_managed: true,
            popup_path: manifest.popup_path,
            options_path: manifest.options_path,
            description: manifest.description,
            icon_path: manifest.icon_path,
        };

        let write_res = (|| -> Result<(), ExtensionError> {
            self.write_managed_marker(
                &final_path,
                &ManagedPackageMarker {
                    format_version: 1,
                    state: PREPARED_MARKER_STATE.to_owned(),
                    runtime_id: None,
                    store_id: prepared.store_id.clone(),
                    state_changed_utc: Timestamp::now(),
                },
            )?;
            fs::rename(manifest_root, &final_path)?;
            Ok(())
        })();

        if let Err(err) = write_res {
            let _ = fs::remove_file(&marker_path);
            return Err(err);
        }

        self.delete_staging_folder(staging_path);
        Ok(prepared)
    }

    fn load_managed_records(
        &self,
        fail_closed_on_invalid: bool,
    ) -> Result<BTreeMap<String, ManagedBrowserExtension>, ExtensionError> {
        let res = self.load_managed_records_inner();
        match res {
            Ok(map) => Ok(map),
            Err(err) => {
                if fail_closed_on_invalid {
                    Err(err)
                } else {
                    Ok(BTreeMap::new())
                }
            }
        }
    }

    fn load_managed_records_inner(
        &self,
    ) -> Result<BTreeMap<String, ManagedBrowserExtension>, ExtensionError> {
        if !self.registry_path.exists() {
            return Ok(BTreeMap::new());
        }
        let file = File::open(&self.registry_path)?;
        let len = file.metadata()?.len();
        if len > MAXIMUM_REGISTRY_BYTES as u64 {
            return Err(ExtensionError::InvalidRegistry(
                "The extension registry is too large",
            ));
        }
        let mut bytes = Vec::with_capacity(len as usize + 1);
        file.take(MAXIMUM_REGISTRY_BYTES as u64 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() > MAXIMUM_REGISTRY_BYTES {
            return Err(ExtensionError::InvalidRegistry(
                "The extension registry is too large",
            ));
        }

        let records: Vec<Option<ManagedBrowserExtension>> = serde_json::from_slice(&bytes)?;
        let mut valid_records = BTreeMap::new();
        for maybe_record in records {
            let record = maybe_record.ok_or(ExtensionError::InvalidRegistry(
                "The extension registry contains a null record",
            ))?;
            validate_managed_record(&record)?;
            let full_folder_path = lexical_absolute(Path::new(&record.folder_path))?;
            if !self.is_safe_managed_package_path(&full_folder_path) {
                return Err(ExtensionError::InvalidRegistry(
                    "The extension registry points outside managed package storage",
                ));
            }
            if !self.is_owned_package_folder(&full_folder_path) {
                continue;
            }
            let normalized_id = record.id.to_ascii_lowercase();
            let mut normalized_record = record;
            normalized_record.id = normalized_id.clone();
            normalized_record.folder_path = full_folder_path.to_string_lossy().into_owned();
            valid_records.insert(normalized_id, normalized_record);
        }
        Ok(valid_records)
    }

    fn save_managed_records<'a>(
        &self,
        records: impl Iterator<Item = &'a ManagedBrowserExtension>,
    ) -> Result<(), ExtensionError> {
        let mut ordered: Vec<&ManagedBrowserExtension> = records.collect();
        ordered.sort_by_key(|r| r.name.to_lowercase());
        for record in &ordered {
            validate_managed_record(record)?;
        }
        let bytes = serde_json::to_vec_pretty(&ordered)?;
        if bytes.len() > MAXIMUM_REGISTRY_BYTES {
            return Err(ExtensionError::InvalidRegistry(
                "The managed extension registry is too large; no changes were saved",
            ));
        }
        fs::create_dir_all(&self.folder_path)?;
        atomic_write(&self.registry_path, &bytes)
    }

    fn validate_prepared_package(
        &self,
        prepared: &PreparedBrowserExtension,
    ) -> Result<(), ExtensionError> {
        if !prepared.is_managed
            || prepared.folder_path.trim().is_empty()
            || !self.is_owned_package_folder(Path::new(&prepared.folder_path))
        {
            return Err(ExtensionError::InvalidOwnership(
                "The extension package is not owned by MishaWeb",
            ));
        }
        if prepared.name.trim().is_empty()
            || prepared.name.encode_utf16().count() > 512
            || prepared.version.trim().is_empty()
            || prepared.version.encode_utf16().count() > 512
            || prepared
                .store_id
                .as_deref()
                .is_some_and(|s| !is_chrome_extension_id(s))
            || prepared
                .launch_path
                .as_deref()
                .is_some_and(|s| s.encode_utf16().count() > 2_048)
            || prepared
                .popup_path
                .as_deref()
                .is_some_and(|s| s.encode_utf16().count() > 2_048)
            || prepared
                .options_path
                .as_deref()
                .is_some_and(|s| s.encode_utf16().count() > 2_048)
            || prepared
                .description
                .as_deref()
                .is_some_and(|s| s.encode_utf16().count() > 2_048)
            || prepared
                .icon_path
                .as_deref()
                .is_some_and(|s| s.encode_utf16().count() > 2_048)
        {
            return Err(ExtensionError::InvalidPackage(
                "The prepared extension metadata is invalid",
            ));
        }
        validate_retained_capabilities(Some(&prepared.requested_capabilities))
    }

    fn enumerate_managed_package_markers(&self) -> Vec<ManagedPackageMarkerInfo> {
        let mut results = Vec::new();
        if !self.managed_folder_path.is_dir() {
            return results;
        }
        let Ok(identity_dirs) = fs::read_dir(&self.managed_folder_path) else {
            return results;
        };
        for id_entry in identity_dirs.flatten() {
            if results.len() >= MAXIMUM_MANAGED_MARKERS_TO_SCAN {
                break;
            }
            let id_path = id_entry.path();
            let Ok(id_meta) = fs::symlink_metadata(&id_path) else {
                continue;
            };
            if is_reparse_point(&id_meta) || !id_meta.is_dir() {
                continue;
            }
            let Ok(entries) = fs::read_dir(&id_path) else {
                continue;
            };
            for entry in entries.flatten() {
                if results.len() >= MAXIMUM_MANAGED_MARKERS_TO_SCAN {
                    break;
                }
                let marker_path = entry.path();
                let name = entry.file_name();
                let Some(name_str) = name.to_str() else {
                    continue;
                };
                if !name_str.ends_with(MANAGED_MARKER_SUFFIX) {
                    continue;
                }
                let pkg_str = marker_path.to_string_lossy();
                let pkg_trimmed = &pkg_str[..pkg_str.len() - MANAGED_MARKER_SUFFIX.len()];
                let pkg_folder = PathBuf::from(pkg_trimmed);
                if !self.is_safe_managed_package_path(&pkg_folder) {
                    continue;
                }
                let Some(marker) = self.read_managed_marker(&pkg_folder) else {
                    continue;
                };
                let modified_ts = fs::metadata(&marker_path)
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|st| Timestamp::try_from(st).ok())
                    .unwrap_or(marker.state_changed_utc);
                if let Ok(abs_pkg) = lexical_absolute(&pkg_folder) {
                    results.push(ManagedPackageMarkerInfo {
                        package_folder_path: abs_pkg,
                        marker,
                        state_changed_utc: modified_ts,
                    });
                }
            }
        }
        results
    }

    fn read_managed_marker(&self, package_folder_path: &Path) -> Option<ManagedPackageMarker> {
        let marker_path = get_managed_marker_path(package_folder_path);
        let meta = fs::metadata(&marker_path).ok()?;
        if !meta.is_file() || meta.len() > MAXIMUM_MARKER_BYTES {
            return None;
        }
        let bytes = fs::read(&marker_path).ok()?;
        let text = String::from_utf8(bytes.clone()).ok();
        if let Some(ref s) = text
            && s.trim() == LEGACY_MANAGED_MARKER
        {
            let mtime = meta
                .modified()
                .ok()
                .and_then(|st| Timestamp::try_from(st).ok())
                .unwrap_or_else(Timestamp::now);
            return Some(ManagedPackageMarker {
                format_version: 0,
                state: LEGACY_MANAGED_MARKER.to_owned(),
                runtime_id: None,
                store_id: None,
                state_changed_utc: mtime,
            });
        }

        let marker: ManagedPackageMarker = serde_json::from_slice(&bytes).ok()?;
        if marker.format_version != 1
            || !matches!(
                marker.state.as_str(),
                PREPARED_MARKER_STATE | INSTALLING_MARKER_STATE | INSTALLED_MARKER_STATE
            )
            || marker
                .runtime_id
                .as_deref()
                .is_some_and(|id| !is_chrome_extension_id(id))
            || marker
                .store_id
                .as_deref()
                .is_some_and(|id| !is_chrome_extension_id(id))
        {
            return None;
        }
        Some(marker)
    }

    fn write_managed_marker(
        &self,
        package_folder_path: &Path,
        marker: &ManagedPackageMarker,
    ) -> Result<(), ExtensionError> {
        let full_path = lexical_absolute(package_folder_path)?;
        if !self.is_safe_managed_package_path(&full_path)
            || marker.format_version != 1
            || !matches!(
                marker.state.as_str(),
                PREPARED_MARKER_STATE | INSTALLING_MARKER_STATE | INSTALLED_MARKER_STATE
            )
            || marker
                .runtime_id
                .as_deref()
                .is_some_and(|id| !is_chrome_extension_id(id))
            || marker
                .store_id
                .as_deref()
                .is_some_and(|id| !is_chrome_extension_id(id))
        {
            return Err(ExtensionError::InvalidOwnership(
                "The extension ownership metadata is invalid",
            ));
        }

        let marker_path = get_managed_marker_path(&full_path);
        let bytes = serde_json::to_vec_pretty(marker)?;
        if bytes.len() as u64 > MAXIMUM_MARKER_BYTES {
            return Err(ExtensionError::InvalidOwnership(
                "The extension ownership metadata is too large",
            ));
        }
        atomic_write(&marker_path, &bytes)
    }

    fn create_staging_folder(&self) -> Result<PathBuf, ExtensionError> {
        self.cleanup_stale_prepared_packages();
        let staging_path = self
            .managed_folder_path
            .join(format!(".staging-{}", generate_hex_id()));
        fs::create_dir_all(&staging_path)?;
        Ok(staging_path)
    }

    fn delete_staging_folder(&self, path: &Path) {
        let Ok(full_path) = lexical_absolute(path) else {
            return;
        };
        let Ok(managed_abs) = lexical_absolute(&self.managed_folder_path) else {
            return;
        };
        let is_staging = full_path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with(".staging-"));
        if !is_descendant_path(&managed_abs, &full_path) || !is_staging {
            return;
        }
        let _ = fs::remove_dir_all(&full_path);
    }

    fn delete_owned_package_folder(&self, path: &Path) {
        let Ok(full_path) = lexical_absolute(path) else {
            return;
        };
        if !self.is_safe_managed_package_path(&full_path) {
            return;
        }
        let marker_path = get_managed_marker_path(&full_path);
        if full_path.exists() {
            if !marker_path.is_file() {
                return;
            }
            let _ = fs::remove_dir_all(&full_path);
        }
        let _ = fs::remove_file(&marker_path);
        if let (Some(parent), Ok(managed_abs)) = (
            full_path.parent(),
            lexical_absolute(&self.managed_folder_path),
        ) && is_descendant_path(&managed_abs, parent)
            && let Ok(mut entries) = fs::read_dir(parent)
            && entries.next().is_none()
        {
            let _ = fs::remove_dir(parent);
        }
    }

    fn is_owned_package_folder(&self, path: &Path) -> bool {
        let Ok(full_path) = lexical_absolute(path) else {
            return false;
        };
        full_path.is_dir()
            && self.is_safe_managed_package_path(&full_path)
            && get_managed_marker_path(&full_path).is_file()
    }

    fn is_safe_managed_package_path(&self, path: &Path) -> bool {
        let Ok(root) = lexical_absolute(&self.managed_folder_path) else {
            return false;
        };
        let Ok(candidate) = lexical_absolute(path) else {
            return false;
        };
        if !is_descendant_path(&root, &candidate) || paths_equal(&root, &candidate) {
            return false;
        }
        let mut current = Some(candidate.as_path());
        while let Some(dir) = current {
            if let Ok(meta) = fs::symlink_metadata(dir)
                && is_reparse_point(&meta)
            {
                return false;
            }
            if paths_equal(dir, &root) {
                return true;
            }
            current = dir.parent();
        }
        false
    }
}

fn validate_managed_record(record: &ManagedBrowserExtension) -> Result<(), ExtensionError> {
    if !is_chrome_extension_id(&record.id)
        || record.folder_path.trim().is_empty()
        || record.name.trim().is_empty()
        || record.name.encode_utf16().count() > 512
        || record.version.trim().is_empty()
        || record.version.encode_utf16().count() > 512
        || record
            .store_id
            .as_deref()
            .is_some_and(|s| !is_chrome_extension_id(s) || !s.eq_ignore_ascii_case(&record.id))
        || record
            .launch_path
            .as_deref()
            .is_some_and(|s| s.encode_utf16().count() > 2_048)
        || record
            .popup_path
            .as_deref()
            .is_some_and(|s| s.encode_utf16().count() > 2_048)
        || record
            .options_path
            .as_deref()
            .is_some_and(|s| s.encode_utf16().count() > 2_048)
        || record
            .description
            .as_deref()
            .is_some_and(|s| s.encode_utf16().count() > 2_048)
        || record
            .icon_path
            .as_deref()
            .is_some_and(|s| s.encode_utf16().count() > 2_048)
    {
        return Err(ExtensionError::InvalidRegistry(
            "The extension registry contains an invalid record",
        ));
    }
    validate_retained_capabilities(record.requested_capabilities.as_deref())
}

fn validate_retained_capabilities(capabilities: Option<&[String]>) -> Result<(), ExtensionError> {
    let Some(capabilities) = capabilities else {
        return Ok(());
    };
    if capabilities.len() > MAXIMUM_MANIFEST_CAPABILITIES {
        return Err(ExtensionError::LimitExceeded(
            "The extension contains too many retained capabilities",
        ));
    }
    let mut retained_bytes = 0usize;
    for cap in capabilities {
        if cap.trim().is_empty()
            || cap.encode_utf16().count() > MAXIMUM_MANIFEST_CAPABILITY_CHARACTERS + 64
        {
            return Err(ExtensionError::InvalidRegistry(
                "The extension contains an invalid retained capability",
            ));
        }
        if cap.len() > MAXIMUM_MANIFEST_CAPABILITY_BYTES + 64 {
            return Err(ExtensionError::LimitExceeded(
                "The extension contains an oversized retained capability",
            ));
        }
        retained_bytes =
            retained_bytes
                .checked_add(cap.len())
                .ok_or(ExtensionError::LimitExceeded(
                    "The extension contains too much retained capability data",
                ))?;
        if retained_bytes > MAXIMUM_RETAINED_CAPABILITY_BYTES_PER_EXTENSION {
            return Err(ExtensionError::LimitExceeded(
                "The extension contains too much retained capability data",
            ));
        }
    }
    Ok(())
}

fn is_marker_candidate_for_runtime(info: &ManagedPackageMarkerInfo, runtime_id: &str) -> bool {
    if info.marker.state == INSTALLED_MARKER_STATE {
        return info
            .marker
            .runtime_id
            .as_deref()
            .is_some_and(|r| r.eq_ignore_ascii_case(runtime_id));
    }
    let identity = info
        .package_folder_path
        .parent()
        .and_then(|p| p.file_name())
        .map(|n| n.to_string_lossy().into_owned());
    (info.marker.state == INSTALLING_MARKER_STATE
        && (info
            .marker
            .store_id
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case(runtime_id))
            || identity
                .as_deref()
                .is_some_and(|id| id.eq_ignore_ascii_case(runtime_id))))
        || (info.marker.state == LEGACY_MANAGED_MARKER
            && identity
                .as_deref()
                .is_some_and(|id| id.eq_ignore_ascii_case(runtime_id)))
}

fn get_marker_candidate_rank(info: &ManagedPackageMarkerInfo, runtime_id: &str) -> u8 {
    if info.marker.state == INSTALLED_MARKER_STATE
        && info
            .marker
            .runtime_id
            .as_deref()
            .is_some_and(|r| r.eq_ignore_ascii_case(runtime_id))
    {
        3
    } else if info.marker.state == INSTALLING_MARKER_STATE {
        2
    } else {
        1
    }
}

fn get_managed_marker_path(package_folder_path: &Path) -> PathBuf {
    let raw = package_folder_path.to_string_lossy();
    let trimmed = raw.trim_end_matches(['/', '\\']);
    PathBuf::from(format!("{trimmed}{MANAGED_MARKER_SUFFIX}"))
}

fn atomic_write(target: &Path, bytes: &[u8]) -> Result<(), ExtensionError> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp_path = PathBuf::from(format!(
        "{}.{}.tmp",
        target.to_string_lossy(),
        generate_hex_id()
    ));
    let write_res = (|| -> Result<(), ExtensionError> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp_path, target)?;
        Ok(())
    })();
    if write_res.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    write_res
}

fn sanitize_path_segment(value: &str, fallback: &str) -> String {
    let mut sanitized = String::new();
    for ch in value.chars().take(64) {
        let is_invalid = (ch as u32) < 0x20
            || ch.is_control()
            || matches!(
                ch,
                '"' | '<' | '>' | '|' | ':' | '*' | '?' | '/' | '\\' | '\0'
            );
        sanitized.push(if is_invalid { '-' } else { ch });
    }
    let trimmed = sanitized.trim_matches(|c| c == ' ' || c == '.');
    if trimmed.is_empty() {
        fallback.to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn generate_hex_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0u128, |d| d.as_nanos());
    let seq = u128::from(UNIQUE_COUNTER.fetch_add(1, Ordering::Relaxed));
    let pid = u128::from(std::process::id());
    let mixed = nanos ^ (seq << 64) ^ (pid << 32);
    format!("{mixed:032x}")
}
