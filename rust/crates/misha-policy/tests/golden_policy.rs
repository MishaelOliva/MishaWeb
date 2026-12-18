use std::borrow::Cow;
use std::fs;
use std::path::PathBuf;

use misha_policy::{
    AdBlockResourceType, AudioInputPolicy, AudioOutputPolicy, CleanLinkPolicy,
    CommunicationCompatibilityPolicy, NavigationResolution, PSL_EXACT, PSL_EXCEPTIONS,
    PSL_WILDCARDS, SitePreferencePolicy, SiteZoomEntry, create_search_url, format_host_for_display,
    format_url_for_display, get_auto_dark_mode_parameters, get_search_provider_name, get_site_key,
    is_exact_host, is_high_risk_download_extension, is_host_excluded, is_http_url,
    is_legacy_duckduckgo_search_url, is_local_file_url, is_popup_bootstrap_url,
    is_recognized_address_input, is_safe_download_uri, is_safe_http_url_fast,
    is_safe_top_level_url, normalize_exact_host, normalize_search_provider_id,
    parse_startup_arguments, remove_unpaired_surrogates, remove_unpaired_surrogates_utf16,
    resolve_address_with_provider, resolve_startup_address, sanitize_single_line,
    should_apply_auto_dark, truncate, truncate_with_ellipsis, url_equals,
};
use serde::Deserialize;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GoldenPolicyFixture {
    resolve_address: Vec<ResolveAddressCase>,
    url_safety: Vec<UrlSafetyCase>,
    high_risk_downloads: Vec<HighRiskDownloadCase>,
    normalize_hosts: Vec<NormalizeHostCase>,
    url_equals: Vec<UrlEqualsCase>,
    startup_args: Vec<StartupArgsCase>,
    public_suffix: Vec<PublicSuffixCase>,
    text_safety: Vec<TextSafetyCase>,
    clean_links: Vec<CleanLinkCase>,
    communication_compatibility: Vec<CommunicationCase>,
    website_theme: Vec<WebsiteThemeCase>,
    site_preferences: Vec<SitePreferenceCase>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ResolveAddressCase {
    input: String,
    provider_id: Option<String>,
    url: Option<String>,
    is_start_page: bool,
    error: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UrlSafetyCase {
    url: String,
    is_recognized_address_input: bool,
    is_safe_http_url_fast: bool,
    is_safe_top_level_url: bool,
    is_safe_top_level_url_allow_file: bool,
    is_http_url: bool,
    is_safe_download_uri: bool,
    is_local_file_url: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HighRiskDownloadCase {
    name: String,
    is_high_risk: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct NormalizeHostCase {
    input: String,
    normalized: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UrlEqualsCase {
    left: String,
    right: String,
    equal: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StartupArgsCase {
    args: Vec<String>,
    restart_after_process_id: Option<u32>,
    restart_after_start_time_utc_ticks: Option<i64>,
    navigation_arguments: Vec<String>,
    resolved_address: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PublicSuffixCase {
    host: String,
    site_key: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TextSafetyCase {
    input: String,
    single_line64: String,
    url_display64: String,
    host_display32: String,
    no_surrogates: String,
    truncated24: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CleanLinkCase {
    input: String,
    cleaned: String,
    try_clean_changed: bool,
    try_clean_output: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CommunicationCase {
    top_level_url: String,
    request_url: String,
    resource_type: AdBlockResourceType,
    media_granted: bool,
    is_call_site: bool,
    bypass_shield: bool,
    bypass_comms: bool,
    trusted_popup_self: bool,
    trusted_popup_evil: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WebsiteThemeCase {
    global_dark: bool,
    url: String,
    excluded: bool,
    should_apply_auto_dark: bool,
    cdp_params: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SitePreferenceCase {
    url: String,
    audio_output_policy: AudioOutputPolicy,
    audio_input_policy: AudioInputPolicy,
    host: String,
    zoom: f64,
    is_muted: bool,
    should_mute_audio: bool,
    can_request_microphone: bool,
    auto_decision: Option<bool>,
}

fn load_fixture() -> GoldenPolicyFixture {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/golden/policy.json");
    let raw = fs::read_to_string(&path)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
    serde_json::from_str(&raw)
        .unwrap_or_else(|err| panic!("failed to parse {}: {err}", path.display()))
}

#[test]
fn golden_all_81_cases() {
    let fixture = load_fixture();

    let total_cases = fixture.resolve_address.len()
        + fixture.url_safety.len()
        + fixture.high_risk_downloads.len()
        + fixture.normalize_hosts.len()
        + fixture.url_equals.len()
        + fixture.startup_args.len()
        + fixture.public_suffix.len()
        + fixture.text_safety.len()
        + fixture.clean_links.len()
        + fixture.communication_compatibility.len()
        + fixture.website_theme.len()
        + fixture.site_preferences.len();
    assert_eq!(
        total_cases, 81,
        "expected 81 golden cases across 12 sections"
    );

    // 1. resolveAddress (17)
    for case in &fixture.resolve_address {
        let actual = resolve_address_with_provider(&case.input, case.provider_id.as_deref());
        let expected = NavigationResolution {
            url: case.url.clone(),
            is_start_page: case.is_start_page,
            error: case.error.clone(),
        };
        assert_eq!(
            actual, expected,
            "resolveAddress mismatch for {:?}",
            case.input
        );
    }

    // 2. urlSafety (8)
    for case in &fixture.url_safety {
        assert_eq!(
            is_recognized_address_input(&case.url),
            case.is_recognized_address_input,
            "isRecognizedAddressInput mismatch for {:?}",
            case.url
        );
        assert_eq!(
            is_safe_http_url_fast(&case.url),
            case.is_safe_http_url_fast,
            "isSafeHttpUrlFast mismatch for {:?}",
            case.url
        );
        assert_eq!(
            is_safe_top_level_url(&case.url, false),
            case.is_safe_top_level_url,
            "isSafeTopLevelUrl mismatch for {:?}",
            case.url
        );
        assert_eq!(
            is_safe_top_level_url(&case.url, true),
            case.is_safe_top_level_url_allow_file,
            "isSafeTopLevelUrlAllowFile mismatch for {:?}",
            case.url
        );
        assert_eq!(
            is_http_url(&case.url),
            case.is_http_url,
            "isHttpUrl mismatch for {:?}",
            case.url
        );
        assert_eq!(
            is_safe_download_uri(Some(&case.url)),
            case.is_safe_download_uri,
            "isSafeDownloadUri mismatch for {:?}",
            case.url
        );
        assert_eq!(
            is_local_file_url(Some(&case.url)),
            case.is_local_file_url,
            "isLocalFileUrl mismatch for {:?}",
            case.url
        );
    }

    // 3. highRiskDownloads (10)
    for case in &fixture.high_risk_downloads {
        assert_eq!(
            is_high_risk_download_extension(Some(&case.name)),
            case.is_high_risk,
            "highRiskDownloads mismatch for {:?}",
            case.name
        );
    }

    // 4. normalizeHosts (7)
    for case in &fixture.normalize_hosts {
        assert_eq!(
            normalize_exact_host(Some(&case.input)),
            case.normalized,
            "normalizeHosts mismatch for {:?}",
            case.input
        );
    }

    // 5. urlEquals (5)
    for case in &fixture.url_equals {
        assert_eq!(
            url_equals(&case.left, &case.right),
            case.equal,
            "urlEquals mismatch for {:?} vs {:?}",
            case.left,
            case.right
        );
    }

    // 6. startupArgs (5)
    for case in &fixture.startup_args {
        let parsed = parse_startup_arguments(&case.args);
        assert_eq!(
            parsed.restart_after_process_id, case.restart_after_process_id,
            "restartAfterProcessId mismatch for {:?}",
            case.args
        );
        assert_eq!(
            parsed.restart_after_start_time_utc_ticks, case.restart_after_start_time_utc_ticks,
            "restartAfterStartTimeUtcTicks mismatch for {:?}",
            case.args
        );
        assert_eq!(
            parsed.navigation_arguments, case.navigation_arguments,
            "navigationArguments mismatch for {:?}",
            case.args
        );
        assert_eq!(
            resolve_startup_address(&case.args),
            case.resolved_address,
            "resolvedAddress mismatch for {:?}",
            case.args
        );
    }

    // 7. publicSuffix (10)
    for case in &fixture.public_suffix {
        assert_eq!(
            get_site_key(&case.host).as_ref(),
            case.site_key,
            "publicSuffix mismatch for {:?}",
            case.host
        );
    }

    // 8. textSafety (4)
    for case in &fixture.text_safety {
        assert_eq!(
            sanitize_single_line(Some(&case.input), 64),
            case.single_line64,
            "singleLine64 mismatch for {:?}",
            case.input
        );
        assert_eq!(
            format_url_for_display(Some(&case.input), 64),
            case.url_display64,
            "urlDisplay64 mismatch for {:?}",
            case.input
        );
        assert_eq!(
            format_host_for_display(Some(&case.input), 32),
            case.host_display32,
            "hostDisplay32 mismatch for {:?}",
            case.input
        );
        assert_eq!(
            remove_unpaired_surrogates(&case.input).as_ref(),
            case.no_surrogates,
            "noSurrogates mismatch for {:?}",
            case.input
        );
        assert_eq!(
            truncate_with_ellipsis(&case.input, 24),
            case.truncated24,
            "truncated24 mismatch for {:?}",
            case.input
        );
    }

    // 9. cleanLinks (5)
    for case in &fixture.clean_links {
        assert_eq!(
            CleanLinkPolicy::clean(Some(&case.input)),
            case.cleaned,
            "cleanLinks cleaned mismatch for {:?}",
            case.input
        );
        let (changed, output) = CleanLinkPolicy::try_clean(Some(&case.input));
        assert_eq!(
            changed, case.try_clean_changed,
            "cleanLinks tryCleanChanged mismatch for {:?}",
            case.input
        );
        assert_eq!(
            output, case.try_clean_output,
            "cleanLinks tryCleanOutput mismatch for {:?}",
            case.input
        );
    }

    // 10. communicationCompatibility (3)
    for case in &fixture.communication_compatibility {
        assert_eq!(
            CommunicationCompatibilityPolicy::is_call_site(Some(&case.top_level_url)),
            case.is_call_site,
            "isCallSite mismatch for {:?}",
            case.top_level_url
        );
        assert_eq!(
            CommunicationCompatibilityPolicy::should_bypass_shield(
                Some(&case.top_level_url),
                Some(&case.request_url),
                case.resource_type,
                case.media_granted,
            ),
            case.bypass_shield,
            "bypassShield mismatch for {:?} -> {:?}",
            case.top_level_url,
            case.request_url
        );
        assert_eq!(
            CommunicationCompatibilityPolicy::should_bypass_communication_request(
                Some(&case.top_level_url),
                Some(&case.request_url),
                case.resource_type,
            ),
            case.bypass_comms,
            "bypassComms mismatch for {:?} -> {:?}",
            case.top_level_url,
            case.request_url
        );
        assert_eq!(
            CommunicationCompatibilityPolicy::is_trusted_popup(
                Some(&case.top_level_url),
                Some(&case.top_level_url),
            ),
            case.trusted_popup_self,
            "trustedPopupSelf mismatch for {:?}",
            case.top_level_url
        );
        assert_eq!(
            CommunicationCompatibilityPolicy::is_trusted_popup(
                Some(&case.top_level_url),
                Some("https://evil.example/popup"),
            ),
            case.trusted_popup_evil,
            "trustedPopupEvil mismatch for {:?}",
            case.top_level_url
        );
    }

    // 11. websiteTheme (2)
    let excluded_hosts = vec!["docs.example.com".to_owned()];
    for case in &fixture.website_theme {
        let excluded = is_host_excluded(Some(&case.url), &excluded_hosts);
        assert_eq!(
            excluded, case.excluded,
            "excluded mismatch for {:?}",
            case.url
        );
        let apply = should_apply_auto_dark(case.global_dark, Some(&case.url), &excluded_hosts);
        assert_eq!(
            apply, case.should_apply_auto_dark,
            "shouldApplyAutoDark mismatch for {:?}",
            case.url
        );
        assert_eq!(
            get_auto_dark_mode_parameters(apply),
            case.cdp_params,
            "cdpParams mismatch for {:?}",
            case.url
        );
    }

    // 12. sitePreferences (5)
    let site_zoom = vec![SiteZoomEntry {
        host: "example.com".to_owned(),
        zoom_factor: 1.5,
    }];
    let muted_hosts = vec!["noisy.example".to_owned()];
    let allowed_audio_hosts = vec!["music.example".to_owned()];
    let allowed_microphone_hosts = vec!["call.example".to_owned()];
    let blocked_microphone_hosts = vec!["blocked.example".to_owned()];

    for case in &fixture.site_preferences {
        assert_eq!(
            SitePreferencePolicy::get_host(Some(&case.url)).as_deref(),
            Some(case.host.as_str()),
            "host mismatch for {:?}",
            case.url
        );
        let zoom = SitePreferencePolicy::get_zoom(&site_zoom, Some(&case.url));
        assert!(
            (zoom - case.zoom).abs() < f64::EPSILON,
            "zoom mismatch for {:?}: got {zoom}, expected {}",
            case.url,
            case.zoom
        );
        assert_eq!(
            SitePreferencePolicy::is_muted(&muted_hosts, Some(&case.url)),
            case.is_muted,
            "isMuted mismatch for {:?}",
            case.url
        );
        assert_eq!(
            SitePreferencePolicy::should_mute_audio(
                case.audio_output_policy,
                &allowed_audio_hosts,
                &muted_hosts,
                Some(&case.url),
            ),
            case.should_mute_audio,
            "shouldMuteAudio mismatch for {:?}",
            case.url
        );
        let (can_req, auto_decision) = SitePreferencePolicy::can_request_microphone(
            case.audio_input_policy,
            &allowed_microphone_hosts,
            &blocked_microphone_hosts,
            Some(&case.url),
        );
        assert_eq!(
            can_req, case.can_request_microphone,
            "canRequestMicrophone mismatch for {:?}",
            case.url
        );
        assert_eq!(
            auto_decision, case.auto_decision,
            "autoDecision mismatch for {:?}",
            case.url
        );
    }
}

#[test]
fn psl_tables_sorted_and_zero_alloc_borrowed() {
    assert!(!PSL_EXACT.is_empty());
    assert!(!PSL_WILDCARDS.is_empty());
    assert!(!PSL_EXCEPTIONS.is_empty());
    assert!(PSL_EXACT.windows(2).all(|w| w[0] < w[1]));
    assert!(PSL_WILDCARDS.windows(2).all(|w| w[0] < w[1]));
    assert!(PSL_EXCEPTIONS.windows(2).all(|w| w[0] < w[1]));

    assert!(matches!(
        get_site_key("www.example.com"),
        Cow::Borrowed("example.com")
    ));
    assert!(matches!(get_site_key("WWW.YOUTUBE.COM."), Cow::Owned(ref s) if s == "youtube.com"));
}

#[test]
fn supplementary_policy_behaviors() {
    assert_eq!(normalize_search_provider_id(Some("GOOGLE")), "google");
    assert_eq!(normalize_search_provider_id(Some("other")), "google");
    assert_eq!(get_search_provider_name(None), "Google");
    assert_eq!(
        create_search_url("  rust + tokio  ", None),
        "https://www.google.com/search?q=rust%20%2B%20tokio"
    );

    assert!(is_popup_bootstrap_url(Some("about:blank")));
    assert!(is_popup_bootstrap_url(Some(
        "blob:https://example.com/1234"
    )));
    assert!(!is_popup_bootstrap_url(Some("blob:https://example.com/")));
    assert!(!is_popup_bootstrap_url(Some("javascript:void(0)")));

    assert!(is_legacy_duckduckgo_search_url(
        "https://duckduckgo.com/?q=test"
    ));
    assert!(!is_legacy_duckduckgo_search_url(
        "https://duckduckgo.com/about"
    ));

    assert!(is_exact_host(
        Some("https://Example.COM:8443/"),
        Some("example.com.")
    ));
    assert!(!is_exact_host(Some("bad host"), Some("example.com")));

    assert_eq!(truncate("hello 😀", 7), "hello ");
    assert_eq!(
        remove_unpaired_surrogates_utf16(&[0x0041, 0xD800, 0x0042, 0xDC00, 0xD83D, 0xDE00]),
        "AB😀"
    );

    assert!(CommunicationCompatibilityPolicy::should_protect_background_tab(false, true, false));
    assert!(CommunicationCompatibilityPolicy::is_provider_transport_host(Some("edge.discord.gg.")));
    assert!(!CommunicationCompatibilityPolicy::is_provider_transport_host(Some("evil.example")));
}
