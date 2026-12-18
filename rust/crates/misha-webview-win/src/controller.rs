//! Windows WebView2 `ICoreWebView2Controller` / `ICoreWebView2` wrapper.
//!
//! Enforces:
//! - `PHASE_NOTES.md` #1 pure-move bounds caching (`CachedBoundsTracker`) + `DeferWindowPos` Multi-View batching.
//! - COM Crash Guard #1 (`ProcessFailed` deferred recovery queue, never synchronous `Close()`).
//! - COM Crash Guard #2 (`FrameCreated`/`Frame.Destroyed` map-only removal, zero COM calls on destroyed frame).
//! - AdBlock `WebResourceRequested` (`http://*`, `https://*`, `ws://*`, `wss://*`, 403 empty response).
//! - Generation-guarded document-start scripts, Chrome Web Store bridge, CDP, extensions, and `CapturePreview`.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use misha_adblock::{AdBlockEngine, AdBlockResourceType};
use misha_webview::scripts::DocumentStartScriptOptions;
use misha_webview::{
    BoundsUpdate, BrowserShortcut, CachedBoundsTracker, ChromeStoreInstallChannel,
    DocumentScriptKind, DownloadEvent, DownloadState, FindInPageOptions, HostBlockStatsTracker,
    InstalledExtensionInfo, KeyModifiers, NavigationHistory, PermissionKind, PermissionState,
    PhysicalRect, ProcessFailedKind, ScriptGenerationGuard, WebViewColorScheme, WebViewController,
    WebViewError, WebViewEvent, WebViewProfileMode, YouTubeRuntimeTransition,
    adblock_youtube_runtime, build_document_start_scripts, compute_youtube_runtime_transition,
    map_virtual_key_to_shortcut, should_attach_youtube_runtime,
};
use serde::{Deserialize, Serialize};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_BROWSING_DATA_KINDS_ALL_PROFILE, COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG,
    COREWEBVIEW2_COLOR, COREWEBVIEW2_HOST_RESOURCE_ACCESS_KIND,
    COREWEBVIEW2_HOST_RESOURCE_ACCESS_KIND_ALLOW, COREWEBVIEW2_HOST_RESOURCE_ACCESS_KIND_DENY,
    COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN, COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN,
    COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL,
    COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC, COREWEBVIEW2_PERMISSION_KIND,
    COREWEBVIEW2_PERMISSION_KIND_AUTOPLAY, COREWEBVIEW2_PERMISSION_KIND_CAMERA,
    COREWEBVIEW2_PERMISSION_KIND_CLIPBOARD_READ, COREWEBVIEW2_PERMISSION_KIND_FILE_READ_WRITE,
    COREWEBVIEW2_PERMISSION_KIND_GEOLOCATION, COREWEBVIEW2_PERMISSION_KIND_LOCAL_FONTS,
    COREWEBVIEW2_PERMISSION_KIND_MICROPHONE,
    COREWEBVIEW2_PERMISSION_KIND_MIDI_SYSTEM_EXCLUSIVE_MESSAGES,
    COREWEBVIEW2_PERMISSION_KIND_MULTIPLE_AUTOMATIC_DOWNLOADS,
    COREWEBVIEW2_PERMISSION_KIND_NOTIFICATIONS, COREWEBVIEW2_PERMISSION_KIND_OTHER_SENSORS,
    COREWEBVIEW2_PERMISSION_KIND_WINDOW_MANAGEMENT, COREWEBVIEW2_PREFERRED_COLOR_SCHEME_AUTO,
    COREWEBVIEW2_PREFERRED_COLOR_SCHEME_DARK, COREWEBVIEW2_PREFERRED_COLOR_SCHEME_LIGHT,
    COREWEBVIEW2_PROCESS_FAILED_KIND, COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED,
    COREWEBVIEW2_PROCESS_FAILED_KIND_FRAME_RENDER_PROCESS_EXITED,
    COREWEBVIEW2_PROCESS_FAILED_KIND_GPU_PROCESS_EXITED,
    COREWEBVIEW2_PROCESS_FAILED_KIND_PPAPI_BROKER_PROCESS_EXITED,
    COREWEBVIEW2_PROCESS_FAILED_KIND_PPAPI_PLUGIN_PROCESS_EXITED,
    COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED,
    COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE,
    COREWEBVIEW2_PROCESS_FAILED_KIND_SANDBOX_HELPER_PROCESS_EXITED,
    COREWEBVIEW2_PROCESS_FAILED_KIND_UTILITY_PROCESS_EXITED, COREWEBVIEW2_WEB_RESOURCE_CONTEXT,
    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT,
    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FETCH, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FONT,
    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_IMAGE, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_MEDIA,
    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_PING, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_SCRIPT,
    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_STYLESHEET, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_WEBSOCKET,
    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_XML_HTTP_REQUEST, ICoreWebView2, ICoreWebView2_3,
    ICoreWebView2_4, ICoreWebView2_8, ICoreWebView2_13, ICoreWebView2_15, ICoreWebView2_19,
    ICoreWebView2Controller, ICoreWebView2Controller2, ICoreWebView2Deferral,
    ICoreWebView2DownloadOperation, ICoreWebView2Environment, ICoreWebView2Frame,
    ICoreWebView2Profile,
    ICoreWebView2Profile2, ICoreWebView2Profile7,
};
use webview2_com::{
    AcceleratorKeyPressedEventHandler, AddScriptToExecuteOnDocumentCreatedCompletedHandler,
    BrowserExtensionEnableCompletedHandler, BrowserExtensionRemoveCompletedHandler,
    CallDevToolsProtocolMethodCompletedHandler, CapturePreviewCompletedHandler,
    ClearBrowsingDataCompletedHandler, DocumentTitleChangedEventHandler,
    DownloadStartingEventHandler, ExecuteScriptCompletedHandler, FaviconChangedEventHandler,
    FrameCreatedEventHandler, FrameDestroyedEventHandler, HistoryChangedEventHandler,
    IsDocumentPlayingAudioChangedEventHandler, IsMutedChangedEventHandler,
    MoveFocusRequestedEventHandler, NavigationCompletedEventHandler,
    NavigationStartingEventHandler, PermissionRequestedEventHandler, ProcessFailedEventHandler,
    ProfileAddBrowserExtensionCompletedHandler, ProfileGetBrowserExtensionsCompletedHandler,
    SourceChangedEventHandler, TrySuspendCompletedHandler, WebMessageReceivedEventHandler,
    WebResourceRequestedEventHandler, ZoomFactorChangedEventHandler,
};
use windows::Win32::Foundation::{E_INVALIDARG, HWND, RECT};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_MENU, VK_SHIFT};
use windows::Win32::UI::WindowsAndMessaging::{
    BeginDeferWindowPos, DeferWindowPos, EndDeferWindowPos, SWP_NOACTIVATE, SWP_NOZORDER,
};
use windows::core::{BOOL, HSTRING, Interface, PCWSTR, PWSTR};

use crate::com_helpers::{
    com_err, create_memory_stream, pump_until_ready, read_memory_stream, take_co_task_mem_string,
    wv2_err,
};

type AsyncSlot<T> = Rc<RefCell<Option<Result<T, WebViewError>>>>;

const DEFAULT_COM_TIMEOUT: Duration = Duration::from_secs(20);
static NEXT_FRAME_KEY: AtomicU64 = AtomicU64::new(1);
static NEXT_DOWNLOAD_ID: AtomicU64 = AtomicU64::new(1);

/// Scroll-position snapshot captured before discarding/suspending a tab and restored on wake.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct ScrollSnapshot {
    pub scroll_x: f64,
    pub scroll_y: f64,
}

/// Host resource access kind for `SetVirtualHostNameToFolderMapping`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HostResourceAccessKind {
    Deny,
    Allow,
}

impl HostResourceAccessKind {
    const fn to_raw(self) -> COREWEBVIEW2_HOST_RESOURCE_ACCESS_KIND {
        match self {
            Self::Deny => COREWEBVIEW2_HOST_RESOURCE_ACCESS_KIND_DENY,
            Self::Allow => COREWEBVIEW2_HOST_RESOURCE_ACCESS_KIND_ALLOW,
        }
    }
}

/// Shared interior state mutated by WebView2 COM event callbacks on the STA thread.
struct SharedControllerState {
    events: VecDeque<WebViewEvent>,
    deferred_recoveries: VecDeque<ProcessFailedKind>,
    tracked_frames: HashMap<u64, ICoreWebView2Frame>,
    current_url: Option<String>,
    document_title: Option<String>,
    favicon_uri: Option<String>,
    can_go_back: bool,
    can_go_forward: bool,
    is_muted: bool,
    is_playing_audio: bool,
    zoom_factor: f64,
    adblock_engine: Option<Arc<AdBlockEngine>>,
    adblock_enabled: bool,
    adblock_control_channel: String,
    adblock_exception_hosts: Vec<String>,
    youtube_runtime_attached: bool,
    youtube_runtime_script_id: Option<String>,
    youtube_runtime_generation: u64,
    youtube_runtime_pending_deferrals: Vec<ICoreWebView2Deferral>,
    adblock_stats: HostBlockStatsTracker,
    chrome_store_channel: ChromeStoreInstallChannel,
    verified_store_installs: VecDeque<String>,
    routed_shortcuts: VecDeque<BrowserShortcut>,
    active_downloads: HashMap<u64, ICoreWebView2DownloadOperation>,
    default_permission_state: PermissionState,
    on_event_wake: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl SharedControllerState {
    fn new(profile_mode: WebViewProfileMode) -> Self {
        Self {
            events: VecDeque::new(),
            deferred_recoveries: VecDeque::new(),
            tracked_frames: HashMap::new(),
            current_url: None,
            document_title: None,
            favicon_uri: None,
            can_go_back: false,
            can_go_forward: false,
            is_muted: false,
            is_playing_audio: false,
            zoom_factor: 1.0,
            adblock_engine: None,
            adblock_enabled: false,
            adblock_control_channel: "__misha_adblock_control_default".to_owned(),
            adblock_exception_hosts: Vec::new(),
            youtube_runtime_attached: false,
            youtube_runtime_script_id: None,
            youtube_runtime_generation: 0,
            youtube_runtime_pending_deferrals: Vec::new(),
            adblock_stats: HostBlockStatsTracker::new(),
            chrome_store_channel: ChromeStoreInstallChannel::new(profile_mode.is_private()),
            verified_store_installs: VecDeque::new(),
            routed_shortcuts: VecDeque::new(),
            active_downloads: HashMap::new(),
            default_permission_state: PermissionState::Default,
            on_event_wake: None,
        }
    }

    #[inline]
    fn notify_wake(&self) {
        if let Some(wake) = self.on_event_wake.as_ref() {
            wake();
        }
    }

    #[inline]
    fn push_event(&mut self, event: WebViewEvent) {
        self.events.push_back(event);
        self.notify_wake();
    }
}

/// Windows WebView2 controller + core wrapper implementing [`WebViewController`].
pub struct WinWebViewController {
    controller: Option<ICoreWebView2Controller>,
    core: Option<ICoreWebView2>,
    environment: ICoreWebView2Environment,
    profile_mode: WebViewProfileMode,
    bounds_tracker: CachedBoundsTracker,
    set_bounds_calls: u64,
    notify_position_calls: u64,
    zoom_factor_token: Option<i64>,
    script_guard: ScriptGenerationGuard,
    adblock_attached: bool,
    state: Rc<RefCell<SharedControllerState>>,
}

impl WinWebViewController {
    /// Registers an optional event-driven wakeup callback invoked whenever a WebView2 COM
    /// callback enqueues a `WebViewEvent` or `BrowserShortcut`.
    pub fn set_event_wake(&mut self, wake: Arc<dyn Fn() + Send + Sync>) {
        self.state.borrow_mut().on_event_wake = Some(wake);
    }

