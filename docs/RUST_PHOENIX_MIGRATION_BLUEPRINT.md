# MishaWeb v3.0 ("Phoenix") — Rust + GPUI Migration Blueprint

> **Goal:** Transition MishaWeb from C# (.NET 10 LTS WinForms) to a pure Rust architecture modeled after Discord Phoenix: decoupled Rust core crates, a GPU-accelerated **GPUI** (`zed-industries/gpui`) desktop shell, and native **WebView2 COM** hosting on Windows x64 — while preserving full v2.6.0 feature parity, user profile compatibility, and verification contracts.

---

## 1. Architectural Shift: v2.6.0 vs. v3.0 ("Phoenix")

Unlike Electron apps (where switching to Rust eliminates a bundled Chromium + Node.js runtime), MishaWeb v2.6.0 is already lean (~3.21 MB framework-dependent exe, ~50 MB self-contained with .NET 10) because it delegates web rendering to the OS-installed **Microsoft Edge WebView2 Evergreen Runtime**.

Transitioning MishaWeb to a Rust + GPUI stack targets a different set of concrete wins:

| Dimension | MishaWeb v2.6.0 (Current) | MishaWeb v3.0 "Phoenix" (Target) |
| :--- | :--- | :--- |
| **Runtime & Binary** | .NET 10 LTS (~50 MB self-contained / ~3.2 MB FDD) | Native static Rust binary (~5–12 MB standalone, zero .NET runtime) |
| **UI Layer** | GDI+ double-buffered WinForms (`MainForm.*.cs`) | GPU-accelerated **GPUI** (`zed-industries/gpui`, Taffy Flexbox, 120 FPS frame pipeline) |
| **Web Engine** | `Microsoft.Web.WebView2.WinForms` | Direct COM via `webview2-com` + `windows` crate (child HWND host) |
| **Core Subsystems** | C# GC-managed (`AdBlockEngine`, `PublicSuffixRules`, `AddressSuggestionEngine`, `BrowserExtensions`) | Zero-GC Rust crates (`mishaweb-adblock`, `mishaweb-psl`, `mishaweb-suggestions`, `mishaweb-extensions`) |
| **Memory Profile** | Managed heap + GC pauses during filter compile / tab churn | Deterministic allocation, `mmap`-able binary rule snapshots, zero managed runtime overhead |
| **Future Portability** | Locked to Windows Forms | Core crates (`state`, `psl`, `adblock`, `suggestions`, `extensions`, `workspace`) are OS-agnostic; only `mishaweb-webview` is Windows-specific |

```text
+-------------------------------------------------------------------+
|                   MISHAWEB DESKTOP SHELL (RUST)                   |
|                 crates/mishaweb-ui (GPUI + Taffy)                 |
|  - Custom title bar, Liquid Glass chrome, 120 FPS hover fades     |
|  - Tab strip, SmartSearchBar, Multi-View 2.0 splitters            |
|  - Native Start Page 2.0 & WindowKind::PopUp overlays             |
+-------------------------------------------------------------------+
        |                                           |
        v                                           v
+-------------------------------+   +-------------------------------+
|     CORE CRATES (OS-AGNOSTIC) |   |   NATIVE WEBVIEW2 HOST (WIN)  |
| - mishaweb-state              |   | - crates/mishaweb-webview     |
| - mishaweb-psl                |   | - webview2-com + windows-rs   |
| - mishaweb-adblock            |   | - Standard & InPrivate UDFs   |
| - mishaweb-suggestions        |   | - WebResourceRequested filter |
| - mishaweb-extensions         |   | - Document-start CSS/JS inject|
| - mishaweb-workspace          |   | - AcceleratorKeyPressed bridge|
+-------------------------------+   +-------------------------------+
```

---

## 2. Target Cargo Workspace Structure

Build the Rust workspace side-by-side in a new `phoenix/` directory (or root Cargo workspace alongside `desktop/`) so **v2.6.0 remains buildable and releasable** until Phase 6 cutover.

