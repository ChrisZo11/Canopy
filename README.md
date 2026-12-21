<div align="center">

<a href="https://github.com/ChrisZo11/Canopy/releases/latest">
  <img src="assets/hero-banner.svg" alt="Canopy: a clear-glass desktop shell for Windows 11" width="100%" />
</a>

<br />

[![Release](https://img.shields.io/badge/release-v0.3.1-0a84ff?style=flat-square)](https://github.com/ChrisZo11/Canopy/releases/latest)
[![Platform](https://img.shields.io/badge/Windows-11%20x64-0078d4?style=flat-square&logo=windows11&logoColor=white)](https://github.com/ChrisZo11/Canopy/releases/latest)
[![Built with Rust](https://img.shields.io/badge/Rust-Win32%20%2B%20tiny--skia-orange?style=flat-square&logo=rust&logoColor=white)](https://www.rust-lang.org/)
[![Binary Size](https://img.shields.io/badge/binary-~1.3%20MB-5e5ce6?style=flat-square)](https://github.com/ChrisZo11/Canopy/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-30d158?style=flat-square)](LICENSE)

### Your Windows desktop, under glass.

A dock that actually magnifies, a menu bar that knows what app you're in, Spotlight on <kbd>Alt</kbd>+<kbd>Space</kbd>,<br />
and a real <kbd>Alt</kbd>+<kbd>Tab</kbd>, all in **one ~1.3 MB native executable**.

**No Electron · No Windhawk · No `explorer.exe` patching · No kernel drivers**

[**⬇ Download**](https://github.com/ChrisZo11/Canopy/releases/latest) &nbsp;·&nbsp;
[Launcher](#-canopy-launcher) &nbsp;·&nbsp;
[Preview](#-preview) &nbsp;·&nbsp;
[Features](#-features) &nbsp;·&nbsp;
[Shortcuts](#-keyboard-shortcuts) &nbsp;·&nbsp;
[Config](#-configuration) &nbsp;·&nbsp;
[Build](#-building-from-source)

<br />

<img src="assets/hero.png" alt="Canopy desktop with the glass dock and menu bar" width="100%" />

</div>

<br />

## Why Canopy?

<table>
<tr>
<td width="33%" valign="top">

### 🦀 Native to the core
One ~1.3 MB executable, drawn with `tiny-skia` and pushed to screen with `UpdateLayeredWindow`. No Electron, no WebView, no runtime to install.

</td>
<td width="33%" valign="top">

### 🛡️ Safe to try
Never patches `explorer.exe` and installs no kernel hooks. A crash guard and an out-of-process `--watchdog` bring your taskbar back automatically.

</td>
<td width="33%" valign="top">

### 🧩 The whole suite
Glass Dock, Menu Bar, Control Center, flyouts, Spotlight, and an MRU App Switcher in one binary.

</td>
</tr>
</table>

---

## 📦 Install

Grab the latest build from [**GitHub Releases**](https://github.com/ChrisZo11/Canopy/releases/latest), then pick one:

<table>
<tr>
<th width="50%">🧙 Installer: <code>Canopy-Setup.exe</code> <sup>recommended</sup></th>
<th width="50%">🎒 Portable: <code>canopy.exe</code></th>
</tr>
<tr>
<td valign="top">

1. Download **`Canopy-Setup.exe`**.
2. Run it. It installs **per-user**, so there's no UAC prompt.
3. You get Start Menu shortcuts (including *Restore Windows Taskbar*) and can optionally start Canopy with Windows.
4. Remove it any time from Windows *Installed Apps*.

</td>
<td valign="top">

1. Download **`canopy.exe`** (~1.3 MB, zero dependencies).
2. Put it anywhere and double-click it to open the **Canopy Launcher**.
3. Start the shell, toggle *Run on Windows Startup*, and tweak settings live.
4. Prefer the terminal? `canopy.exe --shell` launches the shell directly.

</td>
</tr>
</table>

> [!NOTE]
> **Requires Windows 11 (64-bit).** Releases aren't code-signed yet, so SmartScreen may say *"Windows protected your PC"* on first launch. Click **More info** → **Run anyway**.

---

## 🎬 Canopy Launcher

Double-click `canopy.exe` and you get a native control room for the shell. One click on **Start Canopy** brings the Dock, Menu Bar, Spotlight, and Switcher to life. **Stop** hands your desktop straight back to Windows.

<div align="center">
  <img src="assets/launcher-demo.svg" alt="Canopy Launcher: clicking Start Canopy launches the shell, clicking Stop shuts it down" width="88%" />
</div>

<br />

| Page | What you can do |
|---|---|
| **General** | Start / Stop / Restart the shell, *Run on Windows Startup*, hide the Windows taskbar, Auto / Dark / Light theme |
| **Dock** | Icon size and magnification with a live preview, plus a pinned-app manager with real app icons and custom icon overrides |
| **Menu Bar** | Layout, clock format, and which indicators show (Wi-Fi, battery, volume, Bluetooth, tray) |
| **Shortcuts** | Spotlight hotkey and what the bare <kbd>Win</kbd> key does |
| **System** | In-app GitHub Releases auto-updater, taskbar recovery tools, config files, and reset |

Every change reloads live. You never need to restart the shell.

---

## 📸 Preview

<table>
<tr>
<td align="center" width="50%"><img src="assets/control-center.png" alt="Control Center" /><br /><b>Control Center & Status Flyouts</b></td>
<td align="center" width="50%"><img src="assets/spotlight.png" alt="Spotlight Search" /><br /><b>Spotlight Search</b> · <kbd>Alt</kbd>+<kbd>Space</kbd></td>
</tr>
<tr>
<td align="center"><img src="assets/switcher.png" alt="App Switcher" /><br /><b>App Switcher</b> · <kbd>Alt</kbd>+<kbd>Tab</kbd></td>
<td align="center"><img src="assets/about.png" alt="About This PC" /><br /><b>About This PC</b></td>
</tr>
</table>

---

## ✨ Features

<details open>
<summary><b>🚢 Glass Dock</b>: smooth magnification, pins, and running apps</summary>
<br />

- Translucent clear-glass dock with smooth **60–144 Hz cosine magnification** (synced with `DwmFlush`).
- Pinned apps plus running apps grouped by AUMID / exe, with running-indicator dots and hover tooltips.
- **Drag to reorder** and **drag out to unpin**. Click to focus or minimize. Right-click for window / pin / quit menus.

</details>

<details>
<summary><b>🍏 Menu Bar & App Menus</b>: a top bar that follows your active app</summary>
<br />

- Canopy system menu: *About This PC*, *System Settings*, *App Store*, *Recent Items*, *Force Quit…*, *Sleep / Restart / Shut Down / Lock Screen / Log Out*, config reload, and quit.
- Shows the active foreground app's name with *File / Edit / View / Window / Help* shortcut menus.
- A clock you can format however you like (see [`menuBar.clockFormat`](#-configuration)).

</details>

<details>
<summary><b>🎛 Control Center & Flyouts</b>: quick toggles right from the menu bar</summary>
<br />

- **Control Center:** Wi-Fi and Bluetooth toggles, Dark Mode, Windows Power Mode, Brightness and Volume sliders, and Now Playing media controls.
- Separate flyouts for **Wi-Fi networks**, **Bluetooth devices**, **Volume**, **Battery** (health, capacity, voltage, charge rate, temperature), **Calendar**, and the **System Tray** (`^`).

</details>

<details>
<summary><b>🔍 Spotlight Search</b>: <kbd>Alt</kbd>+<kbd>Space</kbd> to launch anything</summary>
<br />

- Instant fuzzy search over every `shell:AppsFolder` app and `ms-settings:` page.
- Built-in calculator (`meval`): type `2^10 / 4` and get the answer.
- Falls back to a web search and remembers your launch history.

</details>

<details>
<summary><b>🔀 App Switcher</b>: a real MRU <kbd>Alt</kbd>+<kbd>Tab</kbd></summary>
<br />

- MRU app switcher plus a same-app window cycler (<kbd>Alt</kbd>+<kbd>`</kbd>).
- 150 ms quick-tap swap, <kbd>Shift</kbd>+<kbd>Tab</kbd> to go backward, <kbd>Q</kbd> to quit the highlighted app, <kbd>Esc</kbd> to cancel.

</details>

<details>
<summary><b>🛡️ Safe Taskbar Takeover</b>: hides the taskbar and always brings it back</summary>
<br />

- Hides `Shell_TrayWnd` and secondary taskbars **without modifying `explorer.exe`**.
- Registers top and bottom AppBars, so maximized windows fit neatly between the menu bar and the dock.
- Restores the taskbar through a panic hook, an unhandled-exception filter, a console control handler, and an out-of-process `--watchdog`.

</details>

<details>
<summary><b>🪄 Optional Reversible Tweaks</b>: Windows appearance tweaks you can undo</summary>
<br />

- `tweaks/tweaks.ps1` with `apply`, `undo`, `status`, and `-DryRun`, backed by `%APPDATA%\Canopy\undo.json`.
- A UNIX / macOS-flavored PowerShell profile in `tweaks/profile.ps1`.

</details>

---

## 🧠 How it works

```mermaid
flowchart LR
    exe(["canopy.exe"]) -->|double-click| L["Canopy Launcher"]
    exe -->|--shell| S["Desktop Shell"]
    L -->|"Start / Run on Startup"| S
    S --> D["Glass Dock"]
    S --> M["Menu Bar + Control Center"]
    S --> SP["Spotlight"]
    S --> SW["App Switcher"]
    S -.->|spawns| W["--watchdog"]
    W -.->|"shell exits or crashes"| R["Windows taskbar restored"]
```

---

## 🎹 Keyboard Shortcuts

| Shortcut | Action |
|---|---|
| <kbd>Alt</kbd>+<kbd>Space</kbd> | Toggle Spotlight *(or <kbd>Win</kbd>+<kbd>Space</kbd> / <kbd>Ctrl</kbd>+<kbd>Space</kbd>, configurable)* |
| <kbd>Alt</kbd>+<kbd>Tab</kbd> / <kbd>Alt</kbd>+<kbd>Shift</kbd>+<kbd>Tab</kbd> | Open the MRU App Switcher and cycle forward / backward |
| <kbd>Alt</kbd>+<kbd>`</kbd> | Cycle windows of the active app |
| <kbd>Q</kbd> *(in Switcher)* | Quit the highlighted app |
| <kbd>Esc</kbd> *(in Switcher)* | Cancel without switching |
| <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>Shift</kbd>+<kbd>Q</kbd> | 🚨 **Emergency quit**: exits Canopy and restores the taskbar |

---

## 🧩 Configuration

Canopy creates `%APPDATA%\Canopy\config.json` on first run and **hot-reloads it every 2 seconds**. Coming from MacShell? Your old `%APPDATA%\MacShell\config.json` is migrated automatically.

```jsonc
{
  "theme": "auto",            // "auto" | "dark" | "light"
  "hideTaskbar": true,
  "winKey": "start",          // "start" keeps the Start menu, "spotlight" opens Spotlight
  "dock":    { "iconSize": 56, "magnify": 1.75, "pinned": [ /* ... */ ] },
  "menuBar": { "enabled": true, "height": 26, "clockFormat": "ddd d MMM  HH:mm" },
  "spotlight": { "hotkey": "Alt+Space" },
  "switcher":  { "enabled": true }
}
```

<details>
<summary><b>📋 All configuration fields</b></summary>
<br />

| Field | Default | Description |
|---|---|---|
| `theme` | `"auto"` | `"auto"`, `"dark"`, or `"light"` |
| `hideTaskbar` | `true` | Hide the Windows taskbar while Canopy is running |
| `winKey` | `"start"` | `"start"` (keep the Start menu) or `"spotlight"` (bare Win key opens Spotlight) |
| `dock.iconSize` | `56` | Base dock tile size in dip |
| `dock.magnify` | `1.75` | Cosine magnification factor (`1.0` turns magnification off) |
| `dock.pinned` | `[...]` | Exe paths, `.lnk`, or `shell:AppsFolder\<AUMID>` entries |
| `dock.customIcons` | `{}` | Map of pinned/running app entries to custom icon paths (`.png`, `.ico`, `.jpg`, `.webp`, `.bmp`) |
| `menuBar.enabled` | `true` | Turn the top menu bar on or off |
| `menuBar.height` | `26` | Menu bar height in dip |
| `menuBar.transparent` | `true` | Transparent menu bar overlay with a text drop shadow |
| `menuBar.clockFormat` | `"ddd d MMM  HH:mm"` | Tokens: `ddd`, `dddd`, `d`, `dd`, `MMM`, `MMMM`, `HH`, `H`, `hh`, `h`, `mm`, `ss`, `tt` |
| `menuBar.showWifi` | `true` | Show the Wi-Fi indicator and flyout |
| `menuBar.showBattery` | `true` | Show the battery percentage and flyout |
| `menuBar.showAppTray` | `true` | Show the Windows system tray flyout (`^`) |
| `menuBar.showVolume` | `false` | Show a separate volume icon |
| `menuBar.showBluetooth` | `false` | Show a separate Bluetooth icon |
| `spotlight.hotkey` | `"Alt+Space"` | `"Alt+Space"`, `"Win+Space"`, or `"Ctrl+Space"` |
| `switcher.enabled` | `true` | Turn the <kbd>Alt</kbd>+<kbd>Tab</kbd> switcher on or off |
| `updates.autoCheck` | `true` | Automatically check GitHub Releases for new Canopy versions (6-hour cooldown) |
| `updates.autoInstall` | `false` | Automatically download, SHA-256 verify, and install available updates |

</details>

> [!TIP]
> **Already running `yasb` or another top bar?** Set `"menuBar": { "enabled": false }` and Canopy will only manage the dock, Spotlight, and the switcher.

---

## 🧰 CLI & Optional Tweaks

```powershell
canopy.exe                  # Open the Canopy Launcher & Settings
canopy.exe --shell          # Start the desktop shell directly (used by Run on Startup)
canopy.exe --check-update   # Open Launcher on the Updates panel and check for updates
canopy.exe --restore        # Emergency taskbar restore (if Canopy was force-killed)

# Preview individual overlays without hiding the taskbar
canopy.exe --demo launcher | about | spotlight | switcher | controlcenter
```

<details>
<summary><b>🪄 Reversible tweaks script</b> (<code>tweaks\tweaks.ps1</code>, PowerShell 5.1 and 7+)</summary>
<br />

```powershell
# Check current state
powershell -NoProfile -ExecutionPolicy Bypass -File tweaks\tweaks.ps1 status

# Preview every change without touching the system
powershell -NoProfile -ExecutionPolicy Bypass -File tweaks\tweaks.ps1 apply -DryRun

# Apply (run elevated for the HKLM shortcut-arrow and Widgets tweaks)
powershell -NoProfile -ExecutionPolicy Bypass -File tweaks\tweaks.ps1 apply -Theme dark -RestartExplorer

# Revert everything using %APPDATA%\Canopy\undo.json
powershell -NoProfile -ExecutionPolicy Bypass -File tweaks\tweaks.ps1 undo -RestartExplorer
```

Optional flags: `-RestorePoint` (admin), `-Theme leave|dark|light`, `-CursorsPath <dir>`, `-Wallpaper <file>`, `-RestartExplorer`.

</details>

---

## 🔨 Building from Source

You need **Windows 11** and the [Rust toolchain](https://rustup.rs/):

```powershell
git clone https://github.com/ChrisZo11/Canopy.git
cd Canopy
cargo build --release      # → target\release\canopy.exe
```

<details>
<summary>Build the installer and regenerate README art</summary>
<br />

Install [Inno Setup 6](https://jrsoftware.org/isinfo.php) and compile the installer:

```powershell
& "C:\Program Files (x86)\Inno Setup 6\ISCC.exe" installer\canopy.iss
```

The animated banner and the launcher demo in this README are generated SVGs. Rebuild them after changing the launcher screenshots:

```powershell
python tools\readme_art.py
```

</details>

---

## 🛟 Troubleshooting & Uninstall

> [!IMPORTANT]
> **Taskbar still hidden after Canopy was killed?** Press <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>Shift</kbd>+<kbd>Q</kbd>, run `canopy.exe --restore`, or click *Restore Windows Taskbar* in the Start Menu (installer builds).

- **Logs & state:** runtime logs go to `%APPDATA%\Canopy\canopy.log`. Config lives in `%APPDATA%\Canopy\config.json`.
- **Uninstall:** close Canopy first (the taskbar comes back automatically).
  - *Installer build:* use *Settings → Apps → Installed apps*, or the uninstaller in the Start Menu.
  - *Portable build:* delete `canopy.exe` and `%APPDATA%\Canopy`.

---

## 🙏 Attribution & License

Canopy is a clean-room implementation, inspired by:

- [**GodrezJr2/MacDock**](https://github.com/GodrezJr2/MacDock) (MIT): the native Rust Win32 + `tiny-skia` desktop shell architecture.
- [**Asteski/WinMac**](https://github.com/Asteski/WinMac) (MIT scripts): Windows registry tweaks and macOS-style PowerShell aliases.

Released under the [MIT License](LICENSE).

<div align="center">
<br />
<img src="assets/canopy-logo.svg" alt="" width="40" height="40" />
<br />
<sub>Made with 🦀 and a lot of <code>UpdateLayeredWindow</code> · <a href="#">Back to top ↑</a></sub>
</div>
