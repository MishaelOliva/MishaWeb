use std::fs;
use std::io::{self, Read};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use jiff::Timestamp;
use misha_state::{AddressSuggestionUsage, BookmarkEntry, BrowserState, HistoryEntry};
use misha_suggest::{
    AddressSuggestion, AddressSuggestionMatch, AddressSuggestionSource, BACKOFF_DURATIONS,
    CACHE_DURATION, Clock, CommandCandidate, CommandMatchClass, CommandRankingEngine,
    CommandSource, DEFAULT_RESULT_LIMIT, MAXIMUM_CACHE_ENTRIES, MAXIMUM_RESPONSE_BYTES,
    MAXIMUM_RESULT_LIMIT, OpenTabCandidate, SearchSuggestionService, SuggestBody,
    SuggestFetchError, SuggestFetchResponse, SuggestFetcher, SuggestionIndexCache,
    build_endpoint_url, get_suggestions, get_suggestions_with_index, get_top_match_host,
    merge_with_live_search, parse_suggestions, release_cache,
};
use serde::Deserialize;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GoldenSuggestFixture {
    local_suggestions: Vec<GoldenLocalSuggestionCase>,
    search_privacy_probes: Vec<GoldenPrivacyProbeCase>,
    command_rankings: Vec<GoldenCommandRankingCase>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GoldenLocalSuggestionCase {
    query: String,
    top_match_host: Option<String>,
    local: Vec<AddressSuggestion>,
    merged: Vec<AddressSuggestion>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GoldenPrivacyProbeCase {
    query: String,
    sent_network_request: bool,
    returned_count: usize,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GoldenCommandRankingCase {
    query: String,
    ranked: Vec<GoldenRankedCommand>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GoldenRankedCommand {
    title: String,
    source: CommandSource,
    url: Option<String>,
    match_class: CommandMatchClass,
    quality: i32,
}

fn load_golden_fixture() -> GoldenSuggestFixture {
    let fixture_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("fixtures")
        .join("golden")
        .join("suggest.json");
    let raw = fs::read_to_string(&fixture_path).expect("read golden suggest.json");
    serde_json::from_str(&raw).expect("parse golden suggest.json")
}

fn build_golden_browser_state() -> (BrowserState, Vec<OpenTabCandidate>) {
    let fixed_utc: Timestamp = "2026-12-01T12:00:00Z".parse().expect("fixed timestamp");
    let state = BrowserState {
        bookmarks: vec![
            BookmarkEntry::new("Rust Book", "https://doc.rust-lang.org/book/"),
            BookmarkEntry::new("GitHub Dashboard", "https://github.com/"),
            BookmarkEntry::new("Pink Palette", "https://pink.example.org/palette"),
        ],
        history: vec![
            HistoryEntry::new(
                "Rust Crate Docs",
                "https://docs.rs/gpui/latest/gpui/",
                fixed_utc - jiff::SignedDuration::from_mins(5),
            ),
            HistoryEntry::new(
                "Maps",
                "https://maps.example.com/",
                fixed_utc - jiff::SignedDuration::from_mins(15),
            ),
            HistoryEntry::new(
                "Dismissed Site",
                "https://dismissed.example.com/",
                fixed_utc - jiff::SignedDuration::from_mins(2),
            ),
        ],
        dismissed_suggestion_urls: vec!["https://dismissed.example.com/".to_owned()],
        suggestion_usage: vec![AddressSuggestionUsage::new(
            "https://github.com/",
            5,
            fixed_utc,
        )],
        ..BrowserState::default()
    };

    let open_tabs = vec![
        OpenTabCandidate::new(
            "MishaWeb Repo",
            "https://github.com/MishaelOliva/MishaWeb",
            false,
        ),
        OpenTabCandidate::new("Current Tab", "https://example.com/", true),
    ];

    (state, open_tabs)
}

#[derive(Clone)]
struct FakeClock {
    current: Arc<Mutex<Instant>>,
}

impl FakeClock {
    fn new() -> Self {
        Self {
            current: Arc::new(Mutex::new(Instant::now())),
        }
    }

    fn advance(&self, delta: Duration) {
        let mut guard = self.current.lock().expect("clock lock");
        *guard += delta;
    }
}

impl Clock for FakeClock {
    fn now(&self) -> Instant {
        *self.current.lock().expect("clock lock")
    }
}

struct RecordingFetcher {
    was_called: AtomicBool,
}

impl RecordingFetcher {
    fn new() -> Self {
        Self {
            was_called: AtomicBool::new(false),
        }
    }
}

impl SuggestFetcher for RecordingFetcher {
    fn fetch(&self, _endpoint_url: &str) -> Result<SuggestFetchResponse, SuggestFetchError> {
        self.was_called.store(true, Ordering::SeqCst);
        Ok(SuggestFetchResponse::ok(
            br#"["q",["q one","q two"]]"#.to_vec(),
        ))
    }
}

type FetchResponder =
    Box<dyn Fn(&str) -> Result<SuggestFetchResponse, SuggestFetchError> + Send + Sync>;

struct MockFetcher {
    calls: AtomicUsize,
    last_url: Mutex<Option<String>>,
    responder: Mutex<FetchResponder>,
}

impl MockFetcher {
    fn new<F>(f: F) -> Self
    where
        F: Fn(&str) -> Result<SuggestFetchResponse, SuggestFetchError> + Send + Sync + 'static,
    {
        Self {
            calls: AtomicUsize::new(0),
            last_url: Mutex::new(None),
            responder: Mutex::new(Box::new(f)),
        }
    }

    fn set_responder<F>(&self, f: F)
    where
        F: Fn(&str) -> Result<SuggestFetchResponse, SuggestFetchError> + Send + Sync + 'static,
    {
        *self.responder.lock().expect("responder lock") = Box::new(f);
    }

    fn call_count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    fn last_endpoint(&self) -> Option<String> {
        self.last_url.lock().expect("last_url lock").clone()
    }
}

impl SuggestFetcher for MockFetcher {
    fn fetch(&self, endpoint_url: &str) -> Result<SuggestFetchResponse, SuggestFetchError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        *self.last_url.lock().expect("last_url lock") = Some(endpoint_url.to_owned());
        let guard = self.responder.lock().expect("responder lock");
        guard(endpoint_url)
    }
}

struct ChunkedReader {
    remaining: usize,
    chunk_size: usize,
}

impl Read for ChunkedReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.remaining == 0 {
            return Ok(0);
        }
        let n = buf.len().min(self.remaining).min(self.chunk_size);
        buf[..n].fill(b'a');
        self.remaining -= n;
        Ok(n)
    }
}

#[test]
fn golden_all_18_cases_match_100_percent() {
    let fixture = load_golden_fixture();
    assert_eq!(fixture.local_suggestions.len(), 5);
    assert_eq!(fixture.search_privacy_probes.len(), 9);
    assert_eq!(fixture.command_rankings.len(), 4);

    // 1. localSuggestions (5 cases)
    let (state, open_tabs) = build_golden_browser_state();
    let index = SuggestionIndexCache::build_with_revision(&state, 1);

    for case in &fixture.local_suggestions {
        let local = get_suggestions(
            Some(&case.query),
            &state,
            Some(&open_tabs),
            DEFAULT_RESULT_LIMIT,
        );
        assert_eq!(
            local, case.local,
            "local mismatch for query {:?}",
            case.query
        );

        let local_indexed = get_suggestions_with_index(
            Some(&case.query),
            &state,
            Some(&open_tabs),
            DEFAULT_RESULT_LIMIT,
            &index,
        );
        assert_eq!(
            local_indexed, case.local,
            "indexed local mismatch for query {:?}",
            case.query
        );

        let top_host = get_top_match_host(&case.query, &state);
        assert_eq!(
            top_host, case.top_match_host,
            "topMatchHost mismatch for query {:?}",
            case.query
        );

        let live_queries = vec![
            format!("{} live one", case.query),
            format!("{} live two", case.query),
            format!("{} live three", case.query),
        ];
        let merged = merge_with_live_search(
            &local,
            &live_queries,
            &case.query,
            &state,
            MAXIMUM_RESULT_LIMIT,
        );
        assert_eq!(
            merged, case.merged,
            "merged mismatch for query {:?}",
            case.query
        );
    }

    // 2. searchPrivacyProbes (9 cases)
    for probe in &fixture.search_privacy_probes {
        let service = SearchSuggestionService::new(RecordingFetcher::new());
        let results = service.get_search_suggestions(&probe.query, None);
        assert_eq!(
            results.len(),
            probe.returned_count,
            "returnedCount mismatch for privacy probe {:?}",
            probe.query
        );
        // Verify via try_get_cached_suggestions & mock behavior
        let mock = Arc::new(MockFetcher::new(|_| {
            Ok(SuggestFetchResponse::ok(
                br#"["q",["q one","q two"]]"#.to_vec(),
            ))
        }));
        struct ArcFetcher(Arc<MockFetcher>);
        impl SuggestFetcher for ArcFetcher {
            fn fetch(&self, url: &str) -> Result<SuggestFetchResponse, SuggestFetchError> {
                self.0.fetch(url)
            }
        }
        let service2 = SearchSuggestionService::new(ArcFetcher(Arc::clone(&mock)));
        let res2 = service2.get_search_suggestions(&probe.query, None);
        assert_eq!(
            mock.call_count() > 0,
            probe.sent_network_request,
            "sentNetworkRequest mismatch for privacy probe {:?}",
            probe.query
        );
        assert_eq!(res2.len(), probe.returned_count);
    }

    // 3. commandRankings (4 cases)
    let command_candidates = vec![
        CommandCandidate {
            title: "New Tab".to_owned(),
            detail: "Open a new tab".to_owned(),
            source: CommandSource::BrowserCommand,
            url: None,
            shortcut: "Ctrl+T".to_owned(),
            mru_rank: i32::MAX,
            source_index: 0,
        },
        CommandCandidate {
            title: "New Private Window".to_owned(),
            detail: "Open InPrivate window".to_owned(),
            source: CommandSource::BrowserCommand,
            url: None,
            shortcut: "Ctrl+Shift+N".to_owned(),
            mru_rank: i32::MAX,
            source_index: 1,
        },
        CommandCandidate {
            title: "GitHub".to_owned(),
            detail: "Open Tab".to_owned(),
            source: CommandSource::OpenTab,
            url: Some("https://github.com/".to_owned()),
            shortcut: String::new(),
            mru_rank: 1,
            source_index: 0,
        },
        CommandCandidate {
            title: "GitLab".to_owned(),
            detail: "Open Tab".to_owned(),
            source: CommandSource::OpenTab,
            url: Some("https://gitlab.com/".to_owned()),
            shortcut: String::new(),
            mru_rank: 0,
            source_index: 1,
        },
        CommandCandidate {
            title: "Git Cheat Sheet".to_owned(),
            detail: "Bookmark".to_owned(),
            source: CommandSource::Favorite,
            url: Some("https://git-scm.com/docs".to_owned()),
            shortcut: String::new(),
            mru_rank: i32::MAX,
            source_index: 0,
        },
        CommandCandidate {
            title: "History: Git".to_owned(),
            detail: "History".to_owned(),
            source: CommandSource::History,
            url: Some("https://git-scm.com/".to_owned()),
            shortcut: String::new(),
            mru_rank: i32::MAX,
            source_index: 0,
        },
    ];

    for case in &fixture.command_rankings {
        let actual = CommandRankingEngine::rank(
            &command_candidates,
            Some(&case.query),
            CommandRankingEngine::MAXIMUM_ROWS,
        );
        assert_eq!(
            actual.len(),
            case.ranked.len(),
            "ranked count mismatch for query {:?}",
            case.query
        );
        for (i, (got, expected)) in actual.iter().zip(case.ranked.iter()).enumerate() {
            assert_eq!(
                got.candidate.title, expected.title,
                "title mismatch at {i} for query {:?}",
                case.query
            );
            assert_eq!(
                got.candidate.source, expected.source,
                "source mismatch at {i} for query {:?}",
                case.query
            );
            assert_eq!(
                got.candidate.url, expected.url,
                "url mismatch at {i} for query {:?}",
                case.query
            );
            assert_eq!(
                got.match_class, expected.match_class,
                "matchClass mismatch at {i} for query {:?}",
                case.query
            );
            assert_eq!(
                got.quality, expected.quality,
                "quality mismatch at {i} for query {:?}",
                case.query
            );
        }
    }
}

#[test]
fn search_service_cache_ttl_and_eviction() {
    let clock = FakeClock::new();
    let fetcher = Arc::new(MockFetcher::new(|_| {
        Ok(SuggestFetchResponse::ok(
            br#"["alp",["alp\npha",123,{"x":1},null,"alphabet","alphabet"]]"#.to_vec(),
        ))
    }));
    struct SharedFetcher(Arc<MockFetcher>);
    impl SuggestFetcher for SharedFetcher {
        fn fetch(&self, url: &str) -> Result<SuggestFetchResponse, SuggestFetchError> {
            self.0.fetch(url)
        }
    }

    let service =
        SearchSuggestionService::with_clock(SharedFetcher(Arc::clone(&fetcher)), clock.clone());

    let parsed = service.get_search_suggestions("alp", Some("google"));
    assert_eq!(parsed, vec!["alp pha", "alphabet"]);
    assert_eq!(
        fetcher.last_endpoint().as_deref(),
        Some("https://suggestqueries.google.com/complete/search?client=firefox&q=alp")
    );
    assert_eq!(
        service.try_get_cached_suggestions(Some("ALP"), Some("google")),
        Some(vec!["alp pha".to_owned(), "alphabet".to_owned()])
    );

    // Cache hit avoids network fetch
    let calls_before = fetcher.call_count();
    let hit = service.get_search_suggestions("ALP", Some("google"));
    assert_eq!(hit, vec!["alp pha", "alphabet"]);
    assert_eq!(fetcher.call_count(), calls_before);

    // Just before 10m TTL: still cached
    clock.advance(CACHE_DURATION - Duration::from_secs(1));
    assert!(
        service
            .try_get_cached_suggestions(Some("alp"), Some("google"))
            .is_some()
    );

    // At 10m TTL: expired
    clock.advance(Duration::from_secs(1));
    assert!(
        service
            .try_get_cached_suggestions(Some("alp"), Some("google"))
            .is_none()
    );

    let _ = service.get_search_suggestions("alp", Some("google"));
    assert_eq!(fetcher.call_count(), calls_before + 1);

    // Fill cache beyond MAXIMUM_CACHE_ENTRIES (150) and verify oldest-quarter batch eviction
    fetcher.set_responder(|url| {
        let q = url.rsplit("q=").next().unwrap_or("x");
        let payload = format!(r#"["{q}",["{q} one"]]"#);
        Ok(SuggestFetchResponse::ok(payload.into_bytes()))
    });

    for i in 0..MAXIMUM_CACHE_ENTRIES {
        clock.advance(Duration::from_millis(10));
        let q = format!("item{i:03}");
        let res = service.get_search_suggestions(&q, Some("google"));
        assert_eq!(res, vec![format!("item{i:03} one")]);
    }
    // Inserting one more triggers batch eviction of oldest quarter (~38 oldest entries)
    clock.advance(Duration::from_millis(10));
    let res = service.get_search_suggestions("overflow-trigger", Some("google"));
    assert_eq!(res, vec!["overflow-trigger one"]);

    // Oldest entry ("alp" or "item000") must have been evicted, newest survives
    assert!(
        service
            .try_get_cached_suggestions(Some("item000"), Some("google"))
            .is_none()
    );
    assert!(
        service
            .try_get_cached_suggestions(Some("overflow-trigger"), Some("google"))
            .is_some()
    );
}

#[test]
fn search_service_backoff_circuit_breaker_and_overflow() {
    let clock = FakeClock::new();
    let fetcher = Arc::new(MockFetcher::new(|_| {
        Ok(SuggestFetchResponse::with_status(503, Vec::new()))
    }));
    struct SharedFetcher(Arc<MockFetcher>);
    impl SuggestFetcher for SharedFetcher {
        fn fetch(&self, url: &str) -> Result<SuggestFetchResponse, SuggestFetchError> {
            self.0.fetch(url)
        }
    }

    // 1. Exponential backoff ladder: 15s -> 60s -> 180s, reset on success
    let service =
        SearchSuggestionService::with_clock(SharedFetcher(Arc::clone(&fetcher)), clock.clone());
    assert_eq!(BACKOFF_DURATIONS[0], Duration::from_secs(15));
    assert_eq!(BACKOFF_DURATIONS[1], Duration::from_secs(60));
    assert_eq!(BACKOFF_DURATIONS[2], Duration::from_secs(180));

    assert!(
        service
            .get_search_suggestions("fail1", Some("google"))
            .is_empty()
    );
    assert!(service.is_in_backoff());
    assert_eq!(service.consecutive_failures(), 1);
    let calls_after_1 = fetcher.call_count();

    // Blocked during 15s window
    clock.advance(Duration::from_secs(14));
    assert!(
        service
            .get_search_suggestions("blocked1", Some("google"))
            .is_empty()
    );
    assert_eq!(fetcher.call_count(), calls_after_1);

    // 2nd failure (Timeout) arms 60s backoff
    clock.advance(Duration::from_secs(2));
    fetcher.set_responder(|_| Err(SuggestFetchError::Timeout));
    assert!(
        service
            .get_search_suggestions("fail2", Some("google"))
            .is_empty()
    );
    assert_eq!(service.consecutive_failures(), 2);
    let calls_after_2 = fetcher.call_count();

    clock.advance(Duration::from_secs(59));
    assert!(
        service
            .get_search_suggestions("blocked2", Some("google"))
            .is_empty()
    );
    assert_eq!(fetcher.call_count(), calls_after_2);

    // 3rd failure (429) arms 180s backoff
    clock.advance(Duration::from_secs(2));
    fetcher.set_responder(|_| Ok(SuggestFetchResponse::with_status(429, Vec::new())));
    assert!(
        service
            .get_search_suggestions("fail3", Some("google"))
            .is_empty()
    );
    assert_eq!(service.consecutive_failures(), 3);
    let calls_after_3 = fetcher.call_count();

    clock.advance(Duration::from_secs(179));
    assert!(
        service
            .get_search_suggestions("blocked3", Some("google"))
            .is_empty()
    );
    assert_eq!(fetcher.call_count(), calls_after_3);

    // Past 180s: recovery resets backoff
    clock.advance(Duration::from_secs(2));
    fetcher.set_responder(|_| {
        Ok(SuggestFetchResponse::ok(
            br#"["rec",["recovered"]]"#.to_vec(),
        ))
    });
    assert_eq!(
        service.get_search_suggestions("rec", Some("google")),
        vec!["recovered"]
    );
    assert!(!service.is_in_backoff());
    assert_eq!(service.consecutive_failures(), 0);

    // 2. Caller cancellation and invalid JSON do NOT arm backoff
    fetcher.set_responder(|_| Err(SuggestFetchError::Canceled));
    assert!(
        service
            .get_search_suggestions("canc", Some("google"))
            .is_empty()
    );
    assert!(!service.is_in_backoff());

    fetcher.set_responder(|_| Ok(SuggestFetchResponse::ok(b"{not valid json".to_vec())));
    assert!(
        service
            .get_search_suggestions("badjson", Some("google"))
            .is_empty()
    );
    assert!(!service.is_in_backoff());

    // 3. 64 KiB Content-Length and streaming overflow protection
    fetcher.set_responder(|_| {
        Ok(SuggestFetchResponse {
            status_code: 200,
            content_length: Some((MAXIMUM_RESPONSE_BYTES + 16) as u64),
            body: SuggestBody::Bytes(vec![b'x'; MAXIMUM_RESPONSE_BYTES + 16]),
        })
    });
    assert!(
        service
            .get_search_suggestions("huge-len", Some("google"))
            .is_empty()
    );
    assert!(service.is_in_backoff());

    clock.advance(Duration::from_secs(16));
    fetcher.set_responder(|_| {
        Ok(SuggestFetchResponse::from_reader(
            200,
            None,
            ChunkedReader {
                remaining: MAXIMUM_RESPONSE_BYTES + 1024,
                chunk_size: 4096,
            },
        ))
    });
    assert!(
        service
            .get_search_suggestions("huge-stream", Some("google"))
            .is_empty()
    );
    assert!(service.is_in_backoff());

    // Exact 64 KiB JSON payload succeeds
    clock.advance(Duration::from_secs(61));
    let prefix = br#"["exact",["exact hit","#;
    let padding_len = MAXIMUM_RESPONSE_BYTES - prefix.len() - 4; // `""]]` = 4 bytes
    let mut exact_payload = Vec::with_capacity(MAXIMUM_RESPONSE_BYTES);
    exact_payload.extend_from_slice(prefix);
    exact_payload.push(b'"');
    exact_payload.extend(std::iter::repeat_n(b'a', padding_len));
    exact_payload.extend_from_slice(br#""]]"#);
    assert_eq!(exact_payload.len(), MAXIMUM_RESPONSE_BYTES);

    fetcher.set_responder(move |_| {
        Ok(SuggestFetchResponse::from_reader(
            200,
            None,
            io::Cursor::new(exact_payload.clone()),
        ))
    });
    let exact_res = service.get_search_suggestions("exact", Some("google"));
    assert_eq!(exact_res.len(), 2);
    assert_eq!(exact_res[0], "exact hit");
}

#[test]
fn search_service_inflight_deduplication_and_json_parser() {
    let barrier = Arc::new(Barrier::new(2));
    let fetch_started = Arc::new(Barrier::new(2));

    struct DedupeFetcher {
        calls: AtomicUsize,
        release: Arc<Barrier>,
    }
    impl SuggestFetcher for DedupeFetcher {
        fn fetch(&self, _endpoint_url: &str) -> Result<SuggestFetchResponse, SuggestFetchError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.release.wait();
            Ok(SuggestFetchResponse::ok(
                br#"["tea",["tea time"]]"#.to_vec(),
            ))
        }
    }

    let fetcher = Arc::new(DedupeFetcher {
        calls: AtomicUsize::new(0),
        release: Arc::clone(&barrier),
    });
    struct ArcDedupe(Arc<DedupeFetcher>);
    impl SuggestFetcher for ArcDedupe {
        fn fetch(&self, url: &str) -> Result<SuggestFetchResponse, SuggestFetchError> {
            self.0.fetch(url)
        }
    }

    let service = Arc::new(SearchSuggestionService::new(ArcDedupe(Arc::clone(
        &fetcher,
    ))));
    let s1 = Arc::clone(&service);
    let s2 = Arc::clone(&service);
    let b1 = Arc::clone(&fetch_started);
    let b2 = Arc::clone(&fetch_started);

    let h1 = thread::spawn(move || {
        b1.wait();
        s1.get_search_suggestions("tea", Some("google"))
    });
    let h2 = thread::spawn(move || {
        b2.wait();
        // Slight pause so one thread enters leader path while the other joins in-flight,
        // or vice-versa; wait on barrier inside fetch releases once leader calls fetch.
        s2.get_search_suggestions("tea", Some("google"))
    });
    // Wait until leader finishes or releases barrier; actually barrier(2) with 1 leader + test thread:
    // Wait: if both threads call concurrently, only 1 enters fetch()! So barrier(2) must be
    // satisfied by the 1 leader thread + main test thread!
    barrier.wait();

    let r1 = h1.join().expect("thread 1");
    let r2 = h2.join().expect("thread 2");
    assert_eq!(r1, vec!["tea time"]);
    assert_eq!(r2, vec!["tea time"]);
    assert_eq!(fetcher.calls.load(Ordering::SeqCst), 1);

    // JSON parser caps at 6 and deduplicates case-insensitively
    let parsed =
        parse_suggestions(br#"["q",["One","one","Two","Three","Four","Five","Six","Seven"]]"#)
            .expect("valid json");
    assert_eq!(parsed, vec!["One", "Two", "Three", "Four", "Five", "Six"]);
    assert_eq!(
        build_endpoint_url(None, "pink cats & tea"),
        "https://suggestqueries.google.com/complete/search?client=firefox&q=pink%20cats%20%26%20tea"
    );
}

#[test]
fn address_suggestion_engine_contracts_and_index_cache() {
    release_cache();
    let epoch = Timestamp::UNIX_EPOCH;

    // 1. Learned usage recency tie-breaker + exact priority
    let learned_state = BrowserState {
        bookmarks: vec![
            BookmarkEntry::new("learn", "https://exact-learning.example/"),
            BookmarkEntry::new("Learning old", "https://old-learning.example/"),
            BookmarkEntry::new("Learning recent", "https://recent-learning.example/"),
        ],
        suggestion_usage: vec![
            AddressSuggestionUsage::new(
                "https://old-learning.example/",
                2,
                epoch + jiff::SignedDuration::from_hours(24),
            ),
            AddressSuggestionUsage::new(
                "https://recent-learning.example/",
                2,
                epoch + jiff::SignedDuration::from_hours(48),
            ),
        ],
        ..BrowserState::default()
    };
    let learned = get_suggestions(Some("learn"), &learned_state, None, DEFAULT_RESULT_LIMIT);
    assert_eq!(learned.len(), 4);
    assert_eq!(
        learned[0].navigation_target,
        "https://exact-learning.example/"
    );
    assert_eq!(
        learned[1].navigation_target,
        "https://recent-learning.example/"
    );
    assert_eq!(
        learned[2].navigation_target,
        "https://old-learning.example/"
    );
    assert!(learned[3].is_search());

    // 2. Duplicate URLs collapse to strongest match & legacy DDG + unsafe URLs are excluded
    let dup_state = BrowserState {
        bookmarks: vec![BookmarkEntry::new(
            "A needle archive",
            "https://EXAMPLE.com/Path",
        )],
        history: vec![
            HistoryEntry::new("needle", "https://example.COM/Path", epoch),
            HistoryEntry::new(
                "needle at DuckDuckGo",
                "https://duckduckgo.com/?q=needle&ia=web",
                epoch,
            ),
            HistoryEntry::new("needle script", "javascript:alert(1)", epoch),
        ],
        ..BrowserState::default()
    };
    let dup_res = get_suggestions(Some("needle"), &dup_state, None, DEFAULT_RESULT_LIMIT);
    assert_eq!(dup_res.len(), 2);
    assert_eq!(dup_res[0].source, AddressSuggestionSource::History);
    assert_eq!(dup_res[0].match_kind, AddressSuggestionMatch::Exact);
    assert!(dup_res[1].is_search());

    // 3. Index cache notices mutations + explicit state_revision API
    let mut mutable_state = BrowserState {
        history: vec![
            HistoryEntry::new("Cache alpha", "https://alpha-cache.example/", epoch),
            HistoryEntry::new("Cache beta", "https://beta-cache.example/", epoch),
        ],
        ..BrowserState::default()
    };
    let mut index = SuggestionIndexCache::build_with_revision(&mutable_state, 1);
    assert!(!index.refresh_with_revision(&mutable_state, 1));
    assert_eq!(
        get_suggestions(Some("cache"), &mutable_state, None, DEFAULT_RESULT_LIMIT)[0]
            .navigation_target,
        "https://alpha-cache.example/"
    );

    mutable_state.history.insert(
        0,
        HistoryEntry::new("cache", "https://exact-cache.example/", epoch),
    );
    assert!(index.refresh(&mutable_state));
    assert_eq!(
        get_suggestions(Some("cache"), &mutable_state, None, DEFAULT_RESULT_LIMIT)[0]
            .navigation_target,
        "https://exact-cache.example/"
    );

    mutable_state
        .dismissed_suggestion_urls
        .push("https://exact-cache.example/".to_owned());
    let after_dismissal =
        get_suggestions(Some("cache"), &mutable_state, None, DEFAULT_RESULT_LIMIT);
    assert!(
        after_dismissal
            .iter()
            .all(|s| s.navigation_target != "https://exact-cache.example/")
    );

    // 4. Search history extraction (Google / Bing / DuckDuckGo /html)
    let search_history_state = BrowserState {
        bookmarks: vec![BookmarkEntry::new("YouTube", "https://www.youtube.com/")],
        history: vec![
            HistoryEntry::new(
                "yt to mp3 320kbps - Google Search",
                "https://www.google.com/search?q=yt%20to%20mp3%20320kbps",
                epoch,
            ),
            HistoryEntry::new(
                "rust bing - Bing",
                "https://www.bing.com/search?q=rust+bing",
                epoch,
            ),
            HistoryEntry::new(
                "rust ddg - DuckDuckGo",
                "https://duckduckgo.com/html?q=rust+ddg",
                epoch,
            ),
        ],
        ..BrowserState::default()
    };
    let y_res = get_suggestions(Some("y"), &search_history_state, None, DEFAULT_RESULT_LIMIT);
    assert_eq!(y_res[0].title, "YouTube");
    assert!(y_res[0].is_top_match);
    assert_eq!(y_res[1].title, "yt to mp3 320kbps");
    assert!(y_res[1].is_search_history);
    assert_eq!(y_res[1].detail, "Google search");

    let r_res = get_suggestions(
        Some("rust"),
        &search_history_state,
        None,
        DEFAULT_RESULT_LIMIT,
    );
    assert_eq!(r_res.iter().filter(|s| s.is_search_history).count(), 2);

    // 5. Blank input, zero limit, one-row cap, and merge preserving up to 3 strong local matches
    assert!(
        get_suggestions(
            Some("   "),
            &search_history_state,
            None,
            DEFAULT_RESULT_LIMIT
        )
        .is_empty()
    );
    assert!(get_suggestions(Some("y"), &search_history_state, None, 0).is_empty());
    let one_row = get_suggestions(Some("y"), &search_history_state, None, 1);
    assert_eq!(one_row.len(), 1);
    assert!(one_row[0].is_search());

    let many_bookmarks = BrowserState {
        bookmarks: (0..6)
            .map(|i| BookmarkEntry::new(format!("Pink {i}"), format!("https://pink{i}.example/")))
            .collect(),
        ..BrowserState::default()
    };
    let local_many = get_suggestions(Some("pink"), &many_bookmarks, None, MAXIMUM_RESULT_LIMIT);
    let merged_many = merge_with_live_search(
        &local_many,
        &[
            "pink live 1".to_owned(),
            "pink live 2".to_owned(),
            "pink live 3".to_owned(),
        ],
        "pink",
        &many_bookmarks,
        6,
    );
    assert_eq!(merged_many.len(), 6);
    assert_eq!(
        merged_many
            .iter()
            .take(3)
            .filter(|s| s.source == AddressSuggestionSource::Bookmark)
            .count(),
        3
    );
    assert_eq!(merged_many[3].title, "pink live 1");
    assert_eq!(merged_many[4].title, "pink live 2");
    assert!(merged_many[5].is_search());
}

#[test]
fn command_ranking_7_level_tie_breakers_and_safety() {
    let candidates = vec![
        CommandCandidate {
            title: "Unsafe".to_owned(),
            detail: "javascript:alert(1)".to_owned(),
            source: CommandSource::History,
            url: Some("javascript:alert(1)".to_owned()),
            shortcut: String::new(),
            mru_rank: i32::MAX,
            source_index: 0,
        },
        CommandCandidate {
            title: "Zulu".to_owned(),
            detail: "https://z.example/".to_owned(),
            source: CommandSource::History,
            url: Some("https://z.example/".to_owned()),
            shortcut: String::new(),
            mru_rank: i32::MAX,
            source_index: 0,
        },
        CommandCandidate {
            title: "Alpha".to_owned(),
            detail: "https://b.example/".to_owned(),
            source: CommandSource::History,
            url: Some("https://b.example/".to_owned()),
            shortcut: String::new(),
            mru_rank: i32::MAX,
            source_index: 0,
        },
        CommandCandidate {
            title: "Alpha".to_owned(),
            detail: "https://a.example/".to_owned(),
            source: CommandSource::History,
            url: Some("https://a.example/".to_owned()),
            shortcut: String::new(),
            mru_rank: i32::MAX,
            source_index: 0,
        },
        CommandCandidate {
            title: "Early index".to_owned(),
            detail: "https://early.example/".to_owned(),
            source: CommandSource::Favorite,
            url: Some("https://early.example/".to_owned()),
            shortcut: String::new(),
            mru_rank: i32::MAX,
            source_index: 1,
        },
        CommandCandidate {
            title: "Later index".to_owned(),
            detail: "https://later.example/".to_owned(),
            source: CommandSource::Favorite,
            url: Some("https://later.example/".to_owned()),
            shortcut: String::new(),
            mru_rank: i32::MAX,
            source_index: 2,
        },
    ];

    let ranked = CommandRankingEngine::rank(&candidates, Some(""), 10);
    assert!(ranked.iter().all(|r| r.candidate.title != "Unsafe"));
    // Favorites come before History; within Favorites source_index 1 before 2;
    // within History same source_index=0 -> Title Alpha before Zulu, then URL a before b.
    assert_eq!(ranked[0].candidate.title, "Early index");
    assert_eq!(ranked[1].candidate.title, "Later index");
    assert_eq!(
        ranked[2].candidate.url.as_deref(),
        Some("https://a.example/")
    );
    assert_eq!(
        ranked[3].candidate.url.as_deref(),
        Some("https://b.example/")
    );
    assert_eq!(ranked[4].candidate.title, "Zulu");
}
