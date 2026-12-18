    let stopYouTubeRuntime = () => {};
    let syncYouTubeRecoveryMask = () => {};
    const bootstrapObservers = [];
    const stopBootstrapObservers = () => {
        for (const observer of bootstrapObservers) observer.disconnect();
        bootstrapObservers.length = 0;
    };
    const controlChannel = '__MISHA_ADBLOCK_CONTROL_CHANNEL__';
    const isEnabled = () => window.__mishaAdBlockEnabled !== false;
    window.addEventListener(controlChannel, () => {
        stopBootstrapObservers();
        stopYouTubeRuntime();
    });