```text
MishaWeb/
├── desktop/                     # Existing C# v2.6.0 (frozen for maintenance during migration)
├── desktop.tests/               # Existing C# + Node contract/memory probes (reused in Phase 6)
├── phoenix/                     # New Rust workspace
│   ├── Cargo.toml               # Workspace manifest (pinned dependencies + release LTO profile)
│   ├── Cargo.lock
│   └── crates/
│       ├── mishaweb-state/      # settings.json schema (v2.6.0 compatible), policies, dirty tracking
│       ├── mishaweb-psl/        # Public Suffix List matcher
│       ├── mishaweb-adblock/    # Filter compiler, matcher, binary snapshot, cosmetic/YT scripts
│       ├── mishaweb-suggestions/# Local history/bookmark/tab ranker + live search client
│       ├── mishaweb-extensions/ # CRX3/CRX2 parser, signature verification, manifest permissions
│       ├── mishaweb-workspace/  # TabLifecyclePolicy (3-tier), MultiViewLayout, ReaderMode script
│       ├── mishaweb-webview/    # Windows WebView2 COM wrapper, child HWND manager, flags, downloads
│       └── mishaweb-ui/         # GPUI binary (`MishaWeb.exe`), theme, chrome, popups, dialogs
└── docs/
    └── RUST_PHOENIX_MIGRATION_BLUEPRINT.md
```

### Recommended Release Profile (`phoenix/Cargo.toml`)
```toml
[profile.release]
opt-level = 3
lto = "thin"
codegen-units = 1
strip = "symbols"
panic = "abort"
```

---

## 3. C# to Rust Subsystem Mapping

| Current C# File(s) in `desktop/` | Approx. Size | Target Rust Crate | Migration Notes |
| :--- | :--- | :--- | :--- |
| `BrowserState.cs`, `BrowserPolicy.cs`, `BrowserFeaturePolicies.cs`, `WebsiteThemePolicy.cs`, `CommunicationCompatibilityPolicy.cs`, `TextSafety.cs` | ~123 KB | `mishaweb-state` | Keep 100% JSON field compatibility with `%LOCALAPPDATA%\MishaWeb\settings.json` via `serde` (`#[serde(rename_all = "PascalCase")]` + `#[serde(default)]`). |
| `PublicSuffixRules.cs` | ~279 KB | `mishaweb-psl` | Replace generated C# lookup tables with a compact static PHF/trie or the `psl` crate; verify exact eTLD+1 parity against existing smoke tests. |
| `AdBlockEngine.cs`, `AdBlockDocumentScript.cs` | ~330 KB | `mishaweb-adblock` | Preserve 20 filter sources, category attribution (`Ad`, `Privacy`, `ScriptAbuse`, `Unbreak`), unsupported rewrite rejection (`$redirect=`, `$empty`, etc.), cached cosmetic CSS wrappers, and split universal/YouTube document-start scripts. Evaluate `rkyv` or `bincode` for zero-copy `compiled-rules-v2.bin`. |
| `AddressSuggestionEngine.cs`, `SearchSuggestionService.cs` | ~60 KB | `mishaweb-suggestions` | Preserve pinned top-3 local tab/bookmark/history matches and strict privacy guard (never send typed URLs, IPs, or `localhost` to Google Suggest). |
| `BrowserExtensions.cs` | ~127 KB | `mishaweb-extensions` | Parse CRX3 protobuf headers (`prost`) + CRX2, verify publisher signatures, parse `manifest.json` permissions, and manage `%LOCALAPPDATA%\MishaWeb\Extensions`. |
| `TabLifecyclePolicy.cs`, `MultiViewLayout.cs`, `BrowserPerformance.cs`, `SystemResourceInfo.cs`, `ReaderModeScript.cs` | ~73 KB | `mishaweb-workspace` | Pure state machines + Windows memory query (`GlobalMemoryStatusEx`) + embedded Reader Mode 2.0 JS. |
| `MainForm.WebView.cs`, `WebView2LoaderBootstrap.cs` | ~158 KB | `mishaweb-webview` | Embed `WebView2Loader.dll` (via `include_bytes!`), preserve `BuildAdditionalBrowserArguments` (including `MISHAWEB_DISABLE_GPU_RASTERIZATION` and `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS` passthrough), Standard vs. InPrivate UDFs, and `WebResourceRequested`. |
| `MainForm.*.cs`, `NativeStartPage.cs`, `NativeUiTheme.cs`, `SmartSearchBar.cs`, `MultiViewControls.cs`, `AddressSuggestionPopup.cs`, `ExtensionsManagerForm.cs`, `SavedItemsDialog.cs`, `VoiceAudioSettingsDialog.cs`, `NativeFeatureSurfaces.cs`, `BrandArtwork.cs`, `StartPageArtwork.cs`, `Program.cs` | ~1.35 MB | `mishaweb-ui` | Rebuild chrome and surfaces in GPUI. Keep embedded brand/backdrop assets (`bunny-night-garden-v2.jpg`, `mishaweb-bunny-logo-runtime.png`) and release idle Start Page GPU textures after 3 seconds to match v2.6.0 RAM discipline. |

