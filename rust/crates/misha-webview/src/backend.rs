//! Platform-agnostic WebView controller and environment traits plus event/state models.

use misha_policy::{is_safe_top_level_url, sanitize_single_line};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::config::{WebViewEnvironmentConfig, WebViewProfileMode};
use crate::geometry::{BoundsUpdate, PhysicalRect};
use crate::shortcuts::KeyModifiers;

/// Errors returned by `WebViewEnvironment` and `WebViewController` implementations.
#[derive(Debug, Error)]
pub enum WebViewError {
    #[error("WebView environment creation failed: {0}")]
    EnvironmentCreationFailed(String),
    #[error("WebView controller creation failed: {0}")]
    ControllerCreationFailed(String),
    #[error("navigation failed: {0}")]
    NavigationFailed(String),
    #[error("script execution failed: {0}")]
    ScriptExecutionFailed(String),
    #[error("DevTools protocol call `{method}` failed: {message}")]
    DevToolsProtocolFailed { method: String, message: String },
    #[error("find-in-page failed: {0}")]
    FindFailed(String),
    #[error("browser extension operation failed: {0}")]
    ExtensionOperationFailed(String),
    #[error("invalid URL: {0}")]
    InvalidUrl(String),
    #[error("invalid WebView state: {0}")]
    InvalidState(String),
    #[error("operation unsupported by backend: {0}")]
    Unsupported(String),
    #[error("WebView controller has already been closed")]
    Disposed,
    #[error("platform error: {0}")]
    Platform(String),
}

/// Website color scheme hint applied via `CoreWebView2Profile.PreferredColorScheme`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum WebViewColorScheme {
    #[default]
    Auto,
    Light,
    Dark,
}

/// A single entry in a tab's back/forward session history (`Page.getNavigationHistory`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct NavigationHistoryEntry {
    pub id: i32,
    pub title: String,
    pub url: String,
}

/// Parsed snapshot of a tab's back/forward session history (`Page.getNavigationHistory`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct NavigationHistory {
    pub current_index: usize,
    pub entries: Vec<NavigationHistoryEntry>,
}

impl NavigationHistory {
    /// Parses a Chromium DevTools `Page.getNavigationHistory` JSON payload, filtering
    /// unsafe URLs and `about:blank` to match `MainForm.Dialogs.cs:2254-2295`.
    pub fn from_cdp_json(json: &str, allow_file_scheme: bool) -> Result<Self, WebViewError> {
        let value: serde_json::Value =
            serde_json::from_str(json).map_err(|err| WebViewError::DevToolsProtocolFailed {
                method: "Page.getNavigationHistory".to_owned(),
                message: err.to_string(),
            })?;

        let raw_index = value
            .get("currentIndex")
            .and_then(serde_json::Value::as_i64)
            .ok_or_else(|| WebViewError::DevToolsProtocolFailed {
                method: "Page.getNavigationHistory".to_owned(),
                message: "missing currentIndex".to_owned(),
            })?;
        let raw_entries = value
            .get("entries")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| WebViewError::DevToolsProtocolFailed {
                method: "Page.getNavigationHistory".to_owned(),
                message: "missing entries array".to_owned(),
            })?;

        if raw_index < 0 || (raw_index as usize) >= raw_entries.len() && !raw_entries.is_empty() {
            return Err(WebViewError::DevToolsProtocolFailed {
                method: "Page.getNavigationHistory".to_owned(),
                message: format!("out-of-range currentIndex {raw_index}"),
            });
        }

        let mut entries = Vec::with_capacity(raw_entries.len());
        let mut adjusted_current_index = 0usize;
        for (raw_pos, item) in raw_entries.iter().enumerate() {
            if raw_pos == raw_index as usize {
                adjusted_current_index = entries.len();
            }
            let Some(id) = item.get("id").and_then(serde_json::Value::as_i64) else {
                continue;
            };
            let Ok(id) = i32::try_from(id) else {
                continue;
            };
            let Some(url) = item.get("url").and_then(serde_json::Value::as_str) else {
                continue;
            };
            if url.is_empty()
                || url.eq_ignore_ascii_case("about:blank")
                || !is_safe_top_level_url(url, allow_file_scheme)
            {
                continue;
            }
            let raw_title = item.get("title").and_then(serde_json::Value::as_str);
            let clean_title = sanitize_single_line(raw_title, 200);
            let title = if clean_title.is_empty() {
                url.to_owned()
            } else {
                clean_title
            };
            entries.push(NavigationHistoryEntry {
                id,
                title,
                url: url.to_owned(),
            });
        }

