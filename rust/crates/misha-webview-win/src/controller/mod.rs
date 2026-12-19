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
    ICoreWebView2NewWindowRequestedEventArgs, ICoreWebView2Profile,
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
    NavigationStartingEventHandler, NewWindowRequestedEventHandler,
    PermissionRequestedEventHandler, ProcessFailedEventHandler,
    ProfileAddBrowserExtensionCompletedHandler, ProfileGetBrowserExtensionsCompletedHandler,
    SourceChangedEventHandler, TrySuspendCompletedHandler, WebMessageReceivedEventHandler,
    WebResourceRequestedEventHandler, WindowCloseRequestedEventHandler,
    ZoomFactorChangedEventHandler,
};
use windows::Win32::Foundation::{E_INVALIDARG, HWND, RECT};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_MENU, VK_SHIFT};
use windows::Win32::UI::WindowsAndMessaging::{
    BeginDeferWindowPos, DeferWindowPos, EndDeferWindowPos, SWP_NOACTIVATE, SWP_NOZORDER,
};

mod events;
mod extensions;

use events::{attach_youtube_runtime, map_web_resource_context, wire_core_events};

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
/// Pending non-blocking `capture_scroll_snapshot` operation on a WebView2 controller.
pub struct PendingScrollSnapshot {
    slot: Rc<RefCell<Option<Result<ScrollSnapshot, WebViewError>>>>,
}

impl PendingScrollSnapshot {
    /// Polls whether the `ExecuteScript` completion handler has delivered a result.
    pub fn try_complete(&mut self) -> Option<Result<ScrollSnapshot, WebViewError>> {
        self.slot.borrow_mut().take()
    }
}

/// Pending non-blocking `TrySuspend` operation on a WebView2 controller.
pub struct PendingTrySuspend {
    slot: Rc<RefCell<Option<Result<bool, WebViewError>>>>,
}

impl PendingTrySuspend {
    /// Polls whether the `TrySuspend` completion handler has delivered a result.
    pub fn try_complete(&mut self) -> Option<Result<bool, WebViewError>> {
        self.slot.borrow_mut().take()
    }
}

/// Pending non-blocking `Page.getNavigationHistory` CDP call.
pub struct PendingNavigationHistory {
    slot: Rc<RefCell<Option<Result<NavigationHistory, WebViewError>>>>,
}

impl PendingNavigationHistory {
    /// Polls whether `Page.getNavigationHistory` has delivered a parsed result.
    pub fn try_complete(&mut self) -> Option<Result<NavigationHistory, WebViewError>> {
        self.slot.borrow_mut().take()
    }
}

/// Pending non-blocking `GetBrowserExtensions` call.
pub struct PendingExtensionList {
    slot: AsyncSlot<Vec<InstalledExtensionInfo>>,
}

impl PendingExtensionList {
    /// Polls whether `GetBrowserExtensions` has delivered a result.
    pub fn try_complete(&mut self) -> Option<Result<Vec<InstalledExtensionInfo>, WebViewError>> {
        self.slot.borrow_mut().take()
    }
}

/// Deferred WebView2 `NewWindowRequested` event awaiting a newly created MishaWeb tab's
/// `ICoreWebView2` so `window.opener` / `postMessage` (Messenger, Teams, Zoom, OAuth) stays intact.
pub struct PendingNewWindowRequest {
    uri: String,
    is_user_initiated: bool,
    args: ICoreWebView2NewWindowRequestedEventArgs,
    deferral: ICoreWebView2Deferral,
    completed: bool,
}

impl PendingNewWindowRequest {
    /// Returns the requested target URI (may be empty or `about:blank` for scripted popups).
    #[must_use]
    pub fn uri(&self) -> &str {
        &self.uri
    }

    /// Returns whether the popup request was initiated by a user gesture.
    #[must_use]
    pub const fn is_user_initiated(&self) -> bool {
        self.is_user_initiated
    }