---

## 4. Critical Engineering Risks & How to Solve Them Up Front

### 4.1 Child HWND Airspace (Z-Order) Over GPUI
- **The Problem:** On Windows, a WebView2 controller hosted as a child HWND paints in a native Win32 surface *above* GPUI's GPU canvas. Any GPUI element rendered inside the main window (dropdowns, Address Suggestion list, Download toast, Site Info popover, `Ctrl+Tab` overlay, context menus) will be clipped *behind* the active WebView2 pane.
- **The Solution (Primary):** Render all floating chrome overlays as borderless, owned **GPUI popup windows (`WindowKind::PopUp`)** positioned in screen coordinates relative to the main window (the same structural trick WinForms uses with `AddressSuggestionPopup` and the non-activating download toast). For full-window modals (like Extensions Manager or Settings), either open an owned GPUI dialog window or temporarily hide the active WebView2 controllers while the modal is open.
- **Future Alternative:** WebView2's `ICoreWebView2CompositionController` (DirectComposition visual hosting) allows true composited layering, but adds significant COM/DirectComposition complexity. Start with child HWNDs + `WindowKind::PopUp` to ship reliably first.

### 4.2 Multi-View Geometry & Per-Monitor DPI Synchronization
- **The Problem:** GPUI lays out panes in logical pixels via Taffy, while WebView2 expects physical pixel `RECT` bounds on its child HWND.
- **The Solution:** Build a custom GPUI `WebViewSlot` element in `mishaweb-ui` that captures its computed `Bounds<Pixels>` during `prepaint`, multiplies by the window's current `scale_factor()`, and pushes a single batched `SetWindowPos` + `ICoreWebView2Controller::SetBounds` update per pane only when bounds or visibility actually change. Keep the 6 px grab-pill splitters in GPUI so dragging stays at 120 FPS and updates child HWNDs cleanly.

### 4.3 Keyboard Focus & Shortcut Routing
- **The Problem:** Once a user clicks inside a web page, WebView2 owns Win32 keyboard focus and GPUI will not see keystrokes.
- **The Solution:** Hook `ICoreWebView2Controller::AcceleratorKeyPressed` in `mishaweb-webview`. Intercept browser-level shortcuts (`Ctrl+T`, `Ctrl+W`, `Ctrl+Shift+T`, `Ctrl+L`, `Ctrl+K`, `Ctrl+Tab`, `Ctrl+Shift+N`, `Ctrl+1..9`, `F5`, `Alt+Left/Right`), mark them `Handled = true`, and dispatch the corresponding GPUI `Action` onto the main window's event loop. When GPUI focuses the `SmartSearchBar`, explicitly call Win32 `SetFocus(gpui_hwnd)` so typing never leaks back to WebView2.

### 4.4 GPUI Pre-1.0 API Churn
- **The Problem:** `zed-industries/gpui` is pre-1.0 and tracks the latest stable Rust compiler with periodic breaking API changes.
- **The Solution:** Pin `gpui` to an exact commit/version in `Cargo.lock` and keep **all** GPUI imports strictly inside `crates/mishaweb-ui`. None of the 7 lower crates should depend on `gpui`, so framework upgrades only ever touch the UI shell.