        Ok(Self {
            current_index: adjusted_current_index.min(entries.len().saturating_sub(1)),
            entries,
        })
    }

    /// Returns up to `limit` backward history entries ordered most-recent-first.
    #[must_use]
    pub fn back_entries(&self, limit: usize) -> Vec<&NavigationHistoryEntry> {
        if self.entries.is_empty() || self.current_index == 0 || limit == 0 {
            return Vec::new();
        }
        self.entries[..self.current_index.min(self.entries.len())]
            .iter()
            .rev()
            .take(limit)
            .collect()
    }

    /// Returns up to `limit` forward history entries ordered nearest-first.
    #[must_use]
    pub fn forward_entries(&self, limit: usize) -> Vec<&NavigationHistoryEntry> {
        if limit == 0 || self.current_index + 1 >= self.entries.len() {
            return Vec::new();
        }
        self.entries[self.current_index + 1..]
            .iter()
            .take(limit)
            .collect()
    }
}

/// Options for starting or stepping a find-in-page search (`MainForm.WebView.cs:1737-1740`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FindInPageOptions {
    pub find_term: String,
    pub is_case_sensitive: bool,
    pub should_highlight_all_matches: bool,
    pub suppress_default_find_dialog: bool,
    pub backwards: bool,
}

impl Default for FindInPageOptions {
    fn default() -> Self {
        Self {
            find_term: String::new(),
            is_case_sensitive: false,
            should_highlight_all_matches: true,
            suppress_default_find_dialog: true,
            backwards: false,
        }
    }
}

/// Website permission categories matching `CoreWebView2PermissionKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PermissionKind {
    UnknownPermission,
    Microphone,
    Camera,
    Geolocation,
    Notifications,
    OtherSensors,
    ClipboardRead,
    MultipleAutomaticDownloads,
    FileReadWrite,
    Autoplay,
    LocalFonts,
    MidiSystemExclusiveMessages,
    WindowManagement,
}

/// Permission resolution state matching `CoreWebView2PermissionState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum PermissionState {
    #[default]
    Default,
    Allow,
    Deny,
}

/// Child-process crash/exit classification matching `CoreWebView2ProcessFailedKind`
/// (`desktop/MainForm.WebView.cs:818-900`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ProcessFailedKind {
    BrowserProcessExited,
    RenderProcessExited,
    RenderProcessUnresponsive,
    FrameRenderProcessExited,
    GpuProcessExited,
    UtilityProcessExited,
    SandboxHelperProcessExited,
    PpapiPluginProcessExited,
    PpapiBrokerProcessExited,
    UnknownProcessExited,
}

/// Lifecycle state of an active or finished browser download (`MainForm.WebView.cs:1172-1193`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum DownloadState {
    #[default]
    InProgress,
    Paused,
    Interrupted,
    Completed,
}

impl DownloadState {
    /// Returns `true` when the download has reached a terminal state.
    #[must_use]
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Interrupted)
    }
}

/// Snapshot emitted when a WebView download starts or changes state.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DownloadEvent {
    pub id: u64,
    pub uri: String,
    pub result_file_path: String,
    pub state: DownloadState,
    pub bytes_received: i64,
    pub total_bytes_to_receive: Option<i64>,
    pub can_resume: bool,
    pub interrupt_reason: Option<String>,
    pub estimated_end_time: Option<String>,
}

/// Metadata for a browser extension currently loaded in the WebView profile.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct InstalledExtensionInfo {
    pub id: String,
    pub name: String,
    pub version: Option<String>,
    pub is_enabled: bool,
}

