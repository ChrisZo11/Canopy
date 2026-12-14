# Spec: "MacShell": a personal macOS-style shell for Windows 11

> Working name. A clean-room rebuild of what **[Asteski/WinMac](https://github.com/Asteski/WinMac)** gives you, modelled on **[GodrezJr2/MacDock](https://github.com/GodrezJr2/MacDock)**: one native app instead of a pile of third-party tools.

---

## 1. What I learned from the two repos

### WinMac (Asteski) is a *bundler*, not an app
WinMac writes very little UI of its own. It is a PowerShell 7 installer (`EasyLauncher.bat`) that installs about 20 third-party tools, then applies registry tweaks and drops in config files.

| macOS feature | What WinMac uses | Notes |
|---|---|---|
| Menu bar | StartAllBack (taskbar moved to the top) + Windhawk XAML styles | **Paid** after 100 days |
| Dock | Winstep Nexus / WinMac-Dock (C# WinUI3, **GPL-3.0**) | |
| Apple menu | WinMac-Menu (C Win32 + WinUI3 popup, hooks the Start button) | |
| Spotlight | PowerToys Run + Everything | |
| Quick Look | QL-Win/QuickLook | |
| Hot corners / Launchpad | WinXCornersPlus, WinLaunch | |
| Cmd+Tab | sigoden/window-switcher + AutoHotkey shortcuts | |
| Font smoothing | MacType | |
| Look and feel | Modern cursors, Rectify11 icons, SecureUxTheme, registry tweaks | |
| Terminal | PowerShell profile with mac/Linux aliases | |

**Downsides:** a paid dependency, about 20 separate processes, patching of Explorer and the taskbar, fragile on Insider builds (you're on build 26300), and a heavy uninstall.

### MacDock (your friend) is a *native shell replacement*
One Rust executable of about 2 MB, using plain Win32, tiny-skia and Direct3D 11. It does **not** patch Explorer and does not use Windhawk. It hides the taskbar and draws its own:
dock (magnification, genie, bounce, badges), menu bar, Spotlight (Alt+Space), Cmd+Tab switcher, Apps window/Launchpad, Control Center, battery/Wi-Fi flyouts, desktop widgets, tray host. It is MIT-licensed, uses about 117 MB RAM, and idles at about 1% of one core.

### Decision
**Follow MacDock's approach** (one native process with no Explorer patching) and **cover the parts of WinMac that MacDock doesn't**: Apple menu, Quick Look, hot corners, system tweaks, cursors/icons, terminal profile. The result is a WinMac-level setup with no paid dependency and one thing to uninstall.

> [!IMPORTANT]
> **Strategy choice (please confirm):**
> **A. Extend MacDock.** Fork it (MIT, keep the attribution) and add the missing modules. Fastest, since the hard parts (glass, genie, tray host) are already done.
> **B. Build from scratch** in Rust using this spec, with MacDock only as a reference. More learning, takes much longer.
> The rest of this spec is written so it works for either option.

---

## 2. Goals and non-goals

**Goals**
- A desktop that looks and behaves like macOS 26 on **this laptop**: 1920×1080, 100–125% scale, Ryzen 7 7435HS, RTX 2050, Windows 11 26H2.
- One user-mode process plus a reversible "tweaks" script. No kernel drivers, no patching of system files.
- **Fully reversible.** If MacShell crashes or quits, the Windows taskbar always comes back and every tweak has an undo.
- Light on resources: under 150 MB RAM and under 1% of one core when idle.

**Non-goals**
- Publishing or distribution (personal use only), code signing, multi-language support.
- Replacing Explorer itself (we keep `explorer.exe` running and hide only its taskbar).
- Copying Apple artwork. Use your own or SF-like *open* icon sets.

---

## 3. Architecture

```mermaid
flowchart TD
    subgraph P["macshell.exe (one process)"]
        Core["Core: config, theme, event bus, crash guard"]
        Dock["Dock"]
        Bar["Menu bar + Apple menu"]
        Spot["Spotlight"]
        Sw["Cmd+Tab switcher"]
        Lp["Launchpad"]
        QL["Quick Look"]
        HC["Hot corners"]
        CC["Control Center + flyouts"]
        Wd["Desktop widgets"]
    end
    Tw["tweaks.ps1 (apply / undo)"]
    Core --> Dock & Bar & Spot & Sw & Lp & QL & HC & CC & Wd
    Tw -.registry, cursors, profile.-> Win["Windows settings"]
    P -.hides / restores.-> TB["Shell_TrayWnd taskbar"]
```

| Layer | Choice | Why |
|---|---|---|
| Language | Rust (stable), `windows` crate | Same as MacDock, small and fast |
| 2D drawing | tiny-skia → `UpdateLayeredWindow` | Per-pixel alpha, rounded shapes |
| GPU effects | Direct3D 11 + DirectComposition | Genie mesh, live glass |
| Live glass | Windows Graphics Capture | Windows has no real blur behind layered windows |
| Hooks | `SetWindowsHookEx` LL keyboard/mouse on dedicated threads | Alt+Tab, Win key, genie trigger |
| Window tracking | `SetWinEventHook` (create, destroy, foreground, minimize, name change) | Event-driven, no polling |
| Config | `%APPDATA%\MacShell\config.json` (serde), hot-reloaded | |
| Tweaks | PowerShell 7 script with a JSON *undo manifest* | Easy to read and to revert |

**Crash guard (required):** a `panic` hook, `SetUnhandledExceptionFilter` and a console-close handler all run `restore_taskbar()` and re-enable Windows' minimize animation. A separate watchdog does the same if the main process disappears.

---

## 4. Modules

Each module lists **behaviour**, **how (the Windows APIs)** and **done when** (acceptance criteria). Priority: **P0** = MVP, **P1** = next, **P2** = nice to have.

### 4.1 Taskbar takeover: P0
- **Behaviour:** hide the Windows taskbar on all monitors while MacShell runs; reserve screen space for the menu bar and dock.
- **How:** `FindWindow("Shell_TrayWnd")` / `Shell_SecondaryTrayWnd` → `ShowWindow(SW_HIDE)`; register the menu bar and dock as AppBars (`SHAppBarMessage ABM_NEW/ABM_SETPOS`) so maximized windows respect them. Re-hide when `TaskbarCreated` is broadcast (Explorer restarted).
- **Done when:** maximized windows sit between the menu bar and the dock; killing the process from Task Manager brings the taskbar back within 2 s (watchdog).

### 4.2 Dock: P0
- **Behaviour:** pinned apps, running apps, divider, last 3 recent apps, Downloads stack, Trash. Cosine-falloff magnification (default 1.75×), launch bounce, attention bounce (`FlashWindow`), running dots, hover labels, unread badges, drag to reorder or remove, right-click menu (window list, Keep in Dock, Show in Explorer, Quit), auto-hide, file drop onto an app or the Trash.
- **How:**
  - Icons: `SHGetFileInfo` / `IShellItemImageFactory` at 256 px, drawn on a squircle tile (superellipse, n≈5).
  - Running apps: group windows by AppUserModelID (`SHGetPropertyStoreForWindow` → `PKEY_AppUserModel_ID`), falling back to exe path.
  - Badges: count from a `(N)` prefix in the window title (MacDock also reads the notification DB, which is P2).
  - Trash: `SHFileOperation` / `IFileOperation` with `FOFX_RECYCLEONDELETE`; the icon shows full or empty via `SHQueryRecycleBin`.
  - Animation: 60–144 Hz timer driven by `DwmFlush`/vblank; magnification eased per frame (lerp 0.25).
- **Done when:** magnification stays smooth at 144 Hz under 2% CPU; clicking a running app focuses it, or minimizes it if already focused (macOS behaviour).

### 4.3 Genie minimize: P1
- **Behaviour:** a minimizing window warps into its dock icon and plays in reverse on restore.
- **How:** turn off Windows' animation (`SPI_SETANIMATION`, restored on exit); snapshot the window with `PrintWindow(PW_RENDERFULLCONTENT)` or WGC; render it as a 128-row mesh in D3D11 to a DirectComposition swap chain; LL mouse hook on the caption minimize button to pre-render the first frame.
- **Done when:** no flash of the real window, about 0.5 s duration, and still works on the RTX 2050 / iGPU.

### 4.4 Menu bar: P0
- **Behaviour:** 24–28 px translucent bar on top. Left: Apple menu, **bold active app name**, then app menus (P2, see the note). Right: tray `^`, Wi-Fi, battery, Control Center, Spotlight, clock.
- **How:** Layered window registered as an AppBar; active app from `EVENT_SYSTEM_FOREGROUND` plus `FileDescription` from the exe version info. Clock via `GetLocalTime`, with the format set in config.
- **Note:** macOS's global app menus (File, Edit…) don't exist for most Windows apps. P2 option: read the focused window's `HMENU` (`GetMenu`) or its UI Automation menu bar and mirror it. This only works for classic Win32 apps.
- **Done when:** the active app name updates in under 100 ms after focus changes; the bar stays readable on light and dark wallpapers (auto text colour from average backdrop luminance).

### 4.5 Apple menu: P0
- **Behaviour:** an  menu replacing Start: About This PC, System Settings, App Store (→ Microsoft Store), Recent Items, Force Quit…, Sleep, Restart, Shut Down, Lock Screen, Log Out.
- **How:** custom-drawn popup (or `TrackPopupMenuEx` with owner-draw); Force Quit = a small window listing top-level apps with `TerminateProcess`; power actions via `SetSuspendState`, `ExitWindowsEx`, `LockWorkStation`. "About This PC" reads WMI (CPU, GPU, RAM, serial) in a Mac-style card.
- **Win key:** an LL keyboard hook stops a bare Win press from opening Start and toggles Launchpad or Spotlight instead (configurable). Win+X and other combos pass through.
- **Done when:** every item works; a Win-key tap opens the configured target.

### 4.6 Spotlight: P0
- **Behaviour:** Alt+Space (or Cmd-style Win+Space, configurable) opens a glass capsule that grows into results: apps → settings pages → files → calculator → web search.
- **How:**
  - Apps: index Start Menu `.lnk` files plus `shell:AppsFolder` (UWP) at startup and on `ReadDirectoryChangesW`.
  - Settings: a static list of `ms-settings:` URIs.
  - Files: **Everything SDK** (`Everything64.dll` IPC) if Everything is installed, otherwise Windows Search (`SystemIndex` via OLE DB). P1.
  - Calculator: a small expression parser (`meval` crate).
  - Fuzzy ranking: `nucleo`/`fuzzy-matcher`, boosted by launch history.
- **Done when:** results appear in under 50 ms per keystroke for apps; Enter launches, Ctrl+Enter shows in Explorer, Esc closes.

### 4.7 Cmd+Tab switcher: P0
- **Behaviour:** one icon per app, most recent first, on a dark frosted panel; a quick tap swaps to the previous app without showing the panel; `` Alt+` `` cycles windows of the same app; Q while the panel is open quits the app.
- **How:** LL keyboard hook swallows Alt+Tab; MRU order from foreground events; activate with `SetForegroundWindow` plus the `AllowSetForegroundWindow` / `AttachThreadInput` workaround.
- **Done when:** it never gets stuck with Alt held; it doesn't break games running fullscreen (skip when the foreground is exclusive fullscreen).

### 4.8 Launchpad / Apps window: P1
- **Behaviour:** full-screen blurred grid of every app with search, pages and folders (macOS 26 style: a window with category chips and a recents row).
- **How:** reuse the Spotlight app index; blurred wallpaper (read via `IDesktopWallpaper`) with a Gaussian blur on a background thread.
- **Done when:** opens in under 150 ms; type-to-search works straight away.

### 4.9 Quick Look: P1
- **Behaviour:** select a file in Explorer, press **Space**, and a preview window opens; Space or Esc closes it; arrow keys follow the selection.
- **How:** LL keyboard hook is active only when the foreground is `CabinetWClass` (Explorer) or the desktop and focus isn't in a text box (check via UI Automation focused-element control type). Get the selection through `IShellWindows` → `IWebBrowserApp` → `IShellFolderViewDual::SelectedItems`. Preview handlers: images (WIC), text/code (plain render), PDF (`Windows.Data.Pdf`), video/audio (Media Foundation), anything else through the **registered Windows preview handler** (`IPreviewHandler`, the same one Explorer's preview pane uses).
- **Done when:** jpg, png, pdf, txt, md, mp4 and docx (via preview handler) all preview; Space while renaming a file still types a space.

### 4.10 Hot corners: P1
- **Behaviour:** per-corner actions (Mission Control = Task View, Desktop, Launchpad, Lock, Notification Center, Start screensaver), with a 250 ms dwell and an optional modifier key.
- **How:** LL mouse hook or 30 Hz `GetCursorPos` only when near an edge; Task View via `Win+Tab` `SendInput`; Show Desktop via `Shell.Application.ToggleDesktop`.
- **Done when:** no accidental triggers while dragging (suppressed while a mouse button is held).

### 4.11 Control Center and flyouts: P1
- Wi-Fi (`Windows.Devices.WiFi` / `WlanEnum`), Bluetooth (`Windows.Devices.Radios`), volume (`IAudioEndpointVolume`), brightness (WMI `WmiMonitorBrightnessMethods`), Focus/Do Not Disturb (open Settings), dark/light toggle (`AppsUseLightTheme` / `SystemUsesLightTheme` + `WM_SETTINGCHANGE`), now playing (`GlobalSystemMediaTransportControlsSessionManager`).
- Battery flyout: `Windows.Devices.Power.Battery` (percentage, time left, charge rate).
- Tray `^`: P2. Hosting real notification-area icons needs a fake `Shell_TrayWnd` (MacDock does this). Simpler P1 fallback: a button that opens Windows' overflow tray.

### 4.12 Desktop widgets: P2
Clock, calendar, battery, weather (open-meteo.com, no API key), CPU/RAM. Pinned to the desktop layer (`WorkerW` parent, below icons).

---

## 5. Tweaks script (`tweaks.ps1 apply|undo`): P0

Each change first saves the previous value to `%APPDATA%\MacShell\undo.json`. `undo` restores exactly those values.

| Tweak | How |
|---|---|
| Remove shortcut arrows | `HKLM\...\Explorer\Shell Icons` `29` = blank `.ico` |
| Hide Widgets | `HKLM\SOFTWARE\Policies\Microsoft\Dsh` `AllowNewsAndInterests=0` |
| End Task in context menu | `HKCU\...\Explorer\Advanced\TaskbarDeveloperSettings` `TaskbarEndTask=1` |
| Hide Home / Gallery / OneDrive in nav pane | `HKCU\Software\Classes\CLSID\{GUID}` `System.IsPinnedToNameSpaceTree=0` |
| Hide Recycle Bin on desktop (it lives in the dock) | `HKCU\...\HideDesktopIcons\NewStartPanel` `{645FF040-5081-101B-9F08-00AA002F954E}=1` |
| Dark/light theme + accent | `Personalize` keys |
| Mac-style cursors | Install an open cursor scheme (e.g. *macOS cursors* by ful1e5, GPL-3.0) via `.inf` + `SPI_SETCURSORS` |
| Font rendering (optional) | MacType install prompt only; off by default (can break some apps) |
| Window corners | Already rounded on Windows 11, nothing to do |
| Terminal profile | `$PROFILE` with aliases: `ls -la`, `open`, `pbcopy`/`pbpaste`, `which`, `top`→`ntop`, macOS-style prompt `user@host dir %` |
| Wallpaper | Set a macOS-style wallpaper you own |

> [!WARNING]
> Make a restore point before the first `apply`: `Checkpoint-Computer -Description "Pre-MacShell"` (admin). The HKLM tweaks need admin; MacShell itself runs as a normal user.

---

## 6. Config schema (excerpt)

```json
{
  "theme": "auto",
  "dock": { "iconSize": 48, "magnify": 1.75, "autoHide": false, "genie": true,
            "pinned": ["C:\\...\\chrome.exe", "shell:AppsFolder\\Microsoft.WindowsTerminal_8wekyb3d8bbwe!App"],
            "showRecents": true, "downloadsStack": true, "position": "bottom" },
  "menuBar": { "enabled": true, "height": 26, "clockFormat": "ddd d MMM  HH:mm" },
  "spotlight": { "hotkey": "Alt+Space", "useEverything": true },
  "switcher": { "enabled": true },
  "winKey": "launchpad",
  "hotCorners": { "topLeft": "missionControl", "topRight": "none", "bottomLeft": "desktop", "bottomRight": "lock" },
  "quickLook": { "enabled": true },
  "hideTaskbar": true
}
```

---

## 7. Milestones

| # | Milestone | Contents | Rough effort* |
|---|---|---|---|
| M0 | Skeleton | Cargo project, config, crash guard, taskbar hide/restore, tray icon to quit | 1–2 days |
| M1 | Dock MVP | Pinned + running apps, click/focus, magnification, running dots | 1 week |
| M2 | Menu bar + Apple menu | Active app, clock, power menu, Win-key hook | 3–5 days |
| M3 | Spotlight + Cmd+Tab | App index, fuzzy search, switcher | 1 week |
| M4 | Tweaks script | apply/undo, cursors, profile | 2 days |
| M5 | Polish | Glass (WGC), bounce, badges, auto-hide, Trash/Downloads | 1–2 weeks |
| M6 | Quick Look + hot corners + Launchpad | | 1–2 weeks |
| M7 | Genie + Control Center + widgets | | 2+ weeks |

\* Building from scratch with AI pair programming. With **option A (fork MacDock)**, M0–M3, M5 and M7 mostly already exist, leaving **M4 and M6 plus the Apple menu**, about 2–3 weeks.

---

## 8. Licensing and clean-room rules

- **MacDock: MIT.** You can fork or copy it if you keep the copyright notice and LICENSE.
- **WinMac scripts: MIT** (per its LICENSE.md). The PowerShell profile and registry ideas can be reused with credit.
- **WinMac-Dock: GPL-3.0.** **Don't copy its code** into an MIT project. Read it for ideas only, or GPL your own project. (For personal-only use GPL is fine, but keep it clean.)
- Third-party binaries (Nexus, StartAllBack, Rectify11 icons) are **not** redistributed or used.
- No Apple logos or fonts are bundled. The  glyph only renders if you've installed a font that has it; otherwise use your own icon.

---

## 9. Risks specific to your machine

- **Build 26300 (26H2) is an Insider build.** Taskbar class names and Start hooks change between Insider flights. Keep the taskbar code isolated and test after each Windows update.
- **AMD CPU:** MacDock's CPU power reading (RAPL through the Energy Meter Interface) was tested on Intel/NVIDIA. AMD support may differ, so treat power breakdown as P2.
- **RTX 2050 + AMD iGPU (hybrid):** D3D device creation should pick the GPU the dock's monitor is attached to (`IDXGIFactory6::EnumAdapterByGpuPreference`), or the genie may stutter or wake the dGPU on battery.
- **Disk at 88% full:** a Rust toolchain plus build artefacts needs about 5–8 GB.

---

## 10. Open questions

1. **Option A (fork MacDock) or B (from scratch)?**
2. Which modules matter most to you? (Suggested P0: dock, menu bar, Apple menu, Spotlight, Cmd+Tab, tweaks.)
3. What should a Win-key tap open: Launchpad, Spotlight or the normal Start menu?
4. Light, dark or auto theme?
5. Do you want the Rust toolchain installed (`rustup`, VS Build Tools C++ workload) so we can start on M0?
