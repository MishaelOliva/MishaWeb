use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use misha_platform_win::{
    BrowserRestartGuard, BrowserRestartRequestResult, BrowserRestartWindowState,
    CLIENT_HANDOFF_TIMEOUT, FILETIME_TO_DOTNET_TICKS_OFFSET, MAXIMUM_IPC_REQUEST_BYTES,
    MAXIMUM_LOG_BYTES, PRIVATE_ONLY_UI_HANDOFF_TIMEOUT, ProbeLaunchMode, RotatingLog,
    STARTUP_QUEUE_CAPACITY, SingleInstanceMutex, SingleInstancePipeServer, StartupHandoffRouter,
    SystemMemorySnapshot, build_restart_successor_args, create_single_instance_identity,
    current_process_start_time_utc_ticks, current_user_single_instance_identity,
    extract_web_view_user_data_folder, filetime_to_dotnet_utc_ticks, install_emergency_panic_hook,
    parse_probe_launch_args, parse_startup_arguments, resolve_startup_address,
    resolve_startup_address_from_args, trim_current_process_working_set, trim_process_working_set,
    try_send_navigation_to_pipe, try_set_process_efficiency_mode, user_idle_duration,
    wait_for_restart_predecessor,
};

static TEST_COUNTER: AtomicUsize = AtomicUsize::new(0);
static PANIC_HOOK_TEST_LOCK: Mutex<()> = Mutex::new(());

