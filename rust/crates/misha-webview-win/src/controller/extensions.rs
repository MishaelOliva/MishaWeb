//! ICoreWebView2Profile7 browser extension management methods (sync + async).

use super::*;

impl WinWebViewController {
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

    /// Starts a non-blocking `GetBrowserExtensions` query without calling `pump_until_ready`.
    pub fn begin_list_browser_extensions(&self) -> Result<PendingExtensionList, WebViewError> {
        let profile7: ICoreWebView2Profile7 = self
            .raw_profile()?
            .cast()
            .map_err(|err| com_err("cast ICoreWebView2Profile7", err))?;
        let slot: AsyncSlot<Vec<InstalledExtensionInfo>> = Rc::new(RefCell::new(None));
        let slot_cb = Rc::clone(&slot);
        let state_cb = Rc::clone(&self.state);

        let handler =
            ProfileGetBrowserExtensionsCompletedHandler::create(Box::new(move |hr, list_opt| {
                let outcome = match hr {
                    Ok(()) => match list_opt {
                        Some(list) => {
                            let mut count = 0u32;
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
                state_cb.borrow().notify_wake();
                Ok(())
            }));

        // SAFETY: Async query on live `ICoreWebView2Profile7` outside any `RefCell` borrow.
        unsafe { profile7.GetBrowserExtensions(&handler) }
            .map_err(|err| com_err("GetBrowserExtensions(async list)", err))?;
        Ok(PendingExtensionList { slot })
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

    /// Starts a non-blocking enable/disable operation for a browser extension by ID
    /// without calling `pump_until_ready` on the UI thread.
    pub fn begin_set_browser_extension_enabled(
        &mut self,
        extension_id: &str,
        enabled: bool,
    ) -> Result<(), WebViewError> {
        let profile7: ICoreWebView2Profile7 = self
            .raw_profile()?
            .cast()
            .map_err(|err| com_err("cast ICoreWebView2Profile7", err))?;
        let target_id = extension_id.to_owned();
        let handler =
            ProfileGetBrowserExtensionsCompletedHandler::create(Box::new(move |hr, list_opt| {
                if hr.is_err() {
                    return Ok(());
                }
                let Some(list) = list_opt else {
                    return Ok(());
                };
                let mut count = 0u32;
                // SAFETY: Reading extension list entries inside the WebView2 STA completion callback.
                if unsafe { list.Count(&mut count) }.is_err() {
                    return Ok(());
                }
                for idx in 0..count {
                    if let Ok(ext) = unsafe { list.GetValueAtIndex(idx) } {
                        let mut id_ptr = PWSTR::null();
                        if unsafe { ext.Id(&mut id_ptr) }.is_ok()
                            && take_co_task_mem_string(id_ptr) == target_id
                        {
                            let enable_handler =
                                BrowserExtensionEnableCompletedHandler::create(Box::new(|_| Ok(())));
                            // SAFETY: Calling `Enable` asynchronously on live `ICoreWebView2BrowserExtension`.
                            let _ = unsafe { ext.Enable(enabled, &enable_handler) };
                            break;
                        }
                    }
                }
                Ok(())
            }));
        // SAFETY: Calling `GetBrowserExtensions` asynchronously on live `ICoreWebView2Profile7`.
        unsafe { profile7.GetBrowserExtensions(&handler) }
            .map_err(|err| com_err("GetBrowserExtensions(async enable)", err))
    }

    /// Starts a non-blocking remove operation for a browser extension by ID
    /// without calling `pump_until_ready` on the UI thread.
    pub fn begin_remove_browser_extension(
        &mut self,
        extension_id: &str,
    ) -> Result<(), WebViewError> {
        let profile7: ICoreWebView2Profile7 = self
            .raw_profile()?
            .cast()
            .map_err(|err| com_err("cast ICoreWebView2Profile7", err))?;
        let target_id = extension_id.to_owned();
        let handler =
            ProfileGetBrowserExtensionsCompletedHandler::create(Box::new(move |hr, list_opt| {
                if hr.is_err() {
                    return Ok(());
                }
                let Some(list) = list_opt else {
                    return Ok(());
                };
                let mut count = 0u32;
                // SAFETY: Reading extension list entries inside the WebView2 STA completion callback.
                if unsafe { list.Count(&mut count) }.is_err() {
                    return Ok(());
                }
                for idx in 0..count {
                    if let Ok(ext) = unsafe { list.GetValueAtIndex(idx) } {
                        let mut id_ptr = PWSTR::null();
                        if unsafe { ext.Id(&mut id_ptr) }.is_ok()
                            && take_co_task_mem_string(id_ptr) == target_id
                        {
                            let remove_handler =
                                BrowserExtensionRemoveCompletedHandler::create(Box::new(|_| Ok(())));
                            // SAFETY: Calling `Remove` asynchronously on live `ICoreWebView2BrowserExtension`.
                            let _ = unsafe { ext.Remove(&remove_handler) };
                            break;
                        }
                    }
                }
                Ok(())
            }));
        // SAFETY: Calling `GetBrowserExtensions` asynchronously on live `ICoreWebView2Profile7`.
        unsafe { profile7.GetBrowserExtensions(&handler) }
            .map_err(|err| com_err("GetBrowserExtensions(async remove)", err))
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
