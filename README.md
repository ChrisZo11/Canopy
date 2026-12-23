<div align="center">

<img src="assets/canopy-logo.svg" alt="Canopy" width="72" height="72" />

# Canopy

A macOS-style dock, menu bar, Spotlight and Alt+Tab for Windows 11.<br />
One small native app. Nothing to install alongside it.

[![Release](https://img.shields.io/github/v/release/ChrisZo11/Canopy?style=flat-square)](https://github.com/ChrisZo11/Canopy/releases/latest)
[![Windows 11](https://img.shields.io/badge/Windows-11%20x64-0078d4?style=flat-square)](https://github.com/ChrisZo11/Canopy/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-30d158?style=flat-square)](LICENSE)

[**Download**](https://github.com/ChrisZo11/Canopy/releases/latest)

<br />

<img src="assets/App.gif" alt="Canopy app" width="100%" />

</div>

## Features

- **Dock**: magnifies on hover, shows pinned and running apps, drag to reorder or unpin.
- **Notch**: hover the top of the screen for music controls, lyrics and volume/brightness popups.
- **Menu bar**: shows the active app, clock, Wi-Fi, battery and the system tray.
- **Control Center**: Wi-Fi, Bluetooth, dark mode, brightness, volume and media controls.
- **Spotlight** (<kbd>Alt</kbd>+<kbd>Space</kbd>): open apps and settings, do quick math.
- **App switcher** (<kbd>Alt</kbd>+<kbd>Tab</kbd>): switch by app, <kbd>Alt</kbd>+<kbd>`</kbd> cycles its windows.
- **Safe to try**: doesn't modify `explorer.exe`. Your taskbar comes back when Canopy closes or crashes.

<table>
<tr>
<td><img src="assets/Notch.gif" alt="Notch" /></td>
<td><img src="assets/Dock.gif" alt="Dock" /></td>
</tr>
<tr>
<td><img src="assets/spotlight.png" alt="Spotlight" /></td>
<td><img src="assets/switcher.png" alt="App switcher" /></td>
</tr>
<tr>
<td><img src="assets/control-center.png" alt="Control Center" /></td>
<td><img src="assets/about.png" alt="About This PC" /></td>
</tr>
</table>

## Install

Download from [Releases](https://github.com/ChrisZo11/Canopy/releases/latest):

- **`Canopy-Setup.exe`**: installs for your user only (no admin prompt) and adds Start Menu shortcuts.
- **`canopy.exe`**: portable. Double-click it to open the launcher, then click **Start**.

Needs Windows 11 (64-bit). Builds aren't signed yet, so if SmartScreen warns you, click **More info â†’ Run anyway**.

## Shortcuts

| Keys | Action |
|---|---|
| <kbd>Alt</kbd>+<kbd>Space</kbd> | Spotlight |
| <kbd>Alt</kbd>+<kbd>Tab</kbd> | App switcher (<kbd>Q</kbd> quits the selected app, <kbd>Esc</kbd> cancels) |
| <kbd>Alt</kbd>+<kbd>`</kbd> | Cycle windows of the current app |
| <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>Shift</kbd>+<kbd>Q</kbd> | Quit Canopy and bring the taskbar back |

## Settings

Change settings in the launcher, or edit `%APPDATA%\Canopy\config.json`. Changes apply right away.

```jsonc
{
  "theme": "auto",                 // "auto" | "dark" | "light"
  "hideTaskbar": true,
  "dock":      { "iconSize": 56, "magnify": 1.75 },
  "menuBar":   { "enabled": true, "clockFormat": "ddd d MMM  HH:mm" },
  "spotlight": { "hotkey": "Alt+Space" },
  "switcher":  { "enabled": true }
}
```

## Taskbar still hidden?

Press <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>Shift</kbd>+<kbd>Q</kbd>, run `canopy.exe --restore`, or use **Restore Windows Taskbar** in the Start Menu.

Logs are saved to `%APPDATA%\Canopy\canopy.log`.

## Build from source

```powershell
git clone https://github.com/ChrisZo11/Canopy.git
cd Canopy
cargo build --release   # target\release\canopy.exe
```

## Credits

Inspired by [MacDock](https://github.com/GodrezJr2/MacDock) and [WinMac](https://github.com/Asteski/WinMac). MIT licensed.

## Disclaimer

Canopy is an independent project. It is not affiliated with, endorsed by, or sponsored by Apple Inc. Apple, macOS, Mac and Spotlight are trademarks of Apple Inc., registered in the U.S. and other countries. Canopy contains no Apple code or assets.
