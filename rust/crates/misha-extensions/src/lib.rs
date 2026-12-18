//! Pure-Rust CRX2/CRX3 verification, safe package extraction, Chrome Web Store URL parsing,
//! MV2/MV3 manifest diffing, managed extension storage, and userscript matching.
#![forbid(unsafe_code)]

pub mod archive;
pub mod crx;
pub mod error;
pub mod manifest;
pub mod registry;
pub mod store;
pub mod update;
pub mod userscript;

pub use archive::{
    MAXIMUM_ARCHIVE_ENTRIES, MAXIMUM_DIRECTORY_DEPTH, MAXIMUM_EXTRACTED_BYTES,
    MAXIMUM_PACKAGE_BYTES, MAXIMUM_SINGLE_FILE_BYTES, copy_directory_bounded, extract_archive,
    extract_archive_at_offset, resolve_safe_extension_file_path,
};
pub use crx::{
    CHROME_WEB_STORE_PUBLISHER_KEY_HASH, CrxHeader, CrxProof, MAXIMUM_CRX_HEADER_BYTES,
    read_crx_header, read_crx_header_bytes, verify_crx_package, verify_crx_package_bytes,
};
pub use error::ExtensionError;
pub use manifest::{
    ExtensionManifest, MAXIMUM_MANIFEST_BYTES, MAXIMUM_MANIFEST_CAPABILITIES,
    MAXIMUM_MANIFEST_CAPABILITY_BYTES, MAXIMUM_MANIFEST_CAPABILITY_CHARACTERS,
    MAXIMUM_RETAINED_CAPABILITY_BYTES_PER_EXTENSION, add_manifest_key, locate_manifest_root,
    parse_manifest_str, read_best_icon_path, read_manifest, read_requested_capabilities,
};
pub use registry::{ExtensionStore, ManagedPackageMarker};
pub use store::{
    build_chrome_web_store_download_uri, compute_extension_id,
    create_chrome_web_store_install_bridge, is_chrome_extension_id, is_chrome_web_store_origin,
    match_chrome_web_store_install_request, parse_chrome_web_store_download_extension_id,
    parse_chrome_web_store_extension_id, parse_chrome_web_store_listing_extension_id,
};
pub use update::{
    ExtensionUpdateEvaluation, ManagedBrowserExtension, PreparedBrowserExtension,
    PreparedBrowserExtensionUpdate, compare_dotted_versions, evaluate_extension_update,
};
pub use userscript::{
    CompiledUserScriptPattern, MAXIMUM_SCRIPT_BYTES, MAXIMUM_USER_SCRIPT_BYTES,
    MAXIMUM_USER_SCRIPTS, UserScriptEngine, UserScriptEntry, compile_user_script,
    is_safe_user_script_pattern, try_read_user_script_patterns, wildcard_path_matches,
};
