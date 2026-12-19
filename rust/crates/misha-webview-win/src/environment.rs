//! Windows WebView2 environment creation, profile management, pre-warming pool, and teardown.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use misha_platform_win::SystemMemorySnapshot;
use misha_webview::{
    InstalledExtensionInfo, MemoryTierSnapshot, PRIVATE_PROFILE_NAME, WebViewController,
    WebViewEnvironment, WebViewEnvironmentConfig, WebViewError, WebViewProfileMode,
};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_BROWSING_DATA_KINDS_ALL_PROFILE, CreateCoreWebView2EnvironmentWithOptions,
    ICoreWebView2Controller, ICoreWebView2Environment, ICoreWebView2Environment10,
    ICoreWebView2EnvironmentOptions, ICoreWebView2Profile2,
};
use webview2_com::{
    ClearBrowsingDataCompletedHandler, CoreWebView2EnvironmentOptions,
    CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler,
};
use windows::Win32::Foundation::HWND;
use windows::core::{HSTRING, Interface, PCWSTR, PWSTR};

use crate::com_helpers::{
    HiddenHostWindow, com_err, pump_until_ready, take_co_task_mem_string, wv2_err,
};
use crate::controller::WinWebViewController;

const DEFAULT_COM_TIMEOUT: Duration = Duration::from_secs(30);

/// Converts a `misha_platform_win::SystemMemorySnapshot` into a `misha_webview::MemoryTierSnapshot`.
#[must_use]
pub const fn memory_tier_from_system(snapshot: SystemMemorySnapshot) -> MemoryTierSnapshot {
    MemoryTierSnapshot::new(snapshot.total_physical_bytes, snapshot.is_valid)
}

/// Builds a `WebViewEnvironmentConfig` from the live system memory snapshot and process env.
#[must_use]
pub fn default_environment_config() -> WebViewEnvironmentConfig {
    let mem = memory_tier_from_system(SystemMemorySnapshot::capture());
    WebViewEnvironmentConfig::from_process_env(mem)
}

/// Windows WebView2 `ICoreWebView2Environment` wrapper with Standard + `MishaWebPrivate`
/// InPrivate profile support, pre-warming controller pool, and idle teardown.
pub struct WinWebViewEnvironment {
    config: WebViewEnvironmentConfig,
    user_data_folder: PathBuf,
    environment: Option<ICoreWebView2Environment>,
    browser_version: Option<String>,
    default_host: Option<HiddenHostWindow>,
    prewarm_pool: VecDeque<WinWebViewController>,
    active_standard_controllers: usize,
    active_private_controllers: usize,
}

impl WinWebViewEnvironment {
    /// Begins creating a live WebView2 environment in `user_data_folder` without pumping
    /// the Win32 message loop synchronously (safe to call from inside GPUI callbacks).
    pub fn begin_create_default(
        user_data_folder: impl AsRef<Path>,
    ) -> Result<PendingWebViewEnvironment, WebViewError> {
        Self::begin_create(user_data_folder, default_environment_config())
    }

