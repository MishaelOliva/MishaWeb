//! WebView2 COM event handler wiring and mapping helpers.

use super::*;

/// Registers `AdBlockYouTubeRuntime` on `core` asynchronously without blocking WebView2's
/// `WebResourceRequested` pipeline with a deferral (holding a `DOCUMENT` deferral prevents
/// `AddScriptToExecuteOnDocumentCreated`'s completion callback from firing in WebView2).
///
/// Preserves `youtube_runtime_generation` stale-completion cleanup so late completions after
/// leaving YouTube or re-syncing scripts are immediately removed.
pub(super) fn attach_youtube_runtime(
    core: &ICoreWebView2,
    state: &Rc<RefCell<SharedControllerState>>,
    control_channel: &str,
    attach_gen: u64,
) {
    let script_source = adblock_youtube_runtime(control_channel);
    let h_script = HSTRING::from(script_source);
    let st_done = Rc::clone(state);
    let core_done = core.clone();
    let completed = AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(
        move |hr, id_pwstr| {
            let stale = {
                let mut s = st_done.borrow_mut();
                if hr.is_ok() {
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
                }
            };

            if let Some(stale_id) = stale {
                let h_id = HSTRING::from(stale_id);
                let _ = unsafe { core_done.RemoveScriptToExecuteOnDocumentCreated(&h_id) };
            }
            Ok(())
        },
    ));

    // SAFETY: Invoking `AddScriptToExecuteOnDocumentCreated` on STA thread outside any `RefCell` borrow.
    if unsafe { core.AddScriptToExecuteOnDocumentCreated(&h_script, &completed) }.is_err() {
        let mut s = state.borrow_mut();
        if s.youtube_runtime_generation == attach_gen {
            s.youtube_runtime_attached = false;
        }
    }
}

pub(super) fn wire_core_events(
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
                // so in-page links (e.g., Google Search -> YouTube) initiate `AdBlockYouTubeRuntime`
                // registration immediately without redundant COM churn or deadlocking deferrals.
                let (transition, control_channel, detach_id, attach_gen) = {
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
                            let _ = s
                                .script_guard
                                .remove(DocumentScriptKind::AdBlockYouTubeRuntime, None);
                        }
                        YouTubeRuntimeTransition::NoChange => {}
                    }
                    let ch = s.adblock_control_channel.clone();
                    s.push_event(WebViewEvent::NavigationStarting {
                        uri,
                        is_user_initiated: user_init.as_bool(),
                        is_redirected: redirected.as_bool(),
                    });
                    (transition, ch, detach_id, attach_gen)
                };

                if let Some(core) = sender {
                    match transition {
                        YouTubeRuntimeTransition::Attach => {
                            attach_youtube_runtime(&core, &st, &control_channel, attach_gen);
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

    // NewWindowRequested (deferred so the host shell attaches a new native tab via `SetNewWindow`)
    {
        let st = Rc::clone(state);
        let handler = NewWindowRequestedEventHandler::create(Box::new(move |_sender, args| {
            if let Some(args) = args {
                let mut uri_ptr = PWSTR::null();
                // SAFETY: Reading requested popup URI from live `ICoreWebView2NewWindowRequestedEventArgs`.
                let uri = if unsafe { args.Uri(&mut uri_ptr) }.is_ok() {
                    take_co_task_mem_string(uri_ptr)
                } else {
                    String::new()
                };
                let mut user_init = BOOL::default();
                // SAFETY: Reading `IsUserInitiated` flag from live event args.
                let _ = unsafe { args.IsUserInitiated(&mut user_init) };
                let is_user_initiated = user_init.as_bool();

                // SAFETY: Mark handled immediately so WebView2 never spawns an external Edge window.
                let _ = unsafe { args.SetHandled(true) };
                // SAFETY: Acquire deferral so the host shell can create a tab and call `SetNewWindow`.
                if let Ok(deferral) = unsafe { args.GetDeferral() } {
                    let mut s = st.borrow_mut();
                    s.pending_new_windows.push_back(PendingNewWindowRequest {
                        uri: uri.clone(),
                        is_user_initiated,
                        args: args.clone(),
                        deferral,
                        completed: false,
                    });
                    s.push_event(WebViewEvent::NewWindowRequested {
                        uri,
                        is_user_initiated,
                    });
                } else {
                    let mut s = st.borrow_mut();
                    s.push_event(WebViewEvent::NewWindowRequested {
                        uri,
                        is_user_initiated,
                    });
                }
            }
            Ok(())
        }));
        // SAFETY: Registering `NewWindowRequested` handler on live `ICoreWebView2`.
        unsafe { core.add_NewWindowRequested(&handler, &mut token) }
            .map_err(|err| com_err("add_NewWindowRequested", err))?;
    }

    // WindowCloseRequested (lets ended calls and completed OAuth popups close their tab cleanly)
    {
        let st = Rc::clone(state);
        let handler = WindowCloseRequestedEventHandler::create(Box::new(move |_sender, _args| {
            st.borrow_mut()
                .push_event(WebViewEvent::WindowCloseRequested);
            Ok(())
        }));
        // SAFETY: Registering `WindowCloseRequested` handler on live `ICoreWebView2`.
        unsafe { core.add_WindowCloseRequested(&handler, &mut token) }
            .map_err(|err| com_err("add_WindowCloseRequested", err))?;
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

pub(super) fn map_web_resource_context(ctx: COREWEBVIEW2_WEB_RESOURCE_CONTEXT) -> AdBlockResourceType {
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
