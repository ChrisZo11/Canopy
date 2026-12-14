<div align="center">

<img src="assets/canopy-logo.svg" alt="Canopy Logo" width="84" height="84" />

# Canopy

**A lightweight, native clear-glass desktop overlay for Windows 11 — written in Rust on plain Win32.**

[![Release](https://img.shields.io/github/v/release/ChrisZo11/Canopy?style=flat-square&color=0a84ff)](https://github.com/ChrisZo11/Canopy/releases/latest)
[![Platform](https://img.shields.io/badge/Windows-11%20x64-0078d4?style=flat-square)](https://github.com/ChrisZo11/Canopy/releases/latest)
[![Built with Rust](https://img.shields.io/badge/Rust-Win32%20%2B%20tiny--skia-orange?style=flat-square)](https://www.rust-lang.org/)
[![Binary Size](https://img.shields.io/badge/Binary-~1.3%20MB-5e5ce6?style=flat-square)](https://github.com/ChrisZo11/Canopy/releases/latest)
[![License: MIT](https://img.shields.io/badge/License-MIT-green?style=flat-square)](LICENSE)

No Electron, no Windhawk, no `explorer.exe` patching, no kernel drivers. One ~1.3 MB native executable.

[Install](#-install) • [Preview](#-preview) • [Features](#-features) • [Shortcuts](#-keyboard-shortcuts) • [Configuration](#-configuration) • [Build](#-building-from-source)

![Canopy Desktop](assets/hero.png)

</div>

---

## Why Canopy?

| | | |
|---|---|---|
| **Native Rust + Win32** | **Non-Invasive & Reversible** | **Unified Desktop Suite** |
| Single ~1.3 MB executable powered by `tiny-skia` and `UpdateLayeredWindow` — zero Electron or WebView overhead. | Never patches `explorer.exe` or installs kernel hooks; crash-guarded and out-of-process `--watchdog` restore the taskbar automatically. | Clear-glass Dock, translucent Menu Bar, Control Center, interactive flyouts, Spotlight search, and MRU App Switcher in one binary. |

---

## 📦 Install

Download the latest release from [**GitHub Releases**](https://github.com/ChrisZo11/Canopy/releases/latest):

### Option 1 — Windows Installer (`Canopy-Setup.exe`) *(Recommended)*
1. Download **`Canopy-Setup.exe`** from the [latest release](https://github.com/ChrisZo11/Canopy/releases/latest).
2. Run the installer — installs per-user (no admin UAC prompt needed), adds Start Menu shortcuts (including *Restore Windows Taskbar*), and optionally registers Canopy to start with Windows.
3. Cleanly removes everything via Windows *Installed Apps* or the Start Menu uninstaller.

### Option 2 — Standalone Portable (`canopy.exe`)
1. Download **`canopy.exe`** (~1.3 MB, zero runtime dependencies).
2. Place it anywhere and double-click to open the **Canopy Launcher**, where you can start/stop the shell, enable **Run on Windows Startup**, and customize settings live. Run `canopy.exe --shell` to launch the desktop shell directly.

> **Requirements:** Windows 11 (64-bit).
> Because releases are currently unsigned, Windows SmartScreen may show *"Windows protected your PC"* on first launch — click **More info** → **Run anyway**.

---

## 📸 Preview

| Control Center & Status Flyouts | Spotlight Search (`Alt+Space`) |
| :---: | :---: |
| ![Control Center](assets/control-center.png) | ![Spotlight Search](assets/spotlight.png) |
| **App Switcher (`Alt+Tab`)** | **About This PC** |
| ![App Switcher](assets/switcher.png) | ![About This PC](assets/about.png) |

---

## ✨ Features

- **Built-in Canopy Launcher & Customizer** — Double-clicking `canopy.exe` opens a native Win32 + `tiny-skia` settings & launcher window where you can start/stop/restart the shell, toggle **Run on Windows Startup**, customize Dock size/magnification/pins, Menu Bar layout/clock format/indicators, and Spotlight/Windows-key shortcuts with instant live reload.
- **Glass Dock** — Translucent clear-glass dock with smooth 60–144 Hz cosine magnification (`DwmFlush`), pinned apps and running app grouping (by AUMID / exe), running indicator dots, hover tooltips, drag-to-reorder, drag-out-to-unpin, click-to-focus/minimize, and right-click context menus.
- **Menu Bar & App Menus** — Translucent top bar with Canopy system menu (*About This PC*, *System Settings*, *App Store*, *Recent Items*, *Force Quit…*, *Sleep / Restart / Shut Down / Lock Screen / Log Out*, config reload/quit), active foreground app name with *File / Edit / View / Window / Help* shortcut menus, and formatted clock.
- **Control Center & Interactive Flyouts** — Built-in Control Center (Wi-Fi & Bluetooth toggles, Dark Mode toggle, Windows Power Mode switcher, Display Brightness & Master Volume sliders, Now Playing media controls) plus dedicated flyouts for Wi-Fi networks, Bluetooth devices, Volume, Battery, Month Calendar, and a Windows System Tray proxy (`^`).
- **Spotlight Search (`Alt+Space`)** — Low-level keyboard hook with instant fuzzy search over `shell:AppsFolder` apps and `ms-settings:` pages, built-in expression calculator (`meval`), web search fallback, and launch history.
- **App Switcher (`Alt+Tab` / `Alt+\``)** — MRU app switcher and same-app window cycler with 150 ms quick-tap swap, `Shift+Tab` reverse navigation, `Q` to quit the selected app, and `Esc` to cancel.
- **Safe Taskbar Takeover & Crash Guard** — Hides `Shell_TrayWnd` and secondary taskbars without modifying `explorer.exe`, registers top/bottom AppBars so maximized windows fit cleanly, and automatically restores the taskbar via panic hook, unhandled exception filter, console control handler, and out-of-process `--watchdog`.
- **Optional Reversible Tweaks (`tweaks/tweaks.ps1`)** — Apply/undo Windows appearance tweaks (`apply`, `undo`, `status`, `-DryRun`) backed by `%APPDATA%\Canopy\undo.json`, plus a UNIX/macOS-inspired PowerShell profile (`tweaks/profile.ps1`).

---

## ⌨️ Keyboard Shortcuts

| Shortcut | Action |
|---|---|
| `Alt+Space` | Toggle Spotlight search *(configurable: `Alt+Space`, `Win+Space`, `Ctrl+Space`)* |
| `Alt+Tab` / `Alt+Shift+Tab` | Open MRU App Switcher / cycle forward or backward |
| `Alt+\`` | Cycle windows of the active application |
| `Q` *(while Switcher is open)* | Quit the highlighted application |
| `Esc` *(while Switcher is open)* | Cancel switcher without switching |
| `Ctrl+Alt+Shift+Q` | **Emergency quit** — cleanly exits Canopy and restores the Windows taskbar |

---

## ⚙️ Configuration

Canopy automatically creates `%APPDATA%\Canopy\config.json` on first run and hot-reloads changes every 2 seconds. *(Upgrading from MacShell? Existing `%APPDATA%\MacShell\config.json` settings are migrated automatically on first launch.)*

| Field | Default | Description |
|---|---|---|
| `theme` | `"auto"` | `"auto"`, `"dark"`, or `"light"` |
| `hideTaskbar` | `true` | Hide the Windows taskbar while Canopy is running |
| `winKey` | `"start"` | `"start"` (keep Start menu) or `"spotlight"` (bare Win key opens Spotlight) |
| `dock.iconSize` | `56` | Base dock tile size in dip |
| `dock.magnify` | `1.75` | Cosine magnification factor (`1.0` disables magnification) |
| `dock.pinned` | `[...]` | Exe paths, `.lnk`, or `shell:AppsFolder\<AUMID>` entries |
| `menuBar.enabled` | `true` | Enable/disable the top menu bar |
| `menuBar.height` | `26` | Menu bar height in dip |
| `menuBar.transparent` | `true` | Transparent menu bar overlay with text drop shadow |
| `menuBar.clockFormat` | `"ddd d MMM  HH:mm"` | Tokens: `ddd`, `dddd`, `d`, `dd`, `MMM`, `MMMM`, `HH`, `H`, `hh`, `h`, `mm`, `ss`, `tt` |
| `menuBar.showWifi` | `true` | Show Wi-Fi indicator & flyout in the menu bar |
| `menuBar.showBattery` | `true` | Show battery percentage & flyout in the menu bar |
| `menuBar.showAppTray` | `true` | Show the Windows system tray flyout (`^`) |
| `menuBar.showVolume` | `false` | Show dedicated volume icon in the menu bar |
| `menuBar.showBluetooth` | `false` | Show dedicated Bluetooth icon in the menu bar |
| `spotlight.hotkey` | `"Alt+Space"` | `"Alt+Space"`, `"Win+Space"`, or `"Ctrl+Space"` |
| `switcher.enabled` | `true` | Enable/disable the `Alt+Tab` switcher |

### Coexistence with `yasb` / Windhawk

If you already run another top bar (such as `yasb`), set `"menuBar": { "enabled": false }` in `%APPDATA%\Canopy\config.json` so Canopy only manages the dock, Spotlight, and switcher.

---

## 🛠️ CLI & Optional Tweaks

```powershell
# Open Canopy Launcher & Settings
canopy.exe

# Start the Canopy desktop shell directly (also used by Run on Startup)
canopy.exe --shell

# Preview individual overlays without hiding the taskbar permanently
canopy.exe --demo launcher
canopy.exe --demo about
canopy.exe --demo spotlight
canopy.exe --demo switcher
canopy.exe --demo controlcenter

# Emergency taskbar restore (if force-killed)
canopy.exe --restore
```

### Reversible Tweaks Script (`tweaks\tweaks.ps1`)

Compatible with Windows PowerShell 5.1 and PowerShell 7+:

```powershell
# Check current state
powershell -NoProfile -ExecutionPolicy Bypass -File tweaks\tweaks.ps1 status

# Preview all changes without modifying the system
powershell -NoProfile -ExecutionPolicy Bypass -File tweaks\tweaks.ps1 apply -DryRun

# Apply tweaks (run elevated for HKLM shortcut-arrow and Widgets tweaks)
powershell -NoProfile -ExecutionPolicy Bypass -File tweaks\tweaks.ps1 apply -Theme dark -RestartExplorer

# Revert every change using %APPDATA%\Canopy\undo.json
powershell -NoProfile -ExecutionPolicy Bypass -File tweaks\tweaks.ps1 undo -RestartExplorer
```

Optional flags: `-RestorePoint` (admin), `-Theme leave|dark|light`, `-CursorsPath <dir>`, `-Wallpaper <file>`, `-RestartExplorer`.

---

## 🔧 Building from Source

Requires **Windows 11** and the [Rust toolchain](https://rustup.rs/):

```powershell
git clone https://github.com/ChrisZo11/Canopy.git
cd Canopy
cargo build --release
```

The standalone binary is produced at `target\release\canopy.exe`.

To also build the Windows installer locally, install [Inno Setup 6](https://jrsoftware.org/isinfo.php) and compile `installer\canopy.iss`:

```powershell
& "C:\Program Files (x86)\Inno Setup 6\ISCC.exe" installer\canopy.iss
```

---

## 🛟 Troubleshooting & Uninstall

- **Taskbar stays hidden after an unexpected kill:** Press `Ctrl+Alt+Shift+Q` or run `canopy.exe --restore` (or click *Restore Windows Taskbar* in the Start Menu if installed via `Canopy-Setup.exe`).
- **Logs & state:** Runtime logs are written to `%APPDATA%\Canopy\canopy.log` and configuration lives in `%APPDATA%\Canopy\config.json`.
- **Uninstall:** Close Canopy (taskbar is restored automatically). If installed via `Canopy-Setup.exe`, uninstall from *Settings → Apps → Installed apps* (or Start Menu). If using portable `canopy.exe`, simply delete `canopy.exe` and `%APPDATA%\Canopy`.

---

## 🙏 Attribution & License

Clean-room implementation inspired by:
- [**GodrezJr2/MacDock**](https://github.com/GodrezJr2/MacDock) (MIT) — native Rust Win32 + `tiny-skia` desktop shell architecture.
- [**Asteski/WinMac**](https://github.com/Asteski/WinMac) (MIT scripts) — Windows registry tweaks and macOS-style PowerShell aliases.

Released under the [MIT License](LICENSE).
