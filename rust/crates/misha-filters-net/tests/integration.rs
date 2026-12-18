#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use misha_adblock::AdBlockResourceType;
use misha_filters_net::{
    COMPILED_SNAPSHOT_FILE_NAME, FILTER_CACHE_LIFETIME, FILTER_CACHE_LIFETIME_SECS,
    FilterCacheManager, FilterFetchError, FilterFetchRequest, FilterFetchResponse, FilterFetcher,
    FilterListSourceDescriptor, FilterSourceCategory, FilterSyncOrchestrator, HTTP_CACHE_VERSION,
    HttpCacheValidators, LEGACY_SNAPSHOT_FILE_NAME, MAXIMUM_AGGREGATE_FILTER_BYTES,
    MAXIMUM_ENTITY_TAG_CHARACTERS, MAXIMUM_FILTER_LIST_BYTES, MAXIMUM_FILTER_REDIRECTS,
    MAXIMUM_HTTP_CACHE_METADATA_BYTES, decode_http_cache_metadata, default_filter_list_sources,
    encode_http_cache_metadata, http_cache_metadata_path, is_allowed_filter_url,
    looks_like_filter_list, read_http_cache_validators, resolve_redirect_url, validate_filter_url,
    validate_redirect_chain, write_http_cache_validators,
};

