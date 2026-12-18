    const isYouTubeHost = value => value === 'youtube.com'
        || value.endsWith('.youtube.com')
        || value === 'youtube-nocookie.com'
        || value.endsWith('.youtube-nocookie.com')
        || value === 'youtubekids.com'
        || value.endsWith('.youtubekids.com');
    const host = location.hostname.toLowerCase();
    const isYouTube = /(^|\.)(youtube\.com|youtu\.be|youtube-nocookie\.com|googlevideo\.com)$/i.test(location.hostname)
        || isYouTubeHost(host);
    const recoveryMaskAttribute = 'data-misha-youtube-recovery';

    // Curated list rules and the audited selectors below cover YouTube.
    // Compiled CosmeticRuleSet handles general sites without slow wildcard globs.
    const selectors = [];

    if (isYouTube) {
        // Ad placements collapse the single unit that hosts them. Hiding a
        // whole feed shelf or search row would take real videos with it,
        // so the :has() rules are scoped to the individual promoted item
        // and the shared ad slot is hidden on its own everywhere else.
        selectors.push(
            '#masthead-ad', '#panels ytd-engagement-panel-section-list-renderer[target-id="engagement-panel-ads"]',
            '.video-ads', '.ytp-ad-module', '.ytp-ad-overlay-container', '.ytp-ad-progress-list',
            'ytd-ad-slot-renderer', 'ytd-display-ad-renderer', 'ytd-promoted-sparkles-web-renderer',
            'ytd-in-feed-ad-layout-renderer', 'ytd-search-pyv-renderer',
            'ytd-banner-promo-renderer', 'ytd-statement-banner-renderer',
            'ytd-rich-item-renderer:has(> #content > ytd-ad-slot-renderer)',
            'ytd-compact-promoted-item-renderer', 'ytd-promoted-sparkles-text-search-renderer',
            'ytd-video-masthead-ad-v15-renderer', 'ytd-player-legacy-desktop-watch-ads-renderer',
            'ytd-reel-item-renderer:has(ad-slot-renderer)',
            'ytm-companion-ad-renderer', 'ytm-companion-slot', 'ytm-promoted-sparkles-web-renderer',
            'ytm-shorts-lockup-view-model:has(ad-slot-renderer)',
            'ytm-rich-item-renderer:has(ad-slot-renderer)', 'ad-slot-renderer',
            '.ytp-ad-player-overlay', '.ytp-ad-player-overlay-layout',
            '.ytp-ad-player-overlay-instream-info', '.ytp-ad-text',
            '.ytp-ad-preview-container', '.ytp-ad-action-interstitial',
            '.ytp-ad-overlay-slot', '.ytp-ad-image-overlay', '.ytp-ad-overlay-text',
            'ytm-ad-overlay', 'ytm-player-legacy-desktop-watch-ads-renderer',
            '.ytp-paid-content-overlay', 'ytd-merchandise-shelf-renderer',
            '.ytp-ad-player-overlay-flyout-cta', '.ytp-ad-survey',
            'ytd-ad-break-renderer', '.ytp-suggested-action'
        );
    }

    const installStyle = () => {
        if (!isEnabled()) {
            stopBootstrapObservers();
            return;
        }
        if (!isYouTube || !document.documentElement || document.getElementById(styleId)) return;
        const style = document.createElement('style');
        style.id = styleId;
        style.textContent = selectors.join(',')
            + '{display:none !important; visibility:hidden !important; min-height:0 !important;}'
            + (isYouTube
                ? '#cinematics, #cinematics-container, ytd-watch-flexy #cinematics { display: none !important; }'
                    + 'tp-yt-paper-dialog:has(ytd-enforcement-message-view-model), '
                    + 'tp-yt-paper-dialog:has(yt-enforcement-message-view-model), '
                    + 'tp-yt-paper-dialog:has(#enforcement-message)'
                    + '{display:none !important; visibility:hidden !important; pointer-events:none !important;}'
                    + `html[${recoveryMaskAttribute}] ytd-enforcement-message-view-model,`
                    + `html[${recoveryMaskAttribute}] yt-enforcement-message-view-model`
                    + '{display:none !important; visibility:hidden !important; pointer-events:none !important;}'
                    // A generic player error is hidden only after the strict
                    // transport-stall predicate verifies that a bounded retry is
                    // underway. The document-start pre-arm cannot hide real errors.
                    + `html[${recoveryMaskAttribute}="verified"] .ytp-error,`
                    + `html[${recoveryMaskAttribute}="verified"] .ytp-error-content-wrap,`
                    + `html[${recoveryMaskAttribute}="verified"] .ytp-error-content,`
                    + `html[${recoveryMaskAttribute}="verified"] `
                    + 'yt-playability-error-supported-renderers#error-screen'
                    + '{display:none !important; visibility:hidden !important; pointer-events:none !important;}'
                : '');
        document.documentElement.appendChild(style);
        if (isYouTube) {
            syncYouTubeRecoveryMask();
        }
    };
    installStyle();
    if (isYouTube && !document.documentElement) {
        const styleBootstrapObserver = new MutationObserver(() => {
            installStyle();
            if (document.documentElement || !isEnabled()) {
                styleBootstrapObserver.disconnect();
            }
        });
        bootstrapObservers.push(styleBootstrapObserver);
        styleBootstrapObserver.observe(document, { childList: true });
    }
    if (isYouTube && document.readyState === 'loading') {
        document.addEventListener('DOMContentLoaded', installStyle, { once: true });
    }

    if (!isYouTube || !isEnabled()) return;

    const installYouTubeRuntime = () => {
        if (!isYouTube || !isEnabled()) return;
        let stopCleanup = () => {};
        let stopRecovery = () => {};
        let stopPristineFrameHook = () => {};
        stopYouTubeRuntime = () => {
            stopCleanup();
            stopRecovery();
            stopPristineFrameHook();
        };
