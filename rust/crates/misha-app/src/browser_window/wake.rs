//! Activity-gated UI wake signal, coalescing `ActionQueue`, and `DeferredUiAction` bus.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use misha_adblock::AdBlockEngine;
use misha_suggest::{AddressSuggestion, CommandCandidate};
use misha_ui_chrome::{
    ContextMenuAction, DownloadUiAction, ExtensionsUiAction, MruTabSwitcherAction,
    MultiViewAction, PermissionPromptDecision, SavedItemsAction, SessionManagerAction,
    SiteInfoAction, StartPageAction, TabStripAction, ToolbarAction, VoiceAudioAction,
    ZoomPopupAction,
};

/// - `50 ms` only while actively navigating/loading, downloading, dragging, or showing MRU/toast.
/// - `1000 ms` idle maintenance backoff otherwise.
#[must_use]
pub const fn compute_pump_interval_ms(
    is_minimized: bool,
    any_loading: bool,
    any_active_download: bool,
    drag_active: bool,
    mru_open: bool,
    toast_open: bool,
) -> u64 {
    if is_minimized {
        1_500
    } else if any_loading || any_active_download || drag_active || mru_open || toast_open {
        50
    } else {
        1_000
    }
}

/// Callback invoked to wake GPUI's foreground executor immediately (`< 1 ms`).
pub type UiWakeCallback = Arc<dyn Fn() + Send + Sync>;

/// Shared slot populated with the live window's wake callback for Named Pipe IPC handoff.
pub type IpcWakeSlot = Arc<Mutex<Option<UiWakeCallback>>>;


/// Lock-free, race-free, `Send + Sync` coalesced wakeup signal into GPUI's foreground executor.
/// Callable from UI callbacks, WebView2 COM callbacks, and the Named Pipe IPC background thread.
pub(super) struct UiWakeSignal {
    signaled: AtomicBool,
    waker: Mutex<Option<std::task::Waker>>,
}

impl UiWakeSignal {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self {
            signaled: AtomicBool::new(false),
            waker: Mutex::new(None),
        })
    }

    pub(super) fn notify(&self) {
        self.signaled.store(true, Ordering::Release);
        if let Ok(mut guard) = self.waker.lock()
            && let Some(waker) = guard.take()
        {
            waker.wake();
        }
    }

    pub(super) fn wait(self: &Arc<Self>) -> UiWakeFuture {
        UiWakeFuture {
            signal: Arc::clone(self),
        }
    }
}

pub(super) struct UiWakeFuture {
    signal: Arc<UiWakeSignal>,
}

impl std::future::Future for UiWakeFuture {
    type Output = ();

    fn poll(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<()> {
        if self.signal.signaled.swap(false, Ordering::AcqRel) {
            return std::task::Poll::Ready(());
        }
        if let Ok(mut guard) = self.signal.waker.lock() {
            *guard = Some(cx.waker().clone());
        }
        if self.signal.signaled.swap(false, Ordering::AcqRel) {
            std::task::Poll::Ready(())
        } else {
            std::task::Poll::Pending
        }
    }
}

/// Coalesced event-driven UI action queue: every `push()` wakes GPUI on the next microtask
/// (`< 1 ms`) instead of waiting for the 1,000 ms idle maintenance timer.
pub(super) struct ActionQueue {
    inner: Mutex<Vec<DeferredUiAction>>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

pub(super) struct ActionQueueGuard<'a> {
    guard: std::sync::MutexGuard<'a, Vec<DeferredUiAction>>,
    wake: &'a Arc<dyn Fn() + Send + Sync>,
    pushed: bool,
}

impl ActionQueueGuard<'_> {
    pub(super) fn push(&mut self, action: DeferredUiAction) {
        self.guard.push(action);
        self.pushed = true;
    }
}

impl Drop for ActionQueueGuard<'_> {
    fn drop(&mut self) {
        if self.pushed {
            (self.wake)();
        }
    }
}

impl ActionQueue {
    pub(super) fn new(wake: Arc<dyn Fn() + Send + Sync>) -> Self {
        Self {
            inner: Mutex::new(Vec::new()),
            wake,
        }
    }

    pub(super) fn lock(&self) -> Result<ActionQueueGuard<'_>, ()> {
        self.inner
            .lock()
            .map(|guard| ActionQueueGuard {
                guard,
                wake: &self.wake,
                pushed: false,
            })
            .map_err(|_| ())
    }

    pub(super) fn drain_all(&self) -> Vec<DeferredUiAction> {
        self.inner
            .lock()
            .map(|mut q| std::mem::take(&mut *q))
            .unwrap_or_default()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.inner.lock().map(|q| q.is_empty()).unwrap_or(true)
    }
}


/// Action bus queued from child views/popups back into [`BrowserWindow`] on the UI thread.
#[derive(Debug, Clone)]
pub(super) enum DeferredUiAction {
    TabStrip(TabStripAction),
    Toolbar(ToolbarAction),
    StartPage(StartPageAction),
    MultiView(MultiViewAction),
    Download(DownloadUiAction),
    Extensions(ExtensionsUiAction),
    SiteInfo(SiteInfoAction),
    SavedItems(SavedItemsAction),
    SessionManager(SessionManagerAction),
    VoiceAudio(VoiceAudioAction),
    PermissionDecision {
        prompt_id: u64,
        decision: PermissionPromptDecision,
    },
    AcceptSuggestion(AddressSuggestion),
    RemoveSuggestion(AddressSuggestion),
    ExecuteCommand(CommandCandidate),
    DismissCommandPalette,
    MruAction(MruTabSwitcherAction),
    ContextMenu(ContextMenuAction),
    Zoom(ZoomPopupAction),
    AdBlockEngineUpdated(Arc<AdBlockEngine>),
    LiveSuggestionsReady {
        generation: u64,
        query: String,
        live_items: Vec<String>,
    },
}