    /// Begins creating a live WebView2 environment without synchronous `DispatchMessageW` pumping.
    pub fn begin_create(
        user_data_folder: impl AsRef<Path>,
        config: WebViewEnvironmentConfig,
    ) -> Result<PendingWebViewEnvironment, WebViewError> {
        let udf_path = user_data_folder.as_ref().to_path_buf();
        std::fs::create_dir_all(&udf_path).map_err(|err| {
            WebViewError::EnvironmentCreationFailed(format!(
                "failed to create user data folder {}: {err}",
                udf_path.display()
            ))
        })?;

        let default_host = HiddenHostWindow::minimal()?;

        let options = CoreWebView2EnvironmentOptions::default();
        // SAFETY: Configuring newly constructed `CoreWebView2EnvironmentOptions` before passing to COM.
        unsafe {
            options.set_exclusive_user_data_folder_access(config.exclusive_user_data_folder_access);
            options.set_are_browser_extensions_enabled(config.are_browser_extensions_enabled);
            options.set_enable_tracking_prevention(config.enable_tracking_prevention);
            if !config.additional_browser_arguments.is_empty() {
                options
                    .set_additional_browser_arguments(config.additional_browser_arguments.clone());
            }
        }
        let options_iface: ICoreWebView2EnvironmentOptions = options.into();

        let udf_wide = HSTRING::from(udf_path.as_os_str());
        let result_slot: Rc<RefCell<Option<Result<ICoreWebView2Environment, WebViewError>>>> =
            Rc::new(RefCell::new(None));
        let slot_cb = Rc::clone(&result_slot);

        let handler =
            CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |hr, env| {
                let outcome = match hr {
                    Ok(()) => env.ok_or_else(|| {
                        WebViewError::EnvironmentCreationFailed(
                            "CreateCoreWebView2EnvironmentWithOptions returned null environment"
                                .to_owned(),
                        )
                    }),
                    Err(err) => Err(WebViewError::EnvironmentCreationFailed(format!(
                        "CreateCoreWebView2EnvironmentWithOptions callback error: {err}"
                    ))),
                };
                *slot_cb.borrow_mut() = Some(outcome);
                Ok(())
            }));

        // SAFETY: Static-linked `CreateCoreWebView2EnvironmentWithOptions` on STA thread.
        unsafe {
            CreateCoreWebView2EnvironmentWithOptions(
                PCWSTR::null(),
                PCWSTR(udf_wide.as_ptr()),
                &options_iface,
                &handler,
            )
        }
        .map_err(|err| {
            WebViewError::EnvironmentCreationFailed(format!(
                "CreateCoreWebView2EnvironmentWithOptions call failed: {err}"
            ))
        })?;

        Ok(PendingWebViewEnvironment {
            config: Some(config),
            user_data_folder: udf_path,
            default_host: Some(default_host),
            result_slot,
        })
    }

    /// Creates a live WebView2 environment in `user_data_folder` using the default RAM-tiered config.
    pub fn create_default(user_data_folder: impl AsRef<Path>) -> Result<Self, WebViewError> {
        Self::create(user_data_folder, default_environment_config())
    }

    /// Creates a live WebView2 environment in `user_data_folder` with explicit `config`.
    pub fn create(
        user_data_folder: impl AsRef<Path>,
        config: WebViewEnvironmentConfig,
    ) -> Result<Self, WebViewError> {
        let pending = Self::begin_create(user_data_folder, config)?;
        let environment = pump_until_ready(
            &pending.result_slot,
            DEFAULT_COM_TIMEOUT,
            "CreateCoreWebView2EnvironmentWithOptions",
        )??;
        Self::from_parts(
            pending.config.unwrap_or_else(default_environment_config),
            pending.user_data_folder,
            pending.default_host,
            environment,
        )
    }

    fn from_parts(
        config: WebViewEnvironmentConfig,
        udf_path: PathBuf,
        default_host: Option<HiddenHostWindow>,
        environment: ICoreWebView2Environment,
    ) -> Result<Self, WebViewError> {
        let mut version_ptr = PWSTR::null();
        // SAFETY: `BrowserVersionString` allocates a CoTaskMem string freed by `take_co_task_mem_string`.
        let browser_version = unsafe { environment.BrowserVersionString(&mut version_ptr) }
            .ok()
            .map(|()| take_co_task_mem_string(version_ptr))
            .filter(|v| !v.trim().is_empty());

        Ok(Self {
            config,
            user_data_folder: udf_path,
            environment: Some(environment),
            browser_version,
            default_host,
            prewarm_pool: VecDeque::new(),
            active_standard_controllers: 0,
            active_private_controllers: 0,
        })
    }

    /// Returns the user data folder path for this environment.
    #[must_use]
    pub fn user_data_folder(&self) -> &Path {
        &self.user_data_folder
    }

    /// Returns the raw `ICoreWebView2Environment` if not torn down.
    pub fn raw_environment(&self) -> Result<&ICoreWebView2Environment, WebViewError> {
        self.environment.as_ref().ok_or(WebViewError::Disposed)
    }

    /// Returns the number of currently active Standard controllers.
    #[must_use]
    pub const fn active_standard_controllers(&self) -> usize {
        self.active_standard_controllers
    }

    /// Returns the number of currently active Private controllers.
    #[must_use]
    pub const fn active_private_controllers(&self) -> usize {
        self.active_private_controllers
    }

    /// Returns the number of pre-warmed controllers currently held in the pool.
    #[must_use]
    pub fn prewarmed_count(&self) -> usize {
        self.prewarm_pool.len()
    }

    /// Pre-warms `count` standard controllers on the internal hidden host window.
    pub fn prewarm_controllers(&mut self, count: usize) -> Result<usize, WebViewError> {
        let host_hwnd = self
            .default_host
            .as_ref()
            .ok_or(WebViewError::Disposed)?
            .hwnd();
        let mut created = 0usize;
        for _ in 0..count {
            let mut ctrl =
                self.create_win_controller_for_hwnd(host_hwnd, WebViewProfileMode::Standard)?;
            let _ = ctrl.set_visible(false);
            self.prewarm_pool.push_back(ctrl);
            created += 1;
        }
        Ok(created)
    }

    /// Takes a pre-warmed standard controller if available, reparents it to `parent_hwnd`,
    /// and returns it immediately (zero controller creation latency).
    pub fn try_take_prewarmed_controller(
        &mut self,
        parent_hwnd: HWND,
    ) -> Result<Option<WinWebViewController>, WebViewError> {
        let Some(mut pooled) = self.prewarm_pool.pop_front() else {
            return Ok(None);
        };
        pooled.reparent(parent_hwnd)?;
        Ok(Some(pooled))
    }

    /// Stores a hidden standby controller inside the pre-warm pool.
    pub fn store_prewarmed_controller(&mut self, mut controller: WinWebViewController) {
        let _ = controller.set_visible(false);
        self.prewarm_pool.push_back(controller);
    }

    /// Begins creating a hidden standby standard controller on the internal hidden host window
    /// without calling `pump_until_ready` (safe inside GPUI callbacks).
    pub fn begin_prewarm_standard_controller(
        &self,
    ) -> Result<PendingWebViewController, WebViewError> {
        let host_hwnd = self
            .default_host
            .as_ref()
            .ok_or(WebViewError::Disposed)?
            .hwnd();
        self.begin_create_win_controller_for_hwnd(host_hwnd, WebViewProfileMode::Standard)
    }

    /// Takes a pre-warmed standard controller if available, otherwise creates a new one.
    pub fn acquire_standard_controller(
        &mut self,
        parent_hwnd: HWND,
    ) -> Result<WinWebViewController, WebViewError> {
        if let Some(pooled) = self.try_take_prewarmed_controller(parent_hwnd)? {
            return Ok(pooled);
        }
        self.create_win_controller_for_hwnd(parent_hwnd, WebViewProfileMode::Standard)
    }

    /// Begins creating a [`WinWebViewController`] parented to `parent_hwnd` without
    /// synchronously pumping the Win32 message loop (safe inside GPUI callbacks).
    pub fn begin_create_win_controller_for_hwnd(
        &self,
        parent_hwnd: HWND,
        profile_mode: WebViewProfileMode,
    ) -> Result<PendingWebViewController, WebViewError> {
        let env = self.raw_environment()?.clone();
        let result_slot = start_raw_controller(&env, parent_hwnd, profile_mode)?;
        Ok(PendingWebViewController {
            env,
            profile_mode,
            result_slot,
        })
    }

    /// Creates a concrete [`WinWebViewController`] parented to `parent_hwnd`.
    pub fn create_win_controller_for_hwnd(
        &mut self,
        parent_hwnd: HWND,
        profile_mode: WebViewProfileMode,
    ) -> Result<WinWebViewController, WebViewError> {
        let env = self.raw_environment()?.clone();
        let raw_controller = create_raw_controller(&env, parent_hwnd, profile_mode)?;
        match profile_mode {
            WebViewProfileMode::Standard => {
                self.active_standard_controllers =
                    self.active_standard_controllers.saturating_add(1);
            }
            WebViewProfileMode::Private => {
                self.active_private_controllers = self.active_private_controllers.saturating_add(1);
            }
        }
        WinWebViewController::from_raw(raw_controller, env, profile_mode)
    }

    /// Creates a concrete [`WinWebViewController`] parented to the environment's hidden host window.
    pub fn create_win_controller(
        &mut self,
        profile_mode: WebViewProfileMode,
    ) -> Result<WinWebViewController, WebViewError> {
        let host_hwnd = self
            .default_host
            .as_ref()
            .ok_or(WebViewError::Disposed)?
            .hwnd();
        self.create_win_controller_for_hwnd(host_hwnd, profile_mode)
    }

    /// Notifies the environment that a controller has been closed.
    ///
    /// When the last Private controller closes, triggers
    /// `ICoreWebView2Profile2::ClearBrowsingData(COREWEBVIEW2_BROWSING_DATA_KINDS_ALL_PROFILE)`
    /// on the controller's profile before it is dropped.
    pub fn notify_controller_closed(
        &mut self,
        controller: &mut WinWebViewController,
    ) -> Result<(), WebViewError> {
        let mode = controller.profile_mode();
        match mode {
            WebViewProfileMode::Standard => {
                self.active_standard_controllers =
                    self.active_standard_controllers.saturating_sub(1);
            }
            WebViewProfileMode::Private => {
                self.active_private_controllers = self.active_private_controllers.saturating_sub(1);
                if self.active_private_controllers == 0 {
                    let _ = clear_profile_all_browsing_data(controller);
                }
            }
        }
        controller.close()
    }

    /// Drops the underlying COM environment and pre-warmed pool if no controllers are active.
    pub fn teardown_if_idle(&mut self) -> bool {
        if self.active_standard_controllers > 0 || self.active_private_controllers > 0 {
            return false;
        }
        while let Some(mut pooled) = self.prewarm_pool.pop_front() {
            let _ = pooled.close();
        }
        self.environment = None;
        self.default_host = None;
        true
    }

    /// Closes all pooled controllers and drops the COM environment unconditionally.
    pub fn shutdown(&mut self) {
        while let Some(mut pooled) = self.prewarm_pool.pop_front() {
            let _ = pooled.close();
        }
        self.active_standard_controllers = 0;
        self.active_private_controllers = 0;
        self.environment = None;
        self.default_host = None;
    }
}

