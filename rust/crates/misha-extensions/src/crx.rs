//! CRX2 and CRX3 package header parsing, protobuf wire decoding, and signature verification.

use std::io::{Cursor, Read, Seek, SeekFrom};

use p256::ecdsa::{DerSignature, VerifyingKey};
use rsa::PublicKey;
use sha1::Sha1;
use sha2::{Digest, Sha256};
use signature::hazmat::PrehashVerifier;
use spki::DecodePublicKey;

use crate::error::ExtensionError;
use crate::store::{compute_extension_id, convert_id_bytes};

/// Maximum CRX header length accepted (`8 MiB`).
pub const MAXIMUM_CRX_HEADER_BYTES: usize = 8 * 1024 * 1024;

/// SHA-256 of Chromium's production Chrome Web Store CRX3 publisher SPKI.
/// (`components/crx_file/crx_verifier.cc`)
pub const CHROME_WEB_STORE_PUBLISHER_KEY_HASH: [u8; 32] = [
    0x61, 0xf7, 0xf2, 0xa6, 0xbf, 0xcf, 0x74, 0xcd, 0x0b, 0xc1, 0xfe, 0x24, 0x97, 0xcc, 0x9b, 0x04,
    0x25, 0x4c, 0x65, 0x8f, 0x79, 0xf2, 0x14, 0x53, 0x92, 0x86, 0x7e, 0xa8, 0x36, 0x63, 0x67, 0xcf,
];

const CRX_MAGIC: &[u8; 4] = b"Cr24";
const CRX3_SIGNED_DATA_PREFIX: &[u8] = b"CRX3 SignedData\0";
const ZIP_LOCAL_FILE_HEADER_SIG: u32 = 0x0403_4b50;
const ZIP_EOCD_SIG: u32 = 0x0605_4b50;

/// One asymmetric signature proof embedded in a CRX3 header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrxProof {
    pub public_key: Vec<u8>,
    pub signature: Vec<u8>,
    pub is_rsa: bool,
}

/// Parsed CRX header (or version 0 for a plain ZIP archive).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrxHeader {
    pub version: i32,
    pub zip_offset: u64,
    pub public_key: Option<Vec<u8>>,
    pub extension_id: Option<String>,
    pub signature: Option<Vec<u8>>,
    pub signed_header_data: Option<Vec<u8>>,
    pub proofs: Vec<CrxProof>,
}

struct ProtobufField<'a> {
    number: i32,
    wire_type: u8,
    bytes: &'a [u8],
}

/// Parses a CRX2/CRX3 header (or detects a plain ZIP archive as version 0) from `reader`.
pub fn read_crx_header<R: Read + Seek>(reader: &mut R) -> Result<CrxHeader, ExtensionError> {
    let mut magic = [0u8; 4];
    read_exact_truncated(reader, &mut magic)?;
    if &magic != CRX_MAGIC {
        reader.seek(SeekFrom::Start(0))?;
        return Ok(CrxHeader {
            version: 0,
            zip_offset: 0,
            public_key: None,
            extension_id: None,
            signature: None,
            signed_header_data: None,
            proofs: Vec::new(),
        });
    }

    let mut rest_prefix = [0u8; 8];
    read_exact_truncated(reader, &mut rest_prefix)?;
    let version = i32::from_le_bytes(rest_prefix[0..4].try_into().expect("4 bytes"));

    if version == 2 {
        let public_key_length = i32::from_le_bytes(rest_prefix[4..8].try_into().expect("4 bytes"));
        let mut sig_len_bytes = [0u8; 4];
        read_exact_truncated(reader, &mut sig_len_bytes)?;
        let signature_length = i32::from_le_bytes(sig_len_bytes);
        if public_key_length <= 0
            || signature_length < 0
            || public_key_length as usize > MAXIMUM_CRX_HEADER_BYTES
            || signature_length as usize > MAXIMUM_CRX_HEADER_BYTES
            || (public_key_length as i64) + (signature_length as i64)
                > MAXIMUM_CRX_HEADER_BYTES as i64
        {
            return Err(ExtensionError::InvalidPackage(
                "The CRX2 header is invalid or too large",
            ));
        }

        let mut public_key = vec![0u8; public_key_length as usize];
        read_exact_truncated(reader, &mut public_key)?;
        let mut signature = vec![0u8; signature_length as usize];
        read_exact_truncated(reader, &mut signature)?;
        let zip_offset = ensure_zip_offset(reader)?;
        let extension_id = compute_extension_id(&public_key);
        return Ok(CrxHeader {
            version,
            zip_offset,
            public_key: Some(public_key),
            extension_id: Some(extension_id),
            signature: Some(signature),
            signed_header_data: None,
            proofs: Vec::new(),
        });
    }

    if version == 3 {
        let header_length = i32::from_le_bytes(rest_prefix[4..8].try_into().expect("4 bytes"));
        if header_length <= 0 || header_length as usize > MAXIMUM_CRX_HEADER_BYTES {
            return Err(ExtensionError::InvalidPackage(
                "The CRX3 header is invalid or too large",
            ));
        }

        let mut encoded_header = vec![0u8; header_length as usize];
        read_exact_truncated(reader, &mut encoded_header)?;
        let parsed = parse_crx3_header(&encoded_header)?;
        let zip_offset = ensure_zip_offset(reader)?;
        return Ok(CrxHeader {
            version,
            zip_offset,
            public_key: Some(parsed.public_key),
            extension_id: Some(parsed.extension_id),
            signature: None,
            signed_header_data: Some(parsed.signed_header_data),
            proofs: parsed.proofs,
        });
    }

    Err(ExtensionError::UnsupportedCrxVersion(version))
}

