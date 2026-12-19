#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! MishaWeb "Phoenix" native Windows desktop browser binary.
//!
//! Wires `mimalloc` global allocator, single-instance Mutex + Named Pipe handoff,
//! `--restart-after-pid` / `--restart-wait-start-ticks`, emergency panic flush,
//! GPUI 0.3.0 frameless window shell, and `--self-test-phase3` Gate 3 verifier.

mod browser_window;
mod phase4_selftest;
mod popup_host;
mod window_win32;
mod winhttp;

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui::{
    AppContext, Bounds, TitlebarOptions, WindowBounds, WindowDecorations, WindowKind,
    WindowOptions, point, px, size,
};
use misha_platform_win::{
    ProbeLaunchMode, RotatingLog, SingleInstanceMutex, SingleInstancePipeServer,
    current_user_single_instance_identity, install_emergency_panic_hook, parse_probe_launch_args,
    parse_startup_arguments, resolve_startup_address, try_send_navigation_to_pipe,
    wait_for_restart_predecessor,
};
use misha_state::{BrowserState, BrowserStateStore, SavedWindowPresentation};
use misha_ui_chrome::register_chrome_keybindings;
use misha_webview::PhysicalRect;

use crate::browser_window::{
    BrowserLaunchConfig, BrowserWindow, IpcWakeSlot, register_browser_keybindings,
};
use crate::window_win32::{clamp_placement_to_nearest_monitor, monitor_scale_factor_for_rect};

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

const SELF_TEST_PHASE3_ARG: &str = "--self-test-phase3";
const SELF_TEST_PHASE4_ARG: &str = "--self-test-phase4";

/// Attaches to the parent console only when running interactive CLI self-tests
/// without an already-redirected stdout pipe, so double-clicking `MishaWeb.exe`
/// from Explorer never spawns a console window.
fn attach_parent_console_if_needed() {
    use windows::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows::Win32::System::Console::{
        ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_OUTPUT_HANDLE,
    };

    // SAFETY: Standard Win32 console handle inspection and optional parent console attachment.
    unsafe {
        let needs_attach = match GetStdHandle(STD_OUTPUT_HANDLE) {
            Ok(handle) => handle.is_invalid() || handle == INVALID_HANDLE_VALUE || handle.0.is_null(),
            Err(_) => true,
        };
        if needs_attach {
            let _ = AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

fn default_app_folder() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("MishaWeb")
}

fn spawn_phase3_loopback_server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0")
        .expect("failed to bind loopback HTTP server for self-test");
    let addr = listener.local_addr().expect("local_addr");
    let base_url = format!("http://127.0.0.1:{}", addr.port());

    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut stream = stream;
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let mut buf = [0u8; 2048];
            let n = stream.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let path = req
                .lines()
                .next()
                .and_then(|line| line.split_whitespace().nth(1))
                .unwrap_or("/");

            let (content_type, body) = if path.contains("adsbygoogle") || path.contains("/ads/") {
                ("application/javascript", "window.__ad_loaded = true;")
            } else {
                (
                    "text/html; charset=utf-8",
                    r#"<!doctype html>
<html>
<head>
  <title>MishaWeb Gate 3 Article</title>
  <style>html, body { margin: 0; padding: 24px; background: #00FF66; color: #111; font-family: sans-serif; }</style>
</head>
<body>
  <article>
    <h1>MishaWeb Phoenix Phase 3 Verification</h1>
    <p>This loopback article verifies live WebView2 rendering, built-in adblocking, and F9 Reader Mode execution inside the GPUI 0.3.0 browser shell.</p>
    <p>Paragraph two provides enough readable body text for the Reader Mode article extractor to activate cleanly without relying on external network hosts.</p>
    <p>Paragraph three confirms deterministic offline verification across 100%, 125%, and 150% Windows display scaling.</p>
  </article>
  <script src="https://pagead2.googlesyndication.com/pagead/js/adsbygoogle.js"></script>
</body>
</html>"#,
                )
            };

            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();
        }
    });

    base_url
}

