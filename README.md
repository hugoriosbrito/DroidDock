<div align="center">
  <img src="ui/public/icon.png" width="112" alt="DroidDock logo" />

  <h1>DroidDock</h1>
  <p><em>By Hugo Rios</em></p>

  <p><strong>Your Android devices. One workspace. Zero clutter.</strong></p>
  <p>A local-first desktop companion for Android developers and testers: mirror screens at 60 FPS,<br/>
  pair over Wi-Fi, inspect HTTPS traffic, audit accessibility, and connect AI agents over MCP.</p>

  <p>
    <img src="https://img.shields.io/badge/version-0.3.1-brightgreen" alt="Version 0.3.1" />
    <img src="https://img.shields.io/badge/license-GPL--3.0--or--later-blue" alt="License: GPL-3.0-or-later" />
    <img src="https://img.shields.io/badge/built%20with-Tauri%202-24C8DB" alt="Built with Tauri 2" />
    <img src="https://img.shields.io/badge/platform-Windows-0078D6" alt="Platform: Windows" />
    <img src="https://img.shields.io/badge/100%25-local-35A55A" alt="100% local" />
  </p>

  <p>
    🇬🇧 English&nbsp;&nbsp;·&nbsp;&nbsp;🇧🇷 <a href="./README.pt-BR.md">Português</a>
  </p>
</div>

<br/>

<p align="center">
  <img src="docs/screenshots/devices-light.png" width="49%" alt="DroidDock devices workspace, light theme" />
  <img src="docs/screenshots/devices-dark.png" width="49%" alt="DroidDock devices workspace, dark theme" />
</p>

## What is DroidDock?

Tired of juggling five terminal tabs, Android Studio just to boot an emulator, a
separate proxy tool, and raw `adb` commands every time you debug a phone? That's
DroidDock in one sentence: every Android device—physical or virtual, USB or
Wi-Fi—inside one fast native workspace.

No account, no cloud relay, no telemetry. DroidDock ships with `adb` and
`scrcpy-server` v4.1 bundled right inside the installer. Plug in a device or
scan a QR code, and you're mirroring, inspecting traffic, browsing files, or
driving the screen from your AI coding agent in seconds.

## ✨ Why you'll like it

- 📱 **60 FPS hardware-accelerated mirroring**: streams `scrcpy-server` v4.1 H.264 directly into an OffscreenCanvas WebCodecs/WebGL2 stage with `<1 ms` touch, scroll, keyboard, and clipboard input
- 🔄 **Portrait, landscape & Capture Window**: the stage automatically adapts when you rotate your phone, plus a clean borderless pop-out Capture Window built for OBS and demos
- 📶 **Zero-cable Wi-Fi QR pairing**: pair Android 11+ devices by scanning a QR code or entering a pairing code, with built-in LAN routing that bypasses VPN / Tailscale subnet hijacks
- 🔁 **Automatic reconnection** when the cable or Wi-Fi drops, with paired phones saved in the app and the mirror resuming on its own
- 👥 **Several phones side by side** in Live, up to four, added from the top button
- 📋 **Screenshots and recordings ready to paste** with Ctrl+C, plus a button that opens their folder
- 🛎️ **Keeps running in the tray** when the window closes, so phones stay connected
- 🤖 **Built-in MCP server & 1-click agent setup**: exposes 100+ local device tools over HTTP JSON-RPC (`127.0.0.1:41735/mcp`) and automatically detects & connects local AI agents (Claude Code, Claude Desktop, Cursor, Codex, Windsurf, Gemini CLI, VS Code, OpenCode) along with the DroidDock skill
- 🖥️ **AVD & SDK manager**: create, launch, monitor boot progress, stop, snapshot, and delete Android emulators—plus browse and install SDK system images without opening Android Studio
- 🌐 **MITM HTTPS network inspector**: capture live HTTP/HTTPS requests with local CA generation, one-click device CA install, throttling profiles, HAR export, and copy-as-cURL
- 📁 **Files & data explorer**: navigate device storage with a native path bar, push/pull files, create folders, and monitor free space
- 📊 **Live performance monitor**: track real FPS percentiles (`p50`/`p90`/`p99`), jank ratio, CPU, memory, and top processes on a rolling sample window
- 🎨 **Design comparison overlay**: drop a Figma/PNG reference on top of the live screen with overlay, pixel diff, side-by-side, split slider, loupe, grid, ruler, and color contrast sampler
- ♿ **Accessibility (WCAG) auditor**: dumps the real `uiautomator` hierarchy, runs 15+ detectors across WCAG criteria, highlights nodes directly on the screenshot, and taps elements on device
- 🐛 **One-click bug bundles**: collects screenshot, logcat buffer, `dumpsys`, device info, and your action timeline into a single shareable bundle
- 📜 **Apps, Logcat & Intents**: install/launch/stop/clear/uninstall APKs, stream virtualized logcat with package PID tracking and crash folding, and fire custom or preset intents
- 🎛️ **Device controls**: toggle connectivity, simulate battery, display density/font scale/dark mode, cellular states, GPS coordinates, and hardware buttons
- ⌨️ **Command palette (`Ctrl+K`)**: jump to any tab, trigger mirror actions, run presets, or fire Android keys without leaving the keyboard
- 🌐 **English & Portuguese**: switch languages anytime from the sidebar footer
- 🌓 **Light & dark themes** designed for long debugging sessions
- 🔒 **Local-first & private**: everything talks directly over local ADB, WebSocket, and loopback HTTP. The only internet request the app makes on its own is the check for new releases on GitHub