    /// Wraps a raw `ICoreWebView2Controller` and wires all core COM event handlers.
    pub(crate) fn from_raw(
        controller: ICoreWebView2Controller,
        environment: ICoreWebView2Environment,
        profile_mode: WebViewProfileMode,
    ) -> Result<Self, WebViewError> {
        // SAFETY: `CoreWebView2` returns the associated `ICoreWebView2` for a valid controller.
        let core = unsafe { controller.CoreWebView2() }
            .map_err(|err| com_err("ICoreWebView2Controller::CoreWebView2", err))?;

        let state = Rc::new(RefCell::new(SharedControllerState::new(profile_mode)));
        let zoom_factor_token = wire_core_events(&controller, &core, &state)?;

        Ok(Self {
            controller: Some(controller),
            core: Some(core),
            environment,
            profile_mode,
            bounds_tracker: CachedBoundsTracker::new(),
            set_bounds_calls: 0,
            notify_position_calls: 0,
            zoom_factor_token,
            script_guard: ScriptGenerationGuard::new(),
            adblock_attached: false,
            state,
        })
    }

    /// Returns whether this controller runs in Standard or Private (`MishaWebPrivate`) mode.
    #[must_use]
    pub const fn profile_mode(&self) -> WebViewProfileMode {
        self.profile_mode
    }

    /// Returns the raw `ICoreWebView2Controller` if not closed.
    pub fn raw_controller(&self) -> Result<&ICoreWebView2Controller, WebViewError> {
        self.controller.as_ref().ok_or(WebViewError::Disposed)
    }

    /// Returns the raw `ICoreWebView2` if not closed.
    pub fn raw_core(&self) -> Result<&ICoreWebView2, WebViewError> {
        self.core.as_ref().ok_or(WebViewError::Disposed)
    }

    /// Returns the raw `ICoreWebView2Profile` via `ICoreWebView2_13`.
    pub fn raw_profile(&self) -> Result<ICoreWebView2Profile, WebViewError> {
        let core13: ICoreWebView2_13 = self
            .raw_core()?
            .cast()
            .map_err(|err| com_err("cast ICoreWebView2_13", err))?;
        // SAFETY: Querying profile from live `ICoreWebView2_13`.
        unsafe { core13.Profile() }.map_err(|err| com_err("ICoreWebView2_13::Profile", err))
    }

    /// Reparents the WebView2 controller to `new_parent` (used when taking from pre-warm pool).
    pub fn reparent(&mut self, new_parent: HWND) -> Result<(), WebViewError> {
        let controller = self.raw_controller()?;
        // SAFETY: Reparenting to a valid HWND on the STA thread.
        unsafe { controller.SetParentWindow(new_parent) }
            .map_err(|err| com_err("SetParentWindow", err))?;
        self.bounds_tracker.invalidate();
        Ok(())
    }

    /// Evaluates `rect` and `scale_factor` against [`CachedBoundsTracker`] (`PHASE_NOTES.md` #1)
    /// and applies only the minimal COM call (`Skip`, `NotifyPositionChangedOnly`, or `SetBoundsAndNotify`).
    pub fn update_bounds(
        &mut self,
        rect: PhysicalRect,
        scale_factor: f32,
    ) -> Result<BoundsUpdate, WebViewError> {
        let decision = self.bounds_tracker.evaluate(rect, scale_factor);
        self.apply_bounds_update(decision)?;
        Ok(decision)
    }

    /// Returns the total number of `ICoreWebView2Controller::SetBounds` calls issued.
    #[must_use]
    pub const fn set_bounds_call_count(&self) -> u64 {
        self.set_bounds_calls
    }

    /// Returns the total number of `NotifyParentWindowPositionChanged` calls issued.
    #[must_use]
    pub const fn notify_position_changed_call_count(&self) -> u64 {
        self.notify_position_calls
    }

    /// Batch-applies Multi-View pane host HWND positions using `BeginDeferWindowPos` /
    /// `DeferWindowPos` / `EndDeferWindowPos` and updates each controller using cached bounds.
    pub fn batch_apply_pane_bounds(
        panes: &mut [(&mut Self, HWND, PhysicalRect, f32)],
    ) -> Result<(), WebViewError> {
        if panes.is_empty() {
            return Ok(());
        }
        let count = i32::try_from(panes.len()).unwrap_or(i32::MAX);
        // SAFETY: Standard Win32 deferred window positioning batch.
        let mut hdwp = unsafe { BeginDeferWindowPos(count) }
            .map_err(|err| com_err("BeginDeferWindowPos", err))?;

        for &mut (_, hwnd, rect, _) in panes.iter_mut() {
            if !hwnd.0.is_null() {
                // SAFETY: `hdwp` is valid and `hwnd` is a valid pane host window.
                hdwp = unsafe {
                    DeferWindowPos(
                        hdwp,
                        hwnd,
                        None,
                        rect.left,
                        rect.top,
                        rect.width(),
                        rect.height(),
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    )
                }
                .map_err(|err| com_err("DeferWindowPos", err))?;
            }
        }

        // SAFETY: Committing deferred window position batch.
        unsafe { EndDeferWindowPos(hdwp) }.map_err(|err| com_err("EndDeferWindowPos", err))?;

        for (ctrl, _, rect, scale) in panes.iter_mut() {
            let local_rect = PhysicalRect::from_origin_size(0, 0, rect.width(), rect.height());
            ctrl.update_bounds(local_rect, *scale)?;
        }
        Ok(())
    }

    /// Batch-applies Multi-View pane bounds using `BeginDeferWindowPos` /
    /// `DeferWindowPos` / `EndDeferWindowPos` when child pane HWNDs are supplied,
    /// and updates each controller via `CachedBoundsTracker` (preserving pure-move `Skip`).
    pub fn batch_apply_bounds(
        panes: &mut [(&mut Self, Option<HWND>, PhysicalRect, f32)],
    ) -> Result<Vec<BoundsUpdate>, WebViewError> {
        if panes.is_empty() {
            return Ok(Vec::new());
        }
        let hwnd_count = panes
            .iter()
            .filter(|(_, hwnd, _, _)| hwnd.is_some_and(|h| !h.0.is_null()))
            .count();
        if hwnd_count > 0 {
            let count = i32::try_from(hwnd_count).unwrap_or(i32::MAX);
            // SAFETY: Standard Win32 deferred window positioning batch.
            let mut hdwp = unsafe { BeginDeferWindowPos(count) }
                .map_err(|err| com_err("BeginDeferWindowPos", err))?;

            for &mut (_, hwnd_opt, rect, _) in panes.iter_mut() {
                if let Some(hwnd) = hwnd_opt
                    && !hwnd.0.is_null()
                {
                    // SAFETY: `hdwp` is valid and `hwnd` is a valid pane host window.
                    hdwp = unsafe {
                        DeferWindowPos(
                            hdwp,
                            hwnd,
                            None,
                            rect.left,
                            rect.top,
                            rect.width(),
                            rect.height(),
                            SWP_NOZORDER | SWP_NOACTIVATE,
                        )
                    }
                    .map_err(|err| com_err("DeferWindowPos", err))?;
                }
            }

            // SAFETY: Committing deferred window position batch.
            unsafe { EndDeferWindowPos(hdwp) }.map_err(|err| com_err("EndDeferWindowPos", err))?;
        }

        let mut updates = Vec::with_capacity(panes.len());
        for (ctrl, hwnd_opt, rect, scale) in panes.iter_mut() {
            let target_rect = if hwnd_opt.is_some_and(|h| !h.0.is_null()) {
                PhysicalRect::from_origin_size(0, 0, rect.width(), rect.height())
            } else {
                *rect
            };
            updates.push(ctrl.update_bounds(target_rect, *scale)?);
        }
        Ok(updates)
    }

    /// Drains deferred `ProcessFailed` recovery tasks queued by COM Crash Guard #1.
    pub fn drain_deferred_recoveries(&mut self) -> Vec<ProcessFailedKind> {
        self.state
            .borrow_mut()
            .deferred_recoveries
            .drain(..)
            .collect()
    }

    /// Returns the number of currently tracked child frames (COM Crash Guard #2).
    #[must_use]
    pub fn tracked_frame_count(&self) -> usize {
        self.state.borrow().tracked_frames.len()
    }

    /// Navigates directly to an HTML string (`ICoreWebView2::NavigateToString`).
    pub fn navigate_to_string(&mut self, html: &str) -> Result<(), WebViewError> {
        let core = self.raw_core()?;
        let wide = HSTRING::from(html);
        // SAFETY: Passing valid null-terminated UTF-16 HTML string to `NavigateToString`.
        unsafe { core.NavigateToString(PCWSTR(wide.as_ptr())) }
            .map_err(|err| WebViewError::NavigationFailed(format!("NavigateToString: {err}")))
    }

    /// Maps a virtual hostname to a local folder (`ICoreWebView2_3::SetVirtualHostNameToFolderMapping`).
    pub fn set_virtual_host_name_to_folder_mapping(
        &mut self,
        host_name: &str,
        folder_path: &str,
        access_kind: HostResourceAccessKind,
    ) -> Result<(), WebViewError> {
        let core3: ICoreWebView2_3 = self
            .raw_core()?
            .cast()
            .map_err(|err| com_err("cast ICoreWebView2_3", err))?;
        let host_w = HSTRING::from(host_name);
        let folder_w = HSTRING::from(folder_path);
        // SAFETY: Mapping virtual host to folder on live `ICoreWebView2_3`.
        unsafe {
            core3.SetVirtualHostNameToFolderMapping(
                PCWSTR(host_w.as_ptr()),
                PCWSTR(folder_w.as_ptr()),
                access_kind.to_raw(),
            )
        }
        .map_err(|err| com_err("SetVirtualHostNameToFolderMapping", err))
    }