impl Drop for WinWebViewEnvironment {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl WebViewEnvironment for WinWebViewEnvironment {
    fn config(&self) -> &WebViewEnvironmentConfig {
        &self.config
    }

    fn browser_version(&self) -> Option<&str> {
        self.browser_version.as_deref()
    }

    fn create_controller(
        &mut self,
        profile_mode: WebViewProfileMode,
    ) -> Result<Box<dyn WebViewController>, WebViewError> {
        let controller = self.create_win_controller(profile_mode)?;
        Ok(Box::new(controller))
    }

    fn list_installed_extensions(&self) -> Result<Vec<InstalledExtensionInfo>, WebViewError> {
        let host_hwnd = self
            .default_host
            .as_ref()
            .ok_or(WebViewError::Disposed)?
            .hwnd();
        let env = self.raw_environment()?.clone();
        let raw = create_raw_controller(&env, host_hwnd, WebViewProfileMode::Standard)?;
        let mut ctrl = WinWebViewController::from_raw(raw, env, WebViewProfileMode::Standard)?;
        let res = ctrl.list_browser_extensions();
        let _ = ctrl.close();
        res
    }

    fn add_browser_extension(
        &mut self,
        folder_path: &str,
    ) -> Result<InstalledExtensionInfo, WebViewError> {
        let mut ctrl = self.create_win_controller(WebViewProfileMode::Standard)?;
        let res = ctrl.add_browser_extension(folder_path);
        let _ = self.notify_controller_closed(&mut ctrl);
        res
    }

