    const controlChannel = '__MISHA_ADBLOCK_CONTROL_CHANNEL__';
    let enabledForDocument = window.__mishaAdBlockEnabled !== false;
    let stopYouTubeRuntime = () => {};
    let syncYouTubeRecoveryMask = () => {};
    const bootstrapObservers = [];
    const stopBootstrapObservers = () => {
        for (const observer of bootstrapObservers) observer.disconnect();
        bootstrapObservers.length = 0;
    };
    const isEnabled = () => enabledForDocument;
    const disableForDocument = () => {
        enabledForDocument = false;
        stopBootstrapObservers();
        stopYouTubeRuntime();
        document.getElementById(styleId)?.remove();
        document.getElementById(remoteStyleId)?.remove();
    };
    try {
        // The setter is deliberately inert: this property is writable from
        // page script, and a live setter would let any site turn the
        // shield off for itself. The host reaches the runtime through the
        // private control channel instead, and the site-exception policy
        // script is registered before this one so its assignment to false
        // is observed by the enabledForDocument initializer above.
        Object.defineProperty(window, '__mishaAdBlockEnabled', {
            configurable: false,
            enumerable: false,
            get: () => enabledForDocument,
            set: () => {}
        });
    } catch (_) { }
    window.addEventListener(controlChannel, disableForDocument);