static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let path = std::env::temp_dir().join(format!(
            "misha-filters-net-{prefix}-{}-{nanos}-{seq}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create temp dir");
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

type MockResponseFn =
    Box<dyn Fn(&FilterFetchRequest) -> Result<FilterFetchResponse, FilterFetchError> + Send + Sync>;

struct MockFetcher {
    handlers: HashMap<String, MockResponseFn>,
    requests: Mutex<Vec<FilterFetchRequest>>,
}

impl MockFetcher {
    fn new() -> Self {
        Self {
            handlers: HashMap::new(),
            requests: Mutex::new(Vec::new()),
        }
    }

    fn with_handler<F>(mut self, url: &str, handler: F) -> Self
    where
        F: Fn(&FilterFetchRequest) -> Result<FilterFetchResponse, FilterFetchError>
            + Send
            + Sync
            + 'static,
    {
        self.handlers.insert(url.to_owned(), Box::new(handler));
        self
    }

    fn recorded_requests(&self) -> Vec<FilterFetchRequest> {
        self.requests.lock().expect("lock requests").clone()
    }
}

impl FilterFetcher for MockFetcher {
    fn fetch(&self, request: &FilterFetchRequest) -> Result<FilterFetchResponse, FilterFetchError> {
        self.requests
            .lock()
            .expect("lock requests")
            .push(request.clone());
        match self.handlers.get(&request.url) {
            Some(handler) => handler(request),
            None => Err(FilterFetchError::HttpStatus {
                status: 404,
                message: format!("no mock handler for {}", request.url),
            }),
        }
    }
}

fn test_source(
    file_name: &str,
    url: &str,
    category: FilterSourceCategory,
) -> FilterListSourceDescriptor {
    FilterListSourceDescriptor {
        file_name: file_name.to_owned(),
        url: url.to_owned(),
        category,
    }
}

#[test]
fn bounds_and_constants_match_spec() {
    assert_eq!(FILTER_CACHE_LIFETIME_SECS, 28_800);
    assert_eq!(FILTER_CACHE_LIFETIME, Duration::from_secs(28_800));
    assert_eq!(MAXIMUM_FILTER_LIST_BYTES, 16 * 1024 * 1024);
    assert_eq!(MAXIMUM_AGGREGATE_FILTER_BYTES, 48 * 1024 * 1024);
    assert_eq!(MAXIMUM_HTTP_CACHE_METADATA_BYTES, 4 * 1024);
    assert_eq!(MAXIMUM_ENTITY_TAG_CHARACTERS, 1024);
    assert_eq!(MAXIMUM_FILTER_REDIRECTS, 5);
}

#[test]
fn source_catalog_generation_and_year_cap() {
    let sources_2026 = default_filter_list_sources(2026);
    assert_eq!(sources_2026.len(), 20);
    assert_eq!(sources_2026[0].file_name, "list-0.txt");
    assert_eq!(sources_2026[19].file_name, "list-19.txt");

    let sources_2028 = default_filter_list_sources(2028);
    assert_eq!(sources_2028.len(), 22);
    assert_eq!(sources_2028[20].file_name, "list-20.txt");
    assert!(sources_2028[20].url.ends_with("filters-2027.txt"));
    assert_eq!(sources_2028[21].file_name, "list-21.txt");
    assert!(sources_2028[21].url.ends_with("filters-2028.txt"));

    let sources_2035 = default_filter_list_sources(2035);
    assert_eq!(sources_2035.len(), 29);
    assert_eq!(sources_2035[28].file_name, "list-28.txt");
    assert!(sources_2035[28].url.ends_with("filters-2035.txt"));

    // Years past 2035 are capped at 2035.
    let sources_2040 = default_filter_list_sources(2040);
    assert_eq!(sources_2040, sources_2035);

    // Every canonical source URL must pass HTTPS-only validation.
    for src in &sources_2035 {
        assert!(
            is_allowed_filter_url(&src.url),
            "canonical URL failed validation: {}",
            src.url
        );
    }
}

#[test]
fn http_cache_metadata_round_trip_and_rejection_rules() {
    let dir = TempDirGuard::new("metadata");
    let list_path = dir.path().join("list-0.txt");
    fs::write(&list_path, b"||ads.example^\n").expect("write list");

    let validators = HttpCacheValidators {
        etag: Some("W/\"abc-123\"".to_owned()),
        last_modified_unix: Some(1_760_000_123),
    };
    write_http_cache_validators(&list_path, &validators).expect("write sidecar");

    let sidecar_path = http_cache_metadata_path(&list_path);
    assert!(sidecar_path.is_file());
    let raw_text = fs::read_to_string(&sidecar_path).expect("read sidecar");
    let lines: Vec<&str> = raw_text.lines().collect();
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[0], HTTP_CACHE_VERSION);
    assert_eq!(lines[2], "1760000123");

    let loaded = read_http_cache_validators(&list_path);
    assert_eq!(loaded, validators);

    // Empty ETag, present Last-Modified.
    let only_ts = HttpCacheValidators {
        etag: None,
        last_modified_unix: Some(1_700_000_000),
    };
    write_http_cache_validators(&list_path, &only_ts).expect("write only ts");
    assert_eq!(read_http_cache_validators(&list_path), only_ts);

    // Empty validators delete the sidecar cleanly.
    write_http_cache_validators(&list_path, &HttpCacheValidators::default())
        .expect("clear sidecar");
    assert!(!sidecar_path.exists());
    assert_eq!(
        read_http_cache_validators(&list_path),
        HttpCacheValidators::default()
    );

    // > 1024 ETag rejected on encode & decode.
    let oversized_etag = "a".repeat(MAXIMUM_ENTITY_TAG_CHARACTERS + 1);
    let err = encode_http_cache_metadata(&HttpCacheValidators {
        etag: Some(oversized_etag.clone()),
        last_modified_unix: None,
    })
    .expect_err("oversized ETag must fail");
    assert!(matches!(err, FilterFetchError::InvalidEntityTag(_)));

    // Control characters / newlines in ETag rejected.
    let newline_etag = encode_http_cache_metadata(&HttpCacheValidators {
        etag: Some("\"bad\r\netag\"".to_owned()),
        last_modified_unix: None,
    });
    assert!(matches!(
        newline_etag,
        Err(FilterFetchError::InvalidEntityTag(_))
    ));

    // > 4 KiB metadata file rejected and falls back gracefully on read.
    let huge_sidecar = format!(
        "v1\n{}\n12345\n",
        "A".repeat(MAXIMUM_HTTP_CACHE_METADATA_BYTES)
    );
    assert!(huge_sidecar.len() > MAXIMUM_HTTP_CACHE_METADATA_BYTES);
    assert!(matches!(
        decode_http_cache_metadata(huge_sidecar.as_bytes()),
        Err(FilterFetchError::MetadataTooLarge { .. })
    ));
    fs::write(&sidecar_path, huge_sidecar.as_bytes()).expect("write oversized sidecar");
    assert_eq!(
        read_http_cache_validators(&list_path),
        HttpCacheValidators::default()
    );

    // Corrupt version / wrong line count / bad base64 / non-UTF8 / bad timestamp all fall back gracefully.
    for corrupt in [
        b"v2\n\n123\n".as_slice(),
        b"v1\n\n".as_slice(),
        b"v1\nnot-valid-base64!!!\n123\n".as_slice(),
        b"v1\n\nnot-a-timestamp\n".as_slice(),
        b"\xff\xfe\xfd".as_slice(),
    ] {
        assert!(decode_http_cache_metadata(corrupt).is_err());
        fs::write(&sidecar_path, corrupt).expect("write corrupt sidecar");
        assert_eq!(
            read_http_cache_validators(&list_path),
            HttpCacheValidators::default()
        );
    }

    // Decoded ETag > 1024 inside valid base64 is also rejected.
    use base64::Engine;
    let b64_long_etag = base64::engine::general_purpose::STANDARD.encode(oversized_etag.as_bytes());
    let long_etag_payload = format!("v1\n{b64_long_etag}\n123\n");
    assert!(matches!(
        decode_http_cache_metadata(long_etag_payload.as_bytes()),
        Err(FilterFetchError::InvalidEntityTag(_))
    ));
}