/// Convenience wrapper for parsing a CRX header from an in-memory byte slice.
pub fn read_crx_header_bytes(bytes: &[u8]) -> Result<CrxHeader, ExtensionError> {
    let mut cursor = Cursor::new(bytes);
    read_crx_header(&mut cursor)
}

/// Verifies the CRX2 or CRX3 cryptographic signature(s) against the package ZIP payload.
pub fn verify_crx_package<R: Read + Seek>(
    reader: &mut R,
    header: &CrxHeader,
    require_publisher_proof: bool,
) -> bool {
    match header.version {
        2 => {
            if require_publisher_proof {
                return false;
            }
            let (Some(public_key), Some(signature)) = (&header.public_key, &header.signature)
            else {
                return false;
            };
            if signature.is_empty() {
                return false;
            }
            let Ok(archive_hash) = hash_payload_sha1(reader, header.zip_offset) else {
                return false;
            };
            let Ok(rsa_key) = PublicKey::from_public_key_der(public_key) else {
                return false;
            };
            rsa_key
                .pkcs1v15_verify_prehash::<Sha1>(&archive_hash, signature)
                .is_ok()
        }
        3 => {
            let (Some(extension_id), Some(signed_header_data)) =
                (&header.extension_id, &header.signed_header_data)
            else {
                return false;
            };
            if header.proofs.is_empty() {
                return false;
            }
            let Ok(len_u32) = u32::try_from(signed_header_data.len()) else {
                return false;
            };
            let len_le = len_u32.to_le_bytes();
            let Ok(signature_hash) = hash_payload_sha256(
                reader,
                header.zip_offset,
                &[CRX3_SIGNED_DATA_PREFIX, &len_le, signed_header_data],
            ) else {
                return false;
            };

            let mut developer_proof_verified = false;
            let mut publisher_proof_verified = !require_publisher_proof;

            for proof in &header.proofs {
                let is_developer_proof =
                    compute_extension_id(&proof.public_key).eq_ignore_ascii_case(extension_id);
                let is_publisher_proof = require_publisher_proof
                    && Sha256::digest(&proof.public_key).as_slice()
                        == CHROME_WEB_STORE_PUBLISHER_KEY_HASH;

                if (!is_developer_proof && !is_publisher_proof)
                    || !verify_crx3_proof(proof, &signature_hash)
                {
                    continue;
                }
                if is_developer_proof {
                    developer_proof_verified = true;
                }
                if is_publisher_proof {
                    publisher_proof_verified = true;
                }
                if developer_proof_verified && publisher_proof_verified {
                    return true;
                }
            }

            developer_proof_verified && publisher_proof_verified
        }
        _ => false,
    }
}

/// Convenience wrapper for verifying a CRX2 or CRX3 package from an in-memory byte slice.
pub fn verify_crx_package_bytes(bytes: &[u8], require_publisher_proof: bool) -> bool {
    let mut cursor = Cursor::new(bytes);
    let Ok(header) = read_crx_header(&mut cursor) else {
        return false;
    };
    verify_crx_package(&mut cursor, &header, require_publisher_proof)
}

