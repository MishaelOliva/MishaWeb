//! Windows WebView2 COM runtime backend for MishaWeb.

pub mod com_helpers;
pub mod controller;
pub mod environment;

pub use com_helpers::{
    ComStaGuard, HiddenHostWindow, pump_for, pump_messages_once, pump_until_ready,
};
pub use controller::{
    HostResourceAccessKind, PendingExtensionList, PendingNavigationHistory,
    PendingNewWindowRequest, PendingScrollSnapshot, PendingTrySuspend, ScrollSnapshot,
    WinWebViewController,
};
pub use environment::{
    PendingWebViewController, PendingWebViewEnvironment, WinWebViewEnvironment,
    default_environment_config, memory_tier_from_system,
};
