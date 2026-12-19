//! Automated live WebView2 runtime integration harness mirroring `desktop.tests/Program.cs`.

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use misha_adblock::AdBlockEngine;
use misha_extensions::create_chrome_web_store_install_bridge;
use misha_webview::{
    BoundsUpdate, ChromeStoreInstallChannel, PhysicalRect, WebViewColorScheme, WebViewController,
    WebViewEnvironment, WebViewEvent, WebViewProfileMode,
};
use misha_webview_win::{
    HiddenHostWindow, HostResourceAccessKind, WinWebViewController, WinWebViewEnvironment,
    pump_for, pump_messages_once,
};

static STA_TEST_LOCK: Mutex<()> = Mutex::new(());
static PROBE_SEQ: AtomicU64 = AtomicU64::new(1);

struct TempProbeDir {
    path: PathBuf,
}

impl TempProbeDir {
    fn new(prefix: &str) -> Self {
        let seq = PROBE_SEQ.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!("MishaWeb-Rust-{prefix}-{pid}-{seq}"));
        std::fs::create_dir_all(&path).expect("create temp probe dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempProbeDir {
    fn drop(&mut self) {
        for _ in 0..50 {
            if !self.path.exists() {
                return;
            }
            if std::fs::remove_dir_all(&self.path).is_ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

fn wait_for_script_truthy(
    controller: &mut WinWebViewController,
    script: &str,
    timeout: Duration,
) -> String {
    let deadline = Instant::now() + timeout;
    let mut last = String::new();
    while Instant::now() < deadline {
        pump_messages_once();
        if let Ok(val) = controller.execute_script(script) {
            last = val;
            if last == "true" {
                return last;
            }
        }
        pump_for(Duration::from_millis(50));
    }
    panic!("timed out waiting for script `{script}` to become true; last={last}");
}

fn decode_png_rgba(png_bytes: &[u8]) -> (u32, u32, Vec<u8>) {
    let mut decoder = png::Decoder::new(Cursor::new(png_bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::ALPHA);
    let mut reader = decoder.read_info().expect("read png info");
    let mut buf = vec![0; reader.output_buffer_size().expect("png output buffer size")];
    let info = reader.next_frame(&mut buf).expect("decode png frame");
    buf.truncate(info.buffer_size());
    (info.width, info.height, buf)
}

fn sample_pixel(
    width: u32,
    height: u32,
    rgba: &[u8],
    viewport_w: f64,
    viewport_h: f64,
    css_x: f64,
    css_y: f64,
) -> [u8; 3] {
    let px = ((css_x / viewport_w) * f64::from(width))
        .round()
        .clamp(0.0, f64::from(width.saturating_sub(1))) as u32;
    let py = ((css_y / viewport_h) * f64::from(height))
        .round()
        .clamp(0.0, f64::from(height.saturating_sub(1))) as u32;
    let idx = ((py * width + px) * 4) as usize;
    [rgba[idx], rgba[idx + 1], rgba[idx + 2]]
}

fn relative_luminance(rgb: [u8; 3]) -> f64 {
    let chan = |c: u8| {
        let s = f64::from(c) / 255.0;
        if s <= 0.03928 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * chan(rgb[0]) + 0.7152 * chan(rgb[1]) + 0.0722 * chan(rgb[2])
}

#[test]
fn check_webview_runtime() {
    let _guard = STA_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let probe = TempProbeDir::new("WebView2-Probe");
    let udf = probe.path().join("WebView2");

    let mut env = WinWebViewEnvironment::create_default(&udf).expect("create WebView2 environment");
    assert!(env.config().exclusive_user_data_folder_access);
    assert!(env.config().are_browser_extensions_enabled);
    assert!(env.config().enable_tracking_prevention);

    let version = env
        .browser_version()
        .expect("BrowserVersionString should be present")
        .to_owned();
    assert!(!version.trim().is_empty(), "BrowserVersionString empty");
    println!(
        "check_webview_runtime: ready=true; browserVersion={version}; userDataFolder={}",
        udf.display()
    );

    assert!(
        env.teardown_if_idle(),
        "environment should tear down cleanly when idle"
    );
    drop(env);
}

#[test]
fn check_website_theme_runtime() {
    let _guard = STA_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let probe = TempProbeDir::new("Website-Theme-Probe");
    let udf = probe.path().join("WebView2");
    let host = HiddenHostWindow::new(420, 300).expect("create hidden host window");

    let mut env = WinWebViewEnvironment::create_default(&udf).expect("create WebView2 environment");
    let mut ctrl = env
        .create_win_controller_for_hwnd(host.hwnd(), WebViewProfileMode::Standard)
        .expect("create controller");

    ctrl.set_bounds(PhysicalRect::new(0, 0, 420, 300))
        .expect("set bounds");
    ctrl.set_visible(true).expect("set visible");
    ctrl.set_website_theme(WebViewColorScheme::Dark, true)
        .expect("set dark theme + auto dark override");

    // 1x1 solid orange PNG data URL so we verify media is not inverted
    let fixture_media = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
    let fixture = format!(
        r#"<!doctype html>
<meta charset="utf-8">
<style>
  html,body{{margin:0;width:100%;height:100%;overflow:hidden;background:#fafafa!important;color:#111!important}}
  #opaque{{position:absolute;inset:0;background:#fafafa!important}}
  #media{{position:absolute;left:260px;top:20px;width:80px;height:80px;z-index:2}}
  #frame{{position:absolute;left:20px;top:160px;width:120px;height:100px;border:0;z-index:2}}
  #dynamic{{position:absolute;left:170px;top:160px;width:100px;height:80px;background:#fafafa!important;z-index:2}}
</style>
<div id="opaque"></div>
<img id="media" alt="fixture" src="{fixture_media}">
<iframe id="frame" srcdoc="<style>html,body{{margin:0;width:100%;height:100%;background:#fafafa!important;color:#111!important}}</style><body>frame</body>"></iframe>
<script>
  window.__themeProbeToken = String(performance.timeOrigin) + ':' + Math.random();
  setTimeout(() => {{ const node=document.createElement('div'); node.id='dynamic'; document.body.appendChild(node); }}, 25);
</script>"#
    );

    ctrl.navigate_to_string(&fixture)
        .expect("navigate_to_string");
    wait_for_script_truthy(
        &mut ctrl,
        "Boolean(document.getElementById('dynamic') && document.getElementById('media')?.complete && window.__themeProbeToken)",
        Duration::from_secs(10),
    );
    pump_for(Duration::from_millis(250));

    let token_before = ctrl
        .execute_script("window.__themeProbeToken")
        .expect("read token before");
    let vp_json = ctrl
        .execute_script("[innerWidth,innerHeight]")
        .expect("read viewport");
    let vp: [f64; 2] = serde_json::from_str(&vp_json).expect("parse viewport");
    let dark_media = ctrl
        .execute_script("matchMedia('(prefers-color-scheme: dark)').matches")
        .expect("dark matchMedia")
        == "true";

    let dark_png = ctrl.capture_preview_png().expect("capture dark preview");
    let (dw, dh, drgba) = decode_png_rgba(&dark_png);
    let dark_surface = sample_pixel(dw, dh, &drgba, vp[0], vp[1], 50.0, 50.0);
    let dark_dynamic = sample_pixel(dw, dh, &drgba, vp[0], vp[1], 210.0, 200.0);
    let dark_frame = sample_pixel(dw, dh, &drgba, vp[0], vp[1], 80.0, 210.0);

    ctrl.set_website_theme(WebViewColorScheme::Light, false)
        .expect("reset to light theme");
    pump_for(Duration::from_millis(350));

    let light_media = ctrl
        .execute_script("matchMedia('(prefers-color-scheme: dark)').matches")
        .expect("light matchMedia")
        == "true";
    let token_after = ctrl
        .execute_script("window.__themeProbeToken")
        .expect("read token after");

    let light_png = ctrl.capture_preview_png().expect("capture light preview");
    let (lw, lh, lrgba) = decode_png_rgba(&light_png);
    let light_surface = sample_pixel(lw, lh, &lrgba, vp[0], vp[1], 50.0, 50.0);

    let dark_lum = relative_luminance(dark_surface);
    let dynamic_lum = relative_luminance(dark_dynamic);
    let frame_lum = relative_luminance(dark_frame);
    let light_lum = relative_luminance(light_surface);
    let same_document = token_before.len() > 2 && token_before == token_after;

    println!(
        "check_website_theme_runtime: darkMedia={dark_media}; darkLuminance={dark_lum:.3}; \
         dynamicLuminance={dynamic_lum:.3}; frameLuminance={frame_lum:.3}; \
         lightMedia={light_media}; lightLuminance={light_lum:.3}; sameDocument={same_document}"
    );

    assert!(dark_media, "expected prefers-color-scheme: dark to be true");
    assert!(
        !light_media,
        "expected prefers-color-scheme: dark to be false after reset"
    );
    assert!(
        dark_lum < 0.45,
        "dark surface luminance too high: {dark_lum}"
    );
    assert!(
        dynamic_lum < 0.45,
        "dynamic div luminance too high: {dynamic_lum}"
    );
    assert!(frame_lum < 0.55, "iframe luminance too high: {frame_lum}");
    assert!(
        light_lum > 0.75,
        "light surface luminance too low: {light_lum}"
    );
    assert!(
        light_lum - dark_lum > 0.30,
        "luminance delta too small: light={light_lum}, dark={dark_lum}"
    );
    assert!(
        same_document,
        "expected same document token across theme switch"
    );

    env.notify_controller_closed(&mut ctrl)
        .expect("close controller");
    env.teardown_if_idle();
}

#[test]
fn check_browser_extensions_runtime() {
    let _guard = STA_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let probe = TempProbeDir::new("Extension-Runtime-Probe");
    let udf = probe.path().join("WebView2");
    let ext_dir = probe.path().join("FixtureExtension");
    std::fs::create_dir_all(&ext_dir).expect("create extension dir");

    std::fs::write(
        ext_dir.join("manifest.json"),
        r#"{
  "manifest_version": 3,
  "name": "MishaWeb runtime extension fixture",
  "version": "1.0.0",
  "action": { "default_popup": "popup.html" },
  "content_scripts": [{ "matches": ["https://example.com/*"], "js": ["content.js"] }]
}"#,
    )
    .expect("write manifest");
    std::fs::write(
        ext_dir.join("content.js"),
        "globalThis.__mishaRuntimeExtension = true;",
    )
    .expect("write content.js");
    std::fs::write(
        ext_dir.join("popup.html"),
        "<!doctype html><title>MishaWeb extension fixture</title>",
    )
    .expect("write popup.html");

    let mut env = WinWebViewEnvironment::create_default(&udf).expect("create WebView2 environment");
    let mut normal_ctrl = env
        .create_win_controller(WebViewProfileMode::Standard)
        .expect("create standard controller");

    let installed = normal_ctrl
        .add_browser_extension(ext_dir.to_str().expect("utf8 path"))
        .expect("add browser extension");
    assert_eq!(installed.id.len(), 32, "extension id must be 32 chars");
    assert_eq!(installed.name, "MishaWeb runtime extension fixture");
    assert!(
        installed.is_enabled,
        "newly installed extension should be enabled"
    );

    let ext_id = installed.id.clone();
    normal_ctrl
        .set_browser_extension_enabled(&ext_id, false)
        .expect("disable extension");
    let after_disable = normal_ctrl
        .list_browser_extensions()
        .expect("list extensions after disable");
    assert!(
        after_disable
            .iter()
            .any(|e| e.id == ext_id && !e.is_enabled),
        "extension should be disabled"
    );

    env.notify_controller_closed(&mut normal_ctrl)
        .expect("close first controller");

    // Reopen controller on same UDF to verify disabled state persisted.
    let mut persisted_ctrl = env
        .create_win_controller(WebViewProfileMode::Standard)
        .expect("create persisted controller");
    let persisted_list = persisted_ctrl
        .list_browser_extensions()
        .expect("list persisted extensions");
    assert!(
        persisted_list
            .iter()
            .any(|e| e.id == ext_id && !e.is_enabled),
        "disabled state should persist across controller reopen"
    );

    persisted_ctrl
        .set_browser_extension_enabled(&ext_id, true)
        .expect("re-enable extension");
    let reenabled_list = persisted_ctrl
        .list_browser_extensions()
        .expect("list re-enabled extensions");
    assert!(
        reenabled_list
            .iter()
            .any(|e| e.id == ext_id && e.is_enabled),
        "extension should be re-enabled"
    );

    // Open MishaWebPrivate InPrivate controller and verify isolation.
    let mut private_ctrl = env
        .create_win_controller(WebViewProfileMode::Private)
        .expect("create private controller");
    let private_list = private_ctrl
        .list_browser_extensions()
        .expect("list private extensions");
    let private_isolated = !private_list.iter().any(|e| e.id == ext_id);
    assert!(
        private_isolated,
        "extension must be isolated from MishaWebPrivate"
    );

    persisted_ctrl
        .remove_browser_extension(&ext_id)
        .expect("remove extension");
    let after_remove = persisted_ctrl
        .list_browser_extensions()
        .expect("list extensions after remove");
    let removed = !after_remove.iter().any(|e| e.id == ext_id);
    assert!(removed, "extension should be removed");

    println!(
        "check_browser_extensions_runtime: ready=true; installed=true; disabled=true; \
         enabled=true; persisted=true; privateIsolated={private_isolated}; removed={removed}; \
         extensionId={ext_id}"
    );

    env.notify_controller_closed(&mut private_ctrl)
        .expect("close private controller");
    env.notify_controller_closed(&mut persisted_ctrl)
        .expect("close persisted controller");
    env.teardown_if_idle();
}

#[test]
fn check_chrome_store_bridge_runtime() {
    let _guard = STA_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let probe = TempProbeDir::new("Chrome-Store-Bridge-Probe");
    let udf = probe.path().join("WebView2");
    let fixture_root = probe.path().join("Fixture");
    let category_dir = fixture_root.join("category");
    std::fs::create_dir_all(&category_dir).expect("create category fixture dir");

    let listing_id = "bcjindcccaagfpapjjmafapmmgkkhgoa";
    let channel_token = "misha-chrome-store-bridge-probe";
    let category_url = "https://chromewebstore.google.com/category/extensions.html?hl=en";
    let listing_path = format!("/detail/misha-bridge-fixture/{listing_id}");
    let listing_url = format!("https://chromewebstore.google.com{listing_path}");

    let html = format!(
        r#"<!doctype html>
<meta charset="utf-8">
<title>MishaWeb Chrome Web Store bridge probe</title>
<main id="category">Extension category fixture</main>
<script>
  window.__mishaStoreBridgeProbe = {{ initialUrl: location.href, spaComplete: false }};
  addEventListener('DOMContentLoaded', () => {{
    setTimeout(() => {{
      history.pushState({{ probe: true }}, '', {listing_path_json});
      const marker = document.createElement('section');
      marker.id = 'listing-content';
      marker.textContent = 'Extension listing fixture';
      document.body.appendChild(marker);
      window.__mishaStoreBridgeProbe.spaComplete = true;
    }}, 75);
  }}, {{ once: true }});
</script>"#,
        listing_path_json = serde_json::to_string(&listing_path).expect("json path")
    );
    std::fs::write(category_dir.join("extensions.html"), html).expect("write extensions.html");

    let host = HiddenHostWindow::new(800, 600).expect("create host window");
    let mut env = WinWebViewEnvironment::create_default(&udf).expect("create WebView2 environment");
    let mut ctrl = env
        .create_win_controller_for_hwnd(host.hwnd(), WebViewProfileMode::Standard)
        .expect("create standard controller");

    ctrl.set_bounds(PhysicalRect::new(0, 0, 800, 600))
        .expect("set bounds");
    ctrl.set_visible(true).expect("set visible");
    ctrl.set_web_message_enabled(true)
        .expect("enable web messages");

    let channel = ChromeStoreInstallChannel::with_token(false, channel_token);
    ctrl.set_chrome_store_channel(channel.clone());

    let bridge_script = create_chrome_web_store_install_bridge(channel_token)
        .expect("create store install bridge script");
    ctrl.add_script_to_execute_on_document_created(&bridge_script)
        .expect("register bridge script");
    ctrl.set_virtual_host_name_to_folder_mapping(
        "chromewebstore.google.com",
        fixture_root.to_str().expect("utf8 fixture path"),
        HostResourceAccessKind::Deny,
    )
    .expect("map virtual host");

    ctrl.navigate(category_url).expect("navigate to category");

    let ready_script = format!(
        "Boolean(window.__mishaStoreBridgeProbe?.spaComplete === true \
         && location.href === {} \
         && document.getElementById('misha-install-in-browser'))",
        serde_json::to_string(&listing_url).expect("json listing url")
    );
    wait_for_script_truthy(&mut ctrl, &ready_script, Duration::from_secs(10));

    let center_json = ctrl
        .execute_script(
            "(() => { const b = document.getElementById('misha-install-in-browser'); \
             if (!b) return null; const r = b.getBoundingClientRect(); \
             return [r.left + r.width / 2, r.top + r.height / 2]; })()",
        )
        .expect("query button center");
    let center: [f64; 2] = serde_json::from_str(&center_json).expect("parse button center");

    for (ev_type, button, buttons, click_count) in [
        ("mouseMoved", "none", 0, 0),
        ("mousePressed", "left", 1, 1),
        ("mouseReleased", "left", 0, 1),
    ] {
        let params = serde_json::json!({
            "type": ev_type,
            "x": center[0],
            "y": center[1],
            "button": button,
            "buttons": buttons,
            "clickCount": click_count,
        });
        ctrl.call_devtools_protocol_method("Input.dispatchMouseEvent", &params.to_string())
            .expect("dispatch mouse event");
    }

    let expected_msg = format!("{channel_token}:{listing_id}");
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut received: Option<(String, String)> = None;
    while Instant::now() < deadline && received.is_none() {
        pump_for(Duration::from_millis(50));
        for ev in ctrl.poll_events() {
            if let WebViewEvent::WebMessageReceived { source, message } = ev {
                received = Some((source, message));
                break;
            }
        }
    }

    let (source, message) = received.expect("expected WebMessageReceived from Store bridge click");
    assert_eq!(source, listing_url);
    assert_eq!(message, expected_msg);

    let verified =
        channel.verify_chrome_store_web_message(Some(&listing_url), Some(&source), &message);
    assert_eq!(verified.as_deref(), Some(listing_id));

    // Verify Private mode rejects the exact same message.
    let private_channel = ChromeStoreInstallChannel::new(true);
    assert_eq!(
        private_channel.verify_chrome_store_web_message(
            Some(&listing_url),
            Some(&source),
            &message,
        ),
        None
    );

    println!(
        "check_chrome_store_bridge_runtime: ready=true; listingReached=true; \
         fallbackVisible=true; trustedClickMessage=true; message={message}"
    );

    env.notify_controller_closed(&mut ctrl)
        .expect("close controller");
    env.teardown_if_idle();
}

#[test]
fn check_adblock_suspend_history_and_pure_move_skip() {
    let _guard = STA_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let probe = TempProbeDir::new("Features-Probe");
    let udf = probe.path().join("WebView2");
    let host = HiddenHostWindow::new(640, 480).expect("create host window");

    let mut env = WinWebViewEnvironment::create_default(&udf).expect("create WebView2 environment");
    let mut ctrl = env
        .create_win_controller_for_hwnd(host.hwnd(), WebViewProfileMode::Standard)
        .expect("create controller");

    // 1. CachedBoundsTracker pure-move skip (`PHASE_NOTES.md` #1)
    let r1 = PhysicalRect::new(0, 0, 640, 480);
    assert_eq!(
        ctrl.update_bounds(r1, 1.0).expect("initial bounds"),
        BoundsUpdate::SetBoundsAndNotify(r1)
    );
    assert_eq!(ctrl.set_bounds_call_count(), 1);
    assert_eq!(ctrl.notify_position_changed_call_count(), 1);

    let r_moved = PhysicalRect::new(120, 80, 760, 560);
    assert_eq!(
        ctrl.update_bounds(r_moved, 1.0).expect("pure move"),
        BoundsUpdate::NotifyPositionChangedOnly
    );
    assert_eq!(
        ctrl.set_bounds_call_count(),
        1,
        "pure move must skip SetBounds"
    );
    assert_eq!(ctrl.notify_position_changed_call_count(), 2);

    // 2. AdBlock `WebResourceRequested` blocking
    let engine = Arc::new(AdBlockEngine::with_initial_rules([
        "||blocked.adblock-test.invalid^",
    ]));
    ctrl.configure_adblock(engine, true, false)
        .expect("configure adblock");

    let adblock_html = r#"<!doctype html><meta charset="utf-8"><title>AdBlock Test</title>
<script>
  window.__adblockStatus = 'pending';
  fetch('https://blocked.adblock-test.invalid/pixel.js')
    .then(r => { window.__adblockStatus = String(r.status); })
    .catch(() => { window.__adblockStatus = 'blocked'; });
</script>"#;
    ctrl.navigate_to_string(adblock_html)
        .expect("navigate adblock html");
    wait_for_script_truthy(
        &mut ctrl,
        "window.__adblockStatus !== 'pending'",
        Duration::from_secs(10),
    );
    let status = ctrl
        .execute_script("window.__adblockStatus")
        .expect("read adblock status");
    assert!(
        status.contains("403") || status.contains("blocked"),
        "expected 403 or blocked, got {status}"
    );
    assert!(
        ctrl.adblock_stats().totals().total() >= 1,
        "expected AdBlock stats tracker to record blocked request"
    );

    // 3. `Page.getNavigationHistory` via CDP
    let history = ctrl
        .get_navigation_history(false)
        .expect("get_navigation_history");
    assert!(
        history.current_index <= history.entries.len(),
        "valid history index"
    );

    // 4. `TrySuspend` / `Resume`
    ctrl.set_visible(false).expect("hide before suspend");
    let suspended = ctrl.try_suspend().expect("try_suspend");
    assert!(suspended, "expected TrySuspend to succeed when hidden");
    ctrl.resume().expect("resume");

    println!(
        "check_adblock_suspend_history_and_pure_move_skip: ready=true; \
         setBoundsCalls={}; notifyCalls={}; blockedTotal={}; suspended={suspended}",
        ctrl.set_bounds_call_count(),
        ctrl.notify_position_changed_call_count(),
        ctrl.adblock_stats().totals().total()
    );

    env.notify_controller_closed(&mut ctrl)
        .expect("close controller");
    env.teardown_if_idle();
}

#[test]
fn check_async_script_sync_repeat_nav_idle_and_loading() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    let _lock = STA_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().expect("local_addr").port();
    thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            thread::spawn(move || {
                let mut buf = [0u8; 1024];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");
                if path == "/slow" {
                    thread::sleep(Duration::from_millis(800));
                }
                let body = format!(
                    "<!doctype html><meta charset=\"utf-8\"><title>Page {path}</title><body>{path}</body>"
                );
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            });
        }
    });

    let probe = TempProbeDir::new("repeat-nav");
    let mut env = WinWebViewEnvironment::create_default(probe.path()).expect("env");
    let mut ctrl = env
        .create_win_controller(WebViewProfileMode::Standard)
        .expect("controller");
    ctrl.update_bounds(PhysicalRect::from_origin_size(0, 0, 800, 600), 1.0)
        .expect("bounds");
    ctrl.set_visible(true).expect("visible");
    ctrl.configure_adblock(Arc::new(AdBlockEngine::new()), true, false)
        .expect("adblock");

    let wait_nav = |ctrl: &mut WinWebViewController, timeout: Duration| -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            pump_messages_once();
            if ctrl
                .poll_events()
                .iter()
                .any(|e| matches!(e, WebViewEvent::NavigationCompleted { is_success: true, .. }))
            {
                return true;
            }
            thread::sleep(Duration::from_millis(10));
        }
        false
    };

    // 1. Initial load using non-blocking script sync.
    let page1 = format!("http://127.0.0.1:{port}/page1");
    ctrl.begin_sync_document_start_scripts(Some(&page1), false, true, None, &[], &[])
        .expect("begin sync page1");
    ctrl.navigate(&page1).expect("nav page1");
    assert!(wait_nav(&mut ctrl, Duration::from_secs(10)), "page1 load");

    // 2. Repeat search/navigation while idle -> start slow page, then supersede while loading.
    let slow = format!("http://127.0.0.1:{port}/slow");
    ctrl.begin_sync_document_start_scripts(Some(&slow), false, true, None, &[], &[])
        .expect("begin sync slow");
    ctrl.navigate(&slow).expect("nav slow");
    pump_for(Duration::from_millis(50));

    let page2 = format!("http://127.0.0.1:{port}/page2");
    ctrl.begin_sync_document_start_scripts(Some(&page2), false, true, None, &[], &[])
        .expect("begin sync page2 while loading");
    ctrl.navigate(&page2).expect("nav page2 while loading");

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut arrived_page2 = false;
    while Instant::now() < deadline {
        pump_messages_once();
        if let Ok(title) = ctrl.execute_script("document.title")
            && title.contains("/page2")
        {
            arrived_page2 = true;
            break;
        }
        thread::sleep(Duration::from_millis(25));
    }
    assert!(arrived_page2, "repeat navigation while loading must reach /page2");

    // 3. Verify non-blocking history & extensions queries complete without pumping inside callers.
    let mut pending_history = ctrl
        .begin_get_navigation_history(false)
        .expect("begin_get_navigation_history");
    let mut pending_exts = ctrl
        .begin_list_browser_extensions()
        .expect("begin_list_browser_extensions");
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut hist_done = false;
    let mut exts_done = false;
    while Instant::now() < deadline && (!hist_done || !exts_done) {
        pump_messages_once();
        if !hist_done && let Some(res) = pending_history.try_complete() {
            assert!(res.is_ok(), "history query failed: {res:?}");
            hist_done = true;
        }
        if !exts_done && let Some(res) = pending_exts.try_complete() {
            assert!(res.is_ok(), "extensions query failed: {res:?}");
            exts_done = true;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert!(hist_done && exts_done, "async queries must complete cleanly");

    env.notify_controller_closed(&mut ctrl)
        .expect("close controller");
    env.teardown_if_idle();
}
