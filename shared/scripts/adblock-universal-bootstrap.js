(() => {
    const styleId = '__misha_adblock_style';
    const remoteStyleId = '__misha_adblock_remote_style';
    const controlChannel = '__MISHA_ADBLOCK_CONTROL_CHANNEL__';
    let enabledForDocument = window.__mishaAdBlockEnabled !== false;
    if (!Object.getOwnPropertyDescriptor(window, '__mishaAdBlockEnabled')) {
        try {
            // Keep setter inert so page scripts cannot turn the shield off.
            Object.defineProperty(window, '__mishaAdBlockEnabled', {
                configurable: false,
                enumerable: false,
                get: () => enabledForDocument,
                set: () => {}
            });
        } catch (_) { }
    }
    const disableForDocument = () => {
        enabledForDocument = false;
        document.getElementById(styleId)?.remove();
        document.getElementById(remoteStyleId)?.remove();
    };
    window.addEventListener(controlChannel, disableForDocument);
    void styleId;
    void remoteStyleId;
})();