### 4.5 Zero-Data-Loss Upgrade from v2.6.0
- Preserve exact paths under `%LOCALAPPDATA%\MishaWeb\`:
  - `settings.json` (read all v2.6.0 fields; preserve unknown fields via `#[serde(flatten)]` if needed)
  - `WebView2\` (reuse existing cookies, logins, and site storage)
  - `Extensions\` (reuse installed CRX/unpacked extensions)
  - `Filters\` (store Rust binary cache as `compiled-rules-v2.bin` so v2.6.0 and v3.0 can coexist safely during testing)

---

## 5. Phased Migration Roadmap

### Phase 0: Toolchain, Workspace & Golden Fixtures
**Objective:** Prepare the Rust environment and lock down behavioral parity tests before writing application code.
1. Install Rust (`rustup`, stable `x86_64-pc-windows-msvc` toolchain) and Visual Studio C++ Build Tools (if not already present).
2. Initialize `phoenix/Cargo.toml` with the 8-crate workspace skeleton.
3. Export a small set of golden test fixtures from `desktop.tests/Program.cs` (sample `settings.json`, PSL test cases, AdBlock URL/resource-type match expectations, Multi-View layout ratios, Tab Lifecycle tier transitions) into `phoenix/fixtures/`.
- **Exit Gate:** `cargo check --workspace` and `cargo test --workspace` succeed cleanly on Windows x64; `npm run desktop:check` on v2.6.0 remains green.

### Phase 1: OS-Agnostic Core Crates (`state`, `psl`, `workspace`, `suggestions`)
**Objective:** Port all pure-logic browser subsystems with unit tests matching `desktop.tests/Program.cs`.
1. **`mishaweb-state`**: Deserialize real v2.6.0 `settings.json` files, implement dirty-section tracking and atomic temp-file-rename saves, port `BrowserPolicy`, `WebsiteThemePolicy`, `CommunicationCompatibilityPolicy`, and `TextSafety`.
2. **`mishaweb-psl`**: Implement eTLD+1 extraction and validate against golden PSL cases.
3. **`mishaweb-workspace`**: Port `TabLifecyclePolicy` (3-tier active/MRU, low-memory background, idle sleep/discard with audible/Multi-View/download/call protections), `MultiViewLayout` (`Single`/`Split`/`Tri`/`Quad` ratio math), `SystemResourceInfo`, and `ReaderModeScript`.
4. **`mishaweb-suggestions`**: Port local scoring/ranking for open tabs, bookmarks, and history + privacy-guarded live suggestions.
- **Exit Gate:** 100% of ported unit tests pass in `cargo test`; real v2.6.0 `settings.json` round-trips without losing fields.

### Phase 2: AdBlock Engine & CRX Extensions (`adblock`, `extensions`)
**Objective:** Port the two heaviest CPU/memory subsystems and benchmark them against C#.
1. **`mishaweb-adblock`**: Port filter parser, domain/token index, regex budget/audit rules, category attribution (`Ads`, `Trackers`, `Privacy`, `Scripts`), cosmetic CSS wrapper generator, and split universal/YouTube document-start scripts. Add fast binary snapshot serialization (`compiled-rules-v2.bin`).
2. **`mishaweb-extensions`**: Port CRX3/CRX2 header parsing, publisher proof verification, manifest permission parsing, and unpacked directory loading.
3. Verify generated document-start and Reader Mode JS against the existing Node contract suites (`AdBlockDocumentScript.test.mjs`, `ReaderModeScript.test.mjs`).
- **Exit Gate:** AdBlock compile time, snapshot load time, and per-request match latency meet or beat v2.6.0; all Node script contract tests pass.

### Phase 3: Native WebView2 Host + Minimal GPUI Proof-of-Concept
**Objective:** De-risk the hardest Windows integration boundary early — before building the full UI.
1. Build `crates/mishaweb-webview`:
   - Load embedded `WebView2Loader.dll` cleanly.
   - Create `ICoreWebView2Environment` with exact v2.6.0 browser arguments (including `MISHAWEB_DISABLE_GPU_RASTERIZATION` and `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS` support).
   - Wire `WebResourceRequested` directly into `mishaweb-adblock`.
   - Wire `AddScriptToExecuteOnDocumentCreated` for cosmetic CSS + dark mode / reduced motion scripts.
   - Wire `AcceleratorKeyPressed` to forward shortcuts to GPUI.
2. Build a minimal `mishaweb-ui` window in GPUI:
   - Custom borderless window with rounded caption buttons and Per-Monitor DPI scaling.
   - Single `WebViewSlot` hosting a live WebView2 child HWND.
   - One `WindowKind::PopUp` floating overlay to verify zero airspace clipping.
- **Exit Gate:** GPUI window opens in < 500 ms, loads a page via WebView2, blocks ads via `mishaweb-adblock`, resizes smoothly across DPI changes, routes `Ctrl+L` / `Ctrl+T` cleanly, and displays a floating popup over the webview without clipping.

### Phase 4: Full Browser Chrome, Multi-View 2.0 & Start Page 2.0
**Objective:** Reach daily-driver parity for the main browsing experience in GPUI.
1. **Theme & Chrome**: Liquid Glass styling, violet Incognito theme, ~110 ms hover fades (zero idle CPU, auto-disabled in High Contrast).
2. **Tab Strip**: Pinned icon-only tabs, bottom loading progress bars, clickable audio-mute indicators, middle-click close, drag-to-reorder.
3. **SmartSearchBar**: Glass search bar, inline error feedback, clear (`×`) button, `WindowKind::PopUp` Address Suggestion dropdown with top-3 pinned local matches.
4. **Multi-View 2.0**: `Single`/`Split`/`Tri`/`Quad` layouts, 6 px grab-pill splitters, per-pane headers with muted domain pills and Maximize/Restore, live tab drag drop-zone previews, compact sleeping/error cards.
5. **Start Page 2.0**: Renderer-free GPUI Start Page, 6-tile quick-link grid, clickable status strip, and 3-second idle backdrop texture release.
6. **Tab Lifecycle Wiring**: Connect `TabLifecyclePolicy` to WebView2 `TrySuspend` / discard / restore.
- **Exit Gate:** Full daily browsing works across 1–4 panes with Multi-View persistence, tab sleep/wake, and Start Page 2.0.

### Phase 5: Secondary Surfaces, Downloads & Extensions UI
**Objective:** Complete all remaining v2.6.0 dialogs and workflows.
1. **Downloads**: Non-activating `WindowKind::PopUp` download toast anchored under the Downloads button with live `KB/s` / `MB/s` speed, progress bar, **Open** / **Show in folder** / **Cancel**, high-risk executable prompt, and recent download history.
2. **Site Info Popover**: Categorized block counts (`Ads`, `Trackers`, `Privacy`, `Scripts`), per-site ad-block toggle, dark-mode exclusion, zoom, and mic/audio permissions.
3. **Extensions Manager**: Instant-open GPUI window/view with in-place card updates, CRX/ZIP/Store install, **Open folder** / **View in Store** / **Copy ID**.
4. **Saved Items & Utilities**: Bookmarks, History, Named Sessions, Voice/Audio settings, adaptive-height `Ctrl+Tab` switcher, InPrivate (`Ctrl+Shift+N`) ephemeral window, Picture-in-Picture, and Reader Mode 2.0.
- **Exit Gate:** Feature-complete parity checklist against `README.md` v2.6.0.

### Phase 6: Verification Probes, Packaging & Cutover
**Objective:** Prove memory/startup wins objectively and switch release automation to Rust.
1. Run the existing Node probes directly against the Rust `MishaWeb.exe`:
   - `desktop.tests/ProbeLaunchContract.test.mjs`
   - `desktop.tests/MemoryAcceptanceProbe.test.mjs`
   - `desktop.tests/MemoryChurnAnalysis.test.mjs`
2. Record side-by-side benchmarks vs. v2.6.0: cold launch time, idle RAM, 10-tab churn RAM, AdBlock compile/load time, and binary size.
3. Update `build/Publish-MishaWeb.ps1`, `Install-MishaWeb.bat`, and `.github/workflows/windows.yml` to build and sign/hash the Rust release binary (`MishaWeb.exe`, `MishaWeb.sha256`, `MishaWeb.release.json`).
4. Tag a final `v2.6.x` maintenance branch for the C# codebase, then promote `phoenix/` to the primary v3.0.0 build.
- **Exit Gate:** All probes pass, CI green on `windows-latest`, and v2.6.0 user profiles upgrade cleanly on first launch.

---

## 6. Local Prerequisites Before Starting Phase 0

During the initial environment check on this machine:
- **.NET SDK `10.0.103`** is installed (so v2.6.0 builds and tests work right now).
- **`rustc` and `cargo`** were not found on `PATH`.

To set up the Rust toolchain for Windows x64 (`msvc`):
```powershell
# Install rustup (includes rustc, cargo, clippy, rustfmt)
winget install Rustlang.Rustup

# After restarting the terminal, verify:
rustc --version
cargo --version
rustup target list --installed
```
*(Ensure Visual Studio Build Tools with the **Desktop development with C++** workload and Windows 10/11 SDK are installed so `link.exe` and the Windows SDK headers are available for `windows-rs` and `gpui`.)*