fn verify_crx3_proof(proof: &CrxProof, signature_hash: &[u8; 32]) -> bool {
    if proof.is_rsa {
        let Ok(rsa_key) = PublicKey::from_public_key_der(&proof.public_key) else {
            return false;
        };
        return rsa_key
            .pkcs1v15_verify_prehash::<Sha256>(signature_hash, &proof.signature)
            .is_ok();
    }

    let Ok(verifying_key) = VerifyingKey::from_public_key_der(&proof.public_key) else {
        return false;
    };
    let Ok(der_sig) = DerSignature::try_from(proof.signature.as_slice()) else {
        return false;
    };
    verifying_key
        .verify_prehash(signature_hash, &der_sig)
        .is_ok()
}

struct ParsedCrx3Header {
    public_key: Vec<u8>,
    extension_id: String,
    signed_header_data: Vec<u8>,
    proofs: Vec<CrxProof>,
}

fn parse_crx3_header(header: &[u8]) -> Result<ParsedCrx3Header, ExtensionError> {
    let mut proofs = Vec::new();
    let mut signed_extension_id: Option<&[u8]> = None;
    let mut signed_header_data: Option<&[u8]> = None;

    for field in parse_protobuf_fields(header)? {
        if field.wire_type != 2 {
            continue;
        }
        if field.number == 2 || field.number == 3 {
            let mut proof_key: Option<&[u8]> = None;
            let mut proof_sig: Option<&[u8]> = None;
            for proof_field in parse_protobuf_fields(field.bytes)? {
                if proof_field.number == 1 && proof_field.wire_type == 2 {
                    proof_key = Some(proof_field.bytes);
                } else if proof_field.number == 2 && proof_field.wire_type == 2 {
                    proof_sig = Some(proof_field.bytes);
                }
            }
            if let (Some(key), Some(sig)) = (proof_key, proof_sig) {
                proofs.push(CrxProof {
                    public_key: key.to_vec(),
                    signature: sig.to_vec(),
                    is_rsa: field.number == 2,
                });
            }
        } else if field.number == 10_000 {
            signed_header_data = Some(field.bytes);
            for signed_field in parse_protobuf_fields(field.bytes)? {
                if signed_field.number == 1 && signed_field.wire_type == 2 {
                    signed_extension_id = Some(signed_field.bytes);
                }
            }
        }
    }

    let (Some(raw_id), Some(signed_data)) = (signed_extension_id, signed_header_data) else {
        return Err(ExtensionError::InvalidCrx3Header(
            "The CRX3 package does not contain a valid signed extension ID",
        ));
    };
    if raw_id.len() != 16 {
        return Err(ExtensionError::InvalidCrx3Header(
            "The CRX3 package does not contain a valid signed extension ID",
        ));
    }

    let extension_id = convert_id_bytes(raw_id);
    let matching_proof = proofs
        .iter()
        .find(|proof| compute_extension_id(&proof.public_key).eq_ignore_ascii_case(&extension_id))
        .ok_or(ExtensionError::InvalidCrx3Header(
            "The CRX3 package does not contain a matching public key proof",
        ))?;

    Ok(ParsedCrx3Header {
        public_key: matching_proof.public_key.clone(),
        extension_id,
        signed_header_data: signed_data.to_vec(),
        proofs,
    })
}

fn parse_protobuf_fields(encoded: &[u8]) -> Result<Vec<ProtobufField<'_>>, ExtensionError> {
    let mut fields = Vec::new();
    let mut offset = 0usize;
    while offset < encoded.len() {
        let key = read_varint(encoded, &mut offset)?;
        let number_u64 = key >> 3;
        let number = i32::try_from(number_u64).map_err(|_| {
            ExtensionError::InvalidCrx3Header("The CRX3 protobuf header is malformed")
        })?;
        if number <= 0 {
            return Err(ExtensionError::InvalidCrx3Header(
                "The CRX3 protobuf header is malformed",
            ));
        }
        let wire_type = (key & 7) as u8;
        match wire_type {
            0 => {
                let _ = read_varint(encoded, &mut offset)?;
                fields.push(ProtobufField {
                    number,
                    wire_type,
                    bytes: &[],
                });
            }
            1 => {
                ensure_remaining(encoded, offset, 8)?;
                offset += 8;
                fields.push(ProtobufField {
                    number,
                    wire_type,
                    bytes: &[],
                });
            }
            2 => {
                let len_u64 = read_varint(encoded, &mut offset)?;
                if len_u64 > i32::MAX as u64 {
                    return Err(ExtensionError::InvalidCrx3Header(
                        "The CRX3 protobuf field is too large",
                    ));
                }
                let len = len_u64 as usize;
                ensure_remaining(encoded, offset, len)?;
                let slice = &encoded[offset..offset + len];
                offset += len;
                fields.push(ProtobufField {
                    number,
                    wire_type,
                    bytes: slice,
                });
            }
            5 => {
                ensure_remaining(encoded, offset, 4)?;
                offset += 4;
                fields.push(ProtobufField {
                    number,
                    wire_type,
                    bytes: &[],
                });
            }
            _ => {
                return Err(ExtensionError::InvalidCrx3Header(
                    "The CRX3 protobuf header uses an unsupported wire type",
                ));
            }
        }
    }
    Ok(fields)
}