#[test]
fn url_and_redirect_validation_enforces_https_credentials_and_limit() {
    assert!(is_allowed_filter_url(
        "https://easylist.to/easylist/easylist.txt"
    ));
    assert!(validate_filter_url("HTTPS://example.com/list.txt").is_ok());

    // Non-HTTPS schemes rejected.
    for bad in [
        "http://easylist.to/easylist.txt",
        "file:///C:/Windows/system32/drivers/etc/hosts",
        "ftp://example.com/list.txt",
        "data:text/plain,||ads.example^",
        "javascript:alert(1)",
        "",
        "https://example.com/bad\nurl",
    ] {
        assert!(!is_allowed_filter_url(bad), "should reject {bad}");
    }

    // Userinfo / credentials rejected.
    for cred_url in [
        "https://user:pass@example.com/list.txt",
        "https://user@example.com/list.txt",
        "https://:pass@example.com/list.txt",
        "https://@example.com/list.txt",
    ] {
        assert!(
            matches!(
                validate_filter_url(cred_url),
                Err(FilterFetchError::CredentialsRejected(_))
            ),
            "should reject credentials in {cred_url}"
        );
    }

    // Redirect chain: 5 redirects (6 URLs total) allowed; 6 redirects (7 URLs) rejected.
    let five_redirects = [
        "https://a.example/0",
        "https://a.example/1",
        "https://a.example/2",
        "https://a.example/3",
        "https://a.example/4",
        "https://a.example/5",
    ];
    let final_url = validate_redirect_chain(five_redirects).expect("5 redirects allowed");
    assert_eq!(final_url.as_str(), "https://a.example/5");

    let six_redirects = [
        "https://a.example/0",
        "https://a.example/1",
        "https://a.example/2",
        "https://a.example/3",
        "https://a.example/4",
        "https://a.example/5",
        "https://a.example/6",
    ];
    assert!(matches!(
        validate_redirect_chain(six_redirects),
        Err(FilterFetchError::TooManyRedirects {
            max_redirects: 5,
            actual: 6
        })
    ));

    // Redirect hop downgrading to http:// rejected.
    let downgrade_chain = ["https://a.example/start", "http://a.example/downgrade"];
    assert!(matches!(
        validate_redirect_chain(downgrade_chain),
        Err(FilterFetchError::InsecureScheme(_))
    ));

    // resolve_redirect_url checks relative resolution, scheme, and redirect cap.
    let base = validate_filter_url("https://cdn.example/filters/start.txt").expect("valid base");
    let rel = resolve_redirect_url(&base, "/v2/list.txt", 4).expect("5th redirect ok");
    assert_eq!(rel.as_str(), "https://cdn.example/v2/list.txt");
    assert!(matches!(
        resolve_redirect_url(&base, "/v2/list.txt", 5),
        Err(FilterFetchError::TooManyRedirects { .. })
    ));
    assert!(matches!(
        resolve_redirect_url(&base, "http://cdn.example/insecure.txt", 0),
        Err(FilterFetchError::InsecureScheme(_))
    ));
}

