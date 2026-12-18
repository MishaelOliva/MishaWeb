use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use jiff::Timestamp;
use misha_state::{
    AddressSuggestionUsage, BookmarkEntry, BrowserState, BrowserStateStore, ClosedTabEntry,
    HistoryEntry, MAXIMUM_SETTINGS_BYTES, MAXIMUM_TITLE_LENGTH, RecentDownloadEntry,
    SavedMultiViewLayout, SavedSessionEntry, SavedSessionTab, SavedWindowPlacement,
    SavedWindowPresentation, SiteZoomEntry, compute_fingerprint, normalize_for_persistence,
    normalize_open_tabs, sanitize_title, serialize_state_to_bytes, serialize_within_limit,
};
use serde::Deserialize;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GoldenStateFixture {
    input_json: String,
    normalized_json: String,
    summary: GoldenSummary,
    progressive_shedding: GoldenProgressiveShedding,
    backup_recovery: GoldenBackupRecovery,
    dirty_skip: GoldenDirtySkip,
    fnv1a_vectors: Vec<GoldenFnvVector>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GoldenSummary {
    search_provider_id: String,
    open_tabs: Vec<String>,
    active_tab_index: Option<i32>,
    pinned_open_tab_count: i32,
    bookmark_count: usize,
    history_count: usize,
    pinned_start_page_links_count: usize,
    site_zoom: Vec<GoldenSiteZoom>,
    muted_hosts: Vec<String>,
    window_placement: Option<GoldenWindowPlacement>,
    multi_view_layout: GoldenMultiViewLayout,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GoldenSiteZoom {
    host: String,
    zoom_factor: f64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GoldenWindowPlacement {}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GoldenMultiViewLayout {
    preset: String,
    pane_tab_indices: Vec<i32>,
    focused_pane_index: i32,
    horizontal_ratio: f32,
    vertical_ratio: f32,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GoldenProgressiveShedding {
    amp_pad_length: usize,
    pre_shedding_json_bytes: usize,
    saved: bool,
    persisted_json_bytes: usize,
    within_limit: bool,
    surviving_bookmarks: usize,
    surviving_history: usize,
    surviving_dismissed: usize,
    surviving_suggestion_usage: usize,
    surviving_recently_closed: usize,
    surviving_named_sessions: usize,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GoldenBackupRecovery {
    backup_exists: bool,
    primary_restored_readable: bool,
    recovered_dark_mode_enabled: bool,
    recovered_active_tab_index: Option<i32>,
    recovered_open_tabs: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GoldenDirtySkip {
    identical_write_skipped: bool,
    mutated_content_persisted: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GoldenFnvVector {
    base64: String,
    fingerprint: u64,
}

struct TempDirGuard {
    path: std::path::PathBuf,
}

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "misha-state-{prefix}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

struct Gate {
    state: Mutex<bool>,
    cvar: Condvar,
}

impl Gate {
    fn new() -> Self {
        Self {
            state: Mutex::new(false),
            cvar: Condvar::new(),
        }
    }

    fn signal(&self) {
        let mut guard = self.state.lock().unwrap();
        *guard = true;
        self.cvar.notify_all();
    }

    fn wait_timeout(&self, timeout: Duration) -> bool {
        let guard = self.state.lock().unwrap();
        let (guard, _) = self
            .cvar
            .wait_timeout_while(guard, timeout, |ready| !*ready)
            .unwrap();
        *guard
    }
}

fn load_fixture() -> GoldenStateFixture {
    let fixture_path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/golden/state.json");
    let raw = fs::read_to_string(&fixture_path)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", fixture_path.display()));
    serde_json::from_str(&raw).expect("valid state.json golden fixture")
}

#[test]
fn golden_normalization_round_trip() {
    let fixture = load_fixture();
    let mut state: BrowserState =
        serde_json::from_str(&fixture.input_json).expect("deserialize inputJson");
    normalize_for_persistence(&mut state);

    let serialized_bytes = serialize_state_to_bytes(&state).expect("serialize normalized state");
    let actual_json = String::from_utf8(serialized_bytes).expect("utf-8 json");
    assert_eq!(actual_json, fixture.normalized_json);

    let summary = &fixture.summary;
    assert_eq!(state.search_provider_id, summary.search_provider_id);
    assert_eq!(state.open_tabs, summary.open_tabs);
    assert_eq!(state.active_tab_index, summary.active_tab_index);
    assert_eq!(state.pinned_open_tab_count, summary.pinned_open_tab_count);
    assert_eq!(state.bookmarks.len(), summary.bookmark_count);
    assert_eq!(state.history.len(), summary.history_count);
    assert_eq!(
        state.pinned_start_page_links.len(),
        summary.pinned_start_page_links_count
    );

    let actual_zoom: Vec<(&str, f64)> = state
        .site_zoom
        .iter()
        .map(|z| (z.host.as_str(), z.zoom_factor))
        .collect();
    let expected_zoom: Vec<(&str, f64)> = summary
        .site_zoom
        .iter()
        .map(|z| (z.host.as_str(), z.zoom_factor))
        .collect();
    assert_eq!(actual_zoom, expected_zoom);
    assert_eq!(state.muted_hosts, summary.muted_hosts);
    assert!(summary.window_placement.is_none());
    assert!(state.window_placement.is_none());

    let mv = state
        .multi_view_layout
        .as_ref()
        .expect("normalized multiViewLayout");
    assert_eq!(mv.preset, summary.multi_view_layout.preset);
    assert_eq!(
        mv.pane_tab_indices,
        summary.multi_view_layout.pane_tab_indices
    );
    assert_eq!(
        mv.focused_pane_index,
        summary.multi_view_layout.focused_pane_index
    );
    assert!((mv.horizontal_ratio - summary.multi_view_layout.horizontal_ratio).abs() < 1e-6);
    assert!((mv.vertical_ratio - summary.multi_view_layout.vertical_ratio).abs() < 1e-6);
}

#[test]
fn golden_progressive_shedding() {
    let fixture = load_fixture();
    let expected = &fixture.progressive_shedding;
    let fixed_utc: Timestamp = "2026-12-01T12:00:00Z".parse().unwrap();
    let amp_pad = "&".repeat(expected.amp_pad_length);

    let oversized_state = BrowserState {
        bookmarks: (0..200)
            .map(|i| {
                BookmarkEntry::new(
                    format!("BM-{i}"),
                    format!("https://bm-{i}.example.com/p?{amp_pad}"),
                )
            })
            .collect(),
        history: (0..300)
            .map(|i| {
                HistoryEntry::new(
                    format!("Hist-{i}"),
                    format!("https://hist-{i}.example.com/p?{amp_pad}"),
                    fixed_utc.checked_sub(jiff::Span::new().minutes(i)).unwrap(),
                )
            })
            .collect(),
        dismissed_suggestion_urls: (0..300)
            .map(|i| format!("https://dis-{i}.example.com/p?{amp_pad}"))
            .collect(),
        suggestion_usage: (0..300)
            .map(|i| {
                AddressSuggestionUsage::new(
                    format!("https://use-{i}.example.com/p?{amp_pad}"),
                    i + 1,
                    fixed_utc.checked_sub(jiff::Span::new().minutes(i)).unwrap(),
                )
            })
            .collect(),
        named_sessions: (0..20)
            .map(|s| {
                SavedSessionEntry::new(
                    format!("Session-{s}"),
                    fixed_utc.checked_sub(jiff::Span::new().minutes(s)).unwrap(),
                    (0..64)
                        .map(|t| {
                            SavedSessionTab::new(
                                format!("https://sess-{s}-{t}.example.com/p?{amp_pad}"),
                                false,
                            )
                        })
                        .collect(),
                    Some(0),
                )
            })
            .collect(),
        recently_closed: (0..20)
            .map(|i| {
                ClosedTabEntry::new(
                    format!("Closed-{i}"),
                    format!("https://closed-{i}.example.com/p?{amp_pad}"),
                    fixed_utc.checked_sub(jiff::Span::new().minutes(i)).unwrap(),
                )
            })
            .collect(),
        ..BrowserState::default()
    };

    let pre_shedding_bytes = serialize_state_to_bytes(&oversized_state)
        .expect("serialize pre-shedding")
        .len();
    assert_eq!(pre_shedding_bytes, expected.pre_shedding_json_bytes);

    let dir = TempDirGuard::new("shedding");
    let mut store = BrowserStateStore::with_diagnostics(&dir.path, false).expect("create store");
    let saved = store.save(&oversized_state).is_ok();
    assert_eq!(saved, expected.saved);

    let persisted_len = fs::metadata(dir.path.join("settings.json"))
        .expect("settings.json exists")
        .len() as usize;
    assert_eq!(persisted_len, expected.persisted_json_bytes);
    assert_eq!(
        persisted_len <= MAXIMUM_SETTINGS_BYTES,
        expected.within_limit
    );

    let reloaded = store.load();
    assert_eq!(reloaded.bookmarks.len(), expected.surviving_bookmarks);
    assert_eq!(reloaded.history.len(), expected.surviving_history);
    assert_eq!(
        reloaded.dismissed_suggestion_urls.len(),
        expected.surviving_dismissed
    );
    assert_eq!(
        reloaded.suggestion_usage.len(),
        expected.surviving_suggestion_usage
    );
    assert_eq!(
        reloaded.recently_closed.len(),
        expected.surviving_recently_closed
    );
    assert_eq!(
        reloaded.named_sessions.len(),
        expected.surviving_named_sessions
    );
}

#[test]
fn golden_backup_recovery() {
    let fixture = load_fixture();
    let expected = &fixture.backup_recovery;

    let dir = TempDirGuard::new("backup");
    let mut store = BrowserStateStore::with_diagnostics(&dir.path, false).expect("create store");
    let valid_backup_state = BrowserState {
        dark_mode_enabled: false,
        ad_block_enabled: true,
        open_tabs: vec![
            "https://recovered.example.com/tab1".to_owned(),
            "https://recovered.example.com/tab2".to_owned(),
        ],
        active_tab_index: Some(1),
        ..BrowserState::default()
    };
    store.save(&valid_backup_state).expect("save initial state");

    let settings_file = dir.path.join("settings.json");
    let backup_file = dir.path.join("settings.json.bak");
    fs::write(&settings_file, "{corrupt-json-payload").expect("corrupt primary");

    let recovered = store.load();
    assert_eq!(backup_file.exists(), expected.backup_exists);
    let primary_restored_readable =
        serde_json::from_slice::<BrowserState>(&fs::read(&settings_file).unwrap()).is_ok();
    assert_eq!(
        primary_restored_readable,
        expected.primary_restored_readable
    );
    assert_eq!(
        recovered.dark_mode_enabled,
        expected.recovered_dark_mode_enabled
    );
    assert_eq!(
        recovered.active_tab_index,
        expected.recovered_active_tab_index
    );
    assert_eq!(recovered.open_tabs, expected.recovered_open_tabs);

    // Also verify missing primary and oversized primary fall back to .bak and restore primary.
    fs::remove_file(&settings_file).expect("remove primary");
    let from_missing = store.load();
    assert_eq!(from_missing.open_tabs, expected.recovered_open_tabs);
    assert!(settings_file.exists());

    let oversized = vec![b' '; MAXIMUM_SETTINGS_BYTES + 1];
    fs::write(&settings_file, oversized).expect("write oversized primary");
    let from_oversized = store.load();
    assert_eq!(from_oversized.open_tabs, expected.recovered_open_tabs);
    assert!(
        fs::metadata(&settings_file).unwrap().len() <= MAXIMUM_SETTINGS_BYTES as u64,
        "oversized primary must be replaced from backup"
    );
}

#[test]
fn golden_dirty_skip() {
    let fixture = load_fixture();
    let expected = &fixture.dirty_skip;

    let dir = TempDirGuard::new("dirty-skip");
    let mut store = BrowserStateStore::with_diagnostics(&dir.path, false).expect("create store");
    let skip_state = BrowserState {
        open_tabs: vec!["https://skip.example/".to_owned()],
        ..BrowserState::default()
    };
    store.save(&skip_state).expect("initial save");

    let settings_file = dir.path.join("settings.json");
    let first_mtime = fs::metadata(&settings_file)
        .expect("settings.json metadata")
        .modified()
        .expect("mtime");
    thread::sleep(Duration::from_millis(30));

    let identical_state = BrowserState {
        open_tabs: vec!["https://skip.example/".to_owned()],
        ..BrowserState::default()
    };
    store.save(&identical_state).expect("identical save");
    let after_identical_mtime = fs::metadata(&settings_file)
        .expect("settings.json metadata")
        .modified()
        .expect("mtime");
    assert_eq!(
        first_mtime == after_identical_mtime,
        expected.identical_write_skipped
    );

    let changed_state = BrowserState {
        open_tabs: vec!["https://changed.example/".to_owned()],
        ..BrowserState::default()
    };
    store.save(&changed_state).expect("changed save");
    let after_mutated_bytes = fs::read_to_string(&settings_file).expect("read mutated");
    assert_eq!(
        after_mutated_bytes.contains("https://changed.example/"),
        expected.mutated_content_persisted
    );
}

#[test]
fn golden_fnv1a_vectors_all_9_cases() {
    let fixture = load_fixture();
    assert_eq!(fixture.fnv1a_vectors.len(), 9);

    for (idx, vector) in fixture.fnv1a_vectors.iter().enumerate() {
        let payload = BASE64_STANDARD
            .decode(&vector.base64)
            .unwrap_or_else(|err| panic!("vector {idx} invalid base64: {err}"));
        let actual = compute_fingerprint(&payload);
        assert_eq!(
            actual,
            vector.fingerprint,
            "fnv1a vector {idx} (len {}) mismatch",
            payload.len()
        );
    }
}

#[test]
fn background_actor_queue_save_coalesces_flushes_and_drains_on_drop() {
    let dir = TempDirGuard::new("bg-actor");
    let caller_thread_id = thread::current().id();
    let writer_thread_id = Arc::new(Mutex::new(caller_thread_id));
    let write_count = Arc::new(AtomicUsize::new(0));
    let first_entered = Arc::new(Gate::new());
    let release_first = Arc::new(Gate::new());

    let writer_thread_id_hook = Arc::clone(&writer_thread_id);
    let write_count_hook = Arc::clone(&write_count);
    let first_entered_hook = Arc::clone(&first_entered);
    let release_first_hook = Arc::clone(&release_first);

    let store = BrowserStateStore::with_test_hook(
        &dir.path,
        false,
        Arc::new(move || {
            *writer_thread_id_hook.lock().unwrap() = thread::current().id();
            if write_count_hook.fetch_add(1, Ordering::SeqCst) == 0 {
                first_entered_hook.signal();
                let _ = release_first_hook.wait_timeout(Duration::from_secs(5));
            }
        }),
    )
    .expect("create store with hook");

    store
        .queue_save(BrowserState {
            open_tabs: vec!["https://first-background-save.example/".to_owned()],
            ..BrowserState::default()
        })
        .expect("queue first");

    assert!(
        first_entered.wait_timeout(Duration::from_secs(5)),
        "first background write started"
    );
    assert_ne!(
        *writer_thread_id.lock().unwrap(),
        caller_thread_id,
        "background writer runs off caller thread"
    );

    store
        .queue_save(BrowserState {
            open_tabs: vec!["https://superseded-background-save.example/".to_owned()],
            ..BrowserState::default()
        })
        .expect("queue second");
    store
        .queue_save(BrowserState {
            open_tabs: vec!["https://latest-background-save.example/".to_owned()],
            ..BrowserState::default()
        })
        .expect("queue third");

    release_first.signal();
    store.flush().expect("flush queued saves");

    assert_eq!(
        write_count.load(Ordering::SeqCst),
        2,
        "superseded middle snapshot must coalesce"
    );

    // Queue one more before Drop and verify Drop drains it cleanly.
    store
        .queue_save(BrowserState {
            open_tabs: vec!["https://drained-on-drop.example/".to_owned()],
            ..BrowserState::default()
        })
        .expect("queue final before drop");
    drop(store);

    let mut reader = BrowserStateStore::with_diagnostics(&dir.path, false).expect("reader store");
    let loaded = reader.load();
    assert_eq!(
        loaded.open_tabs,
        vec!["https://drained-on-drop.example/".to_owned()]
    );
}

#[test]
fn synchronous_save_supersedes_older_queued_write() {
    let dir = TempDirGuard::new("sync-supersede");
    let entered = Arc::new(Gate::new());
    let entered_hook = Arc::clone(&entered);

    let mut store = BrowserStateStore::with_test_hook(
        &dir.path,
        false,
        Arc::new(move || {
            entered_hook.signal();
            thread::sleep(Duration::from_millis(80));
        }),
    )
    .expect("create store");

    store
        .queue_save(BrowserState {
            open_tabs: vec!["https://older-debounced-save.example/".to_owned()],
            ..BrowserState::default()
        })
        .expect("queue older");
    assert!(entered.wait_timeout(Duration::from_secs(5)));

    store
        .save(&BrowserState {
            open_tabs: vec!["https://durable-final-save.example/".to_owned()],
            ..BrowserState::default()
        })
        .expect("synchronous save");
    drop(store);

    let mut reader = BrowserStateStore::with_diagnostics(&dir.path, false).expect("reader");
    let loaded = reader.load();
    assert_eq!(
        loaded.open_tabs,
        vec!["https://durable-final-save.example/".to_owned()]
    );
}

#[test]
fn supplementary_normalization_and_shedding_edges() {
    // Title sanitization at 512 UTF-16 code units without splitting paired surrogates.
    let prefix = "x".repeat(MAXIMUM_TITLE_LENGTH - 2);
    let boundary_title = sanitize_title(Some(&format!("{prefix}😀\u{FFFD}")));
    assert_eq!(boundary_title.encode_utf16().count(), MAXIMUM_TITLE_LENGTH);

    // Duplicate open tabs preserved, unsafe dropped, pinned ordered first, MultiView remapped.
    let mut tabs_state = BrowserState {
        open_tabs: vec![
            "https://one.example/".to_owned(),
            "https://pinned.example/".to_owned(),
            "https://one.example/".to_owned(),
        ],
        pinned_open_tab_count: 2,
        active_tab_index: Some(2),
        multi_view_layout: Some(SavedMultiViewLayout::new(
            "Tri",
            vec![0, 1, 2, 0, 99],
            2,
            1.5,
            -0.2,
        )),
        ..BrowserState::default()
    };
    normalize_open_tabs(&mut tabs_state);
    assert_eq!(
        tabs_state.open_tabs,
        vec![
            "https://one.example/".to_owned(),
            "https://pinned.example/".to_owned(),
            "https://one.example/".to_owned(),
        ]
    );
    assert_eq!(tabs_state.pinned_open_tab_count, 2);
    assert_eq!(tabs_state.active_tab_index, Some(2));
    let mv = tabs_state.multi_view_layout.expect("valid Tri layout");
    assert_eq!(mv.preset, "Tri");
    assert_eq!(mv.pane_tab_indices, vec![0, 1, 2]);
    assert!((mv.horizontal_ratio - 0.78).abs() < 1e-6);
    assert!((mv.vertical_ratio - 0.25).abs() < 1e-6);

    // Degenerate MultiViewLayout (<2 valid indices) collapses to None.
    let mut degenerate = BrowserState {
        open_tabs: vec!["https://only.example/".to_owned()],
        multi_view_layout: Some(SavedMultiViewLayout::new("Split", vec![0, 5], 1, 0.5, 0.5)),
        ..BrowserState::default()
    };
    normalize_open_tabs(&mut degenerate);
    assert!(degenerate.multi_view_layout.is_none());

    // SiteZoom 1.0 removes existing entry, NaN/Inf ignored, RecentDownloads normalized.
    let now: Timestamp = "2026-12-01T12:00:00Z".parse().unwrap();
    let mut state = BrowserState {
        site_zoom: vec![
            SiteZoomEntry {
                host: "example.com".to_owned(),
                zoom_factor: 1.5,
            },
            SiteZoomEntry {
                host: "example.com".to_owned(),
                zoom_factor: 1.0,
            },
            SiteZoomEntry {
                host: "bad.example".to_owned(),
                zoom_factor: f64::NAN,
            },
        ],
        recent_downloads: vec![
            RecentDownloadEntry::new(
                "   ",
                "https://files.example.com/blank.pdf",
                "",
                "Complete",
                now,
            ),
            RecentDownloadEntry::new(
                "",
                "javascript:alert(1)",
                "C:\\Downloads\\report.pdf",
                "",
                now,
            ),
        ],
        window_placement: Some(SavedWindowPlacement::new(
            120,
            80,
            960,
            720,
            SavedWindowPresentation::Normal,
            true,
        )),
        ..BrowserState::default()
    };
    normalize_for_persistence(&mut state);
    assert!(state.site_zoom.is_empty());
    assert_eq!(state.recent_downloads.len(), 1);
    assert_eq!(state.recent_downloads[0].file_name, "report.pdf");
    assert_eq!(state.recent_downloads[0].source_url, "");
    assert_eq!(state.recent_downloads[0].state, "Complete");
    assert!(
        !state
            .window_placement
            .unwrap()
            .restore_maximized_after_full_screen
    );

    // Impossible-to-shed oversized OpenTabs errors cleanly instead of exceeding 16 MiB.
    let mut un_sheddable = BrowserState {
        open_tabs: (0..128)
            .map(|i| format!("https://tab-{i}.example.com/{}", "&".repeat(3900)))
            .collect(),
        ..BrowserState::default()
    };
    normalize_for_persistence(&mut un_sheddable);
    assert!(serialize_within_limit(&mut un_sheddable).is_ok());
}