## 📸 See it in action

<details open>
<summary><strong>Performance, Files &amp; Network Inspector</strong></summary>
<br/>

<p align="center">
  <img src="docs/screenshots/performance-dark.png" width="32%" alt="Performance monitor view" />
  <img src="docs/screenshots/files-dark.png" width="32%" alt="Files and data explorer view" />
  <img src="docs/screenshots/network-dark.png" width="32%" alt="Network MITM inspector view" />
</p>

</details>

## 🧭 Status

DroidDock **0.3.1** is available on Windows as a standalone NSIS installer
(`.exe`) with `adb` and `scrcpy` v4.1 bundled out of the box—no manual PATH
setup required. Grab the latest installer from
[GitHub Releases](https://github.com/hugoriosbrito/DroidDock/releases/latest).

From 0.3.1 on, DroidDock looks for new releases on GitHub by itself. An
**Update** button shows up in the title bar when there is one, and Settings has
a manual check. The installer is compared with the published SHA-256 before it
opens.

> **Note:** Windows SmartScreen may show a warning until the binary is
> code-signed. Click **More info → Run anyway** if you downloaded it directly
> from the official GitHub Releases page.

### Download / build the installer

```bash
npm install
npm run package     # → src-tauri/target/release/bundle/nsis/DroidDock_*_x64-setup.exe
```

## 🤝 Contributing & running from source

Want to inspect the internals, fix a bug, or run DroidDock from source? Here is
everything you need to get started.

<details>
<summary><strong>Quick start</strong></summary>
<br/>

You'll need [Node.js](https://nodejs.org) (20+) and [Rust](https://rustup.rs)
installed. On Windows, you'll also need the
[Visual Studio Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/)
with the **Desktop development with C++** workload (for MSVC + WebView2).

```bash
git clone https://github.com/hugoriosbrito/DroidDock.git
cd DroidDock
npm install
npm start
```

That's it: DroidDock launches in dev mode with hot reload. Connect a phone over
USB or click **Pair device** to attach over Wi-Fi.

</details>

<details>
<summary><strong>Low on disk space on <code>C:</code>?</strong></summary>
<br/>

```powershell
$env:CARGO_HOME = "D:\cargo-home"
$env:CARGO_TARGET_DIR = "D:\path\to\DroidDock\src-tauri\target"
$env:TEMP = "D:\Temp"
$env:TMP = "D:\Temp"
```

Local linker overrides can live in `.cargo/config.toml` (gitignored).

</details>

<details>
<summary><strong>Running tests &amp; building a release installer</strong></summary>
<br/>

```bash
npm test                                          # frontend & parser unit tests
cargo test --manifest-path src-tauri/Cargo.toml   # Rust backend tests
npm run package                                   # Windows NSIS setup.exe
```

</details>

<details>
<summary><strong>How it's built</strong></summary>
<br/>

| Layer       | Technology                                              |
| ----------- | ------------------------------------------------------- |
| Shell       | [Tauri 2](https://tauri.app) + Rust                     |
| Frontend    | React 19 + TypeScript + Vite                            |
| Mirroring   | `scrcpy-server` v4.1 H.264 + WebCodecs / WebGL2 Worker  |
| Transport   | Direct ADB smart-socket + loopback binary WebSocket     |
| Networking  | Embedded Rust MITM proxy (`rustls` + `rcgen` + `ring`)  |
| AI / Agents | Embedded HTTP JSON-RPC 2.0 MCP server (`127.0.0.1`)     |

```text
ui/                         # React 19 + TypeScript UI & WebCodecs decoder worker
src-tauri/                  # Tauri 2 Rust backend (ADB, scrcpy, proxy, MCP, mDNS Wi-Fi)
  nsis/                     # NSIS installer hooks (stops bundled adb cleanly on update)
scrcpy-win64-v4.1/          # Bundled adb & scrcpy v4.1 runtime resources
tests/                      # Node unit tests (logcat, a11y, design diff, Wi-Fi pairing)
docs/                       # Screenshots and architecture notes
```

</details>

Issues, ideas, and pull requests are all welcome.

## 📄 License

Copyright (c) 2026 Hugo Rios

DroidDock is free software: you can redistribute it and/or modify it under the
terms of the [GNU General Public License](./LICENSE) as published by the Free
Software Foundation, either version 3 of the License, or (at your option) any
later version. It is distributed WITHOUT ANY WARRANTY; see the license for details.

Releases up to and including v0.2.0 were published under the MIT License and
remain available under those terms.

The bundled `scrcpy-win64-v4.1/` binaries are third-party software and keep their
own license ([Apache-2.0](./scrcpy-win64-v4.1/LICENSE.txt)).

<div align="center">
<sub>Built with Tauri, Rust, React, and scrcpy. No account, no cloud, no telemetry.</sub>
</div>