fn unique_suffix() -> String {
    let seq = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!("{}-{seq}-{nanos}", std::process::id())
}

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Self {
        let path = std::env::temp_dir().join(format!("{prefix}-{}", unique_suffix()));
        fs::create_dir_all(&path).expect("create temp test dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[test]
fn single_instance_identity_matches_sha256_contract_and_queries_current_user() {
    assert!(create_single_instance_identity("").is_err());
    assert!(create_single_instance_identity("   ").is_err());

    let sid = "S-1-5-21-3623811015-3361044348-30300820-1013";
    let id1 = create_single_instance_identity(sid).expect("valid SID");
    let id2 = create_single_instance_identity(sid).expect("deterministic");
    assert_eq!(id1, id2);
    assert!(
        id1.mutex_name
            .starts_with(r"Global\MishaWeb-BrowserInstance-")
    );
    assert!(id1.pipe_name.starts_with("MishaWeb-BrowserInstancePipe-"));
    let mutex_hex = id1
        .mutex_name
        .strip_prefix(r"Global\MishaWeb-BrowserInstance-")
        .unwrap();
    let pipe_hex = id1
        .pipe_name
        .strip_prefix("MishaWeb-BrowserInstancePipe-")
        .unwrap();
    assert_eq!(mutex_hex.len(), 32);
    assert_eq!(mutex_hex, pipe_hex);
    assert!(
        mutex_hex
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    );

    let current = current_user_single_instance_identity().expect("Win32 TokenUser SID lookup");
    assert!(
        current
            .mutex_name
            .starts_with(r"Global\MishaWeb-BrowserInstance-")
    );
    assert!(
        current
            .pipe_name
            .starts_with("MishaWeb-BrowserInstancePipe-")
    );
}

#[test]
fn single_instance_mutex_contention_and_release() {
    assert_eq!(MAXIMUM_IPC_REQUEST_BYTES, 16 * 1024);
    assert_eq!(STARTUP_QUEUE_CAPACITY, 16);
    assert_eq!(
        PRIVATE_ONLY_UI_HANDOFF_TIMEOUT,
        Duration::from_millis(1_250)
    );
    assert_eq!(CLIENT_HANDOFF_TIMEOUT, Duration::from_secs(6));

    let name = format!(r"Local\MishaWeb-TestMutex-{}", unique_suffix());
    let first = SingleInstanceMutex::acquire_named(&name).expect("first mutex acquire");
    assert!(first.is_first_instance());
    assert_eq!(first.effective_mutex_name(), name);

    let second = SingleInstanceMutex::acquire_named(&name).expect("second mutex acquire");
    assert!(!second.is_first_instance());

    drop(second);
    drop(first);

    let reacquired =
        SingleInstanceMutex::acquire_named(&name).expect("reacquire after all handles dropped");
    assert!(reacquired.is_first_instance());
}

#[test]
fn named_pipe_handoff_accepts_valid_and_rejects_invalid_or_oversized_payloads() {
    let pipe_name = format!("MishaWeb-TestPipe-{}", unique_suffix());
    let received: Arc<Mutex<Vec<Option<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let received_clone = Arc::clone(&received);

    let server = SingleInstancePipeServer::start(&pipe_name, move |addr| {
        received_clone.lock().unwrap().push(addr.map(str::to_owned));
        true
    })
    .expect("start pipe server");

    // 1. Valid HTTPS URL accepted (1 ack)
    let ok = try_send_navigation_to_pipe(
        &pipe_name,
        Some("https://example.com/path?q=1"),
        Duration::from_secs(3),
    )
    .expect("send valid URL");
    assert!(ok);

    // 2. Empty / None request (open new window) accepted (1 ack)
    let ok_empty =
        try_send_navigation_to_pipe(&pipe_name, None, Duration::from_secs(3)).expect("send empty");
    assert!(ok_empty);

    // 3. Unsafe scheme rejected by misha_policy::resolve_address (0 ack, callback NOT called)
    let rejected = try_send_navigation_to_pipe(
        &pipe_name,
        Some("javascript:alert(1)"),
        Duration::from_secs(3),
    )
    .expect("send invalid scheme");
    assert!(!rejected);

    // 4. Client-side > 16 KiB payload rejected before connecting
    let oversized = format!(
        "https://example.com/{}",
        "a".repeat(MAXIMUM_IPC_REQUEST_BYTES)
    );
    assert!(oversized.len() > MAXIMUM_IPC_REQUEST_BYTES);
    let ok_oversized =
        try_send_navigation_to_pipe(&pipe_name, Some(&oversized), Duration::from_secs(3))
            .expect("client rejects oversized");
    assert!(!ok_oversized);

    // 5. Raw wire test: server rejects oversized frame (16385), negative length (-1), and invalid UTF-8
    let raw_pipe_path = format!(r"\\.\pipe\{pipe_name}");
    for frame in [
        {
            let mut f = ((MAXIMUM_IPC_REQUEST_BYTES as i32) + 1)
                .to_le_bytes()
                .to_vec();
            f.extend_from_slice(b"abc");
            f
        },
        (-1i32).to_le_bytes().to_vec(),
        {
            let mut f = 3i32.to_le_bytes().to_vec();
            f.extend_from_slice(&[0xFF, 0xFE, 0xFD]);
            f
        },
    ] {
        let mut client = loop {
            match OpenOptions::new()
                .read(true)
                .write(true)
                .open(&raw_pipe_path)
            {
                Ok(f) => break f,
                Err(_) => thread::sleep(Duration::from_millis(25)),
            }
        };
        client.write_all(&frame).expect("write raw frame");
        client.flush().expect("flush raw frame");
        let mut ack = [9u8; 1];
        client.read_exact(&mut ack).expect("read 1-byte ack");
        assert_eq!(ack[0], 0, "server must reply 0 for rejected wire frame");
    }

    let captured = received.lock().unwrap().clone();
    assert_eq!(
        captured,
        vec![Some("https://example.com/path?q=1".to_owned()), None]
    );

    drop(server);

    // 6. Client times out cleanly when no server is listening
    let missing = try_send_navigation_to_pipe(
        &format!("MishaWeb-MissingPipe-{}", unique_suffix()),
        Some("https://example.com"),
        Duration::from_millis(250),
    )
    .expect("timeout returns Ok(false)");
    assert!(!missing);
}

#[test]
fn startup_handoff_router_bounds_deduplicates_and_drains_fifo() {
    assert!(StartupHandoffRouter::new(0).is_err());

    let router = StartupHandoffRouter::new(STARTUP_QUEUE_CAPACITY).unwrap();
    assert_eq!(router.pending_count(), 0);

    // Empty and whitespace normalize to "" and deduplicate.
    assert!(router.try_accept(None));
    assert!(router.try_accept(Some("   ")));
    assert_eq!(router.pending_count(), 1);

    // Fill remaining 15 slots with distinct URLs, verifying duplicate does not consume capacity.
    for i in 1..STARTUP_QUEUE_CAPACITY {
        let url = format!("https://example.com/{i}");
        assert!(router.try_accept(Some(&url)));
        assert!(router.try_accept(Some(&url)));
    }
    assert_eq!(router.pending_count(), STARTUP_QUEUE_CAPACITY);

    // 17th unique item is rejected when full.
    assert!(!router.try_accept(Some("https://example.com/overflow")));
    assert_eq!(router.pending_count(), STARTUP_QUEUE_CAPACITY);

    // Attach drains in FIFO order.
    let delivered: Arc<Mutex<Vec<Option<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let delivered_clone = Arc::clone(&delivered);
    assert!(router.attach(move |addr| {
        delivered_clone
            .lock()
            .unwrap()
            .push(addr.map(str::to_owned));
        true
    }));
    assert_eq!(router.pending_count(), 0);

    // Second attach fails.
    assert!(!router.attach(|_| true));

    // Direct delivery after attach.
    assert!(router.try_accept(Some("https://example.com/live")));

    let items = delivered.lock().unwrap();
    assert_eq!(items.len(), STARTUP_QUEUE_CAPACITY + 1);
    assert_eq!(items[0], None);
    assert_eq!(items[1], Some("https://example.com/1".to_owned()));
    assert_eq!(
        items[STARTUP_QUEUE_CAPACITY - 1],
        Some(format!(
            "https://example.com/{}",
            STARTUP_QUEUE_CAPACITY - 1
        ))
    );
    assert_eq!(
        items[STARTUP_QUEUE_CAPACITY],
        Some("https://example.com/live".to_owned())
    );
}

#[test]
fn cli_restart_arguments_and_startup_address_resolution_match_program_cs() {
    // Valid paired switches
    let self_pid = std::process::id().to_string();
    let parsed = parse_startup_arguments(&[
        "--restart-after-pid",
        "123456",
        "--restart-wait-start-ticks",
        "638000000000000000",
        "https://example.com",
    ]);
    assert_eq!(parsed.restart_after_process_id, Some(123_456));
    assert_eq!(
        parsed.restart_after_start_time_utc_ticks,
        Some(638_000_000_000_000_000)
    );
    assert_eq!(parsed.navigation_arguments, vec!["https://example.com"]);

    // Malformed paired values and self-PID must still be consumed so they never become URLs/searches.
    let malformed = parse_startup_arguments(&[
        "--restart-after-pid",
        "not-a-pid",
        "--restart-wait-start-ticks",
        "-5",
        "--restart-after-pid",
        &self_pid,
    ]);
    assert_eq!(malformed.restart_after_process_id, None);
    assert_eq!(malformed.restart_after_start_time_utc_ticks, None);
    assert!(malformed.navigation_arguments.is_empty());

    // Trailing flag without value
    let trailing = parse_startup_arguments(&["--restart-after-pid"]);
    assert_eq!(trailing.restart_after_process_id, None);
    assert!(trailing.navigation_arguments.is_empty());

    // resolve_startup_address contracts
    assert_eq!(resolve_startup_address::<&str>(&[]), None);
    assert_eq!(resolve_startup_address(&["--flag"]), None);
    assert_eq!(resolve_startup_address(&["/switch"]), None);
    assert_eq!(resolve_startup_address(&["javascript:alert(1)"]), None);
    assert_eq!(
        resolve_startup_address(&["\"https://example.com/a\""]),
        Some("https://example.com/a".to_owned())
    );
    assert_eq!(
        resolve_startup_address(&["--ignored", "rust", "lang"]),
        Some("rust lang".to_owned())
    );
    assert_eq!(
        resolve_startup_address_from_args(&["--restart-after-pid", "99999", "https://openai.com"]),
        Some("https://openai.com".to_owned())
    );
}

#[test]
fn cli_probe_launch_contract_and_user_data_dir_parsing() {
    let private_probe = parse_probe_launch_args(&[
        "--private-probe",
        "https://example.com",
        "--multi-view",
        "3",
        r#"--user-data-dir="C:\Temp\Misha Profile""#,
    ])
    .expect("valid --private-probe");
    assert_eq!(
        private_probe.mode,
        ProbeLaunchMode::PrivateProbe {
            startup_url: Some("https://example.com".to_owned())
        }
    );
    assert_eq!(private_probe.multi_view, Some(3));
    assert_eq!(
        private_probe.user_data_dir.as_deref(),
        Some(r"C:\Temp\Misha Profile")
    );

    let churn_url = "http://127.0.0.1:45678/probe?token=12345678-1234-4234-8234-1234567890ab";
    let churn = parse_probe_launch_args(&[
        "--private-churn-probe",
        churn_url,
        "12",
        "2",
        "500",
        "--multi-view",
        "4",
    ])
    .expect("valid --private-churn-probe");
    match churn.mode {
        ProbeLaunchMode::PrivateChurnProbe(cfg) => {
            assert_eq!(cfg.startup_url, churn_url);
            assert_eq!(cfg.cycles, 12);
            assert_eq!(cfg.batch_size, 2);
            assert_eq!(cfg.dwell_ms, 500);
        }
        other => panic!("unexpected mode: {other:?}"),
    }
    assert_eq!(churn.multi_view, Some(4));

    let normal_profile = parse_probe_launch_args(&[
        "--normal-profile",
        "https://example.com",
        "--user-data-dir=C:\\Profile",
    ])
    .expect("valid --normal-profile");
    assert_eq!(
        normal_profile.mode,
        ProbeLaunchMode::NormalProfile {
            startup_url: Some("https://example.com".to_owned())
        }
    );
    assert_eq!(normal_profile.user_data_dir.as_deref(), Some(r"C:\Profile"));

    // Invalid bounds & URLs rejected
    assert!(
        parse_probe_launch_args(&["--private-churn-probe", churn_url, "2", "1", "250"]).is_err()
    );
    assert!(
        parse_probe_launch_args(&["--private-churn-probe", churn_url, "33", "1", "250"]).is_err()
    );
    assert!(
        parse_probe_launch_args(&["--private-churn-probe", churn_url, "3", "0", "250"]).is_err()
    );
    assert!(
        parse_probe_launch_args(&["--private-churn-probe", churn_url, "3", "5", "250"]).is_err()
    );
    assert!(
        parse_probe_launch_args(&["--private-churn-probe", churn_url, "3", "1", "249"]).is_err()
    );
    assert!(
        parse_probe_launch_args(&["--private-churn-probe", churn_url, "3", "1", "5001"]).is_err()
    );
    assert!(parse_probe_launch_args(&["--multi-view", "1"]).is_err());
    assert!(parse_probe_launch_args(&["--multi-view", "5"]).is_err());
    assert!(
        parse_probe_launch_args(&[
            "--normal-profile",
            "--private-churn-probe",
            churn_url,
            "3",
            "1",
            "250"
        ])
        .is_err()
    );

    for bad_url in [
        "https://127.0.0.1/probe?token=12345678-1234-4234-8234-1234567890ab",
        "http://localhost/probe?token=12345678-1234-4234-8234-1234567890ab",
        "http://user:pass@127.0.0.1/probe?token=12345678-1234-4234-8234-1234567890ab",
        "http://127.0.0.1/other?token=12345678-1234-4234-8234-1234567890ab",
        "http://127.0.0.1/probe?token=not-a-uuid",
    ] {
        assert!(
            parse_probe_launch_args(&["--private-churn-probe", bad_url, "3", "1", "250"]).is_err(),
            "expected bad URL rejection for {bad_url}"
        );
    }

    // extract_web_view_user_data_folder command line tests (ProbeLaunchContract.mjs parity)
    assert_eq!(
        extract_web_view_user_data_folder(
            r#"msedgewebview2.exe "--user-data-dir=C:\My Data\UDF" --foo"#
        )
        .as_deref(),
        Some(r"C:\My Data\UDF")
    );
    assert_eq!(
        extract_web_view_user_data_folder(
            r#"msedgewebview2.exe --user-data-dir="C:\My Data\UDF2""#
        )
        .as_deref(),
        Some(r"C:\My Data\UDF2")
    );
    assert_eq!(
        extract_web_view_user_data_folder(r"msedgewebview2.exe --user-data-dir=C:\UDF3 --bar")
            .as_deref(),
        Some(r"C:\UDF3")
    );
}

#[test]
fn restart_predecessor_wait_and_guard_aggregation() {
    assert_eq!(FILETIME_TO_DOTNET_TICKS_OFFSET, 504_911_232_000_000_000);
    assert_eq!(
        filetime_to_dotnet_utc_ticks(0, 0),
        FILETIME_TO_DOTNET_TICKS_OFFSET
    );
    let self_ticks = current_process_start_time_utc_ticks().expect("current process start ticks");
    assert!(self_ticks > FILETIME_TO_DOTNET_TICKS_OFFSET);

    let args = build_restart_successor_args(4242, Some(self_ticks));
    assert_eq!(
        args,
        vec![
            "--restart-after-pid",
            "4242",
            "--restart-wait-start-ticks",
            &self_ticks.to_string()
        ]
    );

    // Invalid / self PID
    assert!(!wait_for_restart_predecessor(
        0,
        Duration::from_millis(50),
        None,
        None
    ));
    assert!(!wait_for_restart_predecessor(
        std::process::id(),
        Duration::from_millis(50),
        None,
        None
    ));

    // Spawn a short-lived child process and wait for its clean exit
    let mut child = Command::new("cmd")
        .args(["/C", "ping -n 2 127.0.0.1 >nul"])
        .spawn()
        .expect("spawn child");
    let pid = child.id();

    // Wrong exe path triggers PID-reuse fast return true
    assert!(wait_for_restart_predecessor(
        pid,
        Duration::from_millis(10),
        None,
        Some(Path::new(r"C:\nonexistent\MishaWeb.exe"))
    ));

    // Wrong start ticks triggers PID-reuse fast return true
    assert!(wait_for_restart_predecessor(
        pid,
        Duration::from_millis(10),
        Some(FILETIME_TO_DOTNET_TICKS_OFFSET + 10_000_000),
        None
    ));

    // Matching exe path times out when timeout is tiny
    let cmd_path = std::env::var_os("ComSpec")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows\System32\cmd.exe"));
    assert!(!wait_for_restart_predecessor(
        pid,
        Duration::from_millis(20),
        None,
        Some(&cmd_path)
    ));

    // Sufficient timeout observes child exit
    assert!(wait_for_restart_predecessor(
        pid,
        Duration::from_secs(5),
        None,
        Some(&cmd_path)
    ));
    let _ = child.wait();

    // Guard aggregation
    let guard = BrowserRestartGuard::aggregate(&[
        BrowserRestartWindowState {
            is_private: false,
            active_download_count: 1,
            active_media_capture_count: 0,
            active_extension_mutation_count: 0,
            non_restorable_tab_count: 0,
        },
        BrowserRestartWindowState {
            is_private: true,
            active_download_count: 0,
            active_media_capture_count: 2,
            active_extension_mutation_count: 1,
            non_restorable_tab_count: 3,
        },
    ]);
    assert_eq!(guard.window_count, 2);
    assert_eq!(guard.private_window_count, 1);
    assert_eq!(guard.active_download_count, 1);
    assert_eq!(guard.active_media_capture_count, 2);
    assert_eq!(guard.active_extension_mutation_count, 1);
    assert_eq!(guard.non_restorable_tab_count, 3);
    assert!(guard.has_active_work());
    assert!(guard.has_active_extension_mutations());
    assert!(guard.requires_confirmation());

    let single_clean = BrowserRestartGuard::aggregate(&[BrowserRestartWindowState::default()]);
    assert!(!single_clean.requires_confirmation());
    assert_ne!(
        BrowserRestartRequestResult::Started,
        BrowserRestartRequestResult::Canceled
    );
}

#[test]
fn resources_memory_working_set_eco_qos_and_idle_duration() {
    let mem = SystemMemorySnapshot::capture();
    assert!(mem.is_valid);
    assert!(mem.total_physical_bytes > 0);
    assert!(mem.available_physical_bytes <= mem.total_physical_bytes);
    assert!(mem.logical_processor_count >= 1);

    let tiny = SystemMemorySnapshot {
        total_physical_bytes: 4 * 1024 * 1024 * 1024,
        logical_processor_count: 8,
        ..Default::default()
    };
    assert!(tiny.is_tiny_machine());
    assert!(tiny.is_low_spec_machine());

    let dual_core = SystemMemorySnapshot {
        total_physical_bytes: 16 * 1024 * 1024 * 1024,
        logical_processor_count: 2,
        ..Default::default()
    };
    assert!(!dual_core.is_tiny_machine());
    assert!(dual_core.is_low_spec_machine());

    assert!(trim_current_process_working_set());
    assert!(trim_process_working_set(std::process::id()));
    assert!(!trim_process_working_set(0));

    let pid = std::process::id();
    let enabled = try_set_process_efficiency_mode(pid, true);
    let restored = try_set_process_efficiency_mode(pid, false);
    assert!(enabled, "EcoQoS enable should succeed on current process");
    assert!(restored, "EcoQoS restore should succeed on current process");
    assert!(!try_set_process_efficiency_mode(0, true));

    let idle = user_idle_duration();
    assert!(idle.is_some());
}

#[test]
fn rotating_log_256kib_rollover_thread_safety_and_emergency_panic_hook() {
    assert_eq!(MAXIMUM_LOG_BYTES, 256 * 1024);
    let dir = TempDir::new("misha-log-test");

    // 1. Logs\crash.log 256 KiB rollover
    let crash_path = dir.path().join("Logs").join("crash.log");
    let crash_log = RotatingLog::new(&crash_path);
    let chunk = vec![b'A'; 64 * 1024];
    for _ in 0..4 {
        crash_log.append_raw(&chunk).expect("write 64 KiB chunk");
    }
    assert_eq!(fs::metadata(&crash_path).unwrap().len(), MAXIMUM_LOG_BYTES);
    assert!(!crash_log.backup_path().exists());

    // Next write exceeds 256 KiB -> rolls over to crash.log.1
    crash_log.append_raw(b"overflow-entry\n").expect("rollover");
    assert!(crash_log.backup_path().exists());
    assert_eq!(
        fs::metadata(crash_log.backup_path()).unwrap().len(),
        MAXIMUM_LOG_BYTES
    );
    assert_eq!(fs::read_to_string(&crash_path).unwrap(), "overflow-entry\n");

    // 2. Concurrent multi-threaded diagnostics.log writes + rollover
    let diag_path = dir.path().join("diagnostics.log");
    let diag_log = Arc::new(RotatingLog::new(&diag_path));
    let mut handles = Vec::new();
    for t in 0..4 {
        let log = Arc::clone(&diag_log);
        handles.push(thread::spawn(move || {
            let line = "X".repeat(8 * 1024);
            for i in 0..12 {
                log.write_entry(&format!("worker-{t}"), &format!("iter-{i}:{line}"))
                    .expect("concurrent write");
            }
        }));
    }
    for h in handles {
        h.join().unwrap();
    }
    assert!(diag_log.backup_path().exists());
    assert!(fs::metadata(&diag_path).unwrap().len() <= MAXIMUM_LOG_BYTES);

    // 3. Emergency panic hook logs to Logs\crash.log and runs flush_fn inside catch_unwind
    let _hook_guard = PANIC_HOOK_TEST_LOCK.lock().unwrap();
    let saved_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));

    let hook_log_path = dir.path().join("Logs").join("panic_crash.log");
    let flush_called = Arc::new(AtomicBool::new(false));
    let flush_called_clone = Arc::clone(&flush_called);

    install_emergency_panic_hook(&hook_log_path, move || {
        flush_called_clone.store(true, Ordering::SeqCst);
        // Intentionally panic inside flush_fn to verify catch_unwind containment!
        panic!("simulated flush panic");
    });

    let result = std::panic::catch_unwind(|| {
        panic!("simulated browser crash");
    });
    assert!(result.is_err());
    assert!(flush_called.load(Ordering::SeqCst));

    let log_contents = fs::read_to_string(&hook_log_path).expect("crash log written by hook");
    assert!(log_contents.contains("simulated browser crash"));

    // Restore original panic hook cleanly.
    let _ = std::panic::take_hook();
    std::panic::set_hook(saved_hook);
}