/// Events emitted by a [`WebViewController`] back to the browser shell.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum WebViewEvent {
    NavigationStarting {
        uri: String,
        is_user_initiated: bool,
        is_redirected: bool,
    },
    NavigationCompleted {
        is_success: bool,
        web_error_status: Option<String>,
    },
    SourceChanged {
        is_new_document: bool,
        uri: String,
    },
    DocumentTitleChanged {
        title: String,
    },
    DomContentLoaded {
        navigation_id: u64,
    },
    HistoryChanged {
        can_go_back: bool,
        can_go_forward: bool,
    },
    ContainsFullScreenElementChanged {
        contains_fullscreen: bool,
    },
    StatusBarTextChanged {
        text: String,
    },
    IsDocumentPlayingAudioChanged {
        is_playing: bool,
    },
    IsMutedChanged {
        is_muted: bool,
    },
    FaviconChanged {
        uri: String,
    },
    ZoomFactorChanged {
        zoom_factor: f64,
    },
    NewWindowRequested {
        uri: String,
        is_user_initiated: bool,
    },
    WindowCloseRequested,
    PermissionRequested {
        origin: String,
        kind: PermissionKind,
        is_user_initiated: bool,
    },
    ProcessFailed {
        kind: ProcessFailedKind,
    },
    DownloadStarting(DownloadEvent),
    DownloadStateChanged(DownloadEvent),
    WebMessageReceived {
        source: String,
        message: String,
    },
    AcceleratorKeyPressed {
        virtual_key: u32,
        modifiers: KeyModifiers,
    },
    NewBrowserVersionAvailable,
}

/// Platform-agnostic interface over a single WebView controller + core instance.
pub trait WebViewController {
    /// Applies physical pixel bounds (`ICoreWebView2Controller::SetBounds`).
    fn set_bounds(&mut self, bounds: PhysicalRect) -> Result<(), WebViewError>;

    /// Notifies the controller that its parent window moved (`NotifyParentWindowPositionChanged`).
    fn notify_parent_window_position_changed(&mut self) -> Result<(), WebViewError>;

    /// Dispatches a cached [`BoundsUpdate`] decision from [`crate::geometry::CachedBoundsTracker`].
    fn apply_bounds_update(&mut self, update: BoundsUpdate) -> Result<(), WebViewError> {
        match update {
            BoundsUpdate::Skip => Ok(()),
            BoundsUpdate::NotifyPositionChangedOnly => self.notify_parent_window_position_changed(),
            BoundsUpdate::SetBoundsAndNotify(rect) => {
                self.set_bounds(rect)?;
                self.notify_parent_window_position_changed()
            }
        }
    }

    fn set_visible(&mut self, visible: bool) -> Result<(), WebViewError>;
    fn focus(&mut self) -> Result<(), WebViewError>;

    fn navigate(&mut self, url: &str) -> Result<(), WebViewError>;
    fn reload(&mut self) -> Result<(), WebViewError>;
    fn stop(&mut self) -> Result<(), WebViewError>;
    fn go_back(&mut self) -> Result<(), WebViewError>;
    fn go_forward(&mut self) -> Result<(), WebViewError>;
    fn can_go_back(&self) -> bool;
    fn can_go_forward(&self) -> bool;
    fn current_url(&self) -> Option<&str>;
    fn document_title(&self) -> Option<&str>;

    fn execute_script(&mut self, script: &str) -> Result<String, WebViewError>;
    fn add_script_to_execute_on_document_created(
        &mut self,
        script: &str,
    ) -> Result<String, WebViewError>;
    fn remove_script_to_execute_on_document_created(
        &mut self,
        script_id: &str,
    ) -> Result<(), WebViewError>;
    fn call_devtools_protocol_method(
        &mut self,
        method: &str,
        parameters_json: &str,
    ) -> Result<String, WebViewError>;