    /// Enables or disables `IsWebMessageEnabled` on `ICoreWebView2Settings`.
    pub fn set_web_message_enabled(&mut self, enabled: bool) -> Result<(), WebViewError> {
        let core = self.raw_core()?;
        // SAFETY: Accessing settings on live `ICoreWebView2`.
        let settings = unsafe { core.Settings() }.map_err(|err| com_err("Settings", err))?;
        // SAFETY: Setting boolean property on `ICoreWebView2Settings`.
        unsafe { settings.SetIsWebMessageEnabled(enabled) }
            .map_err(|err| com_err("SetIsWebMessageEnabled", err))
    }

    /// Configures the per-tab [`ChromeStoreInstallChannel`] (always disabled in Private mode).
    pub fn set_chrome_store_channel(&mut self, channel: ChromeStoreInstallChannel) {
        let effective = if self.profile_mode.is_private() {
            ChromeStoreInstallChannel::new(true)
        } else {
            channel
        };
        self.state.borrow_mut().chrome_store_channel = effective;
    }

    /// Returns a clone of the active [`ChromeStoreInstallChannel`].
    #[must_use]
    pub fn chrome_store_channel(&self) -> ChromeStoreInstallChannel {
        self.state.borrow().chrome_store_channel.clone()
    }

    /// Drains verified Chrome Web Store extension IDs received via `WebMessageReceived` or `DownloadStarting`.
    pub fn drain_verified_store_installs(&mut self) -> Vec<String> {
        self.state
            .borrow_mut()
            .verified_store_installs
            .drain(..)
            .collect()
    }

    /// Drains keyboard shortcuts routed from `AcceleratorKeyPressed`.
    pub fn drain_routed_shortcuts(&mut self) -> Vec<BrowserShortcut> {
        self.state.borrow_mut().routed_shortcuts.drain(..).collect()
    }

