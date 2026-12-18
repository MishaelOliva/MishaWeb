//! Golden parity tests against `rust/fixtures/golden/adblock.json` plus `rkyv` mmap round-trip
//! and legacy `compiled-rules-v1.bin` ignore verification.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use misha_adblock::{
    AdBlockCompileDiagnostics, AdBlockEngine, AdBlockResourceType, BUILT_IN_FALLBACK_RULES,
    COMPILED_SNAPSHOT_FILE_NAME, COMPILED_SNAPSHOT_MAGIC, COMPILED_SNAPSHOT_VERSION,
    CompiledRuleSet, CompiledSnapshot, FilterSourceCategory, LEGACY_SNAPSHOT_FILE_NAME,
    compute_tagged_lines_fingerprint, get_rule_identity, is_supported_regex_rule,
    map_resource_type, parse_resource_type, preprocess_lines, try_extract_mandatory_regex_literal,
    try_get_regex_pattern,
};
use serde::Deserialize;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GoldenAdBlock {
    fallback_evaluations: Vec<EvaluationCase>,
    custom_rules: Vec<String>,
    custom_diagnostics: AdBlockCompileDiagnostics,
    custom_evaluations: Vec<EvaluationCase>,
    categorized_evaluations: Vec<EvaluationCase>,
    cosmetic_outputs: Vec<CosmeticCase>,
    navigation_cases: Vec<NavigationCase>,
    regex_checks: Vec<RegexCheckCase>,
    resource_type_mappings: Vec<ResourceTypeMappingCase>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EvaluationCase {
    url: String,
    source_url: Option<String>,
    resource_type: String,
    blocked: bool,
    category: String,
    host: String,
    rule_kind: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CosmeticCase {
    page_url: String,
    css: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct NavigationCase {
    target_url: String,
    source_url: String,
    should_block_nav: bool,
    should_block_popup: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RegexCheckCase {
    line: String,
    has_pattern: bool,
    pattern: String,
    has_mandatory_literal: bool,
    literal: String,
    is_supported: bool,
    rule_identity: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ResourceTypeMappingCase {
    context: Option<String>,
    fetch_destination: Option<String>,
    mapped: String,
}

fn load_golden() -> GoldenAdBlock {
    let fixture_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("fixtures")
        .join("golden")
        .join("adblock.json");
    let raw = fs::read_to_string(&fixture_path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", fixture_path.display()));
    serde_json::from_str(&raw).expect("failed to parse golden adblock.json")
}

fn resource_type_name(rt: AdBlockResourceType) -> &'static str {
    match rt {
        AdBlockResourceType::Document => "Document",
        AdBlockResourceType::SubDocument => "SubDocument",
        AdBlockResourceType::Script => "Script",
        AdBlockResourceType::Image => "Image",
        AdBlockResourceType::Stylesheet => "Stylesheet",
        AdBlockResourceType::Media => "Media",
        AdBlockResourceType::Font => "Font",
        AdBlockResourceType::XmlHttpRequest => "XmlHttpRequest",
        AdBlockResourceType::Fetch => "Fetch",
        AdBlockResourceType::WebSocket => "WebSocket",
        AdBlockResourceType::Ping => "Ping",
        AdBlockResourceType::Other => "Other",
    }
}

fn assert_eval_case(
    label: &str,
    case: &EvaluationCase,
    evaluate: impl Fn(&str, Option<&str>, AdBlockResourceType) -> misha_adblock::AdBlockMatchResult,
    should_block: impl Fn(&str, Option<&str>, AdBlockResourceType) -> bool,
) {
    let rt = parse_resource_type(Some(&case.resource_type));
    let actual = evaluate(&case.url, case.source_url.as_deref(), rt);
    assert_eq!(
        actual.blocked, case.blocked,
        "[{label}] blocked mismatch for {} (source={:?}, type={})",
        case.url, case.source_url, case.resource_type
    );
    assert_eq!(
        actual.category.as_str(),
        case.category,
        "[{label}] category mismatch for {}",
        case.url
    );
    assert_eq!(
        actual.host, case.host,
        "[{label}] host mismatch for {}",
        case.url
    );
    assert_eq!(
        actual.rule_kind.as_str(),
        case.rule_kind,
        "[{label}] ruleKind mismatch for {}",
        case.url
    );
    assert_eq!(
        should_block(&case.url, case.source_url.as_deref(), rt),
        case.blocked,
        "[{label}] should_block mismatch for {}",
        case.url
    );
}

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let path = std::env::temp_dir().join(format!(
            "misha_adblock_{prefix}_{}_{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create temp test dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[test]
fn golden_adblock_all_67_cases_and_diagnostics() {
    let golden = load_golden();
    assert_eq!(BUILT_IN_FALLBACK_RULES.len(), 88);

    // 1. fallbackEvaluations (7)
    let fallback_engine = AdBlockEngine::new();
    for case in &golden.fallback_evaluations {
        assert_eval_case(
            "fallback",
            case,
            |u, s, rt| fallback_engine.evaluate_request(u, s, rt),
            |u, s, rt| fallback_engine.should_block(u, s, rt),
        );
    }

    // 2. customRules + customDiagnostics + customEvaluations (30)
    let custom_rules_refs: Vec<&str> = golden.custom_rules.iter().map(String::as_str).collect();
    let custom_engine = AdBlockEngine::with_initial_rules(custom_rules_refs.iter().copied());
    assert_eq!(
        custom_engine.diagnostics(),
        golden.custom_diagnostics,
        "customDiagnostics mismatch"
    );
    for case in &golden.custom_evaluations {
        assert_eval_case(
            "custom",
            case,
            |u, s, rt| custom_engine.evaluate_request(u, s, rt),
            |u, s, rt| custom_engine.should_block(u, s, rt),
        );
    }

    // 3. categorizedEvaluations (5)
    let categorized_engine = AdBlockEngine::with_fallback_and_tagged_lines([
        ("||cat-ad.example/ad.js$script", FilterSourceCategory::Ad),
        (
            "||cat-privacy.example/pixel.gif$image",
            FilterSourceCategory::Privacy,
        ),
        (
            "||cat-abuse.example/miner.js$script",
            FilterSourceCategory::ScriptAbuse,
        ),
    ]);
    for case in &golden.categorized_evaluations {
        assert_eval_case(
            "categorized",
            case,
            |u, s, rt| categorized_engine.evaluate_request(u, s, rt),
            |u, s, rt| categorized_engine.should_block(u, s, rt),
        );
    }

    // 4. cosmeticOutputs (6)
    for case in &golden.cosmetic_outputs {
        let actual_css = custom_engine.get_cosmetic_css(&case.page_url);
        assert_eq!(
            actual_css, case.css,
            "cosmetic CSS mismatch for {}",
            case.page_url
        );
    }

    // 5. navigationCases (3)
    for case in &golden.navigation_cases {
        assert_eq!(
            fallback_engine.should_block_navigation(&case.target_url, Some(&case.source_url), true),
            case.should_block_nav,
            "shouldBlockNav mismatch for {}",
            case.target_url
        );
        assert_eq!(
            fallback_engine.should_block_popup(&case.target_url, Some(&case.source_url)),
            case.should_block_popup,
            "shouldBlockPopup mismatch for {}",
            case.target_url
        );
    }

    // 6. regexChecks (3)
    for case in &golden.regex_checks {
        let extracted_pattern = try_get_regex_pattern(&case.line);
        assert_eq!(
            extracted_pattern.is_some(),
            case.has_pattern,
            "hasPattern mismatch for {}",
            case.line
        );
        assert_eq!(
            extracted_pattern.unwrap_or(""),
            case.pattern,
            "pattern mismatch for {}",
            case.line
        );

        let extracted_literal = extracted_pattern.and_then(try_extract_mandatory_regex_literal);
        assert_eq!(
            extracted_literal.is_some(),
            case.has_mandatory_literal,
            "hasMandatoryLiteral mismatch for {}",
            case.line
        );
        assert_eq!(
            extracted_literal.as_deref().unwrap_or(""),
            case.literal,
            "literal mismatch for {}",
            case.line
        );

        assert_eq!(
            is_supported_regex_rule(&case.line),
            case.is_supported,
            "isSupported mismatch for {}",
            case.line
        );
        assert_eq!(
            get_rule_identity(&case.line),
            case.rule_identity,
            "ruleIdentity mismatch for {}",
            case.line
        );
    }

    // 7. resourceTypeMappings (13)
    for case in &golden.resource_type_mappings {
        let mapped = map_resource_type(case.context.as_deref(), case.fetch_destination.as_deref());
        assert_eq!(
            resource_type_name(mapped),
            case.mapped,
            "resourceTypeMapping mismatch for context={:?}, dest={:?}",
            case.context,
            case.fetch_destination
        );
    }
}

#[test]
fn compiled_snapshot_v2_rkyv_mmap_roundtrip_and_v1_ignore() {
    let golden = load_golden();
    let custom_rules_refs: Vec<&str> = golden.custom_rules.iter().map(String::as_str).collect();
    let custom_engine = AdBlockEngine::with_initial_rules(custom_rules_refs.iter().copied());

    let preprocessed = preprocess_lines(custom_rules_refs.iter().copied());
    let fingerprint = compute_tagged_lines_fingerprint(
        BUILT_IN_FALLBACK_RULES
            .iter()
            .map(|&l| (l, FilterSourceCategory::Fallback))
            .chain(
                preprocessed
                    .into_iter()
                    .map(|l| (l, FilterSourceCategory::Unknown)),
            ),
    );
    assert_ne!(fingerprint, 0);

    let temp_dir = TempDirGuard::new("snapshot_roundtrip");
    let v2_path = temp_dir.path().join(COMPILED_SNAPSHOT_FILE_NAME);
    let v1_path = temp_dir.path().join(LEGACY_SNAPSHOT_FILE_NAME);

    // Plant a legacy v1 binary snapshot that must be cleanly ignored.
    fs::write(&v1_path, b"MWAB\x01\x00\x00\x00corrupt_legacy_v1_payload")
        .expect("write legacy v1.bin");

    // Without v2 present, try_load_snapshot_from_dir must ignore v1.bin and return false.
    let mut probe_engine = AdBlockEngine::new();
    assert!(!probe_engine.try_load_snapshot_from_dir(temp_dir.path(), Some(fingerprint)));
    assert!(CompiledSnapshot::open(&v1_path, None).is_err());

    // Save compiled-rules-v2.rkyv and verify header magic, version, and fingerprint.
    custom_engine
        .save_snapshot_to_dir(temp_dir.path(), fingerprint)
        .expect("save compiled-rules-v2.rkyv");
    let raw_bytes = fs::read(&v2_path).expect("read v2 snapshot bytes");
    assert_eq!(&raw_bytes[0..4], &COMPILED_SNAPSHOT_MAGIC);
    assert_eq!(
        u32::from_le_bytes(raw_bytes[4..8].try_into().unwrap()),
        COMPILED_SNAPSHOT_VERSION
    );
    assert_eq!(
        u64::from_le_bytes(raw_bytes[8..16].try_into().unwrap()),
        fingerprint
    );

    // Open zero-copy via memmap2 + rkyv::access and assert 100% parity.
    let snapshot =
        CompiledSnapshot::open(&v2_path, Some(fingerprint)).expect("open mmap v2 snapshot");
    assert_eq!(snapshot.fingerprint(), fingerprint);
    let mapped = snapshot.rule_set().expect("zero-copy rule_set view");
    assert_eq!(mapped.diagnostics(), golden.custom_diagnostics);

    for case in &golden.custom_evaluations {
        assert_eval_case(
            "mmap-v2",
            case,
            |u, s, rt| mapped.evaluate_request(u, s, rt),
            |u, s, rt| mapped.should_block(u, s, rt),
        );
    }
    for case in &golden.cosmetic_outputs {
        assert_eq!(
            mapped.get_cosmetic_css(&case.page_url),
            case.css,
            "mmap cosmetic mismatch for {}",
            case.page_url
        );
    }

    // Fingerprint mismatch must be rejected cleanly.
    assert!(CompiledSnapshot::open(&v2_path, Some(fingerprint ^ 1)).is_err());

    // Owned round-trip via AdBlockEngine::try_load_snapshot_from_dir & CompiledRuleSet::load_snapshot.
    assert!(probe_engine.try_load_snapshot_from_dir(temp_dir.path(), Some(fingerprint)));
    assert_eq!(probe_engine.diagnostics(), golden.custom_diagnostics);
    for case in &golden.custom_evaluations {
        assert_eval_case(
            "loaded-v2",
            case,
            |u, s, rt| probe_engine.evaluate_request(u, s, rt),
            |u, s, rt| probe_engine.should_block(u, s, rt),
        );
    }
    let direct_loaded =
        CompiledRuleSet::load_snapshot(&v2_path, Some(fingerprint)).expect("load_snapshot");
    assert_eq!(direct_loaded.diagnostics(), golden.custom_diagnostics);
}