    /// Attaches the newly created tab's `ICoreWebView2` via `SetNewWindow`, marks the
    /// request as handled, and completes the deferral so `window.opener` / `postMessage`
    /// remain connected.
    pub fn complete_with_controller(
        mut self,
        target: &WinWebViewController,
    ) -> Result<(), WebViewError> {
        if self.completed {
            return Ok(());
        }
        self.completed = true;
        let res = (|| -> Result<(), WebViewError> {
            let core = target.raw_core()?;
            // SAFETY: Attaching live target `ICoreWebView2` to deferred `NewWindowRequested` args on STA thread.
            unsafe {
                self.args
                    .SetNewWindow(core)
                    .map_err(|err| com_err("NewWindowRequestedEventArgs::SetNewWindow", err))?;
                self.args
                    .SetHandled(true)
                    .map_err(|err| com_err("NewWindowRequestedEventArgs::SetHandled", err))?;
            }
            Ok(())
        })();
        // SAFETY: Always complete the deferral acquired in `NewWindowRequestedEventHandler` so the opener never hangs.
        let _ = unsafe { self.deferral.Complete() };
        res
    }

    /// Marks the request as handled (preventing an external Edge window) and completes the deferral.
    pub fn cancel(&mut self) {
        if self.completed {
            return;
        }
        self.completed = true;
        // SAFETY: Cancelling deferred `NewWindowRequested` on STA thread so no external window spawns.
        unsafe {
            let _ = self.args.SetHandled(true);
            let _ = self.deferral.Complete();
        }
    }
}