fn read_varint(encoded: &[u8], offset: &mut usize) -> Result<u64, ExtensionError> {
    let mut result = 0u64;
    let mut shift = 0u32;
    while shift < 64 {
        if *offset >= encoded.len() {
            return Err(ExtensionError::InvalidCrx3Header(
                "The CRX3 protobuf header is truncated",
            ));
        }
        let byte = encoded[*offset];
        *offset += 1;
        result |= u64::from(byte & 0x7f) << shift;
        if (byte & 0x80) == 0 {
            return Ok(result);
        }
        shift += 7;
    }
    Err(ExtensionError::InvalidCrx3Header(
        "The CRX3 protobuf varint is invalid",
    ))
}

fn ensure_remaining(bytes: &[u8], offset: usize, length: usize) -> Result<(), ExtensionError> {
    if offset > bytes.len() || length > bytes.len() - offset {
        return Err(ExtensionError::InvalidCrx3Header(
            "The CRX3 protobuf header is truncated",
        ));
    }
    Ok(())
}

fn ensure_zip_offset<R: Read + Seek>(reader: &mut R) -> Result<u64, ExtensionError> {
    let pos = reader.stream_position()?;
    let end = reader.seek(SeekFrom::End(0))?;
    if pos > end.saturating_sub(4) || end < 4 {
        reader.seek(SeekFrom::Start(pos))?;
        return Err(ExtensionError::InvalidPackage(
            "The extension package does not contain a ZIP archive",
        ));
    }
    reader.seek(SeekFrom::Start(pos))?;
    let mut sig = [0u8; 4];
    read_exact_truncated(reader, &mut sig)?;
    reader.seek(SeekFrom::Start(pos))?;
    let sig_u32 = u32::from_le_bytes(sig);
    if sig_u32 != ZIP_LOCAL_FILE_HEADER_SIG && sig_u32 != ZIP_EOCD_SIG {
        return Err(ExtensionError::InvalidPackage(
            "The extension package does not contain a valid ZIP archive",
        ));
    }
    Ok(pos)
}

fn read_exact_truncated<R: Read>(reader: &mut R, mut dst: &mut [u8]) -> Result<(), ExtensionError> {
    while !dst.is_empty() {
        let read = reader.read(dst)?;
        if read == 0 {
            return Err(ExtensionError::InvalidPackage(
                "The extension package is truncated",
            ));
        }
        dst = &mut dst[read..];
    }
    Ok(())
}

fn hash_payload_sha1<R: Read + Seek>(
    reader: &mut R,
    payload_offset: u64,
) -> Result<[u8; 20], ExtensionError> {
    let original = reader.stream_position()?;
    let result = (|| {
        reader.seek(SeekFrom::Start(payload_offset))?;
        let mut hasher = Sha1::new();
        let mut buf = [0u8; 64 * 1024];
        loop {
            let n = reader.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
        Ok(hasher.finalize().into())
    })();
    let _ = reader.seek(SeekFrom::Start(original));
    result
}

fn hash_payload_sha256<R: Read + Seek>(
    reader: &mut R,
    payload_offset: u64,
    prefixes: &[&[u8]],
) -> Result<[u8; 32], ExtensionError> {
    let original = reader.stream_position()?;
    let result = (|| {
        reader.seek(SeekFrom::Start(payload_offset))?;
        let mut hasher = Sha256::new();
        for prefix in prefixes {
            hasher.update(prefix);
        }
        let mut buf = [0u8; 64 * 1024];
        loop {
            let n = reader.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
        Ok(hasher.finalize().into())
    })();
    let _ = reader.seek(SeekFrom::Start(original));
    result
}