#[test]
fn sync_handles_200_ok_304_not_modified_and_atomic_replacement() {
    let dir = TempDirGuard::new("sync-304");
    let src_url = "https://filters.example/list-0.txt";
    let manager: FilterSyncOrchestrator = FilterCacheManager::with_sources(
        dir.path(),
        vec![test_source("list-0.txt", src_url, FilterSourceCategory::Ad)],
    );

    // Baseline fallback engine before any cache exists.
    let baseline = manager.load_cached_or_fallback_outcome();
    assert_eq!(baseline.cached_source_count, 0);
    assert!(!baseline.loaded_from_snapshot);
    assert!(baseline.engine.should_block(
        "https://doubleclick.net/ad.js",
        Some("https://site.example/"),
        AdBlockResourceType::Script
    ));
    assert!(!baseline.engine.should_block(
        "https://custom-ad-v1.example/banner.js",
        Some("https://site.example/"),
        AdBlockResourceType::Script
    ));

    let t0 = UNIX_EPOCH + Duration::from_secs(1_760_000_000);
    let initial_fetcher = MockFetcher::new().with_handler(src_url, |req| {
        assert_eq!(req.etag, None);
        assert_eq!(req.last_modified_unix, None);
        assert_eq!(req.max_bytes, MAXIMUM_FILTER_LIST_BYTES);
        assert_eq!(req.max_redirects, MAXIMUM_FILTER_REDIRECTS);
        Ok(FilterFetchResponse::Modified {
            bytes: b"! Title: Test\n!#if env_chromium\n||custom-ad-v1.example^$script\n!#else\n||firefox-only.example^$script\n!#endif\n".to_vec(),
            etag: Some("\"etag-v1\"".to_owned()),
            last_modified_unix: Some(1_759_999_000),
        })
    });

    let outcome1 = manager
        .sync_and_build_engine_at(&initial_fetcher, t0)
        .expect("initial sync");
    assert_eq!(outcome1.fetched_sources, 1);
    assert_eq!(outcome1.updated_sources, 1);
    assert_eq!(outcome1.not_modified_sources, 0);
    assert!(outcome1.failed_sources.is_empty());
    assert!(!outcome1.loaded_from_snapshot);
    assert!(outcome1.engine.should_block(
        "https://custom-ad-v1.example/banner.js",
        Some("https://site.example/"),
        AdBlockResourceType::Script
    ));
    assert!(!outcome1.engine.should_block(
        "https://firefox-only.example/banner.js",
        Some("https://site.example/"),
        AdBlockResourceType::Script
    ));

    // Verify no leftover .tmp files exist.
    let entries: Vec<_> = fs::read_dir(dir.path())
        .expect("read cache dir")
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(!entries.iter().any(|name| name.ends_with(".tmp")));
    assert!(entries.contains(&"list-0.txt".to_owned()));
    assert!(entries.contains(&"list-0.txt.http-cache".to_owned()));
    assert!(entries.contains(&COMPILED_SNAPSHOT_FILE_NAME.to_owned()));

    // Within 8h TTL -> no network fetch is issued!
    let t_fresh = t0 + Duration::from_secs(7 * 60 * 60);
    assert!(manager.sources_needing_refresh(t_fresh).is_empty());
    let no_call_fetcher = MockFetcher::new();
    let outcome_fresh = manager
        .sync_and_build_engine_at(&no_call_fetcher, t_fresh)
        .expect("fresh sync");
    assert!(no_call_fetcher.recorded_requests().is_empty());
    assert!(outcome_fresh.loaded_from_snapshot);

    // Past 8h TTL -> sends conditional ETag & Last-Modified, gets 304 Not Modified.
    let t_stale = t0 + FILTER_CACHE_LIFETIME + Duration::from_secs(60);
    assert_eq!(manager.sources_needing_refresh(t_stale).len(), 1);
    let not_modified_fetcher = MockFetcher::new().with_handler(src_url, |req| {
        assert_eq!(req.etag.as_deref(), Some("\"etag-v1\""));
        assert_eq!(req.last_modified_unix, Some(1_759_999_000));
        Ok(FilterFetchResponse::NotModified)
    });
    let outcome_304 = manager
        .sync_and_build_engine_at(&not_modified_fetcher, t_stale)
        .expect("304 sync");
    assert_eq!(outcome_304.not_modified_sources, 1);
    assert_eq!(outcome_304.updated_sources, 0);
    assert!(outcome_304.failed_sources.is_empty());
    assert!(outcome_304.engine.should_block(
        "https://custom-ad-v1.example/banner.js",
        Some("https://site.example/"),
        AdBlockResourceType::Script
    ));
    // Timestamp bumped to t_stale so list is now fresh again at t_stale + 1h.
    assert!(
        manager
            .sources_needing_refresh(t_stale + Duration::from_secs(3600))
            .is_empty()
    );
    // Validators preserved.
    assert_eq!(
        read_http_cache_validators(&dir.path().join("list-0.txt")),
        HttpCacheValidators {
            etag: Some("\"etag-v1\"".to_owned()),
            last_modified_unix: Some(1_759_999_000),
        }
    );

    // Past another 8h TTL -> 200 OK replaces cached list & invalidates compiled snapshot fingerprint.
    let t_stale2 = t_stale + FILTER_CACHE_LIFETIME + Duration::from_secs(60);
    let update_fetcher = MockFetcher::new().with_handler(src_url, |_| {
        Ok(FilterFetchResponse::Modified {
            bytes: b"! Title: Test v2\n||custom-ad-v2.example^$script\n".to_vec(),
            etag: Some("\"etag-v2\"".to_owned()),
            last_modified_unix: Some(1_760_100_000),
        })
    });
    let outcome_200 = manager
        .sync_and_build_engine_at(&update_fetcher, t_stale2)
        .expect("200 sync");
    assert_eq!(outcome_200.updated_sources, 1);
    assert!(!outcome_200.loaded_from_snapshot);
    assert_ne!(outcome_200.fingerprint, outcome1.fingerprint);
    assert!(!outcome_200.engine.should_block(
        "https://custom-ad-v1.example/banner.js",
        Some("https://site.example/"),
        AdBlockResourceType::Script
    ));
    assert!(outcome_200.engine.should_block(
        "https://custom-ad-v2.example/banner.js",
        Some("https://site.example/"),
        AdBlockResourceType::Script
    ));
    assert_eq!(
        read_http_cache_validators(&dir.path().join("list-0.txt")),
        HttpCacheValidators {
            etag: Some("\"etag-v2\"".to_owned()),
            last_modified_unix: Some(1_760_100_000),
        }
    );
}