fn main() {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    let is_self_test_p3 = raw_args
        .iter()
        .any(|a| a.eq_ignore_ascii_case(SELF_TEST_PHASE3_ARG));
    let is_self_test_p4 = raw_args
        .iter()
        .any(|a| a.eq_ignore_ascii_case(SELF_TEST_PHASE4_ARG));
    let is_self_test = is_self_test_p3 || is_self_test_p4;
    if is_self_test {
        attach_parent_console_if_needed();
    }

    let startup = parse_startup_arguments(&raw_args);
    let probe = parse_probe_launch_args(&raw_args).ok();

    // Wait for predecessor process if launched via restart handoff.
    if let Some(prev_pid) = startup.restart_after_process_id {
        let _ = wait_for_restart_predecessor(
            prev_pid,
            Duration::from_secs(10),
            startup.restart_after_start_time_utc_ticks,
            None,
        );
    }

    let app_folder = if is_self_test {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        std::env::temp_dir().join(format!("mishaweb-phase3-selftest-{stamp}"))
    } else {
        default_app_folder()
    };

    let crash_log_path = app_folder.join("Logs").join("crash.log");
    let diagnostics_log = Arc::new(RotatingLog::new(
        app_folder.join("Logs").join("diagnostics.log"),
    ));
    type PanicFlushCallback = Box<dyn Fn() + Send + Sync>;
    let panic_flush_slot: Arc<Mutex<Option<PanicFlushCallback>>> = Arc::new(Mutex::new(None));
    let panic_flush_cb = Arc::clone(&panic_flush_slot);
    install_emergency_panic_hook(crash_log_path, move || {
        if let Ok(guard) = panic_flush_cb.try_lock()
            && let Some(flush) = guard.as_ref()
        {
            flush();
        }
    });

    let probe_startup_url = probe.as_ref().and_then(|p| match &p.mode {
        ProbeLaunchMode::PrivateProbe { startup_url }
        | ProbeLaunchMode::NormalProfile { startup_url } => startup_url.clone(),
        ProbeLaunchMode::PrivateChurnProbe(cfg) => Some(cfg.startup_url.clone()),
        ProbeLaunchMode::Normal => None,
    });
    let initial_url = probe_startup_url
        .or_else(|| resolve_startup_address(&startup.navigation_arguments));
    let is_probe_mode = probe
        .as_ref()
        .is_some_and(|p| !matches!(p.mode, ProbeLaunchMode::Normal));
    let has_private_flag = raw_args
        .iter()
        .any(|a| a.eq_ignore_ascii_case("--incognito") || a.eq_ignore_ascii_case("--private"));
    let is_private = has_private_flag
        || probe.as_ref().is_some_and(|p| {
            matches!(
                p.mode,
                ProbeLaunchMode::PrivateProbe { .. } | ProbeLaunchMode::PrivateChurnProbe(_)
            )
        });
    let user_data_folder = probe
        .and_then(|p| p.user_data_dir)
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("WEBVIEW2_USER_DATA_FOLDER")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        })
        .unwrap_or_else(|| app_folder.join("WebView2"));

    let pending_ipc_navigations: Arc<Mutex<VecDeque<Option<String>>>> =
        Arc::new(Mutex::new(VecDeque::new()));
    let ipc_wake_slot: IpcWakeSlot = Arc::new(Mutex::new(None));

    // Single-instance mutex & Named Pipe handoff (bypassed during isolated self-test or probes).
    let _single_instance_guard = if !is_self_test && !is_probe_mode {
        if let Ok(identity) = current_user_single_instance_identity() {
            match SingleInstanceMutex::acquire(&identity) {
                Ok(guard) if guard.is_first_instance() => {
                    let ipc_queue = Arc::clone(&pending_ipc_navigations);
                    let wake_slot = Arc::clone(&ipc_wake_slot);
                    let pipe = SingleInstancePipeServer::start(&identity.pipe_name, move |req| {
                        let pushed = if let Ok(mut q) = ipc_queue.lock() {
                            if q.len() < 32 {
                                q.push_back(req.map(str::to_owned));
                            }
                            true
                        } else {
                            false
                        };
                        if pushed
                            && let Ok(guard) = wake_slot.lock()
                            && let Some(wake) = guard.as_ref()
                        {
                            wake();
                        }
                        pushed
                    });
                    Some((guard, pipe))
                }
                Ok(_) => {
                    let _ = try_send_navigation_to_pipe(
                        &identity.pipe_name,
                        initial_url.as_deref(),
                        Duration::from_secs(2),
                    );
                    return;
                }
                Err(_) => None,
            }
        } else {
            None
        }
    } else {
        None
    };

    let self_test_url = if is_self_test_p3 {
        Some(spawn_phase3_loopback_server())
    } else {
        None
    };
    let self_test_phase4_url = if is_self_test_p4 {
        Some(spawn_phase3_loopback_server())
    } else {
        None
    };

    let (preloaded_store, preloaded_state, initial_placement) =
        if !is_private && !is_self_test && !is_probe_mode {
            if let Ok(mut store) = BrowserStateStore::new(&app_folder) {
                let state = store.load();
                let placement = state
                    .window_placement
                    .clone()
                    .filter(|p| p.width > 0 && p.height > 0)
                    .map(|saved| clamp_placement_to_nearest_monitor(&saved));
                let shared_store = Arc::new(Mutex::new(store));
                (Some(shared_store), Some(state), placement)
            } else {
                (None, None, None)
            }
        } else {
            (None, None, None)
        };
    let preloaded_state_slot: Arc<Mutex<Option<BrowserState>>> =
        Arc::new(Mutex::new(preloaded_state));
    if !is_private && !is_self_test && !is_probe_mode {
        let diag = Arc::clone(&diagnostics_log);
        let shared_store_for_panic = preloaded_store.clone();
        if let Ok(mut guard) = panic_flush_slot.lock() {
            *guard = Some(Box::new(move || {
                if let Some(ref shared_store) = shared_store_for_panic
                    && let Ok(store) = shared_store.try_lock()
                {
                    let _ = store.flush();
                }
                let _ = diag.write_entry("panic", "emergency panic hook invoked");
            }));
        }
    }

    let initial_window_bounds = if let Some(ref clamped) = initial_placement {
        let phys =
            PhysicalRect::from_origin_size(clamped.x, clamped.y, clamped.width, clamped.height);
        let scale = monitor_scale_factor_for_rect(phys);
        let logical_bounds = Bounds::new(
            point(px(clamped.x as f32 / scale), px(clamped.y as f32 / scale)),
            size(
                px(clamped.width as f32 / scale),
                px(clamped.height as f32 / scale),
            ),
        );
        match clamped.presentation {
            SavedWindowPresentation::Normal => WindowBounds::Windowed(logical_bounds),
            SavedWindowPresentation::Maximized => WindowBounds::Maximized(logical_bounds),
            SavedWindowPresentation::FullScreen => WindowBounds::Fullscreen(logical_bounds),
        }
    } else {
        WindowBounds::Windowed(Bounds::new(
            point(px(80.0), px(60.0)),
            size(px(1280.0), px(820.0)),
        ))
    };

    let launch_config = BrowserLaunchConfig {
        app_folder,
        user_data_folder,
        initial_url,
        initial_placement,
        is_private,
        self_test_url,
        self_test_phase4_url,
        pending_ipc_navigations,
        ipc_wake_slot,
        diagnostics_log,
        preloaded_store,
        preloaded_state: preloaded_state_slot,
    };

    gpui_platform::application().run(move |cx| {
        register_chrome_keybindings(cx);
        register_browser_keybindings(cx);

        let options = WindowOptions {
            window_bounds: Some(initial_window_bounds),
            titlebar: Some(TitlebarOptions {
                title: Some("MishaWeb".into()),
                appears_transparent: true,
                ..Default::default()
            }),
            window_decorations: Some(WindowDecorations::Client),
            focus: true,
            show: true,
            kind: WindowKind::Normal,
            is_movable: true,
            is_resizable: true,
            is_minimizable: true,
            ..Default::default()
        };

        cx.open_window(options, move |window, cx| {
            cx.new(|cx| BrowserWindow::new(launch_config, window, cx))
        })
        .detach();
    });
}