    /// Cancels an active WebView2 download operation by `download_id`.
    /// Returns `Ok(true)` if a matching active operation was found and cancelled.
    pub fn cancel_download(&mut self, download_id: u64) -> Result<bool, WebViewError> {
        let op = self.state.borrow_mut().active_downloads.remove(&download_id);
        if let Some(op) = op {
            // SAFETY: Valid `ICoreWebView2DownloadOperation` handle on STA thread.
            unsafe { op.Cancel() }.map_err(|err| com_err("DownloadOperation.Cancel", err))?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// Sets the default permission resolution state for `PermissionRequested`.
    pub fn set_default_permission_state(&mut self, state: PermissionState) {
        self.state.borrow_mut().default_permission_state = state;
    }

    /// Attaches the AdBlock `WebResourceRequested` interceptor (`http://*`, `https://*`, `ws://*`, `wss://*`),
    /// ignoring `E_INVALIDARG` on `ws://*`/`wss://*`.
    ///
    /// When `defer_until_popup_attached` is `true`, stores the engine without registering filters yet;
    /// call again with `defer_until_popup_attached = false` once the popup is attached.
    pub fn configure_adblock(
        &mut self,
        engine: Arc<AdBlockEngine>,
        enabled: bool,
        defer_until_popup_attached: bool,
    ) -> Result<(), WebViewError> {
        {
            let mut st = self.state.borrow_mut();
            st.adblock_engine = Some(engine);
            st.adblock_enabled = enabled;
        }
        if defer_until_popup_attached || self.adblock_attached {
            return Ok(());
        }

        let core = self.raw_core()?.clone();
        for filter in ["http://*", "https://*", "ws://*", "wss://*"] {
            let filter_w = HSTRING::from(filter);
            // SAFETY: Adding WebResourceRequested filter on live `ICoreWebView2`.
            let res = unsafe {
                core.AddWebResourceRequestedFilter(
                    PCWSTR(filter_w.as_ptr()),
                    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
                )
            };
            if let Err(err) = res {
                let is_ws = filter.starts_with("ws://") || filter.starts_with("wss://");
                if !(is_ws && err.code() == E_INVALIDARG) {
                    return Err(com_err("AddWebResourceRequestedFilter", err));
                }
            }
        }

        let env = self.environment.clone();
        let state_cb = Rc::clone(&self.state);
        let handler = WebResourceRequestedEventHandler::create(Box::new(move |sender, args| {
            let Some(args) = args else {
                return Ok(());
            };
            let (engine_opt, enabled, top_url) = {
                let st = state_cb.borrow();
                (
                    st.adblock_engine.clone(),
                    st.adblock_enabled,
                    st.current_url.clone(),
                )
            };
            if !enabled {
                return Ok(());
            }
            let Some(engine) = engine_opt else {
                return Ok(());
            };

            // SAFETY: Reading request URI and resource context from `ICoreWebView2WebResourceRequestedEventArgs`.
            let request = match unsafe { args.Request() } {
                Ok(r) => r,
                Err(_) => return Ok(()),
            };
            let mut uri_ptr = PWSTR::null();
            if unsafe { request.Uri(&mut uri_ptr) }.is_err() {
                return Ok(());
            }
            let uri = take_co_task_mem_string(uri_ptr);
            let mut ctx = COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL;
            let _ = unsafe { args.ResourceContext(&mut ctx) };
            let resource_type = map_web_resource_context(ctx);

            let result = engine.evaluate_request(&uri, top_url.as_deref(), resource_type);
            if result.blocked {
                let reason = HSTRING::from("Blocked");
                let headers = HSTRING::from("");
                // SAFETY: Creating an empty 403 response (strictly no response-body rewriting).
                if let Ok(resp) = unsafe {
                    env.CreateWebResourceResponse(
                        None,
                        403,
                        PCWSTR(reason.as_ptr()),
                        PCWSTR(headers.as_ptr()),
                    )
                } {
                    let _ = unsafe { args.SetResponse(&resp) };
                }
                let host_key = top_url.as_deref().unwrap_or(&uri);
                state_cb
                    .borrow_mut()
                    .adblock_stats
                    .record(host_key, &result);
                return Ok(());
            }

            // Deterministic first-load YouTube runtime gate:
            // `ICoreWebView2NavigationStartingEventArgs` does not expose `GetDeferral()` in
            // WebView2 COM, whereas `ICoreWebView2WebResourceRequestedEventArgs` does. For
            // main-frame `DOCUMENT` requests to YouTube where `AdBlockYouTubeRuntime` is not
            // yet confirmed registered, hold a deferral until `AddScriptToExecuteOnDocumentCreated`
            // completes so the script is guaranteed active before the document commits.
            if ctx == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT {
                let gate_action = {
                    let mut st = state_cb.borrow_mut();
                    if should_attach_youtube_runtime(
                        &uri,
                        st.adblock_enabled,
                        &st.adblock_exception_hosts,
                    ) {
                        if st.youtube_runtime_script_id.is_some() {
                            None
                        } else if st.youtube_runtime_attached {
                            Some((false, String::new(), st.youtube_runtime_generation))
                        } else {
                            st.youtube_runtime_attached = true;
                            st.youtube_runtime_generation =
                                st.youtube_runtime_generation.wrapping_add(1);
                            Some((
                                true,
                                st.adblock_control_channel.clone(),
                                st.youtube_runtime_generation,
                            ))
                        }
                    } else {
                        None
                    }
                };

                if let Some((needs_register, control_channel, attach_gen)) = gate_action
                    && let Ok(deferral) = unsafe { args.GetDeferral() }
                {
                    if !needs_register {
                        // `NavigationStarting` already initiated registration; attach our
                        // deferral so its completion callback releases the document response.
                        let already_done = {
                            let mut st = state_cb.borrow_mut();
                            if st.youtube_runtime_script_id.is_some()
                                || !st.youtube_runtime_attached
                            {
                                true
                            } else {
                                st.youtube_runtime_pending_deferrals.push(deferral.clone());
                                false
                            }
                        };
                        if already_done {
                            let _ = unsafe { deferral.Complete() };
                        }
                    } else if let Some(core) = sender {
                        attach_youtube_runtime_with_deferral(
                            &core,
                            &state_cb,
                            &control_channel,
                            attach_gen,
                            Some(deferral),
                        );
                    } else {
                        let _ = unsafe { deferral.Complete() };
                    }
                }
            }
            Ok(())
        }));

        let mut token = 0i64;
        // SAFETY: Registering `WebResourceRequested` handler on live `ICoreWebView2`.
        unsafe { core.add_WebResourceRequested(&handler, &mut token) }
            .map_err(|err| com_err("add_WebResourceRequested", err))?;
        self.adblock_attached = true;
        Ok(())
    }

    /// Returns a snapshot of the per-host AdBlock statistics tracker for this controller.
    #[must_use]
    pub fn adblock_stats(&self) -> HostBlockStatsTracker {
        self.state.borrow().adblock_stats.clone()
    }

    /// Applies generation-guarded document-start scripts from `misha_webview`.
    pub fn sync_document_start_scripts(
        &mut self,
        target_url: Option<&str>,
        reduce_website_motion: bool,
        adblock_enabled: bool,
        adblock_control_channel: Option<&str>,
        adblock_exception_hosts: &[String],
        user_scripts: &[(&str, &str)],
    ) -> Result<usize, WebViewError> {
        let (generation, stale_ids) = self.script_guard.advance();
        for old_id in stale_ids {
            let _ = self.remove_script_to_execute_on_document_created(&old_id);
        }
        // Clear any dynamically attached YouTube runtime script registered in `NavigationStarting`.
        let (dynamic_yt_id, stale_deferrals) = {
            let mut s = self.state.borrow_mut();
            s.adblock_enabled = adblock_enabled;
            s.adblock_control_channel = adblock_control_channel
                .filter(|ch| !ch.trim().is_empty())
                .unwrap_or("__misha_adblock_control_default")
                .to_owned();
            s.adblock_exception_hosts = adblock_exception_hosts.to_vec();
            s.youtube_runtime_attached = false;
            s.youtube_runtime_generation = s.youtube_runtime_generation.wrapping_add(1);
            (
                s.youtube_runtime_script_id.take(),
                std::mem::take(&mut s.youtube_runtime_pending_deferrals),
            )
        };
        for def in stale_deferrals {
            let _ = unsafe { def.Complete() };
        }
        if let Some(old_yt_id) = dynamic_yt_id {
            let _ = self.remove_script_to_execute_on_document_created(&old_yt_id);
        }

        let channel = self.chrome_store_channel();
        let entries = build_document_start_scripts(&DocumentStartScriptOptions {
            generation,
            is_private: self.profile_mode.is_private(),
            target_url,
            reduce_website_motion,
            adblock_enabled,
            adblock_control_channel,
            adblock_exception_hosts,
            chrome_store_channel: Some(&channel),
            user_scripts,
        });

        let mut registered = 0usize;
        for entry in entries {
            let is_yt_runtime = entry.kind == DocumentScriptKind::AdBlockYouTubeRuntime;
            let script_id = self.add_script_to_execute_on_document_created(&entry.source)?;
            match self.script_guard.commit_script_id(
                entry.kind,
                entry.key,
                entry.generation,
                script_id.clone(),
            ) {
                Ok(Some(replaced)) => {
                    let _ = self.remove_script_to_execute_on_document_created(&replaced);
                    if is_yt_runtime {
                        let mut s = self.state.borrow_mut();
                        s.youtube_runtime_attached = true;
                        s.youtube_runtime_script_id = Some(script_id);
                    }
                    registered += 1;
                }
                Ok(None) => {
                    if is_yt_runtime {
                        let mut s = self.state.borrow_mut();
                        s.youtube_runtime_attached = true;
                        s.youtube_runtime_script_id = Some(script_id);
                    }
                    registered += 1;
                }
                Err(stale) => {
                    let _ = self.remove_script_to_execute_on_document_created(&stale);
                }
            }
        }
        Ok(registered)
    }

    /// Sets WebView2 memory usage target (`LOW` for background tabs, `NORMAL` for foreground).
    pub fn set_low_memory_usage_target(&mut self, low: bool) -> Result<(), WebViewError> {
        let Ok(core19) = self.raw_core()?.cast::<ICoreWebView2_19>() else {
            return Ok(());
        };
        let level = if low {
            COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW
        } else {
            COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL
        };
        // SAFETY: Valid `ICoreWebView2_19` interface on STA thread.
        unsafe { core19.SetMemoryUsageTargetLevel(level) }
            .map_err(|err| com_err("SetMemoryUsageTargetLevel", err))
    }

    /// Sets website theme via `ICoreWebView2Profile::SetPreferredColorScheme` and CDP
    /// `Emulation.setAutoDarkModeOverride`.
    pub fn set_website_theme(
        &mut self,
        scheme: WebViewColorScheme,
        force_dark: bool,
    ) -> Result<(), WebViewError> {
        self.set_preferred_color_scheme(scheme)?;
        let params = if force_dark {
            r#"{"enabled":true}"#
        } else {
            "{}"
        };
        let _ = self.call_devtools_protocol_method("Emulation.setAutoDarkModeOverride", params)?;
        Ok(())
    }

    /// Retrieves back/forward session history via CDP `Page.getNavigationHistory`.
    pub fn get_navigation_history(
        &mut self,
        allow_file_scheme: bool,
    ) -> Result<NavigationHistory, WebViewError> {
        let json = self.call_devtools_protocol_method("Page.getNavigationHistory", "{}")?;
        NavigationHistory::from_cdp_json(&json, allow_file_scheme)
    }

    /// Captures the current page scroll coordinates (`window.scrollX`, `window.scrollY`).
    pub fn capture_scroll_snapshot(&mut self) -> Result<ScrollSnapshot, WebViewError> {
        let raw = self.execute_script(
            "(() => JSON.stringify({scroll_x: window.scrollX || 0, scroll_y: window.scrollY || 0}))()",
        )?;
        let inner: String = serde_json::from_str(&raw).unwrap_or(raw);
        serde_json::from_str(&inner).map_err(|err| {
            WebViewError::ScriptExecutionFailed(format!("failed to parse scroll snapshot: {err}"))
        })
    }

    /// Restores previously captured page scroll coordinates.
    pub fn restore_scroll_snapshot(
        &mut self,
        snapshot: ScrollSnapshot,
    ) -> Result<(), WebViewError> {
        let script = format!(
            "(() => {{ window.scrollTo({}, {}); return true; }})()",
            snapshot.scroll_x, snapshot.scroll_y
        );
        let _ = self.execute_script(&script)?;
        Ok(())
    }

    /// Toggles HTML5 Picture-in-Picture on the first `<video>` element in the document.
    pub fn toggle_picture_in_picture(&mut self) -> Result<bool, WebViewError> {
        let raw = self.execute_script(
            "(() => { \
                try { \
                    if (document.pictureInPictureElement) { document.exitPictureInPicture(); return false; } \
                    const v = document.querySelector('video'); \
                    if (v && typeof v.requestPictureInPicture === 'function') { v.requestPictureInPicture(); return true; } \
                    return false; \
                } catch (_) { return false; } \
            })()",
        )?;
        Ok(raw.trim() == "true")
    }

    /// Returns whether the document is currently playing audio.
    #[must_use]
    pub fn is_document_playing_audio(&self) -> bool {
        self.state.borrow().is_playing_audio
    }

    /// Returns the most recently reported favicon URI, if any.
    #[must_use]
    pub fn favicon_uri(&self) -> Option<String> {
        self.state.borrow().favicon_uri.clone()
    }

    /// Captures a PNG screenshot of the live WebView viewport via `ICoreWebView2::CapturePreview`.
    pub fn capture_preview_png(&mut self) -> Result<Vec<u8>, WebViewError> {
        let core = self.raw_core()?;
        let stream = create_memory_stream()?;
        let slot: Rc<RefCell<Option<Result<(), WebViewError>>>> = Rc::new(RefCell::new(None));
        let slot_cb = Rc::clone(&slot);
        let handler = CapturePreviewCompletedHandler::create(Box::new(move |hr| {
            *slot_cb.borrow_mut() = Some(hr.map_err(|e| wv2_err("CapturePreview", e.into())));
            Ok(())
        }));
        // SAFETY: Capturing preview into an HGLOBAL-backed COM `IStream`.
        unsafe {
            core.CapturePreview(
                COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG,
                &stream,
                &handler,
            )
        }
        .map_err(|err| com_err("CapturePreview", err))?;

        pump_until_ready(&slot, DEFAULT_COM_TIMEOUT, "CapturePreview")??;
        read_memory_stream(&stream)
    }

    /// Installs an unpacked browser extension via `ICoreWebView2Profile7::AddBrowserExtension`.
    pub fn add_browser_extension(
        &mut self,
        folder_path: &str,
    ) -> Result<InstalledExtensionInfo, WebViewError> {
        let profile7: ICoreWebView2Profile7 = self
            .raw_profile()?
            .cast()
            .map_err(|err| com_err("cast ICoreWebView2Profile7", err))?;
        let folder_w = HSTRING::from(folder_path);
        let slot: Rc<RefCell<Option<Result<InstalledExtensionInfo, WebViewError>>>> =
            Rc::new(RefCell::new(None));
        let slot_cb = Rc::clone(&slot);

        let handler =
            ProfileAddBrowserExtensionCompletedHandler::create(Box::new(move |hr, ext_opt| {
                let outcome = match hr {
                    Ok(()) => match ext_opt {
                        Some(ext) => read_extension_info(&ext),
                        None => Err(WebViewError::ExtensionOperationFailed(
                            "AddBrowserExtension returned null extension".to_owned(),
                        )),
                    },
                    Err(err) => Err(WebViewError::ExtensionOperationFailed(format!(
                        "AddBrowserExtension failed: {err}"
                    ))),
                };
                *slot_cb.borrow_mut() = Some(outcome);
                Ok(())
            }));

        // SAFETY: Calling `AddBrowserExtension` on live `ICoreWebView2Profile7`.
        unsafe { profile7.AddBrowserExtension(PCWSTR(folder_w.as_ptr()), &handler) }
            .map_err(|err| com_err("AddBrowserExtension", err))?;

        pump_until_ready(&slot, DEFAULT_COM_TIMEOUT, "AddBrowserExtension")?
    }

    /// Lists all installed browser extensions in this controller's profile via `ICoreWebView2Profile7::GetBrowserExtensions`.
    pub fn list_browser_extensions(&self) -> Result<Vec<InstalledExtensionInfo>, WebViewError> {
        let profile7: ICoreWebView2Profile7 = self
            .raw_profile()?
            .cast()
            .map_err(|err| com_err("cast ICoreWebView2Profile7", err))?;
        let slot: AsyncSlot<Vec<InstalledExtensionInfo>> = Rc::new(RefCell::new(None));
        let slot_cb = Rc::clone(&slot);

        let handler =
            ProfileGetBrowserExtensionsCompletedHandler::create(Box::new(move |hr, list_opt| {
                let outcome = match hr {
                    Ok(()) => match list_opt {
                        Some(list) => {
                            let mut count = 0u32;
                            // SAFETY: Reading count and elements from `ICoreWebView2BrowserExtensionList`.
                            if let Err(err) = unsafe { list.Count(&mut count) } {
                                Err(com_err("ICoreWebView2BrowserExtensionList::Count", err))
                            } else {
                                let mut items = Vec::with_capacity(count as usize);
                                for idx in 0..count {
                                    if let Ok(ext) = unsafe { list.GetValueAtIndex(idx) }
                                        && let Ok(info) = read_extension_info(&ext)
                                    {
                                        items.push(info);
                                    }
                                }
                                Ok(items)
                            }
                        }
                        None => Ok(Vec::new()),
                    },
                    Err(err) => Err(WebViewError::ExtensionOperationFailed(format!(
                        "GetBrowserExtensions failed: {err}"
                    ))),
                };
                *slot_cb.borrow_mut() = Some(outcome);
                Ok(())
            }));

        // SAFETY: Calling `GetBrowserExtensions` on live `ICoreWebView2Profile7`.
        unsafe { profile7.GetBrowserExtensions(&handler) }
            .map_err(|err| com_err("GetBrowserExtensions", err))?;

        pump_until_ready(&slot, DEFAULT_COM_TIMEOUT, "GetBrowserExtensions")?
    }

    /// Enables or disables a browser extension by ID.
    pub fn set_browser_extension_enabled(
        &mut self,
        extension_id: &str,
        enabled: bool,
    ) -> Result<(), WebViewError> {
        let ext = self.find_raw_extension(extension_id)?;
        let slot: Rc<RefCell<Option<Result<(), WebViewError>>>> = Rc::new(RefCell::new(None));
        let slot_cb = Rc::clone(&slot);
        let handler = BrowserExtensionEnableCompletedHandler::create(Box::new(move |hr| {
            *slot_cb.borrow_mut() = Some(hr.map_err(|e| {
                WebViewError::ExtensionOperationFailed(format!("Extension::Enable failed: {e}"))
            }));
            Ok(())
        }));
        // SAFETY: Calling `Enable` on live `ICoreWebView2BrowserExtension`.
        unsafe { ext.Enable(enabled, &handler) }
            .map_err(|err| com_err("ICoreWebView2BrowserExtension::Enable", err))?;
        pump_until_ready(&slot, DEFAULT_COM_TIMEOUT, "Extension::Enable")?
    }

    /// Removes a browser extension by ID.
    pub fn remove_browser_extension(&mut self, extension_id: &str) -> Result<(), WebViewError> {
        let ext = self.find_raw_extension(extension_id)?;
        let slot: Rc<RefCell<Option<Result<(), WebViewError>>>> = Rc::new(RefCell::new(None));
        let slot_cb = Rc::clone(&slot);
        let handler = BrowserExtensionRemoveCompletedHandler::create(Box::new(move |hr| {
            *slot_cb.borrow_mut() = Some(hr.map_err(|e| {
                WebViewError::ExtensionOperationFailed(format!("Extension::Remove failed: {e}"))
            }));
            Ok(())
        }));
        // SAFETY: Calling `Remove` on live `ICoreWebView2BrowserExtension`.
        unsafe { ext.Remove(&handler) }
            .map_err(|err| com_err("ICoreWebView2BrowserExtension::Remove", err))?;
        pump_until_ready(&slot, DEFAULT_COM_TIMEOUT, "Extension::Remove")?
    }

    fn find_raw_extension(
        &self,
        extension_id: &str,
    ) -> Result<
        webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2BrowserExtension,
        WebViewError,
    > {
        let profile7: ICoreWebView2Profile7 = self
            .raw_profile()?
            .cast()
            .map_err(|err| com_err("cast ICoreWebView2Profile7", err))?;
        let target_id = extension_id.to_owned();
        let slot: AsyncSlot<
            webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2BrowserExtension,
        > = Rc::new(RefCell::new(None));
        let slot_cb = Rc::clone(&slot);

        let handler =
            ProfileGetBrowserExtensionsCompletedHandler::create(Box::new(move |hr, list_opt| {
                let outcome = match hr {
                    Ok(()) => match list_opt {
                        Some(list) => {
                            let mut count = 0u32;
                            let _ = unsafe { list.Count(&mut count) };
                            let mut found = None;
                            for idx in 0..count {
                                if let Ok(ext) = unsafe { list.GetValueAtIndex(idx) } {
                                    let mut id_ptr = PWSTR::null();
                                    if unsafe { ext.Id(&mut id_ptr) }.is_ok()
                                        && take_co_task_mem_string(id_ptr) == target_id
                                    {
                                        found = Some(ext);
                                        break;
                                    }
                                }
                            }
                            found.ok_or_else(|| {
                                WebViewError::ExtensionOperationFailed(format!(
                                    "extension `{target_id}` not found"
                                ))
                            })
                        }
                        None => Err(WebViewError::ExtensionOperationFailed(format!(
                            "extension `{target_id}` not found"
                        ))),
                    },
                    Err(err) => Err(WebViewError::ExtensionOperationFailed(format!(
                        "GetBrowserExtensions failed: {err}"
                    ))),
                };
                *slot_cb.borrow_mut() = Some(outcome);
                Ok(())
            }));

        unsafe { profile7.GetBrowserExtensions(&handler) }
            .map_err(|err| com_err("GetBrowserExtensions", err))?;
        pump_until_ready(&slot, DEFAULT_COM_TIMEOUT, "GetBrowserExtensions")?
    }
}

impl Drop for WinWebViewController {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

impl WebViewController for WinWebViewController {
    fn set_bounds(&mut self, bounds: PhysicalRect) -> Result<(), WebViewError> {
        let controller = self.raw_controller()?;
        let rect = RECT {
            left: bounds.left,
            top: bounds.top,
            right: bounds.right,
            bottom: bounds.bottom,
        };
        // SAFETY: Setting physical pixel bounds on live `ICoreWebView2Controller`.
        unsafe { controller.SetBounds(rect) }.map_err(|err| com_err("SetBounds", err))?;
        self.set_bounds_calls = self.set_bounds_calls.saturating_add(1);
        Ok(())
    }

    fn notify_parent_window_position_changed(&mut self) -> Result<(), WebViewError> {
        let controller = self.raw_controller()?;
        // SAFETY: Notifying WebView2 of parent window position change.
        unsafe { controller.NotifyParentWindowPositionChanged() }
            .map_err(|err| com_err("NotifyParentWindowPositionChanged", err))?;
        self.notify_position_calls = self.notify_position_calls.saturating_add(1);
        Ok(())
    }

    fn set_visible(&mut self, visible: bool) -> Result<(), WebViewError> {
        let controller = self.raw_controller()?;
        // SAFETY: Updating visibility on live `ICoreWebView2Controller`.
        unsafe { controller.SetIsVisible(visible) }.map_err(|err| com_err("SetIsVisible", err))
    }

    fn focus(&mut self) -> Result<(), WebViewError> {
        let controller = self.raw_controller()?;
        // SAFETY: Moving focus programmatically into WebView2.
        unsafe { controller.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC) }
            .map_err(|err| com_err("MoveFocus", err))
    }

    fn navigate(&mut self, url: &str) -> Result<(), WebViewError> {
        let core = self.raw_core()?;
        let wide = HSTRING::from(url);
        // SAFETY: Navigating to valid UTF-16 URL string.
        unsafe { core.Navigate(PCWSTR(wide.as_ptr())) }
            .map_err(|err| WebViewError::NavigationFailed(format!("Navigate({url}): {err}")))
    }

    fn reload(&mut self) -> Result<(), WebViewError> {
        let core = self.raw_core()?;
        unsafe { core.Reload() }.map_err(|err| com_err("Reload", err))
    }

    fn stop(&mut self) -> Result<(), WebViewError> {
        let core = self.raw_core()?;
        unsafe { core.Stop() }.map_err(|err| com_err("Stop", err))
    }

    fn go_back(&mut self) -> Result<(), WebViewError> {
        let core = self.raw_core()?;
        unsafe { core.GoBack() }.map_err(|err| com_err("GoBack", err))
    }

    fn go_forward(&mut self) -> Result<(), WebViewError> {
        let core = self.raw_core()?;
        unsafe { core.GoForward() }.map_err(|err| com_err("GoForward", err))
    }

    fn can_go_back(&self) -> bool {
        self.state.borrow().can_go_back
    }

    fn can_go_forward(&self) -> bool {
        self.state.borrow().can_go_forward
    }

    fn current_url(&self) -> Option<&str> {
        // Cached in RefCell; trait signature returns Option<&str> so we cannot borrow across return.
        // Callers needing the live URL can also read `SourceChanged` events or `execute_script("location.href")`.
        None
    }

    fn document_title(&self) -> Option<&str> {
        None
    }

    fn execute_script(&mut self, script: &str) -> Result<String, WebViewError> {
        let core = self.raw_core()?;
        let wide = HSTRING::from(script);
        let slot: Rc<RefCell<Option<Result<String, WebViewError>>>> = Rc::new(RefCell::new(None));
        let slot_cb = Rc::clone(&slot);
        let handler = ExecuteScriptCompletedHandler::create(Box::new(move |hr, result_str| {
            let outcome = hr
                .map(|()| result_str)
                .map_err(|e| WebViewError::ScriptExecutionFailed(e.to_string()));
            *slot_cb.borrow_mut() = Some(outcome);
            Ok(())
        }));
        // SAFETY: Executing JS on live `ICoreWebView2`.
        unsafe { core.ExecuteScript(PCWSTR(wide.as_ptr()), &handler) }
            .map_err(|err| WebViewError::ScriptExecutionFailed(err.to_string()))?;
        pump_until_ready(&slot, DEFAULT_COM_TIMEOUT, "ExecuteScript")?
    }

    fn add_script_to_execute_on_document_created(
        &mut self,
        script: &str,
    ) -> Result<String, WebViewError> {
        let core = self.raw_core()?;
        let wide = HSTRING::from(script);
        let slot: Rc<RefCell<Option<Result<String, WebViewError>>>> = Rc::new(RefCell::new(None));
        let slot_cb = Rc::clone(&slot);
        let handler =
            AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(move |hr, id| {
                let outcome = hr
                    .map(|()| id)
                    .map_err(|e| WebViewError::ScriptExecutionFailed(e.to_string()));
                *slot_cb.borrow_mut() = Some(outcome);
                Ok(())
            }));
        // SAFETY: Registering document-start script on live `ICoreWebView2`.
        unsafe { core.AddScriptToExecuteOnDocumentCreated(PCWSTR(wide.as_ptr()), &handler) }
            .map_err(|err| WebViewError::ScriptExecutionFailed(err.to_string()))?;
        pump_until_ready(
            &slot,
            DEFAULT_COM_TIMEOUT,
            "AddScriptToExecuteOnDocumentCreated",
        )?
    }

    fn remove_script_to_execute_on_document_created(
        &mut self,
        script_id: &str,
    ) -> Result<(), WebViewError> {
        let core = self.raw_core()?;
        let wide = HSTRING::from(script_id);
        // SAFETY: Removing previously registered document-start script ID.
        unsafe { core.RemoveScriptToExecuteOnDocumentCreated(PCWSTR(wide.as_ptr())) }
            .map_err(|err| com_err("RemoveScriptToExecuteOnDocumentCreated", err))
    }

    fn call_devtools_protocol_method(
        &mut self,
        method: &str,
        parameters_json: &str,
    ) -> Result<String, WebViewError> {
        let core = self.raw_core()?;
        let method_w = HSTRING::from(method);
        let params_w = HSTRING::from(parameters_json);
        let method_name = method.to_owned();
        let slot: Rc<RefCell<Option<Result<String, WebViewError>>>> = Rc::new(RefCell::new(None));
        let slot_cb = Rc::clone(&slot);
        let handler =
            CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |hr, result| {
                let outcome =
                    hr.map(|()| result)
                        .map_err(|e| WebViewError::DevToolsProtocolFailed {
                            method: method_name.clone(),
                            message: e.to_string(),
                        });
                *slot_cb.borrow_mut() = Some(outcome);
                Ok(())
            }));
        // SAFETY: Calling CDP method on live `ICoreWebView2`.
        unsafe {
            core.CallDevToolsProtocolMethod(
                PCWSTR(method_w.as_ptr()),
                PCWSTR(params_w.as_ptr()),
                &handler,
            )
        }
        .map_err(|err| WebViewError::DevToolsProtocolFailed {
            method: method.to_owned(),
            message: err.to_string(),
        })?;
        pump_until_ready(&slot, DEFAULT_COM_TIMEOUT, "CallDevToolsProtocolMethod")?
    }