#[test]
fn per_list_and_aggregate_byte_budgets_enforced() {
    let dir = TempDirGuard::new("budgets");
    let url0 = "https://filters.example/list-0.txt";
    let url1 = "https://filters.example/list-1.txt";
    let url2 = "https://filters.example/list-2.txt";
    let url3 = "https://filters.example/list-3.txt";

    // Test exact 16 MiB + 1 byte rejection and 48 MiB aggregate cap using default budgets.
    let manager = FilterCacheManager::with_sources(
        dir.path(),
        vec![
            test_source("list-0.txt", url0, FilterSourceCategory::Ad),
            test_source("list-1.txt", url1, FilterSourceCategory::Ad),
            test_source("list-2.txt", url2, FilterSourceCategory::Ad),
            test_source("list-3.txt", url3, FilterSourceCategory::Ad),
        ],
    );

    let sixteen_mib = vec![b'!'; MAXIMUM_FILTER_LIST_BYTES];
    let over_sixteen_mib = vec![b'!'; MAXIMUM_FILTER_LIST_BYTES + 1];

    // 3 * 16 MiB = 48 MiB (fits exactly); 4th list pushes over 48 MiB -> rejected!
    // Also check > 16 MiB single payload rejection.
    let fetcher = MockFetcher::new()
        .with_handler(url0, move |_| {
            let mut data = sixteen_mib.clone();
            data.splice(..17, *b"||budget-a.test^\n");
            Ok(FilterFetchResponse::Modified {
                bytes: data,
                etag: None,
                last_modified_unix: None,
            })
        })
        .with_handler(url1, |_| {
            let mut data = vec![b'!'; MAXIMUM_FILTER_LIST_BYTES];
            data.splice(..17, *b"||budget-b.test^\n");
            Ok(FilterFetchResponse::Modified {
                bytes: data,
                etag: None,
                last_modified_unix: None,
            })
        })
        .with_handler(url2, |_| {
            let mut data = vec![b'!'; MAXIMUM_FILTER_LIST_BYTES];
            data.splice(..17, *b"||budget-c.test^\n");
            Ok(FilterFetchResponse::Modified {
                bytes: data,
                etag: None,
                last_modified_unix: None,
            })
        })
        .with_handler(url3, |_| {
            Ok(FilterFetchResponse::Modified {
                bytes: b"||budget-d.test^\n".to_vec(),
                etag: None,
                last_modified_unix: None,
            })
        });

    let outcome = manager.sync_and_build_engine(&fetcher).expect("sync runs");
    assert_eq!(outcome.updated_sources, 3);
    assert_eq!(outcome.cached_source_count, 3);
    assert_eq!(outcome.failed_sources.len(), 1);
    assert_eq!(outcome.failed_sources[0].file_name, "list-3.txt");
    assert!(matches!(
        outcome.failed_sources[0].error,
        FilterFetchError::AggregateBudgetExceeded { .. }
    ));
    assert!(!dir.path().join("list-3.txt").exists());

    // Now verify single list > 16 MiB is rejected on its own.
    let dir_single = TempDirGuard::new("single-budget");
    let single_mgr = FilterCacheManager::with_sources(
        dir_single.path(),
        vec![test_source("list-0.txt", url0, FilterSourceCategory::Ad)],
    );
    let oversized_fetcher = MockFetcher::new().with_handler(url0, move |_| {
        Ok(FilterFetchResponse::Modified {
            bytes: over_sixteen_mib.clone(),
            etag: None,
            last_modified_unix: None,
        })
    });
    let oversized_outcome = single_mgr
        .sync_and_build_engine(&oversized_fetcher)
        .expect("sync returns per-source failure");
    assert_eq!(oversized_outcome.updated_sources, 0);
    assert_eq!(oversized_outcome.failed_sources.len(), 1);
    assert!(matches!(
        oversized_outcome.failed_sources[0].error,
        FilterFetchError::PayloadTooLarge { .. }
    ));
    assert!(!dir_single.path().join("list-0.txt").exists());
}

