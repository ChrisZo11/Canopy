# MacShell

A clean-room, single-process macOS-style desktop shell for Windows 11 built in Rust with Win32, `tiny-skia`, and `fontdue`. MacShell hides the Windows taskbar without patching `explorer.exe` or installing kernel drivers, and includes a reversible PowerShell tweaks script.

## Features (M0–M4)

- **Taskbar takeover & crash guard (M0):** Hides `Shell_TrayWnd` and secondary taskbars, registers AppBars so maximized windows fit cleanly between the menu bar and dock, and restores the taskbar automatically via panic hook, unhandled exception filter, console control handler, and an out-of-process watchdog (`--watchdog`).
- **Dock (M1):** Pinned apps, running-app grouping (by AUMID / exe), divider, running indicator dots, cosine magnification at 60–144 Hz (`DwmFlush`), hover pills, click-to-focus/minimize, and right-click window/pin/quit menus.
- **Menu bar & Apple menu (M2):** Top translucent bar with 2×2 logo, active app name, Wi-Fi, battery indicator, Control Center shortcut, Spotlight trigger, and formatted clock (`GetLocalTime`). Apple menu provides *About This PC* (CPU, DXGI GPUs, RAM, OS, model), *System Settings*, *App Store*, *Recent Items*, *Force Quit…*, *Sleep / Restart / Shut Down / Lock Screen / Log Out*, and config controls.
- **Spotlight & Cmd+Tab switcher (M3):** Low-level keyboard hook thread for `Alt+Space` (configurable) Spotlight search (`shell:AppsFolder` index, `ms-settings:` pages, `meval` calculator, web search, launch history) and `Alt+Tab` / `Alt+\`` MRU app/window switcher with 150 ms quick-tap swap.
- **Reversible tweaks script (M4):** `tweaks/tweaks.ps1` (`apply`, `undo`, `status`, `-DryRun`) with `%APPDATA%\MacShell\undo.json` manifest and a macOS-inspired PowerShell profile (`tweaks/profile.ps1`).

## Building

Using the GNU Rust toolchain installed on `D:\DevTools`:

```powershell
$env:RUSTUP_HOME='D:\DevTools\rustup'
$env:CARGO_HOME='D:\DevTools\cargo'
$env:Path='D:\DevTools\cargo\bin;' + $env:Path

cargo build --release --offline
```

Binary output: `target\release\macshell.exe`.

## Running & Recovery

```powershell
# Normal run
.\target\release\macshell.exe

# Demo modes (non-intrusive previews)
.\target\release\macshell.exe --demo about
.\target\release\macshell.exe --demo spotlight
.\target\release\macshell.exe --demo switcher

# Emergency taskbar restore (if killed unexpectedly)
.\target\release\macshell.exe --restore
```

- **Emergency quit hotkey:** `Ctrl+Alt+Shift+Q` cleanly exits MacShell and restores the Windows taskbar.
- **Coexistence with `yasb` / Windhawk:** If you already use `yasb` for a top status bar, set `"menuBar": { "enabled": false }` in `%APPDATA%\MacShell\config.json` so MacShell only manages the dock, Spotlight, and switcher.
- **Optional autostart:** Create a shortcut to `target\release\macshell.exe` inside `shell:startup` (not created automatically).

## Configuration (`%APPDATA%\MacShell\config.json`)

Created automatically on first run and hot-reloaded every 2 seconds:

| Field | Default | Description |
|---|---|---|
| `theme` | `"auto"` | `"auto"`, `"dark"`, or `"light"` |
| `hideTaskbar` | `true` | Hide the Windows taskbar while running |
| `winKey` | `"start"` | `"start"` (leave Windows key untouched) or `"spotlight"` |
| `dock.iconSize` | `48` | Base dock tile size in dip |
| `dock.magnify` | `1.75` | Cosine magnification factor (`1.0` disables) |
| `dock.pinned` | `[...]` | Exe paths, `.lnk`, or `shell:AppsFolder\<AUMID>` entries |
| `menuBar.enabled` | `true` | Enable/disable the top menu bar |
| `menuBar.height` | `26` | Menu bar height in dip |
| `menuBar.clockFormat` | `"ddd d MMM  HH:mm"` | Format tokens (`ddd`, `dddd`, `d`, `dd`, `MMM`, `MMMM`, `HH`, `H`, `hh`, `h`, `mm`, `ss`, `tt`) |
| `spotlight.hotkey` | `"Alt+Space"` | `"Alt+Space"`, `"Win+Space"`, or `"Ctrl+Space"` |
| `switcher.enabled` | `true` | Enable/disable the `Alt+Tab` switcher |

*(Note: fields such as `dock.autoHide`, `dock.genie`, `dock.showRecents`, `dock.downloadsStack`, `dock.position`, `spotlight.useEverything`, `hotCorners`, and `quickLook` are preserved in `config.json` for upcoming M5+ milestones.)*

## Tweaks Script (`tweaks\tweaks.ps1`)

Compatible with both Windows PowerShell 5.1 and PowerShell 7+:

```powershell
# Check current state
powershell -NoProfile -ExecutionPolicy Bypass -File tweaks\tweaks.ps1 status

# Preview all changes without modifying the system
powershell -NoProfile -ExecutionPolicy Bypass -File tweaks\tweaks.ps1 apply -DryRun

# Apply tweaks (run elevated for HKLM shortcut-arrow and Widgets tweaks)
powershell -NoProfile -ExecutionPolicy Bypass -File tweaks\tweaks.ps1 apply -Theme dark -RestartExplorer

# Revert every change using %APPDATA%\MacShell\undo.json
powershell -NoProfile -ExecutionPolicy Bypass -File tweaks\tweaks.ps1 undo -RestartExplorer
```

Optional flags: `-RestorePoint` (admin), `-Theme leave|dark|light`, `-CursorsPath <dir>` (ful1e5 cursor scheme), `-Wallpaper <file>`, `-RestartExplorer`.

## Attribution

Clean-room implementation inspired by:
- [MacDock](https://github.com/GodrezJr2/MacDock) (MIT) — native Rust Win32 + tiny-skia shell replacement architecture.
- [WinMac](https://github.com/Asteski/WinMac) (MIT scripts) — Windows registry tweaks and macOS-style PowerShell aliases.