    fn set_zoom_factor(&mut self, factor: f64) -> Result<(), WebViewError> {
        let controller = self.raw_controller()?;
        unsafe { controller.SetZoomFactor(factor) }.map_err(|err| com_err("SetZoomFactor", err))?;
        self.state.borrow_mut().zoom_factor = factor;
        Ok(())
    }

    fn zoom_factor(&self) -> f64 {
        self.state.borrow().zoom_factor
    }

    fn set_muted(&mut self, muted: bool) -> Result<(), WebViewError> {
        let core8: ICoreWebView2_8 = self
            .raw_core()?
            .cast()
            .map_err(|err| com_err("cast ICoreWebView2_8", err))?;
        unsafe { core8.SetIsMuted(muted) }.map_err(|err| com_err("SetIsMuted", err))?;
        self.state.borrow_mut().is_muted = muted;
        Ok(())
    }

    fn is_muted(&self) -> bool {
        self.state.borrow().is_muted
    }

    fn set_preferred_color_scheme(
        &mut self,
        scheme: WebViewColorScheme,
    ) -> Result<(), WebViewError> {
        let profile = self.raw_profile()?;
        let raw_scheme = match scheme {
            WebViewColorScheme::Auto => COREWEBVIEW2_PREFERRED_COLOR_SCHEME_AUTO,
            WebViewColorScheme::Light => COREWEBVIEW2_PREFERRED_COLOR_SCHEME_LIGHT,
            WebViewColorScheme::Dark => COREWEBVIEW2_PREFERRED_COLOR_SCHEME_DARK,
        };
        unsafe { profile.SetPreferredColorScheme(raw_scheme) }
            .map_err(|err| com_err("SetPreferredColorScheme", err))
    }