    fn set_zoom_factor(&mut self, factor: f64) -> Result<(), WebViewError>;
    fn zoom_factor(&self) -> f64;
    fn set_muted(&mut self, muted: bool) -> Result<(), WebViewError>;
    fn is_muted(&self) -> bool;
    fn set_preferred_color_scheme(
        &mut self,
        scheme: WebViewColorScheme,
    ) -> Result<(), WebViewError>;
    fn set_default_background_color(&mut self, rgba: u32) -> Result<(), WebViewError>;
    fn try_suspend(&mut self) -> Result<bool, WebViewError>;
    fn resume(&mut self) -> Result<(), WebViewError>;

    fn find_in_page(&mut self, options: &FindInPageOptions) -> Result<(), WebViewError>;
    fn stop_find_in_page(&mut self) -> Result<(), WebViewError>;
    fn open_devtools(&mut self) -> Result<(), WebViewError>;
    fn clear_browsing_data(&mut self) -> Result<(), WebViewError>;

    /// Drains queued events produced by this WebView controller since the last poll.
    fn poll_events(&mut self) -> Vec<WebViewEvent>;

    fn close(&mut self) -> Result<(), WebViewError>;
}

/// Platform-agnostic interface over a WebView environment (e.g. `CoreWebView2Environment`).
pub trait WebViewEnvironment {
    fn config(&self) -> &WebViewEnvironmentConfig;
    fn browser_version(&self) -> Option<&str>;
    fn create_controller(
        &mut self,
        profile_mode: WebViewProfileMode,
    ) -> Result<Box<dyn WebViewController>, WebViewError>;
    fn list_installed_extensions(&self) -> Result<Vec<InstalledExtensionInfo>, WebViewError>;
    fn add_browser_extension(
        &mut self,
        folder_path: &str,
    ) -> Result<InstalledExtensionInfo, WebViewError>;
    fn remove_browser_extension(&mut self, extension_id: &str) -> Result<(), WebViewError>;
    fn set_browser_extension_enabled(
        &mut self,
        extension_id: &str,
        enabled: bool,
    ) -> Result<(), WebViewError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockController {
        bounds_calls: usize,
        notify_calls: usize,
        url: Option<String>,
        title: Option<String>,
        zoom: f64,
        muted: bool,
        closed: bool,
        events: Vec<WebViewEvent>,
    }

    impl MockController {
        fn new() -> Self {
            Self {
                bounds_calls: 0,
                notify_calls: 0,
                url: None,
                title: None,
                zoom: 1.0,
                muted: false,
                closed: false,
                events: Vec::new(),
            }
        }
    }