    fn remove_browser_extension(&mut self, extension_id: &str) -> Result<(), WebViewError> {
        let mut ctrl = self.create_win_controller(WebViewProfileMode::Standard)?;
        let res = ctrl.remove_browser_extension(extension_id);
        let _ = self.notify_controller_closed(&mut ctrl);
        res
    }

    fn set_browser_extension_enabled(
        &mut self,
        extension_id: &str,
        enabled: bool,
    ) -> Result<(), WebViewError> {
        let mut ctrl = self.create_win_controller(WebViewProfileMode::Standard)?;
        let res = ctrl.set_browser_extension_enabled(extension_id, enabled);
        let _ = self.notify_controller_closed(&mut ctrl);
        res
    }
}

/// Non-blocking handle for an in-flight `CreateCoreWebView2EnvironmentWithOptions` call.
///
/// Polled from the host's existing Win32/GPUI message loop without re-entrant `DispatchMessageW`.
pub struct PendingWebViewEnvironment {
    config: Option<WebViewEnvironmentConfig>,
    user_data_folder: PathBuf,
    default_host: Option<HiddenHostWindow>,
    result_slot: Rc<RefCell<Option<Result<ICoreWebView2Environment, WebViewError>>>>,
}

impl PendingWebViewEnvironment {
    /// Returns `Some(result)` once COM has delivered the environment completion callback.
    pub fn try_complete(&mut self) -> Option<Result<WinWebViewEnvironment, WebViewError>> {
        let outcome = self.result_slot.borrow_mut().take()?;
        Some(outcome.and_then(|env| {
            WinWebViewEnvironment::from_parts(
                self.config.take().unwrap_or_else(default_environment_config),
                self.user_data_folder.clone(),
                self.default_host.take(),
                env,
            )
        }))
    }
}

type ControllerResultSlot = Rc<RefCell<Option<Result<ICoreWebView2Controller, WebViewError>>>>;

/// Non-blocking handle for an in-flight `CreateCoreWebView2Controller` call.
pub struct PendingWebViewController {
    env: ICoreWebView2Environment,
    profile_mode: WebViewProfileMode,
    result_slot: ControllerResultSlot,
}

impl PendingWebViewController {
    /// Returns `Some(result)` once COM has delivered the controller completion callback.
    pub fn try_complete(
        &mut self,
        owner: &mut WinWebViewEnvironment,
    ) -> Option<Result<WinWebViewController, WebViewError>> {
        let outcome = self.result_slot.borrow_mut().take()?;
        Some(outcome.and_then(|raw_controller| {
            match self.profile_mode {
                WebViewProfileMode::Standard => {
                    owner.active_standard_controllers =
                        owner.active_standard_controllers.saturating_add(1);
                }
                WebViewProfileMode::Private => {
                    owner.active_private_controllers =
                        owner.active_private_controllers.saturating_add(1);
                }
            }
            WinWebViewController::from_raw(raw_controller, self.env.clone(), self.profile_mode)
        }))
    }
}

fn start_raw_controller(
    env: &ICoreWebView2Environment,
    parent_hwnd: HWND,
    profile_mode: WebViewProfileMode,
) -> Result<ControllerResultSlot, WebViewError> {
    let result_slot: Rc<RefCell<Option<Result<ICoreWebView2Controller, WebViewError>>>> =
        Rc::new(RefCell::new(None));
    let slot_cb = Rc::clone(&result_slot);

    let handler =
        CreateCoreWebView2ControllerCompletedHandler::create(Box::new(move |hr, ctrl| {
            let outcome = match hr {
                Ok(()) => ctrl.ok_or_else(|| {
                    WebViewError::ControllerCreationFailed(
                        "CreateCoreWebView2Controller returned null controller".to_owned(),
                    )
                }),
                Err(err) => Err(WebViewError::ControllerCreationFailed(format!(
                    "CreateCoreWebView2Controller callback error: {err}"
                ))),
            };
            *slot_cb.borrow_mut() = Some(outcome);
            Ok(())
        }));

    if profile_mode.is_private() {
        let env10: ICoreWebView2Environment10 = env
            .cast()
            .map_err(|err| com_err("cast ICoreWebView2Environment10", err))?;
        // SAFETY: Creating controller options for InPrivate profile `MishaWebPrivate`.
        let options = unsafe { env10.CreateCoreWebView2ControllerOptions() }
            .map_err(|err| com_err("CreateCoreWebView2ControllerOptions", err))?;
        let profile_name = HSTRING::from(PRIVATE_PROFILE_NAME);
        // SAFETY: Setting InPrivate mode and profile name on freshly created options.
        unsafe {
            options
                .SetIsInPrivateModeEnabled(true)
                .map_err(|err| com_err("SetIsInPrivateModeEnabled", err))?;
            options
                .SetProfileName(PCWSTR(profile_name.as_ptr()))
                .map_err(|err| com_err("SetProfileName", err))?;
            env10
                .CreateCoreWebView2ControllerWithOptions(parent_hwnd, &options, &handler)
                .map_err(|err| com_err("CreateCoreWebView2ControllerWithOptions", err))?;
        }
    } else {
        // SAFETY: Creating standard WebView2 controller on STA thread.
        unsafe { env.CreateCoreWebView2Controller(parent_hwnd, &handler) }
            .map_err(|err| com_err("CreateCoreWebView2Controller", err))?;
    }

    Ok(result_slot)
}

fn create_raw_controller(
    env: &ICoreWebView2Environment,
    parent_hwnd: HWND,
    profile_mode: WebViewProfileMode,
) -> Result<ICoreWebView2Controller, WebViewError> {
    let result_slot = start_raw_controller(env, parent_hwnd, profile_mode)?;
    pump_until_ready(
        &result_slot,
        DEFAULT_COM_TIMEOUT,
        "CreateCoreWebView2Controller",
    )?
}

fn clear_profile_all_browsing_data(controller: &WinWebViewController) -> Result<(), WebViewError> {
    let profile2: ICoreWebView2Profile2 = controller
        .raw_profile()?
        .cast()
        .map_err(|err| com_err("cast ICoreWebView2Profile2", err))?;
    let slot: Rc<RefCell<Option<Result<(), WebViewError>>>> = Rc::new(RefCell::new(None));
    let slot_cb = Rc::clone(&slot);
    let handler = ClearBrowsingDataCompletedHandler::create(Box::new(move |hr| {
        *slot_cb.borrow_mut() = Some(hr.map_err(|e| wv2_err("ClearBrowsingData", e.into())));
        Ok(())
    }));
    // SAFETY: Clearing all browsing data kinds for the private profile.
    unsafe {
        profile2
            .ClearBrowsingData(COREWEBVIEW2_BROWSING_DATA_KINDS_ALL_PROFILE, &handler)
            .map_err(|err| com_err("ClearBrowsingData", err))?;
    }
    pump_until_ready(&slot, DEFAULT_COM_TIMEOUT, "ClearBrowsingData")?
}
