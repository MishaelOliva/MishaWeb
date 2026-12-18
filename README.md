# MishaWeb

> [!WARNING]
> **Windows only.** MishaWeb is built with Rust (GPUI / Direct3D 11) and the Microsoft Edge WebView2 Evergreen Runtime. WebView2 does not ship for macOS or Linux, so this project only targets Windows 10/11 x64.

A lightweight Windows desktop browser written in **Rust** using **GPUI** and **Microsoft Edge WebView2 Evergreen**. It ships as a single ~13.8 MB native executable with built-in ad blocking, split-pane Multi-View, background tab memory management, Chrome extension loading, and address bar suggestions—with no `.NET` or Electron runtime required.

[![Windows Release Verification](https://github.com/MishaelOliva/MishaWeb/actions/workflows/windows.yml/badge.svg)](https://github.com/MishaelOliva/MishaWeb/actions/workflows/windows.yml)
[![Release](https://img.shields.io/github/v/release/MishaelOliva/MishaWeb?label=Release)](https://github.com/MishaelOliva/MishaWeb/releases/latest)
[![Platform](https://img.shields.io/badge/Platform-Windows%20x64-blue.svg)](https://github.com/MishaelOliva/MishaWeb)
[![Rust](https://img.shields.io/badge/Rust-2024-orange.svg)](https://www.rust-lang.org/)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

![MishaWeb Browser Interface](docs/screenshots/audit-loaded.png)

## What it does

- **Web browsing via WebView2**: Uses the system-installed Microsoft Edge WebView2 Evergreen Runtime to render pages with hardware acceleration instead of bundling a separate copy of Chromium.
- **Split-pane Multi-View**: Supports 1, 2, 3, and 4-pane layouts in one window with draggable splitters, per-pane headers, Maximize/Restore buttons, drag-to-split previews, and saved split ratios.
- **Built-in ad and tracker blocking**: Downloads and caches filter lists in the background, compiles them into a fast local cache (`compiled-rules-v2.rkyv`), shows per-site block counts in Site Info, and injects cosmetic and YouTube cleanup scripts on page load.
- **Background tab memory management**: Tracks system memory and automatically reduces memory, suspends, or unloads idle background tabs (restoring scroll position when reopened) while keeping active, recent, visible split-pane, pinned, audio, and downloading tabs awake.
- **Chrome extensions**: Installs extensions from Chrome Web Store URLs/IDs, local `.crx` packages, or unpacked folders, checks package signatures and manifest permissions before installing, and keeps InPrivate windows isolated.
- **Downloads and popups**: Shows download progress toasts, address bar suggestions, Site Info, Command Palette (`Ctrl+K`), and the `Ctrl+Tab` switcher in native popups anchored to the main window.
- **Start Page and Reader Mode**: Includes a native Start Page with a 6-tile quick-link grid, local history/bookmark/open-tab suggestions with optional live search, dark/Incognito/High Contrast themes, tab mute toggles, Picture-in-Picture, and Reader Mode.

## Architecture

MishaWeb v3.0.0 is organized as a 15-crate Rust workspace under `rust/`:

```
+-------------------------------------------------------------+
|                      MISHAWEB DESKTOP                       |
|                (Rust / GPUI D3D11 / mimalloc)               |
+-------------------------------------------------------------+
       |                                     |
       v                                     v
+-----------------------------+   +---------------------------+
|      NATIVE GPUI UI         |   |     CORE RUST CRATES      |
| - misha-ui-theme            |   | - misha-adblock           |
| - misha-ui-chrome (titlebar |   | - misha-filters-net       |
|   toolbar, Start Page, MV)  |   | - misha-tabs              |
| - Native popup windows      |   | - misha-layout            |
| - Win32 frameless window &  |   | - misha-suggest & state   |
|   Windows 11 Snap Layouts   |   | - misha-extensions (CRX)  |
+-----------------------------+   +---------------------------+
       |                                     |
       +----------------------+--------------+
                              |
                              v
       +---------------------------------------------+
       |      MICROSOFT EDGE WEBVIEW2 EVERGREEN      |
       | - misha-webview & misha-webview-win (COM)   |
       | - Standard profile vs isolated InPrivate    |
       | - Network request filtering                 |
       | - Document-start script & CSS injection     |
       +---------------------------------------------+
```

Because MishaWeb calls Windows APIs directly and uses the OS-installed Edge WebView2 runtime, the release binary is a single ~13.8 MB `MishaWeb.exe` with no `.NET` or Electron runtime overhead.

## What's new in v3.0.0

- **Rewritten in Rust**: Replaced the C# / .NET 10 WinForms app with a 15-crate Rust + GPUI workspace, shrinking the standalone executable from ~50 MB to ~13.8 MB with no runtime installer needed.
- **Faster ad blocking and filter updates**: Loads compiled filter rules straight from disk (`compiled-rules-v2.rkyv`), refreshes filter lists in the background via WinHTTP, and keeps YouTube ad-cleanup scripts synced across in-page navigations.
- **Native frameless window and `F11` fullscreen**: Custom Win32 titlebar with Windows 11 Snap Layouts support, reliable drag area, clean state saving on exit, and full chrome hiding in `F11` fullscreen.
- **Tab memory sweeps and live suggestions**: Background tab suspend/unload with scroll restoration and local + live address bar completions.

## Quick start

### Option 1: Download Prebuilt Release

1. Download **`MishaWeb.exe`** or **`MishaWeb-v3.0.0-win-x64.zip`** from the [Latest Release](https://github.com/MishaelOliva/MishaWeb/releases/latest).
2. Double-click **`MishaWeb.exe`** to run (requires Windows 10/11 x64 and the pre-installed Edge WebView2 Runtime).

### Option 2: Build and Run from Source

#### Prerequisites

- Windows 10 or Windows 11 (x64)
- [Rust stable toolchain](https://rustup.rs/) (edition 2024, with `clippy` and `rustfmt`)
- [Microsoft Edge WebView2 Runtime](https://developer.microsoft.com/en-us/microsoft-edge/webview2/) (pre-installed on modern Windows)
- Node.js 24+ (for running the `.mjs` script tests)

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
| InPrivate Mode (`Ctrl+Shift+N`) | Opens a temporary window with isolated storage and no extensions | Temporary directory, deleted on close |
| Extension Storage | Installed CRX/unpacked extensions and user scripts | `%LOCALAPPDATA%\MishaWeb\Extensions` |
| Filter Catalog & Cache | Cached filter lists and compiled rule cache (`compiled-rules-v2.rkyv`) | `%LOCALAPPDATA%\MishaWeb\AdBlockCache` |
| Diagnostics & Crash Logs | Rotating operational log and crash logs | `%LOCALAPPDATA%\MishaWeb\diagnostics.log` |

## Testing & Verification

```powershell
# Run Rust check, clippy (-D warnings), workspace tests, and 5 Node script tests
npm run desktop:check

# Build release binary
npm run rust:build

# Run live WebView2 + GPUI self-tests
npm run rust:selftest

# Publish and validate a release build
npm run desktop:publish
npm run desktop:verify-publish
```

## Known limitations

- **Windows only**: Built on GPUI Windows (D3D11) and Microsoft Edge WebView2; does not target macOS or Linux.
- **Runtime dependency**: Requires Microsoft Edge WebView2 Evergreen Runtime on the system.
- **Ad blocker scope**: Network filtering intercepts requests exposed through WebView2 APIs, and cosmetic filtering injects CSS rules at document start. It does not execute arbitrary procedural scriptlets.
- **Ad blocker response rewrites**: Rules using `$redirect=`, `$redirect-rule=`, `$empty`, `$mp4`, `$all`, and `$priority=` are skipped rather than rewritten.

## License

This project is licensed under the [MIT License](LICENSE). Third-party library notices and upstream filter list licenses are listed in [`licenses/THIRD-PARTY-NOTICES.txt`](licenses/THIRD-PARTY-NOTICES.txt).

---
*Built by [Mishael Oliva](https://github.com/MishaelOliva) • [LinkedIn](https://www.linkedin.com/in/mishael-oliva-96a31b3a2)*