    impl WebViewController for MockController {
        fn set_bounds(&mut self, _bounds: PhysicalRect) -> Result<(), WebViewError> {
            self.bounds_calls += 1;
            Ok(())
        }
        fn notify_parent_window_position_changed(&mut self) -> Result<(), WebViewError> {
            self.notify_calls += 1;
            Ok(())
        }
        fn set_visible(&mut self, _visible: bool) -> Result<(), WebViewError> {
            Ok(())
        }
        fn focus(&mut self) -> Result<(), WebViewError> {
            Ok(())
        }
        fn navigate(&mut self, url: &str) -> Result<(), WebViewError> {
            self.url = Some(url.to_owned());
            Ok(())
        }
        fn reload(&mut self) -> Result<(), WebViewError> {
            Ok(())
        }
        fn stop(&mut self) -> Result<(), WebViewError> {
            Ok(())
        }
        fn go_back(&mut self) -> Result<(), WebViewError> {
            Ok(())
        }
        fn go_forward(&mut self) -> Result<(), WebViewError> {
            Ok(())
        }
        fn can_go_back(&self) -> bool {
            false
        }
        fn can_go_forward(&self) -> bool {
            false
        }
        fn current_url(&self) -> Option<&str> {
            self.url.as_deref()
        }
        fn document_title(&self) -> Option<&str> {
            self.title.as_deref()
        }
        fn execute_script(&mut self, _script: &str) -> Result<String, WebViewError> {
            Ok("null".to_owned())
        }
        fn add_script_to_execute_on_document_created(
            &mut self,
            _script: &str,
        ) -> Result<String, WebViewError> {
            Ok("script-1".to_owned())
        }
        fn remove_script_to_execute_on_document_created(
            &mut self,
            _script_id: &str,
        ) -> Result<(), WebViewError> {
            Ok(())
        }
        fn call_devtools_protocol_method(
            &mut self,
            _method: &str,
            _parameters_json: &str,
        ) -> Result<String, WebViewError> {
            Ok("{}".to_owned())
        }
        fn set_zoom_factor(&mut self, factor: f64) -> Result<(), WebViewError> {
            self.zoom = factor;
            Ok(())
        }
        fn zoom_factor(&self) -> f64 {
            self.zoom
        }
        fn set_muted(&mut self, muted: bool) -> Result<(), WebViewError> {
            self.muted = muted;
            Ok(())
        }
        fn is_muted(&self) -> bool {
            self.muted
        }
        fn set_preferred_color_scheme(
            &mut self,
            _scheme: WebViewColorScheme,
        ) -> Result<(), WebViewError> {
            Ok(())
        }
        fn set_default_background_color(&mut self, _rgba: u32) -> Result<(), WebViewError> {
            Ok(())
        }
        fn try_suspend(&mut self) -> Result<bool, WebViewError> {
            Ok(true)
        }
        fn resume(&mut self) -> Result<(), WebViewError> {
            Ok(())
        }
        fn find_in_page(&mut self, _options: &FindInPageOptions) -> Result<(), WebViewError> {
            Ok(())
        }
        fn stop_find_in_page(&mut self) -> Result<(), WebViewError> {
            Ok(())
        }
        fn open_devtools(&mut self) -> Result<(), WebViewError> {
            Ok(())
        }
        fn clear_browsing_data(&mut self) -> Result<(), WebViewError> {
            Ok(())
        }
        fn poll_events(&mut self) -> Vec<WebViewEvent> {
            std::mem::take(&mut self.events)
        }
        fn close(&mut self) -> Result<(), WebViewError> {
            self.closed = true;
            Ok(())
        }
    }

    #[test]
    fn apply_bounds_update_dispatches_skip_move_and_resize() {
        let mut controller = MockController::new();
        let rect = PhysicalRect::new(0, 0, 800, 600);

        controller
            .apply_bounds_update(BoundsUpdate::Skip)
            .expect("skip");
        assert_eq!((controller.bounds_calls, controller.notify_calls), (0, 0));

        controller
            .apply_bounds_update(BoundsUpdate::NotifyPositionChangedOnly)
            .expect("notify");
        assert_eq!((controller.bounds_calls, controller.notify_calls), (0, 1));

        controller
            .apply_bounds_update(BoundsUpdate::SetBoundsAndNotify(rect))
            .expect("set bounds");
        assert_eq!((controller.bounds_calls, controller.notify_calls), (1, 2));
    }

    #[test]
    fn navigation_history_filters_unsafe_and_blank_entries() {
        let json = r#"{
            "currentIndex": 3,
            "entries": [
                {"id": 1, "title": "Start", "url": "about:blank"},
                {"id": 2, "title": "Rust\nLang", "url": "https://www.rust-lang.org/"},
                {"id": 3, "title": "Unsafe", "url": "javascript:alert(1)"},
                {"id": 4, "title": "Docs", "url": "https://docs.rs/"},
                {"id": 5, "title": "", "url": "https://crates.io/"}
            ]
        }"#;
        let history = NavigationHistory::from_cdp_json(json, false).expect("valid history");
        assert_eq!(history.current_index, 1);
        assert_eq!(history.entries.len(), 3);
        assert_eq!(history.entries[0].title, "Rust Lang");

        let back = history.back_entries(15);
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].id, 2);

        let forward = history.forward_entries(15);
        assert_eq!(forward.len(), 1);
        assert_eq!(forward[0].id, 5);
        assert_eq!(forward[0].title, "https://crates.io/");
    }

    #[test]
    fn download_state_terminal_semantics() {
        assert!(!DownloadState::InProgress.is_terminal());
        assert!(!DownloadState::Paused.is_terminal());
        assert!(DownloadState::Interrupted.is_terminal());
        assert!(DownloadState::Completed.is_terminal());
    }
}