#[test]
fn snapshot_v2_cache_hit_invalidation_and_ignores_legacy_v1_bin() {
    let dir = TempDirGuard::new("snapshots");
    let list_path = dir.path().join("list-0.txt");
    fs::write(&list_path, b"||snap-blocked.example^\n").expect("write cached list");

    // Place a bogus legacy compiled-rules-v1.bin in the cache folder — it MUST be ignored.
    let legacy_path = dir.path().join(LEGACY_SNAPSHOT_FILE_NAME);
    fs::write(&legacy_path, b"MWAB\x01\x00\x00\x00corrupt-legacy-v1").expect("write legacy v1");

    let manager = FilterCacheManager::with_sources(
        dir.path(),
        vec![test_source(
            "list-0.txt",
            "https://filters.example/list-0.txt",
            FilterSourceCategory::Ad,
        )],
    );

    // First load: legacy v1.bin ignored, v2.rkyv does not exist yet -> compiles and saves v2.rkyv.
    let first = manager.load_cached_or_fallback_outcome();
    assert!(!first.loaded_from_snapshot);
    assert_eq!(first.cached_source_count, 1);
    assert_ne!(first.fingerprint, 0);
    assert!(dir.path().join(COMPILED_SNAPSHOT_FILE_NAME).is_file());
    assert!(first.engine.should_block(
        "https://snap-blocked.example/a.js",
        Some("https://news.example/"),
        AdBlockResourceType::Script
    ));

    // Second load with unchanged list: hits compiled-rules-v2.rkyv cleanly!
    let second = manager.load_cached_or_fallback_outcome();
    assert!(second.loaded_from_snapshot);
    assert_eq!(second.fingerprint, first.fingerprint);
    assert!(second.engine.should_block(
        "https://snap-blocked.example/a.js",
        Some("https://news.example/"),
        AdBlockResourceType::Script
    ));

    // Modify list-0.txt -> fingerprint changes, old snapshot invalidated and replaced.
    fs::write(&list_path, b"||snap-updated.example^\n").expect("update cached list");
    let third = manager.load_cached_or_fallback_outcome();
    assert!(!third.loaded_from_snapshot);
    assert_ne!(third.fingerprint, first.fingerprint);
    assert!(!third.engine.should_block(
        "https://snap-blocked.example/a.js",
        Some("https://news.example/"),
        AdBlockResourceType::Script
    ));
    assert!(third.engine.should_block(
        "https://snap-updated.example/a.js",
        Some("https://news.example/"),
        AdBlockResourceType::Script
    ));

    // Subsequent load hits the updated v2 snapshot.
    let fourth = manager.load_cached_or_fallback_outcome();
    assert!(fourth.loaded_from_snapshot);
    assert_eq!(fourth.fingerprint, third.fingerprint);
}

