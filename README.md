# MishaWeb

> [!WARNING]
> **Windows only.** MishaWeb is built on Rust (GPUI 0.3.0 / D3D11) and the Microsoft Edge WebView2 Evergreen Runtime. WebView2 does not ship for macOS or Linux, so this project targets Windows 10/11 x64 exclusively.

A lightweight native Windows desktop browser shell in **Rust 2024 + GPUI 0.3.0** hosting Microsoft Edge WebView2 Evergreen, featuring a zero-copy `rkyv` ad blocker, Multi-View split panes, 3-tier tab memory management, CRX3/CRX2 extension loading, and local/live address suggestions — compiled into a single ~13.5 MB native executable with **zero `.NET` runtime required**.

[![Windows Release Verification](https://github.com/MishaelOliva/MishaWeb/actions/workflows/windows.yml/badge.svg)](https://github.com/MishaelOliva/MishaWeb/actions/workflows/windows.yml)
[![Release](https://img.shields.io/github/v/release/MishaelOliva/MishaWeb?label=Release)](https://github.com/MishaelOliva/MishaWeb/releases/latest)
[![Platform](https://img.shields.io/badge/Platform-Windows%20x64-blue.svg)](https://github.com/MishaelOliva/MishaWeb)
[![Rust](https://img.shields.io/badge/Rust-2024%20%2B%20GPUI%200.3-orange.svg)](https://www.rust-lang.org/)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

![MishaWeb Browser Interface](docs/screenshots/audit-loaded.png)

## What it does

- **Web browsing via WebView2**: Embeds the Microsoft Edge WebView2 Evergreen Runtime to render HTML5, CSS, and WebAssembly with hardware acceleration without bundling a separate Chromium binary.
- **Multi-View split workspace**: Supports `Single`, `Split` (2-pane), `Tri` (3-pane), and `Quad` (4-pane) layouts inside one window with 6 px grab-pill splitters, per-pane headers with domain pills and Maximize/Restore buttons, live drag drop-zone previews, unique pane-to-tab assignment, and persisted split ratios.
- **Zero-copy `rkyv` ad and tracker blocking**: Downloads and caches filter lists in the background via WinHTTP (`misha-filters-net`), compiles them into a memory-mapped `compiled-rules-v2.rkyv` snapshot (`misha-adblock`), attributes blocks per host/category in Site Info, and syncs split universal/YouTube document-start scripts across both omnibox and in-page navigations.
- **3-tier tab lifecycle management**: Runs a periodic policy sweep (`misha-tabs`) backed by `GlobalMemoryStatusEx` that protects active, MRU-resident, visible Multi-View, audible, pinned, and downloading tabs while applying low-memory targets, WebView2 suspend, or discard with scroll-position restoration to idle background tabs.
- **Extension support**: Ingests Chrome Web Store URLs/IDs, signed CRX3/CRX2 packages, and unpacked ZIP/folder extensions (`misha-extensions`) with publisher proof validation, manifest permission review, update checks, and isolated InPrivate profiles.
- **Downloads and non-activating popups**: Renders download toasts, omnibox suggestions, Site Info, Command Palette (`Ctrl+K`), MRU switcher (`Ctrl+Tab`), and dialogs in zero-flash `WindowKind::PopUp` hosts anchored cleanly to the main window.
- **Start Page 2.0, suggestions, and Reader Mode 2.0**: Ships a renderer-free Start Page with a 6-tile quick-link grid, instant local history/bookmark/open-tab suggestions with debounced privacy-filtered live search (`misha-suggest`), Liquid Glass dark/Incognito/High Contrast themes, clickable tab audio-mute indicators, Picture-in-Picture, and Reader Mode.

## Architecture

MishaWeb v3.0.0 ("Phoenix") is organized as a 15-crate Rust 2024 workspace under `rust/`:

```
+-------------------------------------------------------------+
|                   MISHAWEB PHOENIX HOST                     |
|         (Rust 2024 / GPUI 0.3.0 D3D11 / mimalloc)           |
+-------------------------------------------------------------+
       |                                     |
       v                                     v
+-----------------------------+   +---------------------------+
|      NATIVE GPUI CHROME     |   |   PURE-RUST SUBSYSTEMS    |
| - misha-ui-theme & metrics  |   | - misha-adblock (rkyv)    |
| - misha-ui-chrome (titlebar |   | - misha-filters-net       |
|   toolbar, Start Page, MV)  |   | - misha-tabs (lifecycle)  |
| - WindowKind::PopUp hosts   |   | - misha-layout (MultiView)|
| - Win32 frameless & Snap    |   | - misha-suggest & state   |
|   Layouts subclassing       |   | - misha-extensions (CRX3) |
+-----------------------------+   +---------------------------+
       |                                     |
       +----------------------+--------------+
                              |
                              v
       +---------------------------------------------+
       |      MICROSOFT EDGE WEBVIEW2 EVERGREEN      |
       | - misha-webview & misha-webview-win (COM)   |
       | - Standard profile vs isolated InPrivate    |
       | - WebResourceRequested network filtering    |
       | - Generation-guarded document-start scripts |
       +---------------------------------------------+
```

Because MishaWeb links directly to Windows APIs (D3D11, WinHTTP, Win32) and the OS-installed Edge WebView2 runtime, the release binary is a single ~13.5 MB `MishaWeb.exe` with no `.NET` or Electron runtime overhead.

## What's new in v3.0.0 ("Phoenix")

- **Full Rust 2024 + GPUI 0.3.0 migration**: Replaced the legacy C# / .NET 10 WinForms host with a 15-crate Rust workspace, cutting the standalone binary from ~50 MB (self-contained .NET) to ~13.5 MB with `mimalloc` and zero runtime prerequisites.
- **Zero-copy `rkyv` AdBlock & background filter sync**: Evaluates `compiled-rules-v2.rkyv` directly over `memmap2` without heap deserialization, refreshes filter lists in the background via WinHTTP, and dynamically syncs the YouTube runtime script on in-page link navigations.
- **Native frameless windowing & `F11` fullscreen**: Clean Win32 non-client caption dispatch with Windows 11 Snap Layouts support, guaranteed 64 px+ titlebar drag area, close-time state flushing on all exit paths, and full chrome collapse in `F11` fullscreen.
- **3-tier tab lifecycle & debounced live suggestions**: Wired `misha-tabs` suspend/discard sweeps with scroll restoration and `misha-suggest` privacy-filtered live completions with stale-response cancellation.
- **Modularized `browser_window` & zero-COM render path**: Split the main window controller into focused submodules (`mod`, `wake`, `tabs`, `webview_bridge`, `popups`, `actions`, `render`, `selftest_p3`) and removed per-frame `SetBounds` calls and string/closure churn from `render()`.

## Quick start

### Option 1: Download Prebuilt Release

1. Download **`MishaWeb.exe`** (or the release archive) from the [Latest Release](https://github.com/MishaelOliva/MishaWeb/releases/latest).
2. Double-click **`MishaWeb.exe`** to launch directly — only Windows 10/11 x64 and the pre-installed Edge WebView2 Runtime are required.

### Option 2: Build and Run from Source

#### Prerequisites

- Windows 10 or Windows 11 (x64)
- [Rust stable toolchain](https://rustup.rs/) (edition 2024, with `clippy` and `rustfmt`)
- [Microsoft Edge WebView2 Runtime](https://developer.microsoft.com/en-us/microsoft-edge/webview2/) (pre-installed on modern Windows)
- Node.js 24+ (for running the `.mjs` contract and script regression tests)

```powershell
git clone https://github.com/MishaelOliva/MishaWeb.git
cd MishaWeb

# Build the release binary
npm run rust:build

# Run the desktop application
cargo run --manifest-path rust/Cargo.toml --release -p misha-app
```

## Configuration

| Setting / Shortcut | Description | Default Location |
| :--- | :--- | :--- |
| Standard Profile | WebView2 cookies, cache, and site storage | `%LOCALAPPDATA%\MishaWeb\WebView2` |
| Browser Settings & State | Tabs, Multi-View layout, bookmarks, history, permissions, and recent downloads | `%LOCALAPPDATA%\MishaWeb\settings.json` |
| InPrivate Mode (`Ctrl+Shift+N`) | Opens an ephemeral window with isolated storage and no extensions | Temporary directory, deleted on close |
| Extension Storage | Managed CRX/unpacked extension payloads and user scripts | `%LOCALAPPDATA%\MishaWeb\Extensions` |
| Filter Catalog & Snapshot | Cached filter lists and zero-copy `rkyv` compiled rule snapshot (`compiled-rules-v2.rkyv`) | `%LOCALAPPDATA%\MishaWeb\AdBlockCache` |
| Diagnostics & Crash Logs | Rotating operational log and panic flush logs | `%LOCALAPPDATA%\MishaWeb\diagnostics.log` |

## Testing & Verification

```powershell
# Run workspace check, strict clippy (-D warnings), Rust unit/golden/runtime tests, and 5 Node contract tests
npm run desktop:check

# Build optimized release binary
npm run rust:build

# Run automated Gate 3 & Gate 4 live WebView2 + GPUI self-tests
npm run rust:selftest

# Publish and validate a clean Phoenix release artifact
npm run desktop:publish
npm run desktop:verify-publish
```

## Known limitations

- **Windows only**: Built on GPUI Windows (D3D11) and Microsoft Edge WebView2; does not target macOS or Linux.
- **Runtime dependency**: Requires Microsoft Edge WebView2 Evergreen Runtime present on the system.
- **Ad blocker scope**: Network filtering intercepts requests exposed through WebView2 APIs, and cosmetic filtering injects CSS rules at document start. It does not execute arbitrary procedural scriptlet injection.
- **Ad blocker response rewrites**: Rules carrying `$redirect=`, `$redirect-rule=`, `$empty`, `$mp4`, `$all`, and `$priority=` are dropped rather than applied.

## License

This project is licensed under the [MIT License](LICENSE). Third-party library notices and upstream filter list licenses are documented in [`licenses/THIRD-PARTY-NOTICES.txt`](licenses/THIRD-PARTY-NOTICES.txt).

---
*Built by [Mishael Oliva](https://github.com/MishaelOliva) • [LinkedIn](https://www.linkedin.com/in/mishael-oliva-96a31b3a2)*
