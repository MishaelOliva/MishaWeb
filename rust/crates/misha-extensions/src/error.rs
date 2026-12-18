//! Error types for extension verification, extraction, manifest parsing, and storage.

use thiserror::Error;

/// Errors returned by `misha-extensions` operations.
#[derive(Debug, Error)]
pub enum ExtensionError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("ZIP archive error: {0}")]
    Zip(#[from] zip::result::ZipError),

    #[error("Invalid Chrome extension ID")]
    InvalidExtensionId,

    #[error("Invalid argument: {0}")]
    InvalidArgument(&'static str),

    #[error("Invalid extension package: {0}")]
    InvalidPackage(&'static str),

    #[error("Unsupported CRX version: {0}")]
    UnsupportedCrxVersion(i32),

    #[error("Invalid CRX3 protobuf header: {0}")]
    InvalidCrx3Header(&'static str),

    #[error("Extension package signature verification failed")]
    InvalidSignature,

    #[error("Unsafe or invalid extension path")]
    UnsafePath,

    #[error("Extension package or entry exceeds size or count limits: {0}")]
    LimitExceeded(&'static str),

    #[error("Invalid extension manifest: {0}")]
    InvalidManifest(&'static str),

    #[error("Invalid extension version: {0}")]
    InvalidVersion(&'static str),

    #[error("Invalid extension registry state: {0}")]
    InvalidRegistry(&'static str),

    #[error("Invalid extension ownership metadata: {0}")]
    InvalidOwnership(&'static str),
}