    fn set_default_background_color(&mut self, rgba: u32) -> Result<(), WebViewError> {
        let ctrl2: ICoreWebView2Controller2 = self
            .raw_controller()?
            .cast()
            .map_err(|err| com_err("cast ICoreWebView2Controller2", err))?;
        let color = COREWEBVIEW2_COLOR {
            R: ((rgba >> 24) & 0xFF) as u8,
            G: ((rgba >> 16) & 0xFF) as u8,
            B: ((rgba >> 8) & 0xFF) as u8,
            A: (rgba & 0xFF) as u8,
        };
        unsafe { ctrl2.SetDefaultBackgroundColor(color) }
            .map_err(|err| com_err("SetDefaultBackgroundColor", err))
    }

    fn try_suspend(&mut self) -> Result<bool, WebViewError> {
        let core3: ICoreWebView2_3 = self
            .raw_core()?
            .cast()
            .map_err(|err| com_err("cast ICoreWebView2_3", err))?;
        let slot: Rc<RefCell<Option<Result<bool, WebViewError>>>> = Rc::new(RefCell::new(None));
        let slot_cb = Rc::clone(&slot);
        let handler = TrySuspendCompletedHandler::create(Box::new(move |hr, is_successful| {
            let outcome = hr
                .map(|()| is_successful)
                .map_err(|e| wv2_err("TrySuspend", e.into()));
            *slot_cb.borrow_mut() = Some(outcome);
            Ok(())
        }));
        unsafe { core3.TrySuspend(&handler) }.map_err(|err| com_err("TrySuspend", err))?;
        pump_until_ready(&slot, DEFAULT_COM_TIMEOUT, "TrySuspend")?
    }

    fn resume(&mut self) -> Result<(), WebViewError> {
        let core3: ICoreWebView2_3 = self
            .raw_core()?
            .cast()
            .map_err(|err| com_err("cast ICoreWebView2_3", err))?;
        unsafe { core3.Resume() }.map_err(|err| com_err("Resume", err))
    }

    fn find_in_page(&mut self, options: &FindInPageOptions) -> Result<(), WebViewError> {
        let term_json = serde_json::to_string(&options.find_term)
            .map_err(|err| WebViewError::FindFailed(err.to_string()))?;
        let script = format!(
            "window.find({term_json}, {}, {}, true, false, false, false)",
            options.is_case_sensitive, options.backwards
        );
        let _ = self.execute_script(&script)?;
        Ok(())
    }

    fn stop_find_in_page(&mut self) -> Result<(), WebViewError> {
        let _ = self.execute_script(
            "(() => { try { window.getSelection()?.removeAllRanges(); } catch (_) {} })()",
        )?;
        Ok(())
    }

    fn open_devtools(&mut self) -> Result<(), WebViewError> {
        let core = self.raw_core()?;
        unsafe { core.OpenDevToolsWindow() }.map_err(|err| com_err("OpenDevToolsWindow", err))
    }

    fn clear_browsing_data(&mut self) -> Result<(), WebViewError> {
        let profile2: ICoreWebView2Profile2 = self
            .raw_profile()?
            .cast()
            .map_err(|err| com_err("cast ICoreWebView2Profile2", err))?;
        let slot: Rc<RefCell<Option<Result<(), WebViewError>>>> = Rc::new(RefCell::new(None));
        let slot_cb = Rc::clone(&slot);
        let handler = ClearBrowsingDataCompletedHandler::create(Box::new(move |hr| {
            *slot_cb.borrow_mut() = Some(hr.map_err(|e| wv2_err("ClearBrowsingData", e.into())));
            Ok(())
        }));
        unsafe {
            profile2.ClearBrowsingData(COREWEBVIEW2_BROWSING_DATA_KINDS_ALL_PROFILE, &handler)
        }
        .map_err(|err| com_err("ClearBrowsingData", err))?;
        pump_until_ready(&slot, DEFAULT_COM_TIMEOUT, "ClearBrowsingData")?
    }

    fn poll_events(&mut self) -> Vec<WebViewEvent> {
        self.state.borrow_mut().events.drain(..).collect()
    }

    fn close(&mut self) -> Result<(), WebViewError> {
        self.state.borrow_mut().tracked_frames.clear();
        self.core = None;
        if let Some(controller) = self.controller.take() {
            if let Some(token) = self.zoom_factor_token.take() {
                let _ = unsafe { controller.remove_ZoomFactorChanged(token) };
            }
            // SAFETY: Closing `ICoreWebView2Controller` outside of `ProcessFailed` callback.
            let _ = unsafe { controller.Close() };
        }
        Ok(())
    }
}

/// Registers `AdBlockYouTubeRuntime` on `core`, preserving `youtube_runtime_generation`
/// stale-completion cleanup and guaranteeing that any held `ICoreWebView2Deferral`s
/// (both `deferral` and any queued `youtube_runtime_pending_deferrals`) are always completed
/// on both `Ok` and `Err` paths so a navigation can never hang.
fn attach_youtube_runtime_with_deferral(
    core: &ICoreWebView2,
    state: &Rc<RefCell<SharedControllerState>>,
    control_channel: &str,
    attach_gen: u64,
    deferral: Option<ICoreWebView2Deferral>,
) {
    let script_source = adblock_youtube_runtime(control_channel);
    let h_script = HSTRING::from(script_source);
    let st_done = Rc::clone(state);
    let core_done = core.clone();
    let def_for_cb = deferral.clone();
    let completed = AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(
        move |hr, id_pwstr| {
            let (stale, pending_deferrals) = {
                let mut s = st_done.borrow_mut();
                let stale = if hr.is_ok() {
                    let id = id_pwstr.to_string();
                    if s.youtube_runtime_attached && s.youtube_runtime_generation == attach_gen {
                        s.youtube_runtime_script_id.replace(id)
                    } else {
                        Some(id)
                    }
                } else {
                    if s.youtube_runtime_generation == attach_gen {
                        s.youtube_runtime_attached = false;
                    }
                    None
                };
                let pending = std::mem::take(&mut s.youtube_runtime_pending_deferrals);
                (stale, pending)
            };

            if let Some(def) = def_for_cb.as_ref() {
                let _ = unsafe { def.Complete() };
            }
            for def in pending_deferrals {
                let _ = unsafe { def.Complete() };
            }
            if let Some(stale_id) = stale {
                let h_id = HSTRING::from(stale_id);
                let _ = unsafe { core_done.RemoveScriptToExecuteOnDocumentCreated(&h_id) };
            }
            Ok(())
        },
    ));

    // SAFETY: Invoking `AddScriptToExecuteOnDocumentCreated` on STA thread outside any `RefCell` borrow.
    if unsafe { core.AddScriptToExecuteOnDocumentCreated(&h_script, &completed) }.is_err() {
        let pending_deferrals = {
            let mut s = state.borrow_mut();
            if s.youtube_runtime_generation == attach_gen {
                s.youtube_runtime_attached = false;
            }
            std::mem::take(&mut s.youtube_runtime_pending_deferrals)
        };
        if let Some(def) = deferral {
            let _ = unsafe { def.Complete() };
        }
        for def in pending_deferrals {
            let _ = unsafe { def.Complete() };
        }
    }
}