impl Drop for PendingNewWindowRequest {
    fn drop(&mut self) {
        self.cancel();
    }
}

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
    pending_new_windows: VecDeque<PendingNewWindowRequest>,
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
    script_guard: ScriptGenerationGuard,
    youtube_runtime_attached: bool,
    youtube_runtime_script_id: Option<String>,
    youtube_runtime_generation: u64,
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
            pending_new_windows: VecDeque::new(),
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
            script_guard: ScriptGenerationGuard::new(),
            youtube_runtime_attached: false,
            youtube_runtime_script_id: None,
            youtube_runtime_generation: 0,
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

    /// Drains deferred `NewWindowRequested` popups so the browser shell can attach a new tab's
    /// `ICoreWebView2` via [`PendingNewWindowRequest::complete_with_controller`].
    pub fn drain_pending_new_window_requests(&mut self) -> Vec<PendingNewWindowRequest> {
        self.state
            .borrow_mut()
            .pending_new_windows
            .drain(..)
            .collect()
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

            // Non-blocking YouTube runtime fallback:
            // `NavigationStarting` normally initiates `AddScriptToExecuteOnDocumentCreated`.
            // If a main-frame `DOCUMENT` request reaches YouTube before registration started,
            // initiate it here without calling `args.GetDeferral()` (holding a `DOCUMENT`
            // deferral deadlocks `AddScriptToExecuteOnDocumentCreated` completion in WebView2).
            if ctx == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT {
                let fallback_attach = {
                    let mut st = state_cb.borrow_mut();
                    if should_attach_youtube_runtime(
                        &uri,
                        st.adblock_enabled,
                        &st.adblock_exception_hosts,
                    ) && !st.youtube_runtime_attached
                        && st.youtube_runtime_script_id.is_none()
                    {
                        st.youtube_runtime_attached = true;
                        st.youtube_runtime_generation =
                            st.youtube_runtime_generation.wrapping_add(1);
                        Some((
                            st.adblock_control_channel.clone(),
                            st.youtube_runtime_generation,
                        ))
                    } else {
                        None
                    }
                };

                if let Some((control_channel, attach_gen)) = fallback_attach
                    && let Some(core) = sender
                {
                    attach_youtube_runtime(&core, &state_cb, &control_channel, attach_gen);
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

    /// Applies generation-guarded document-start scripts synchronously (for standalone tests
    /// and non-GPUI hosts). GPUI UI callers MUST use [`Self::begin_sync_document_start_scripts`]
    /// to avoid re-entrant `pump_until_ready` message pumping.
    pub fn sync_document_start_scripts(
        &mut self,
        target_url: Option<&str>,
        reduce_website_motion: bool,
        adblock_enabled: bool,
        adblock_control_channel: Option<&str>,
        adblock_exception_hosts: &[String],
        user_scripts: &[(&str, &str)],
    ) -> Result<usize, WebViewError> {
        let (generation, stale_ids, dynamic_yt_id) = {
            let mut s = self.state.borrow_mut();
            let (generation, stale_ids) = s.script_guard.advance();
            s.adblock_enabled = adblock_enabled;
            s.adblock_control_channel = adblock_control_channel
                .filter(|ch| !ch.trim().is_empty())
                .unwrap_or("__misha_adblock_control_default")
                .to_owned();
            s.adblock_exception_hosts = adblock_exception_hosts.to_vec();
            s.youtube_runtime_attached = false;
            s.youtube_runtime_generation = s.youtube_runtime_generation.wrapping_add(1);
            (generation, stale_ids, s.youtube_runtime_script_id.take())
        };
        for old_id in stale_ids {
            let _ = self.remove_script_to_execute_on_document_created(&old_id);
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
            let commit_outcome = self.state.borrow_mut().script_guard.commit_script_id(
                entry.kind,
                entry.key,
                entry.generation,
                script_id.clone(),
            );
            match commit_outcome {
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

    /// Starts non-blocking generation-guarded document-start script synchronization without
    /// calling `pump_until_ready` (safe inside GPUI `App` borrows).
    ///
    /// Stale scripts are removed immediately, and each new script is submitted via async
    /// `AddScriptToExecuteOnDocumentCreated` so stale completions clean themselves up.
    pub fn begin_sync_document_start_scripts(
        &mut self,
        target_url: Option<&str>,
        reduce_website_motion: bool,
        adblock_enabled: bool,
        adblock_control_channel: Option<&str>,
        adblock_exception_hosts: &[String],
        user_scripts: &[(&str, &str)],
    ) -> Result<(), WebViewError> {
        let core = self.raw_core()?.clone();
        let (generation, stale_ids, dynamic_yt_id, yt_gen) = {
            let mut s = self.state.borrow_mut();
            let (generation, stale_ids) = s.script_guard.advance();
            s.adblock_enabled = adblock_enabled;
            s.adblock_control_channel = adblock_control_channel
                .filter(|ch| !ch.trim().is_empty())
                .unwrap_or("__misha_adblock_control_default")
                .to_owned();
            s.adblock_exception_hosts = adblock_exception_hosts.to_vec();
            s.youtube_runtime_attached = false;
            s.youtube_runtime_generation = s.youtube_runtime_generation.wrapping_add(1);
            let yt_gen = s.youtube_runtime_generation;
            (
                generation,
                stale_ids,
                s.youtube_runtime_script_id.take(),
                yt_gen,
            )
        };
        for old_id in stale_ids {
            let _ = self.remove_script_to_execute_on_document_created(&old_id);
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

        for entry in entries {
            let is_yt_runtime = entry.kind == DocumentScriptKind::AdBlockYouTubeRuntime;
            if is_yt_runtime {
                let mut s = self.state.borrow_mut();
                if s.youtube_runtime_generation == yt_gen {
                    s.youtube_runtime_attached = true;
                }
            }
            let h_script = HSTRING::from(entry.source);
            let st_cb = Rc::clone(&self.state);
            let core_cb = core.clone();
            let kind = entry.kind;
            let key = entry.key;
            let entry_gen = entry.generation;
            let completed = AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(
                move |hr, id| {
                    let remove_ids = {
                        let mut remove_ids = Vec::new();
                        let mut s = st_cb.borrow_mut();
                        if hr.is_ok() {
                            match s.script_guard.commit_script_id(
                                kind,
                                key.clone(),
                                entry_gen,
                                id.clone(),
                            ) {
                                Ok(replaced) => {
                                    if let Some(old_id) = replaced {
                                        remove_ids.push(old_id);
                                    }
                                    if is_yt_runtime {
                                        if s.youtube_runtime_attached
                                            && s.youtube_runtime_generation == yt_gen
                                        {
                                            s.youtube_runtime_script_id = Some(id);
                                        } else {
                                            let _ = s.script_guard.remove(
                                                DocumentScriptKind::AdBlockYouTubeRuntime,
                                                None,
                                            );
                                            remove_ids.push(id);
                                        }
                                    }
                                }
                                Err(stale) => remove_ids.push(stale),
                            }
                        } else if is_yt_runtime && s.youtube_runtime_generation == yt_gen {
                            s.youtube_runtime_attached = false;
                        }
                        remove_ids
                    };
                    for old_id in remove_ids {
                        let h_id = HSTRING::from(old_id);
                        let _ = unsafe { core_cb.RemoveScriptToExecuteOnDocumentCreated(&h_id) };
                    }
                    Ok(())
                },
            ));
            // SAFETY: Async registration on live `ICoreWebView2` outside any `RefCell` borrow.
            if unsafe { core.AddScriptToExecuteOnDocumentCreated(PCWSTR(h_script.as_ptr()), &completed) }
                .is_err()
                && is_yt_runtime
            {
                let mut s = self.state.borrow_mut();
                if s.youtube_runtime_generation == yt_gen {
                    s.youtube_runtime_attached = false;
                }
            }
        }
        Ok(())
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

    /// Starts a non-blocking CDP `Page.getNavigationHistory` call without pumping messages.
    pub fn begin_get_navigation_history(
        &mut self,
        allow_file_scheme: bool,
    ) -> Result<PendingNavigationHistory, WebViewError> {
        let core = self.raw_core()?.clone();
        let method_w = HSTRING::from("Page.getNavigationHistory");
        let params_w = HSTRING::from("{}");
        let slot: Rc<RefCell<Option<Result<NavigationHistory, WebViewError>>>> =
            Rc::new(RefCell::new(None));
        let slot_cb = Rc::clone(&slot);
        let state_cb = Rc::clone(&self.state);
        let handler =
            CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |hr, result| {
                let outcome = hr
                    .map_err(|e| WebViewError::DevToolsProtocolFailed {
                        method: "Page.getNavigationHistory".to_owned(),
                        message: e.to_string(),
                    })
                    .and_then(|()| NavigationHistory::from_cdp_json(&result, allow_file_scheme));
                *slot_cb.borrow_mut() = Some(outcome);
                state_cb.borrow().notify_wake();
                Ok(())
            }));
        // SAFETY: Async CDP call on live `ICoreWebView2` outside any `RefCell` borrow.
        unsafe {
            core.CallDevToolsProtocolMethod(
                PCWSTR(method_w.as_ptr()),
                PCWSTR(params_w.as_ptr()),
                &handler,
            )
        }
        .map_err(|err| WebViewError::DevToolsProtocolFailed {
            method: "Page.getNavigationHistory".to_owned(),
            message: err.to_string(),
        })?;
        Ok(PendingNavigationHistory { slot })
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

    /// Starts a non-blocking capture of page scroll coordinates (`window.scrollX`, `window.scrollY`).
    pub fn begin_capture_scroll_snapshot(
        &mut self,
    ) -> Result<PendingScrollSnapshot, WebViewError> {
        let core = self.raw_core()?.clone();
        let script = HSTRING::from(
            "(() => JSON.stringify({scroll_x: window.scrollX || 0, scroll_y: window.scrollY || 0}))()",
        );
        let slot: Rc<RefCell<Option<Result<ScrollSnapshot, WebViewError>>>> =
            Rc::new(RefCell::new(None));
        let slot_cb = Rc::clone(&slot);
        let state_cb = Rc::clone(&self.state);
        let handler = ExecuteScriptCompletedHandler::create(Box::new(move |hr, result_json| {
            let outcome = hr
                .map_err(|e| wv2_err("ExecuteScript(scroll_snapshot)", e.into()))
                .and_then(|()| {
                    let inner: String =
                        serde_json::from_str(&result_json).unwrap_or(result_json);
                    serde_json::from_str(&inner).map_err(|err| {
                        WebViewError::ScriptExecutionFailed(format!(
                            "failed to parse scroll snapshot: {err}"
                        ))
                    })
                });
            *slot_cb.borrow_mut() = Some(outcome);
            state_cb.borrow().notify_wake();
            Ok(())
        }));
        // SAFETY: Invoking `ExecuteScript` on live `ICoreWebView2` on the STA thread.
        unsafe { core.ExecuteScript(PCWSTR(script.as_ptr()), &handler) }
            .map_err(|err| com_err("ExecuteScript(scroll_snapshot)", err))?;
        Ok(PendingScrollSnapshot { slot })
    }

    /// Starts a non-blocking `ICoreWebView2_3::TrySuspend` call.
    pub fn begin_try_suspend(&mut self) -> Result<PendingTrySuspend, WebViewError> {
        let core3: ICoreWebView2_3 = self
            .raw_core()?
            .cast()
            .map_err(|err| com_err("cast ICoreWebView2_3", err))?;
        let slot: Rc<RefCell<Option<Result<bool, WebViewError>>>> = Rc::new(RefCell::new(None));
        let slot_cb = Rc::clone(&slot);
        let state_cb = Rc::clone(&self.state);
        let handler = TrySuspendCompletedHandler::create(Box::new(move |hr, is_successful| {
            let outcome = hr
                .map(|()| is_successful)
                .map_err(|e| wv2_err("TrySuspend", e.into()));
            *slot_cb.borrow_mut() = Some(outcome);
            state_cb.borrow().notify_wake();
            Ok(())
        }));
        // SAFETY: Invoking `TrySuspend` on live `ICoreWebView2_3` on the STA thread.
        unsafe { core3.TrySuspend(&handler) }.map_err(|err| com_err("TrySuspend", err))?;
        Ok(PendingTrySuspend { slot })
    }

    /// Dispatches JavaScript on the active document without pumping Win32 messages
    /// or blocking the GPUI UI thread for a return value.
    pub fn execute_script_fire_and_forget(&mut self, script: &str) -> Result<(), WebViewError> {
        let core = self.raw_core()?;
        let script_w = HSTRING::from(script);
        let handler = ExecuteScriptCompletedHandler::create(Box::new(|_, _| Ok(())));
        // SAFETY: Invokes `ExecuteScript` with a no-op completion handler on the live
        // `ICoreWebView2` without entering a nested Win32 message pump.
        unsafe { core.ExecuteScript(PCWSTR(script_w.as_ptr()), &handler) }
            .map_err(|err| com_err("ExecuteScript(fire_and_forget)", err))
    }

    /// Restores previously captured page scroll coordinates without blocking the UI thread.
    pub fn restore_scroll_snapshot(
        &mut self,
        snapshot: ScrollSnapshot,
    ) -> Result<(), WebViewError> {
        let script = format!(
            "(() => {{ window.scrollTo({}, {}); return true; }})()",
            snapshot.scroll_x, snapshot.scroll_y
        );
        self.execute_script_fire_and_forget(&script)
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
        self.execute_script_fire_and_forget(&script)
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
        let mut leftover_popups: Vec<PendingNewWindowRequest> = {
            let mut s = self.state.borrow_mut();
            s.tracked_frames.clear();
            s.pending_new_windows.drain(..).collect()
        };
        for mut req in leftover_popups.drain(..) {
            req.cancel();
        }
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