#[test]
fn rejects_html_error_pages_and_preserves_last_good_cache_on_error() {
    let dir = TempDirGuard::new("html-fallback");
    let url = "https://filters.example/list-0.txt";
    let list_path = dir.path().join("list-0.txt");
    fs::write(&list_path, b"||known-good.example^\n").expect("write known good");
    let old_time = UNIX_EPOCH + Duration::from_secs(1_000_000);
    fs::OpenOptions::new()
        .write(true)
        .open(&list_path)
        .expect("open")
        .set_modified(old_time)
        .expect("set old mtime");

    let manager = FilterCacheManager::with_sources(
        dir.path(),
        vec![test_source("list-0.txt", url, FilterSourceCategory::Ad)],
    );

    let html_fetcher = MockFetcher::new().with_handler(url, |_| {
        Ok(FilterFetchResponse::Modified {
            bytes: b"<!DOCTYPE html><html><body>502 Bad Gateway</body></html>".to_vec(),
            etag: None,
            last_modified_unix: None,
        })
    });

    let outcome = manager
        .sync_and_build_engine_at(&html_fetcher, old_time + Duration::from_secs(40_000))
        .expect("sync returns outcome with per-source error");
    assert_eq!(outcome.failed_sources.len(), 1);
    assert!(matches!(
        outcome.failed_sources[0].error,
        FilterFetchError::InvalidPayload(_)
    ));
    // Known-good list is preserved!
    assert!(outcome.engine.should_block(
        "https://known-good.example/ad.js",
        Some("https://news.example/"),
        AdBlockResourceType::Script
    ));

    // Also test looks_like_filter_list helper directly.
    assert!(!looks_like_filter_list(b"<html><body>Nope</body></html>"));
    assert!(!looks_like_filter_list(b"just\nsome\nplain\ntext\nlines\n"));
    assert!(looks_like_filter_list(
        b"! Title: List\n! Version: 1\n||a.example^\n||b.example^\nexample.com##.ad\n"
    ));
}

#[test]
fn sweeps_abandoned_tmp_files_and_rejects_304_without_usable_cache() {
    let dir = TempDirGuard::new("sweep-and-304-miss");
    let url = "https://filters.example/list-0.txt";
    let manager = FilterCacheManager::with_sources(
        dir.path(),
        vec![test_source("list-0.txt", url, FilterSourceCategory::Ad)],
    );

    let now = UNIX_EPOCH + Duration::from_secs(1_760_000_000);
    let old_tmp = dir.path().join("list-0.txt.abandoned.tmp");
    let fresh_tmp = dir.path().join("list-0.txt.inflight.tmp");
    fs::write(&old_tmp, b"stale").expect("write old tmp");
    fs::write(&fresh_tmp, b"fresh").expect("write fresh tmp");
    fs::OpenOptions::new()
        .write(true)
        .open(&old_tmp)
        .expect("open old tmp")
        .set_modified(now - FILTER_CACHE_LIFETIME - Duration::from_secs(5))
        .expect("set old tmp mtime");
    fs::OpenOptions::new()
        .write(true)
        .open(&fresh_tmp)
        .expect("open fresh tmp")
        .set_modified(now - Duration::from_secs(60))
        .expect("set fresh tmp mtime");

    // Server erroneously returns 304 when no cached list-0.txt exists.
    let bad_304_fetcher =
        MockFetcher::new().with_handler(url, |_| Ok(FilterFetchResponse::NotModified));
    let outcome = manager
        .sync_and_build_engine_at(&bad_304_fetcher, now)
        .expect("sync handles 304 without cache");
    assert_eq!(outcome.not_modified_sources, 0);
    assert_eq!(outcome.failed_sources.len(), 1);
    assert!(matches!(
        outcome.failed_sources[0].error,
        FilterFetchError::InvalidPayload(_)
    ));
    assert!(!old_tmp.exists(), "expired .tmp should be swept");
    assert!(
        fresh_tmp.exists(),
        "in-flight .tmp within TTL should remain"
    );
}
