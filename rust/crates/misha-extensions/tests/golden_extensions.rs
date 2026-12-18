use std::fs;
use std::io::{Cursor, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use misha_extensions::{
    ExtensionError, ExtensionStore, ManagedBrowserExtension, PreparedBrowserExtension,
    UserScriptEngine, build_chrome_web_store_download_uri, compare_dotted_versions,
    compute_extension_id, create_chrome_web_store_install_bridge, evaluate_extension_update,
    extract_archive, is_chrome_web_store_origin, match_chrome_web_store_install_request,
    parse_chrome_web_store_download_extension_id, parse_chrome_web_store_extension_id,
    parse_chrome_web_store_listing_extension_id, parse_manifest_str, read_crx_header_bytes,
    resolve_safe_extension_file_path, verify_crx_package_bytes,
};
use p256::ecdsa::signature::Signer;
use p256::ecdsa::{DerSignature, SigningKey};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use spki::EncodePublicKey;
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(1);

fn temp_dir(prefix: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "misha-ext-{prefix}-{}-{nanos}-{seq}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

struct TempGuard(PathBuf);
impl Drop for TempGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GoldenExtensionsFixture {
    store_parsing: Vec<StoreParsingCase>,
    install_matching: Vec<InstallMatchingCase>,
    version_pairs: Vec<VersionPairCase>,
    update_evaluations: Vec<UpdateEvaluationCase>,
    path_safety: Vec<PathSafetyCase>,
    crx_vectors: Vec<CrxVectorCase>,
    user_script_matches: Vec<UserScriptMatchCase>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoreParsingCase {
    input: String,
    parsed_id: Option<String>,
    is_store_origin: bool,
    listing_id: Option<String>,
    download_id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct InstallMatchingCase {
    page_url: String,
    request_url: String,
    matched_id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct VersionPairCase {
    left: String,
    right: String,
    comparison: i32,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateEvaluationCase {
    scenario: String,
    is_update: bool,
    added_capabilities: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PathSafetyCase {
    relative_path: String,
    is_safe: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CrxVectorCase {
    name: String,
    base64: String,
    version: i32,
    zip_offset: u64,
    signature_valid: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UserScriptMatchCase {
    url: String,
    matched_keys: Vec<String>,
}

fn load_golden_fixture() -> GoldenExtensionsFixture {
    let fixture_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("fixtures")
        .join("golden")
        .join("extensions.json");
    let raw = fs::read_to_string(&fixture_path).expect("read golden extensions.json");
    serde_json::from_str(&raw).expect("parse golden extensions.json")
}

#[test]
fn golden_all_27_cases() {
    let fixture = load_golden_fixture();
    assert_eq!(fixture.store_parsing.len(), 7);
    assert_eq!(fixture.install_matching.len(), 2);
    assert_eq!(fixture.version_pairs.len(), 3);
    assert_eq!(fixture.update_evaluations.len(), 3);
    assert_eq!(fixture.path_safety.len(), 6);
    assert_eq!(fixture.crx_vectors.len(), 3);
    assert_eq!(fixture.user_script_matches.len(), 3);

    // 1. storeParsing (7 cases)
    for case in &fixture.store_parsing {
        assert_eq!(
            parse_chrome_web_store_extension_id(Some(&case.input)),
            case.parsed_id,
            "parsedId mismatch for {}",
            case.input
        );
        assert_eq!(
            is_chrome_web_store_origin(Some(&case.input)),
            case.is_store_origin,
            "isStoreOrigin mismatch for {}",
            case.input
        );
        assert_eq!(
            parse_chrome_web_store_listing_extension_id(Some(&case.input)),
            case.listing_id,
            "listingId mismatch for {}",
            case.input
        );
        assert_eq!(
            parse_chrome_web_store_download_extension_id(Some(&case.input)),
            case.download_id,
            "downloadId mismatch for {}",
            case.input
        );
    }

    // 2. installMatching (2 cases)
    for case in &fixture.install_matching {
        assert_eq!(
            match_chrome_web_store_install_request(Some(&case.page_url), Some(&case.request_url)),
            case.matched_id,
            "installMatching mismatch for page={} req={}",
            case.page_url,
            case.request_url
        );
    }

    // 3. versionPairs (3 cases)
    for case in &fixture.version_pairs {
        assert_eq!(
            compare_dotted_versions(&case.left, &case.right).expect("valid version pair"),
            case.comparison,
            "version comparison mismatch: {} vs {}",
            case.left,
            case.right
        );
    }

    // 4. updateEvaluations (3 cases)
    let sample_id = "cjpalhdlnbpafiamejdnhcphjbkeiagm";
    let current_ext = ManagedBrowserExtension {
        id: sample_id.to_owned(),
        folder_path: "C:\\Ext\\1".to_owned(),
        name: "Sample".to_owned(),
        version: "1.0.0".to_owned(),
        store_id: Some(sample_id.to_owned()),
        launch_path: Some("popup.html".to_owned()),
        requested_capabilities: Some(vec!["storage".to_owned()]),
        popup_path: None,
        options_path: None,
        description: None,
        icon_path: None,
    };
    let current_caps = current_ext.requested_capabilities.as_deref().unwrap_or(&[]);

    for case in &fixture.update_evaluations {
        let prepared = match case.scenario.as_str() {
            "same_caps_upgrade" => PreparedBrowserExtension {
                folder_path: "C:\\Ext\\2".to_owned(),
                name: "Sample".to_owned(),
                version: "1.1.0".to_owned(),
                store_id: Some(sample_id.to_owned()),
                launch_path: Some("popup.html".to_owned()),
                requested_capabilities: vec!["storage".to_owned()],
                is_managed: true,
                popup_path: None,
                options_path: None,
                description: None,
                icon_path: None,
            },
            "expanded_caps_upgrade" => PreparedBrowserExtension {
                folder_path: "C:\\Ext\\3".to_owned(),
                name: "Sample".to_owned(),
                version: "1.2.0".to_owned(),
                store_id: Some(sample_id.to_owned()),
                launch_path: Some("popup.html".to_owned()),
                requested_capabilities: vec!["storage".to_owned(), "tabs".to_owned()],
                is_managed: true,
                popup_path: None,
                options_path: None,
                description: None,
                icon_path: None,
            },
            "downgrade_rejected" => PreparedBrowserExtension {
                folder_path: "C:\\Ext\\4".to_owned(),
                name: "Sample".to_owned(),
                version: "0.9.0".to_owned(),
                store_id: Some(sample_id.to_owned()),
                launch_path: Some("popup.html".to_owned()),
                requested_capabilities: vec!["storage".to_owned()],
                is_managed: true,
                popup_path: None,
                options_path: None,
                description: None,
                icon_path: None,
            },
            other => panic!("unexpected scenario: {other}"),
        };
        let eval = evaluate_extension_update(&current_ext, &prepared, current_caps)
            .expect("evaluate update");
        assert_eq!(eval.is_update, case.is_update, "scenario {}", case.scenario);
        assert_eq!(
            eval.added_capabilities, case.added_capabilities,
            "scenario {}",
            case.scenario
        );
    }

    // 5. pathSafety (6 cases)
    let root = temp_dir("path-safety");
    let _guard = TempGuard(root.clone());
    for case in &fixture.path_safety {
        let resolved = resolve_safe_extension_file_path(&root, Some(&case.relative_path));
        assert_eq!(
            resolved.is_some(),
            case.is_safe,
            "pathSafety mismatch for {:?}",
            case.relative_path
        );
    }

    // 6. crxVectors (3 cases)
    for case in &fixture.crx_vectors {
        let bytes = BASE64_STANDARD
            .decode(&case.base64)
            .expect("decode crx base64");
        let header = read_crx_header_bytes(&bytes).expect("read crx header");
        assert_eq!(
            header.version, case.version,
            "version mismatch for {}",
            case.name
        );
        assert_eq!(
            header.zip_offset, case.zip_offset,
            "zipOffset mismatch for {}",
            case.name
        );
        assert_eq!(
            verify_crx_package_bytes(&bytes, false),
            case.signature_valid,
            "signatureValid mismatch for {}",
            case.name
        );
        // Without a Chrome Web Store publisher proof, require_publisher_proof=true must reject.
        assert!(
            !verify_crx_package_bytes(&bytes, true),
            "publisher proof unexpectedly accepted for {}",
            case.name
        );
    }

    // 7. userScriptMatches (3 cases)
    let script_root = temp_dir("userscripts");
    let _script_guard = TempGuard(script_root.clone());
    let sample_script = "// ==UserScript==\n\
// @name Sample Script\n\
// @match https://*.example.com/docs/*\n\
// @exclude https://admin.example.com/*\n\
// ==/UserScript==\n\
window.__sampleUserScript = true;";
    fs::write(script_root.join("sample.user.js"), sample_script).expect("write sample.user.js");
    let engine = UserScriptEngine::load_from_dir(&script_root);
    for case in &fixture.user_script_matches {
        let matched = engine.get_scripts_for_url(&case.url);
        assert_eq!(
            matched.len(),
            case.matched_keys.len(),
            "userScriptMatches count mismatch for {}",
            case.url
        );
        if !matched.is_empty() {
            assert!(matched[0].0.contains("sample.user.js"));
            assert!(matched[0].1.contains("window.__sampleUserScript = true;"));
        }
    }
}

#[test]
fn crx2_and_crx3_extraction_and_tamper_rejection() {
    let fixture = load_golden_fixture();
    let root = temp_dir("crx-import");
    let _guard = TempGuard(root.clone());
    let store_dir = root.join("store");
    let store = ExtensionStore::new(&store_dir);

    for name in ["signed_crx2", "signed_crx3"] {
        let vec_case = fixture
            .crx_vectors
            .iter()
            .find(|v| v.name == name)
            .expect("crx vector present");
        let bytes = BASE64_STANDARD.decode(&vec_case.base64).expect("decode");
        let crx_path = root.join(format!("{name}.crx"));
        fs::write(&crx_path, &bytes).expect("write crx");

        let prepared = store
            .import_package(&crx_path, None)
            .expect("import signed crx");
        assert!(prepared.is_managed);
        assert_eq!(prepared.name, "CRX Fixture");
        assert_eq!(prepared.version, "2.0.0");
        assert_eq!(prepared.launch_path.as_deref(), Some("options.html"));
        assert!(prepared.store_id.is_none());

        let pkg_dir = PathBuf::from(&prepared.folder_path);
        assert!(pkg_dir.join("manifest.json").is_file());
        assert!(pkg_dir.join("content.js").is_file());
        assert!(pkg_dir.join("options.html").is_file());
        assert!(PathBuf::from(format!("{}.misha-managed", prepared.folder_path)).is_file());

        let manifest_text =
            fs::read_to_string(pkg_dir.join("manifest.json")).expect("read manifest.json");
        let manifest_json: serde_json::Value =
            serde_json::from_str(&manifest_text).expect("parse manifest.json");
        let header = read_crx_header_bytes(&bytes).expect("header");
        let expected_key = BASE64_STANDARD.encode(header.public_key.expect("pubkey"));
        assert_eq!(
            manifest_json.get("key").and_then(|v| v.as_str()),
            Some(expected_key.as_str())
        );

        store.discard_prepared(&prepared);
        assert!(!pkg_dir.exists());
    }

    // Tampered CRX3 must fail signature check and leave no package behind.
    let tampered_case = fixture
        .crx_vectors
        .iter()
        .find(|v| v.name == "tampered_crx3")
        .expect("tampered vector");
    let tampered_bytes = BASE64_STANDARD
        .decode(&tampered_case.base64)
        .expect("decode tampered");
    let tampered_path = root.join("tampered.crx");
    fs::write(&tampered_path, &tampered_bytes).expect("write tampered");
    let err = store
        .import_package(&tampered_path, None)
        .expect_err("tampered crx must fail");
    assert!(matches!(err, ExtensionError::InvalidSignature));
}

#[test]
fn crx3_ecdsa_p256_proof_verification() {
    // Build a minimal valid ZIP payload.
    let zip_bytes = build_simple_zip(&[(
        "manifest.json",
        br#"{"manifest_version":3,"name":"ECDSA Test","version":"1.0.0"}"#,
        None,
    )]);

    // Generate deterministic P-256 signing key.
    let secret_bytes = [0x42u8; 32];
    let signing_key = SigningKey::from_bytes((&secret_bytes).into()).expect("valid P-256 key");
    let spki_doc = signing_key
        .verifying_key()
        .to_public_key_der()
        .expect("encode SPKI");
    let spki_bytes = spki_doc.as_bytes();
    let raw_id: [u8; 16] = Sha256::digest(spki_bytes)[..16]
        .try_into()
        .expect("16 bytes");

    // SignedData: field 1 = crx_id (16 bytes)
    let signed_data = encode_pb_bytes(1, &raw_id);
    let len_le = (signed_data.len() as u32).to_le_bytes();
    let mut to_sign = Vec::new();
    to_sign.extend_from_slice(b"CRX3 SignedData\0");
    to_sign.extend_from_slice(&len_le);
    to_sign.extend_from_slice(&signed_data);
    to_sign.extend_from_slice(&zip_bytes);

    let sig: DerSignature = signing_key.sign(&to_sign);
    // AsymmetricKeyProof (field 3 = ECDSA): field 1 = public_key, field 2 = signature
    let mut proof = encode_pb_bytes(1, spki_bytes);
    proof.extend_from_slice(&encode_pb_bytes(2, sig.as_bytes()));

    let mut header = encode_pb_bytes(3, &proof);
    header.extend_from_slice(&encode_pb_bytes(10_000, &signed_data));

    let mut crx = Vec::new();
    crx.extend_from_slice(b"Cr24");
    crx.extend_from_slice(&3u32.to_le_bytes());
    crx.extend_from_slice(&(header.len() as u32).to_le_bytes());
    crx.extend_from_slice(&header);
    crx.extend_from_slice(&zip_bytes);

    let parsed = read_crx_header_bytes(&crx).expect("parse ECDSA CRX3 header");
    assert_eq!(parsed.version, 3);
    assert_eq!(
        parsed.extension_id.as_deref(),
        Some(compute_extension_id(spki_bytes).as_str())
    );
    assert!(verify_crx_package_bytes(&crx, false));
    assert!(!verify_crx_package_bytes(&crx, true));

    // Flip a byte in the ZIP payload and verify rejection.
    let mut bad_crx = crx.clone();
    let last = bad_crx.len() - 1;
    bad_crx[last] ^= 0x80;
    assert!(!verify_crx_package_bytes(&bad_crx, false));
}

#[test]
fn zip_slip_traversal_symlink_and_depth_rejections() {
    let root = temp_dir("zip-safety");
    let _guard = TempGuard(root.clone());

    let malicious_names = [
        "../escaped.txt",
        "..\\escaped.txt",
        "/rooted.txt",
        "\\rooted.txt",
        "C:\\Windows\\win.ini",
        "sub/../../escaped.txt",
    ];
    for name in malicious_names {
        let dest = root.join("out-traversal");
        let _ = fs::remove_dir_all(&dest);
        fs::create_dir_all(&dest).unwrap();
        let zip_bytes = build_raw_zip_with_name(name, b"evil", 0o100644, 0);
        let err = extract_archive(Cursor::new(zip_bytes), &dest)
            .expect_err("traversal entry must be rejected");
        assert!(matches!(err, ExtensionError::UnsafePath));
        assert!(!root.join("escaped.txt").exists());
    }

    // Unix symlink entry (0o120777) must be rejected.
    {
        let dest = root.join("out-unix-symlink");
        fs::create_dir_all(&dest).unwrap();
        let zip_bytes = build_raw_zip_with_name("link.txt", b"/etc/passwd", 0o120777, 0);
        let err = extract_archive(Cursor::new(zip_bytes), &dest)
            .expect_err("unix symlink must be rejected");
        assert!(matches!(err, ExtensionError::UnsafePath));
    }

    // Windows FILE_ATTRIBUTE_REPARSE_POINT (0x0400) must be rejected.
    {
        let dest = root.join("out-win-reparse");
        fs::create_dir_all(&dest).unwrap();
        let zip_bytes = build_raw_zip_with_name("reparse.txt", b"target", 0, 0x0400);
        let err = extract_archive(Cursor::new(zip_bytes), &dest)
            .expect_err("windows reparse point must be rejected");
        assert!(matches!(err, ExtensionError::UnsafePath));
    }

    // Duplicate paths (case-insensitive) must be rejected.
    {
        let dest = root.join("out-dup");
        fs::create_dir_all(&dest).unwrap();
        let zip_bytes = build_simple_zip(&[
            ("Manifest.json", b"{}", None),
            ("manifest.json", b"{}", None),
        ]);
        let err = extract_archive(Cursor::new(zip_bytes), &dest)
            .expect_err("duplicate paths must be rejected");
        assert!(matches!(err, ExtensionError::InvalidPackage(_)));
    }

    // Depth > 64 must be rejected.
    {
        let dest = root.join("out-depth");
        fs::create_dir_all(&dest).unwrap();
        let deep_path = (0..65)
            .map(|i| format!("d{i}"))
            .collect::<Vec<_>>()
            .join("/")
            + "/file.txt";
        let zip_bytes = build_simple_zip(&[(&deep_path, b"hi", None)]);
        let err = extract_archive(Cursor::new(zip_bytes), &dest)
            .expect_err("depth > 64 must be rejected");
        assert!(matches!(err, ExtensionError::LimitExceeded(_)));
    }
}

#[test]
fn store_url_bridge_and_manifest_and_reconcile() {
    let sample_id = "cjpalhdlnbpafiamejdnhcphjbkeiagm";
    let dl = build_chrome_web_store_download_uri(sample_id, "150.0.4078.105 beta")
        .expect("build download uri");
    assert!(dl.starts_with("https://clients2.google.com/service/update2/crx?"));
    assert!(dl.contains("prodversion=150.0.0.0"));
    assert_eq!(
        parse_chrome_web_store_download_extension_id(Some(&dl)).as_deref(),
        Some(sample_id)
    );

    let bridge = create_chrome_web_store_install_bridge("extension-install-channel")
        .expect("build install bridge");
    assert!(bridge.contains("event.isTrusted"));
    assert!(bridge.contains("Install in MishaWeb"));
    assert!(bridge.contains("extension-install-channel"));

    // Manifest JSONC + capability extraction
    let manifest_jsonc = r#"{
        // Comment
        "manifest_version": 3,
        "name": "Test Ext",
        "version": "1.2.3",
        "description": "Line1\nLine2",
        "permissions": ["tabs", "https://api.example.test/*"],
        "optional_permissions": ["downloads"],
        "content_scripts": [{"matches": ["https://example.test/*"]}],
        "action": {"default_popup": "popup/index.html",},
    }"#;
    let parsed = parse_manifest_str(None, manifest_jsonc).expect("parse JSONC manifest");
    assert_eq!(parsed.launch_path.as_deref(), Some("popup/index.html"));
    assert_eq!(parsed.description.as_deref(), Some("Line1 Line2"));
    assert!(
        parsed
            .requested_capabilities
            .contains(&"Permission: tabs".to_owned())
    );
    assert!(
        parsed
            .requested_capabilities
            .contains(&"Site access: https://api.example.test/*".to_owned())
    );
    assert!(
        parsed
            .requested_capabilities
            .contains(&"Optional permission: downloads".to_owned())
    );
    assert!(
        parsed
            .requested_capabilities
            .contains(&"Runs on: https://example.test/*".to_owned())
    );

    // ExtensionStore lifecycle + crash reconciliation (legacy marker adoption)
    let root = temp_dir("store-lifecycle");
    let _guard = TempGuard(root.clone());
    let store_dir = root.join("store");
    let unpacked = root.join("unpacked");
    fs::create_dir_all(unpacked.join("popup")).unwrap();
    fs::write(
        unpacked.join("manifest.json"),
        r#"{"manifest_version":3,"name":"Lifecycle","version":"1.0.0","action":{"default_popup":"popup/index.html"}}"#,
    )
    .unwrap();
    fs::write(
        unpacked.join("popup").join("index.html"),
        "<title>Hi</title>",
    )
    .unwrap();

    let store = ExtensionStore::new(&store_dir);
    let prepared = store.import_unpacked(&unpacked).expect("import unpacked");
    store
        .mark_installation_started(&prepared)
        .expect("mark installing");
    let runtime_id = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    store
        .remember_installed(runtime_id, &prepared)
        .expect("remember installed");
    assert_eq!(
        store.get_managed_extension(runtime_id).unwrap().folder_path,
        prepared.folder_path
    );

    // Delete registry to simulate crash after activation, then reconcile.
    fs::remove_file(store.registry_path()).unwrap();
    let recovered_store = ExtensionStore::new(&store_dir);
    recovered_store
        .reconcile_managed_extensions([runtime_id])
        .expect("reconcile");
    assert!(recovered_store.get_managed_extension(runtime_id).is_some());

    recovered_store
        .forget_installed(runtime_id)
        .expect("forget");
    assert!(!PathBuf::from(&prepared.folder_path).exists());

    // Corrupt registry must fail closed without clobbering file bytes.
    let prepared2 = store.import_unpacked(&unpacked).expect("import unpacked 2");
    fs::write(store.registry_path(), b"[{not-valid-json]").unwrap();
    let err = store
        .remember_installed("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", &prepared2)
        .expect_err("corrupt registry must fail closed");
    assert!(matches!(err, ExtensionError::Json(_)));
    assert_eq!(
        fs::read(store.registry_path()).unwrap(),
        b"[{not-valid-json]"
    );
    store.discard_prepared(&prepared2);
}

#[test]
fn userscript_bounds_and_store_exclusion() {
    let root = temp_dir("userscript-bounds");
    let _guard = TempGuard(root.clone());

    // Write 35 scripts; only 32 should be loaded.
    for idx in 0..35 {
        let path = root.join(format!("{idx:02}-script.js"));
        fs::write(
            path,
            format!("// @match https://example.org/*\nwindow.__s{idx} = true;"),
        )
        .unwrap();
    }
    // Unscoped script must be ignored.
    fs::write(root.join("99-unscoped.js"), "window.__bad = true;").unwrap();

    let engine = UserScriptEngine::load_from_dir(&root);
    assert_eq!(engine.entries().len(), 32);
    assert_eq!(
        engine.get_scripts_for_url("https://example.org/test").len(),
        32
    );
    // Chrome Web Store hosts are always excluded even when @match would otherwise match.
    let all_dir = temp_dir("userscript-cws");
    let _all_guard = TempGuard(all_dir.clone());
    fs::write(
        all_dir.join("all.js"),
        "// @match <all_urls>\nwindow.__all = true;",
    )
    .unwrap();
    let all_engine = UserScriptEngine::load_from_dir(&all_dir);
    assert_eq!(
        all_engine.get_scripts_for_url("https://example.com/").len(),
        1
    );
    assert_eq!(
        all_engine
            .get_scripts_for_url("https://chromewebstore.google.com/")
            .len(),
        0
    );
    assert_eq!(
        all_engine
            .get_scripts_for_url("https://sub.chrome.google.com/")
            .len(),
        0
    );
}

fn encode_pb_bytes(field_number: u32, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    encode_varint(((field_number as u64) << 3) | 2, &mut out);
    encode_varint(data.len() as u64, &mut out);
    out.extend_from_slice(data);
    out
}

fn encode_varint(mut value: u64, out: &mut Vec<u8>) {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            break;
        }
        out.push(byte | 0x80);
    }
}

fn build_simple_zip(entries: &[(&str, &[u8], Option<u32>)]) -> Vec<u8> {
    let mut buf = Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut buf);
        for (name, content, unix_mode) in entries {
            let mut opts = SimpleFileOptions::default();
            if let Some(mode) = unix_mode {
                opts = opts.unix_permissions(*mode);
            }
            writer.start_file(*name, opts).expect("start file");
            writer.write_all(content).expect("write content");
        }
        writer.finish().expect("finish zip");
    }
    buf.into_inner()
}

/// Builds a minimal single-entry uncompressed ZIP archive directly so arbitrary raw entry
/// names (including `..`, leading slashes, drive letters) and external attributes can be tested.
fn build_raw_zip_with_name(name: &str, content: &[u8], unix_mode: u32, win_attrs: u32) -> Vec<u8> {
    let name_bytes = name.as_bytes();
    let crc = crc32_ieee(content);
    let len = content.len() as u32;
    let ext_attrs = (unix_mode << 16) | (win_attrs & 0xffff);

    let mut zip = Vec::new();
    // Local file header
    zip.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
    zip.extend_from_slice(&20u16.to_le_bytes()); // version needed
    zip.extend_from_slice(&0u16.to_le_bytes()); // flags
    zip.extend_from_slice(&0u16.to_le_bytes()); // method = store
    zip.extend_from_slice(&0u16.to_le_bytes()); // mod time
    zip.extend_from_slice(&0u16.to_le_bytes()); // mod date
    zip.extend_from_slice(&crc.to_le_bytes());
    zip.extend_from_slice(&len.to_le_bytes());
    zip.extend_from_slice(&len.to_le_bytes());
    zip.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
    zip.extend_from_slice(&0u16.to_le_bytes()); // extra len
    zip.extend_from_slice(name_bytes);
    zip.extend_from_slice(content);

    let cd_offset = zip.len() as u32;
    // Central directory header
    zip.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
    zip.extend_from_slice(&((3u16 << 8) | 20u16).to_le_bytes()); // version made by (Unix)
    zip.extend_from_slice(&20u16.to_le_bytes()); // version needed
    zip.extend_from_slice(&0u16.to_le_bytes()); // flags
    zip.extend_from_slice(&0u16.to_le_bytes()); // method
    zip.extend_from_slice(&0u16.to_le_bytes()); // mod time
    zip.extend_from_slice(&0u16.to_le_bytes()); // mod date
    zip.extend_from_slice(&crc.to_le_bytes());
    zip.extend_from_slice(&len.to_le_bytes());
    zip.extend_from_slice(&len.to_le_bytes());
    zip.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
    zip.extend_from_slice(&0u16.to_le_bytes()); // extra len
    zip.extend_from_slice(&0u16.to_le_bytes()); // comment len
    zip.extend_from_slice(&0u16.to_le_bytes()); // disk start
    zip.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
    zip.extend_from_slice(&ext_attrs.to_le_bytes());
    zip.extend_from_slice(&0u32.to_le_bytes()); // local header offset
    zip.extend_from_slice(name_bytes);

    let cd_size = (zip.len() as u32) - cd_offset;
    // End of central directory
    zip.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    zip.extend_from_slice(&0u16.to_le_bytes());
    zip.extend_from_slice(&0u16.to_le_bytes());
    zip.extend_from_slice(&1u16.to_le_bytes());
    zip.extend_from_slice(&1u16.to_le_bytes());
    zip.extend_from_slice(&cd_size.to_le_bytes());
    zip.extend_from_slice(&cd_offset.to_le_bytes());
    zip.extend_from_slice(&0u16.to_le_bytes());
    zip
}

fn crc32_ieee(bytes: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}