fn wire_core_events(
    controller: &ICoreWebView2Controller,
    core: &ICoreWebView2,
    state: &Rc<RefCell<SharedControllerState>>,
) -> Result<Option<i64>, WebViewError> {
    let mut token = 0i64;

    // NavigationStarting
    {
        let st = Rc::clone(state);
        let handler = NavigationStartingEventHandler::create(Box::new(move |sender, args| {
            if let Some(args) = args {
                let mut uri_ptr = PWSTR::null();
                let uri = if unsafe { args.Uri(&mut uri_ptr) }.is_ok() {
                    take_co_task_mem_string(uri_ptr)
                } else {
                    String::new()
                };
                let mut user_init = BOOL::default();
                let _ = unsafe { args.IsUserInitiated(&mut user_init) };
                let mut redirected = BOOL::default();
                let _ = unsafe { args.IsRedirected(&mut redirected) };

                // Synchronously track YouTube host boundary transitions before document creation
                // so in-page links (e.g., Google Search -> YouTube) get `AdBlockYouTubeRuntime`
                // on the very first YouTube document load without redundant COM churn.
                let (transition, control_channel, detach_id, attach_gen, stale_deferrals) = {
                    let mut s = st.borrow_mut();
                    s.current_url = Some(uri.clone());
                    let transition = compute_youtube_runtime_transition(
                        s.youtube_runtime_attached,
                        &uri,
                        s.adblock_enabled,
                        &s.adblock_exception_hosts,
                    );
                    let mut detach_id = None;
                    let mut attach_gen = 0u64;
                    let mut stale_deferrals = Vec::new();
                    match transition {
                        YouTubeRuntimeTransition::Attach => {
                            s.youtube_runtime_attached = true;
                            s.youtube_runtime_generation =
                                s.youtube_runtime_generation.wrapping_add(1);
                            attach_gen = s.youtube_runtime_generation;
                        }
                        YouTubeRuntimeTransition::Detach => {
                            s.youtube_runtime_attached = false;
                            s.youtube_runtime_generation =
                                s.youtube_runtime_generation.wrapping_add(1);
                            detach_id = s.youtube_runtime_script_id.take();
                            stale_deferrals =
                                std::mem::take(&mut s.youtube_runtime_pending_deferrals);
                        }
                        YouTubeRuntimeTransition::NoChange => {}
                    }
                    let ch = s.adblock_control_channel.clone();
                    s.push_event(WebViewEvent::NavigationStarting {
                        uri,
                        is_user_initiated: user_init.as_bool(),
                        is_redirected: redirected.as_bool(),
                    });
                    (transition, ch, detach_id, attach_gen, stale_deferrals)
                };

                for def in stale_deferrals {
                    let _ = unsafe { def.Complete() };
                }

                if let Some(core) = sender {
                    match transition {
                        YouTubeRuntimeTransition::Attach => {
                            attach_youtube_runtime_with_deferral(
                                &core,
                                &st,
                                &control_channel,
                                attach_gen,
                                None,
                            );
                        }
                        YouTubeRuntimeTransition::Detach => {
                            if let Some(old_id) = detach_id {
                                let h_id = HSTRING::from(old_id);
                                let _ = unsafe {
                                    core.RemoveScriptToExecuteOnDocumentCreated(&h_id)
                                };
                            }
                        }
                        YouTubeRuntimeTransition::NoChange => {}
                    }
                }
            }
            Ok(())
        }));
        unsafe { core.add_NavigationStarting(&handler, &mut token) }
            .map_err(|err| com_err("add_NavigationStarting", err))?;
    }

    // NavigationCompleted
    {
        let st = Rc::clone(state);
        let handler = NavigationCompletedEventHandler::create(Box::new(move |_sender, args| {
            if let Some(args) = args {
                let mut is_success = BOOL::default();
                let _ = unsafe { args.IsSuccess(&mut is_success) };
                let mut err_status = Default::default();
                let web_error_status = if !is_success.as_bool()
                    && unsafe { args.WebErrorStatus(&mut err_status) }.is_ok()
                {
                    Some(format!("{err_status:?}"))
                } else {
                    None
                };
                st.borrow_mut().push_event(WebViewEvent::NavigationCompleted {
                        is_success: is_success.as_bool(),
                        web_error_status,
                    });
            }
            Ok(())
        }));
        unsafe { core.add_NavigationCompleted(&handler, &mut token) }
            .map_err(|err| com_err("add_NavigationCompleted", err))?;
    }

    // SourceChanged
    {
        let st = Rc::clone(state);
        let handler = SourceChangedEventHandler::create(Box::new(move |sender, args| {
            let uri = sender
                .and_then(|c| {
                    let mut ptr = PWSTR::null();
                    unsafe { c.Source(&mut ptr) }
                        .ok()
                        .map(|()| take_co_task_mem_string(ptr))
                })
                .unwrap_or_default();
            let mut is_new_doc = BOOL::default();
            if let Some(args) = args {
                let _ = unsafe { args.IsNewDocument(&mut is_new_doc) };
            }
            let mut s = st.borrow_mut();
            if !uri.is_empty() {
                s.current_url = Some(uri.clone());
            }
            s.push_event(WebViewEvent::SourceChanged {
                is_new_document: is_new_doc.as_bool(),
                uri,
            });
            Ok(())
        }));
        unsafe { core.add_SourceChanged(&handler, &mut token) }
            .map_err(|err| com_err("add_SourceChanged", err))?;
    }

    // DocumentTitleChanged
    {
        let st = Rc::clone(state);
        let handler = DocumentTitleChangedEventHandler::create(Box::new(move |sender, _args| {
            if let Some(c) = sender {
                let mut ptr = PWSTR::null();
                if unsafe { c.DocumentTitle(&mut ptr) }.is_ok() {
                    let title = take_co_task_mem_string(ptr);
                    let mut s = st.borrow_mut();
                    s.document_title = Some(title.clone());
                    s.push_event(WebViewEvent::DocumentTitleChanged { title });
                }
            }
            Ok(())
        }));
        unsafe { core.add_DocumentTitleChanged(&handler, &mut token) }
            .map_err(|err| com_err("add_DocumentTitleChanged", err))?;
    }

    // HistoryChanged
    {
        let st = Rc::clone(state);
        let handler = HistoryChangedEventHandler::create(Box::new(move |sender, _args| {
            if let Some(c) = sender {
                let mut back = BOOL::default();
                let mut fwd = BOOL::default();
                let _ = unsafe { c.CanGoBack(&mut back) };
                let _ = unsafe { c.CanGoForward(&mut fwd) };
                let can_go_back = back.as_bool();
                let can_go_forward = fwd.as_bool();
                let mut s = st.borrow_mut();
                s.can_go_back = can_go_back;
                s.can_go_forward = can_go_forward;
                s.push_event(WebViewEvent::HistoryChanged {
                    can_go_back,
                    can_go_forward,
                });
            }
            Ok(())
        }));
        unsafe { core.add_HistoryChanged(&handler, &mut token) }
            .map_err(|err| com_err("add_HistoryChanged", err))?;
    }

    // COM Crash Guard #1: ProcessFailed — NEVER call controller.Close() synchronously here.
    {
        let st = Rc::clone(state);
        let handler = ProcessFailedEventHandler::create(Box::new(move |_sender, args| {
            let mut raw_kind = COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED;
            if let Some(args) = args {
                let _ = unsafe { args.ProcessFailedKind(&mut raw_kind) };
            }
            let kind = map_process_failed_kind(raw_kind);
            let mut s = st.borrow_mut();
            s.deferred_recoveries.push_back(kind);
            s.push_event(WebViewEvent::ProcessFailed { kind });
            Ok(())
        }));
        unsafe { core.add_ProcessFailed(&handler, &mut token) }
            .map_err(|err| com_err("add_ProcessFailed", err))?;
    }

    // WebMessageReceived (with Chrome Web Store origin + per-tab token check, disabled in Private mode)
    {
        let st = Rc::clone(state);
        let handler = WebMessageReceivedEventHandler::create(Box::new(move |_sender, args| {
            if let Some(args) = args {
                let mut src_ptr = PWSTR::null();
                let source = if unsafe { args.Source(&mut src_ptr) }.is_ok() {
                    take_co_task_mem_string(src_ptr)
                } else {
                    String::new()
                };
                let mut msg_ptr = PWSTR::null();
                let message = if unsafe { args.TryGetWebMessageAsString(&mut msg_ptr) }.is_ok() {
                    take_co_task_mem_string(msg_ptr)
                } else {
                    String::new()
                };
                let mut s = st.borrow_mut();
                let page_url = s.current_url.clone().or_else(|| Some(source.clone()));
                if let Some(ext_id) = s.chrome_store_channel.verify_chrome_store_web_message(
                    page_url.as_deref(),
                    Some(source.as_str()),
                    &message,
                ) {
                    s.verified_store_installs.push_back(ext_id);
                }
                s.push_event(WebViewEvent::WebMessageReceived { source, message });
            }
            Ok(())
        }));
        unsafe { core.add_WebMessageReceived(&handler, &mut token) }
            .map_err(|err| com_err("add_WebMessageReceived", err))?;
    }

    // PermissionRequested
    {
        let st = Rc::clone(state);
        let handler = PermissionRequestedEventHandler::create(Box::new(move |_sender, args| {
            if let Some(args) = args {
                let mut uri_ptr = PWSTR::null();
                let origin = if unsafe { args.Uri(&mut uri_ptr) }.is_ok() {
                    take_co_task_mem_string(uri_ptr)
                } else {
                    String::new()
                };
                let mut raw_kind = COREWEBVIEW2_PERMISSION_KIND(0);
                let _ = unsafe { args.PermissionKind(&mut raw_kind) };
                let mut user_init = BOOL::default();
                let _ = unsafe { args.IsUserInitiated(&mut user_init) };
                let kind = map_permission_kind(raw_kind);
                let mut s = st.borrow_mut();
                s.push_event(WebViewEvent::PermissionRequested {
                    origin,
                    kind,
                    is_user_initiated: user_init.as_bool(),
                });
            }
            Ok(())
        }));
        unsafe { core.add_PermissionRequested(&handler, &mut token) }
            .map_err(|err| com_err("add_PermissionRequested", err))?;
    }

    // COM Crash Guard #2: FrameCreated / Frame.Destroyed — map-only removal on Destroyed, zero COM calls.
    if let Ok(core4) = core.cast::<ICoreWebView2_4>() {
        let st = Rc::clone(state);
        let handler = FrameCreatedEventHandler::create(Box::new(move |_sender, args| {
            if let Some(args) = args
                && let Ok(frame) = unsafe { args.Frame() }
            {
                let frame_key = NEXT_FRAME_KEY.fetch_add(1, Ordering::Relaxed);
                let st_destroyed = Rc::clone(&st);
                let destroyed_handler =
                    FrameDestroyedEventHandler::create(Box::new(move |_frame, _args| {
                        // COM Crash Guard #2: ONLY remove from Rust map; NEVER call COM on `_frame`.
                        st_destroyed.borrow_mut().tracked_frames.remove(&frame_key);
                        Ok(())
                    }));
                let mut ftoken = 0i64;
                if unsafe { frame.add_Destroyed(&destroyed_handler, &mut ftoken) }.is_ok() {
                    st.borrow_mut().tracked_frames.insert(frame_key, frame);
                }
            }
            Ok(())
        }));
        let _ = unsafe { core4.add_FrameCreated(&handler, &mut token) };

        // DownloadStarting (intercepts Chrome Web Store CRX downloads when not in Private mode)
        let st_dl = Rc::clone(state);
        let dl_handler = DownloadStartingEventHandler::create(Box::new(move |_sender, args| {
            if let Some(args) = args
                && let Ok(op) = unsafe { args.DownloadOperation() }
            {
                let mut uri_ptr = PWSTR::null();
                let uri = if unsafe { op.Uri(&mut uri_ptr) }.is_ok() {
                    take_co_task_mem_string(uri_ptr)
                } else {
                    String::new()
                };
                let mut path_ptr = PWSTR::null();
                let result_file_path = if unsafe { args.ResultFilePath(&mut path_ptr) }.is_ok() {
                    take_co_task_mem_string(path_ptr)
                } else {
                    String::new()
                };
                let mut s = st_dl.borrow_mut();
                let page_url = s.current_url.clone();
                let mut cancelled_for_cws = false;
                if let Some(ext_id) = s
                    .chrome_store_channel
                    .match_chrome_store_download(page_url.as_deref(), Some(uri.as_str()))
                {
                    let _ = unsafe { args.SetCancel(true) };
                    s.verified_store_installs.push_back(ext_id);
                    cancelled_for_cws = true;
                }
                let id = NEXT_DOWNLOAD_ID.fetch_add(1, Ordering::Relaxed);
                if !cancelled_for_cws {
                    s.active_downloads.insert(id, op);
                }
                s.push_event(WebViewEvent::DownloadStarting(DownloadEvent {
                        id,
                        uri,
                        result_file_path,
                        state: DownloadState::InProgress,
                        bytes_received: 0,
                        total_bytes_to_receive: None,
                        can_resume: false,
                        interrupt_reason: None,
                        estimated_end_time: None,
                    }));
            }
            Ok(())
        }));
        let _ = unsafe { core4.add_DownloadStarting(&dl_handler, &mut token) };
    }

    // Audio / Mute (`ICoreWebView2_8`)
    if let Ok(core8) = core.cast::<ICoreWebView2_8>() {
        let st_audio = Rc::clone(state);
        let audio_handler =
            IsDocumentPlayingAudioChangedEventHandler::create(Box::new(move |sender, _args| {
                if let Some(c) = sender
                    && let Ok(c8) = c.cast::<ICoreWebView2_8>()
                {
                    let mut playing = BOOL::default();
                    if unsafe { c8.IsDocumentPlayingAudio(&mut playing) }.is_ok() {
                        let is_playing = playing.as_bool();
                        let mut s = st_audio.borrow_mut();
                        s.is_playing_audio = is_playing;
                        s.push_event(WebViewEvent::IsDocumentPlayingAudioChanged { is_playing });
                    }
                }
                Ok(())
            }));
        let _ = unsafe { core8.add_IsDocumentPlayingAudioChanged(&audio_handler, &mut token) };

        let st_muted = Rc::clone(state);
        let muted_handler = IsMutedChangedEventHandler::create(Box::new(move |sender, _args| {
            if let Some(c) = sender
                && let Ok(c8) = c.cast::<ICoreWebView2_8>()
            {
                let mut muted = BOOL::default();
                if unsafe { c8.IsMuted(&mut muted) }.is_ok() {
                    let is_muted = muted.as_bool();
                    let mut s = st_muted.borrow_mut();
                    s.is_muted = is_muted;
                    s.push_event(WebViewEvent::IsMutedChanged { is_muted });
                }
            }
            Ok(())
        }));
        let _ = unsafe { core8.add_IsMutedChanged(&muted_handler, &mut token) };
    }

    // FaviconChanged (`ICoreWebView2_15`)
    if let Ok(core15) = core.cast::<ICoreWebView2_15>() {
        let st_fav = Rc::clone(state);
        let fav_handler = FaviconChangedEventHandler::create(Box::new(move |sender, _args| {
            if let Some(c) = sender
                && let Ok(c15) = c.cast::<ICoreWebView2_15>()
            {
                let mut ptr = PWSTR::null();
                if unsafe { c15.FaviconUri(&mut ptr) }.is_ok() {
                    let uri = take_co_task_mem_string(ptr);
                    let mut s = st_fav.borrow_mut();
                    s.favicon_uri = Some(uri.clone());
                    s.push_event(WebViewEvent::FaviconChanged { uri });
                }
            }
            Ok(())
        }));
        let _ = unsafe { core15.add_FaviconChanged(&fav_handler, &mut token) };
    }

    // AcceleratorKeyPressed + MoveFocusRequested on Controller
    {
        let st = Rc::clone(state);
        let handler = AcceleratorKeyPressedEventHandler::create(Box::new(move |_sender, args| {
            if let Some(args) = args {
                let mut kind = COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN;
                let _ = unsafe { args.KeyEventKind(&mut kind) };
                if kind == COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN
                    || kind == COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN
                {
                    let mut vk = 0u32;
                    let _ = unsafe { args.VirtualKey(&mut vk) };
                    let modifiers = current_key_modifiers();
                    let mut s = st.borrow_mut();
                    if let Some(shortcut) = map_virtual_key_to_shortcut(vk, modifiers) {
                        s.routed_shortcuts.push_back(shortcut);
                        let _ = unsafe { args.SetHandled(true) };
                    }
                    s.push_event(WebViewEvent::AcceleratorKeyPressed {
                        virtual_key: vk,
                        modifiers,
                    });
                }
            }
            Ok(())
        }));
        unsafe { controller.add_AcceleratorKeyPressed(&handler, &mut token) }
            .map_err(|err| com_err("add_AcceleratorKeyPressed", err))?;
    }

    {
        let handler = MoveFocusRequestedEventHandler::create(Box::new(move |_sender, args| {
            if let Some(args) = args {
                let _ = unsafe { args.SetHandled(false) };
            }
            Ok(())
        }));
        unsafe { controller.add_MoveFocusRequested(&handler, &mut token) }
            .map_err(|err| com_err("add_MoveFocusRequested", err))?;
    }

    let mut zoom_token = 0i64;
    let zoom_factor_token = {
        let st = Rc::clone(state);
        let handler = ZoomFactorChangedEventHandler::create(Box::new(move |sender, _args| {
            if let Some(ctrl) = sender {
                let mut factor = 1.0_f64;
                if unsafe { ctrl.ZoomFactor(&mut factor) }.is_ok() && factor.is_finite() {
                    let mut s = st.borrow_mut();
                    s.zoom_factor = factor;
                    s.push_event(WebViewEvent::ZoomFactorChanged {
                        zoom_factor: factor,
                    });
                }
            }
            Ok(())
        }));
        if unsafe { controller.add_ZoomFactorChanged(&handler, &mut zoom_token) }.is_ok() {
            Some(zoom_token)
        } else {
            None
        }
    };

    Ok(zoom_factor_token)
}

