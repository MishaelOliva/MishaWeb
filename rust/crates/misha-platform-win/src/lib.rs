//! Windows OS platform layer for MishaWeb.
//!
//! Provides single-instance mutex/named-pipe handoff, restart and probe CLI
//! argument handling, predecessor PID-reuse verification, system memory / working-set
//! / EcoQoS / user-idle telemetry, and thread-safe rotating crash/diagnostic logs.

#![deny(unsafe_code)]

pub mod cli;
pub mod logging;
pub mod resources;
pub mod restart;
pub mod single_instance;

use thiserror::Error;

pub use cli::{
    CHURN_MAX_BATCH_SIZE, CHURN_MAX_CYCLES, CHURN_MAX_DWELL_MS, CHURN_MIN_BATCH_SIZE,
    CHURN_MIN_CYCLES, CHURN_MIN_DWELL_MS, MULTI_VIEW_ARGUMENT, MULTI_VIEW_MAX, MULTI_VIEW_MIN,
    NORMAL_PROFILE_ARGUMENT, PRIVATE_CHURN_PROBE_ARGUMENT, PRIVATE_PROBE_ARGUMENT,
    PrivateChurnConfig, ProbeLaunchArgs, ProbeLaunchMode, StartupArguments,
    extract_web_view_user_data_folder, parse_probe_launch_args, parse_startup_arguments,
    resolve_startup_address, resolve_startup_address_from_args,
};
pub use logging::{MAXIMUM_LOG_BYTES, RotatingLog, install_emergency_panic_hook};
pub use resources::{
    SystemMemorySnapshot, trim_current_process_working_set, trim_process_working_set,
    try_set_process_efficiency_mode, user_idle_duration,
};
pub use restart::{
    BrowserRestartGuard, BrowserRestartRequestResult, BrowserRestartWindowState,
    FILETIME_TO_DOTNET_TICKS_OFFSET, build_restart_successor_args,
    current_process_start_time_utc_ticks, filetime_to_dotnet_utc_ticks,
    wait_for_restart_predecessor,
};
pub use single_instance::{
    CLIENT_HANDOFF_TIMEOUT, MAXIMUM_IPC_REQUEST_BYTES, PRIVATE_ONLY_UI_HANDOFF_TIMEOUT,
    STARTUP_QUEUE_CAPACITY, SingleInstanceIdentity, SingleInstanceMutex, SingleInstancePipeServer,
    StartupHandoffRouter, create_single_instance_identity, current_user_single_instance_identity,
    try_send_navigation_to_pipe,
};

/// Errors produced by Windows platform primitives and CLI validation.
#[derive(Debug, Error)]
pub enum PlatformError {
    #[error("invalid argument: {0}")]
    InvalidArgument(String),
    #[error("Windows API call failed in {context}: {source}")]
    Win32 {
        context: &'static str,
        #[source]
        source: windows::core::Error,
    },
    #[error("I/O error in {context}: {source}")]
    Io {
        context: &'static str,
        #[source]
        source: std::io::Error,
    },
}