fn current_key_modifiers() -> KeyModifiers {
    // SAFETY: `GetKeyState` queries virtual key toggle/down state on the current thread.
    let ctrl = unsafe { GetKeyState(i32::from(VK_CONTROL.0)) } < 0;
    let alt = unsafe { GetKeyState(i32::from(VK_MENU.0)) } < 0;
    let shift = unsafe { GetKeyState(i32::from(VK_SHIFT.0)) } < 0;
    KeyModifiers::new(ctrl, alt, shift)
}

fn read_extension_info(
    ext: &webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2BrowserExtension,
) -> Result<InstalledExtensionInfo, WebViewError> {
    let mut id_ptr = PWSTR::null();
    let mut name_ptr = PWSTR::null();
    let mut enabled = BOOL::default();
    // SAFETY: Reading ID, Name, and IsEnabled from a live `ICoreWebView2BrowserExtension`.
    unsafe {
        ext.Id(&mut id_ptr)
            .map_err(|err| com_err("ICoreWebView2BrowserExtension::Id", err))?;
        ext.Name(&mut name_ptr)
            .map_err(|err| com_err("ICoreWebView2BrowserExtension::Name", err))?;
        ext.IsEnabled(&mut enabled)
            .map_err(|err| com_err("ICoreWebView2BrowserExtension::IsEnabled", err))?;
    }
    Ok(InstalledExtensionInfo {
        id: take_co_task_mem_string(id_ptr),
        name: take_co_task_mem_string(name_ptr),
        version: None,
        is_enabled: enabled.as_bool(),
    })
}

fn map_web_resource_context(ctx: COREWEBVIEW2_WEB_RESOURCE_CONTEXT) -> AdBlockResourceType {
    match ctx {
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT => AdBlockResourceType::Document,
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_STYLESHEET => AdBlockResourceType::Stylesheet,
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_IMAGE => AdBlockResourceType::Image,
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_MEDIA => AdBlockResourceType::Media,
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FONT => AdBlockResourceType::Font,
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_SCRIPT => AdBlockResourceType::Script,
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_XML_HTTP_REQUEST => AdBlockResourceType::XmlHttpRequest,
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FETCH => AdBlockResourceType::Fetch,
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_PING => AdBlockResourceType::Ping,
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_WEBSOCKET => AdBlockResourceType::WebSocket,
        _ => AdBlockResourceType::Other,
    }
}

fn map_process_failed_kind(kind: COREWEBVIEW2_PROCESS_FAILED_KIND) -> ProcessFailedKind {
    match kind {
        COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED => {
            ProcessFailedKind::BrowserProcessExited
        }
        COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED => {
            ProcessFailedKind::RenderProcessExited
        }
        COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE => {
            ProcessFailedKind::RenderProcessUnresponsive
        }
        COREWEBVIEW2_PROCESS_FAILED_KIND_FRAME_RENDER_PROCESS_EXITED => {
            ProcessFailedKind::FrameRenderProcessExited
        }
        COREWEBVIEW2_PROCESS_FAILED_KIND_GPU_PROCESS_EXITED => ProcessFailedKind::GpuProcessExited,
        COREWEBVIEW2_PROCESS_FAILED_KIND_UTILITY_PROCESS_EXITED => {
            ProcessFailedKind::UtilityProcessExited
        }
        COREWEBVIEW2_PROCESS_FAILED_KIND_SANDBOX_HELPER_PROCESS_EXITED => {
            ProcessFailedKind::SandboxHelperProcessExited
        }
        COREWEBVIEW2_PROCESS_FAILED_KIND_PPAPI_PLUGIN_PROCESS_EXITED => {
            ProcessFailedKind::PpapiPluginProcessExited
        }
        COREWEBVIEW2_PROCESS_FAILED_KIND_PPAPI_BROKER_PROCESS_EXITED => {
            ProcessFailedKind::PpapiBrokerProcessExited
        }
        _ => ProcessFailedKind::UnknownProcessExited,
    }
}

fn map_permission_kind(kind: COREWEBVIEW2_PERMISSION_KIND) -> PermissionKind {
    match kind {
        COREWEBVIEW2_PERMISSION_KIND_MICROPHONE => PermissionKind::Microphone,
        COREWEBVIEW2_PERMISSION_KIND_CAMERA => PermissionKind::Camera,
        COREWEBVIEW2_PERMISSION_KIND_GEOLOCATION => PermissionKind::Geolocation,
        COREWEBVIEW2_PERMISSION_KIND_NOTIFICATIONS => PermissionKind::Notifications,
        COREWEBVIEW2_PERMISSION_KIND_OTHER_SENSORS => PermissionKind::OtherSensors,
        COREWEBVIEW2_PERMISSION_KIND_CLIPBOARD_READ => PermissionKind::ClipboardRead,
        COREWEBVIEW2_PERMISSION_KIND_MULTIPLE_AUTOMATIC_DOWNLOADS => {
            PermissionKind::MultipleAutomaticDownloads
        }
        COREWEBVIEW2_PERMISSION_KIND_FILE_READ_WRITE => PermissionKind::FileReadWrite,
        COREWEBVIEW2_PERMISSION_KIND_AUTOPLAY => PermissionKind::Autoplay,
        COREWEBVIEW2_PERMISSION_KIND_LOCAL_FONTS => PermissionKind::LocalFonts,
        COREWEBVIEW2_PERMISSION_KIND_MIDI_SYSTEM_EXCLUSIVE_MESSAGES => {
            PermissionKind::MidiSystemExclusiveMessages
        }
        COREWEBVIEW2_PERMISSION_KIND_WINDOW_MANAGEMENT => PermissionKind::WindowManagement,
        _ => PermissionKind::UnknownPermission,
    }
}
