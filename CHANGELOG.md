# Changelog

All notable changes to Canopy will be documented in this file.

## [0.4.0] - 2026-12-22

### Added
- **Pinned Menu Bar Tray Apps & Smart Auto-Monochrome Icons (`src/menubar.rs`, `src/gfx/icons.rs`, `src/systray.rs`, `src/config.rs`, `src/launcher_ui.rs`):** Pin selected Windows system tray apps directly onto the top Menu Bar with stable deterministic `app_id`s, `AutoMono` smart monochrome icon filtering (strips opaque square backgrounds and preserves inner-glyph contrast on colorful badges) or `Original` color mode, per-app custom template/color icon overrides, left/double/middle/right native click forwarding, `Shift+Right-Click` Canopy quick actions, and live management/reordering in **Canopy Settings → Menu Bar**.
- **Declarative Status Menu Plugin System (`src/plugins.rs`, `src/menubar.rs`, `src/flyout.rs`, `src/msg.rs`, `src/launcher_ui.rs`):** Lightweight zero-idle JSON plugin engine (`%APPDATA%\Canopy\plugins\`) supporting `poll` (`CREATE_NO_WINDOW`, enforced timeout) and `file` (mtime) modes, 13 built-in 4× SSAA vector icons + local image icons, frosted-glass tabbed/single-pane popovers (`header`, `divider`, `progress`, `row`, `action`), right-click plugin controls, and **Status Plugins** management in Canopy Settings.

### Changed & Fixed
- **Streamlined Menu Bar & Tray Discovery (`src/menubar.rs`, `src/flyout.rs`, `src/systray.rs`, `src/main.rs`, `src/launcher_ui.rs`):** Removed the redundant App Tray (`^`) chevron and flyout in favor of managing pinned tray apps directly from Canopy Settings (preserving backward-compatible `config.json` deserialization via `#[serde(alias = "appTray")]`), added `WM_APP_REFRESH_SYSTRAY` with `HWND_MESSAGE` `TaskbarCreated` broadcast and automatic Settings reload, and added `runtime_tray.json` + 32×32 PNG icon snapshot caching.

## [0.3.2] - 2026-12-22

### Added
- **Dock Auto-Hide & External Drag-and-Drop (`src/dock.rs`, `src/config.rs`, `src/launcher.rs`, `src/launcher_ui.rs`):** Added `dock.autoHide` (configurable in Canopy Launcher) with bottom-edge hover reveal, smooth slide animation, and AppBar work-area release; added external drag-and-drop onto the Dock to pin dropped apps/shortcuts or open dropped files in a Dock app with properly quoted `CommandLineToArgvW` arguments; added Shift-click behavior for running Dock items.
- **Interactive Wi-Fi Password Prompt, Audio Output Switcher & Bluetooth Toggle (`src/sysctrl.rs`, `src/flyout.rs`, `Cargo.toml`):** Added an inline password prompt with security classification, temporary profile cleanup, error display, and clipboard paste in the Wi-Fi flyout; added audio playback device enumeration and default output switching (`IPolicyConfig`) in the Volume flyout; added Bluetooth device connect/disconnect toggling via `KSPROPSETID_BTAUDIO`, `IOCTL_BTH_DISCONNECT_DEVICE`, and WinRT fallback.
- **About Canopy Popup & Native Update Dialog (`src/about.rs`, `src/updater.rs`, `src/launcher_ui.rs`, `src/applemenu.rs`, `src/tray.rs`, `build.rs`):** Added a dedicated About Canopy popup, native update prompt dialog, and streamlined Launcher update row.

### Changed & Fixed
- **Full Light/Dark Theme & Wallpaper-Adaptive Menu Bar (`src/theme.rs`, `src/menubar.rs`, `src/spotlight.rs`, `src/switcher.rs`, `src/gfx/icons.rs`, `src/main.rs`, `src/launcher_ui.rs`):** Made Spotlight, App Switcher, and native Win32 menus (`uxtheme`) follow the active Light/Dark/System theme, and added wallpaper top-strip luminance sampling (`SPI_SETDESKWALLPAPER`) so the transparent Menu Bar adapts text/icon contrast automatically.

## [0.3.1] - 2026-12-22

### Changed & Fixed
- **Fullscreen Z-Order & Overlay Visibility (`src/menubar.rs`, `src/dock.rs`, `src/tracker.rs`, `src/main.rs`, `src/msg.rs`):** Replaced `SW_HIDE`/`SW_SHOWNA` in `ABN_FULLSCREENAPP` with Z-order lowering (`HWND_BOTTOM` / `HWND_TOPMOST` via `set_fullscreen_lowered`), added direct primary-monitor fullscreen bounds detection (`is_primary_monitor_fullscreen` / `rect_covers_monitor` using `DWMWA_EXTENDED_FRAME_BOUNDS`), hooked `EVENT_OBJECT_LOCATIONCHANGE`, and added `TIMER_FULLSCREEN_SYNC` reconciliation so the Menu Bar and Dock recover reliably when exiting borderless or fullscreen apps.
- **Canopy Launcher UX & Rendering Performance (`src/launcher_ui.rs`):** Fixed slider track hit-rect horizontal offset (`offset_hit_rect`), added VSync-synchronized smooth slider dragging with live Dock preview and snap-on-release config commit, refined track/knob visuals, removed `×`/`−` hover glyphs from the top-left window control buttons in favor of subtle hover/press color feedback, reused pixmap buffers with cached logo and pinned-app icons, switched manual blitting to `Pixmap::draw_pixmap`, and added smooth wheel scrolling, draggable scrollbar, animated toggle switches, full header drag area, and click-on-release capture handling.

## [0.3.0] - 2026-12-15

### Added
- **In-App Auto-Updater (`src/updater.rs`, `src/launcher_ui.rs`, `src/applemenu.rs`, `src/tray.rs`, `src/main.rs`, `src/config.rs`):** Built-in WinHTTP updater that checks GitHub Releases on a persisted 6-hour cooldown (`%APPDATA%\Canopy\update_state.json`), downloads `canopy.exe` with live progress, verifies PE headers and `SHA256SUMS.txt` checksums, atomically swaps the running binary (updating Inno Setup's `DisplayVersion` registry value and cleaning up `canopy.exe.old*` on restart), and relaunches via `--wait-pid`. Configurable via `updates.autoCheck` / `updates.autoInstall`, Launcher's **System** tab, Apple/Tray menu items, and `canopy.exe --check-update`.
- **Custom Dock Icons (`src/config.rs`, `src/dock.rs`, `src/gfx/icons.rs`, `src/launcher_ui.rs`):** Added `dock.customIcons` support and a native file picker in Canopy Launcher so any pinned or running Dock app can use a custom `.png`, `.ico`, `.jpg`, `.webp`, or `.bmp` icon (with square aspect-preserving fit and reset-to-default).
- **Native App Icon & Windows Version Resources (`assets/canopy.ico`, `tools/gen_icon.py`, `build.rs`, `installer/canopy.iss`, `src/gfx/layered.rs`, `src/tray.rs`):** Added a pure-Python multi-resolution `.ico` generator (16–256 px) and pure-Rust `build.rs` resource compiler embedding `RT_ICON`, `RT_GROUP_ICON`, and `VS_VERSION_INFO` into `canopy.exe`, plus custom installer and tray/window icons.

### Changed & Fixed
- **MSIX / Windows Store App Matching & Icons (`src/tracker.rs`, `src/dock.rs`, `src/gfx/icons.rs`):** Added `GetApplicationUserModelId` process AUMID fallback in `tracker.rs` and `WindowsApps` package-family matching in `dock.rs` and `icons.rs` so Store/MSIX windows group properly under pinned `shell:AppsFolder\...` entries and render their high-res app icons.

## [0.2.0] - 2026-12-14

### Added
- **Native Canopy Launcher & Run on Windows Startup (`src/launcher_ui.rs`, `src/startup.rs`, `src/gfx/layered.rs`, `src/main.rs`):** Built-in Win32 + `tiny-skia` settings & launcher window with native Windows 11 DWM rounded framing, 4×-SSAA icons, live shell Start/Stop/Restart controls, `HKCU\...\Run` Run-on-Startup toggle (`canopy.exe --shell`), Dock icon size/magnification preview and pinned-app manager with real app icons, Menu Bar layout/clock/indicator controls, Spotlight/Windows-key shortcut configuration, and taskbar recovery tools.
- **Battery Telemetry & Flyout (`src/sysctrl.rs`, `src/flyout.rs`):** Added detailed ACPI/IOCTL battery health, capacity, voltage, charge/discharge rate, temperature, and manufacture date reporting in the Battery flyout with unit tests.

### Changed
- **Rebranded from MacShell to Canopy:** Renamed binary (`canopy.exe`), Windows installer (`Canopy-Setup.exe`), app data directory (`%APPDATA%\Canopy` with automatic migration of legacy `%APPDATA%\MacShell\config.json`), window classes/menus, tweaks manifest/profile markers, and repository presentation (`assets/canopy-logo.svg` and redesigned `README.md`).

## [0.1.2] - 2026-12-14

### Changed & Fixed
- **Wi-Fi connection & flyout reliability (`src/sysctrl.rs`, `src/flyout.rs`):** Improved Wi-Fi interface selection, BSS type normalization, and wide-string profile handling; enabled direct connection for saved and open networks; added `"Connecting…"` status indicators in Control Center and Wi-Fi flyout rows, plus unit tests.
- **System Tray high-DPI icons & rendering (`src/systray.rs`, `src/gfx/icons.rs`, `src/flyout.rs`):** Added high-resolution executable icon upgrades for matching tray icons (skipping generic host processes and badged/mismatched icons), area-averaged pixmap downsampling (`downsample_pixmap_area`), rounded icon tiles, and smoother monochrome icon contrast adaptation for light and dark flyout surfaces, plus unit tests.

## [0.1.1] - 2026-12-14

### Changed & Fixed
- **Async Explorer COM launcher (`src/launcher.rs`):** Moved app, URI, and file launching onto an async STA COM worker thread via Explorer `IShellDispatch2` with `ShellExecuteW` fallback, `impl AsRef<OsStr>` path handling, and unified `reveal_in_explorer`.
- **Window activation & positioning (`src/activate.rs`, `src/appmenu.rs`):** Try direct `SetForegroundWindow` before dummy-key injection and `SetWindowPos` / `AttachThreadInput` fallback; added unified `activate::show`; hardened `appmenu::position_window` with `IsWindow`/`!IsHungAppWindow` guards and synchronous restore.
- **Dock reliability & animations (`src/dock.rs`):** Fixed stuck magnification when dragging or canceling outside the dock, unified relayout/FLIP/cancel/config-commit pipelines and `ease_toward` animation steps, and simplified click-decision and menu-item logic.
- **Taskbar & AppBar recovery (`src/taskbar.rs`, `src/main.rs`):** Preserved Dock and MenuBar AppBar registrations when toggling `hide_taskbar = false` at runtime, and switched taskbar hide/restore calls to non-blocking `ShowWindowAsync`.

## [0.1.0] - 2026-12-14

### Added
- **Taskbar takeover & crash guard:** Hides `Shell_TrayWnd` and secondary taskbars without patching `explorer.exe`, registers top/bottom AppBars, and automatically restores the Windows taskbar on exit or crash via panic hook, unhandled exception filter, console control handler, and out-of-process `--watchdog` + `--restore` recovery.
- **Glass Dock:** Pinned apps and running app grouping by AUMID/executable, running indicator dots, smooth 60–144 Hz cosine magnification (`DwmFlush`), drag-to-reorder and drag-out-to-unpin, hover pill tooltips, click-to-focus/minimize, and right-click window/pin/quit context menus.
- **Menu Bar & App Menus:** Translucent top bar with Apple-style system menu (*About This PC*, *System Settings*, *App Store*, *Recent Items*, *Force Quit…*, *Sleep / Restart / Shut Down / Lock Screen / Log Out*, config reload/quit), active foreground app name with *File / Edit / View / Window / Help* shortcut menus, and formatted clock (`GetLocalTime`).
- **Control Center & Interactive Flyouts:** Dedicated flyouts for Control Center (Wi-Fi & Bluetooth toggles, Dark Mode toggle, Windows Power Mode switcher, Display Brightness & Master Volume sliders, Now Playing media controls), Wi-Fi networks, Bluetooth devices, Volume, Battery, Month Calendar, and Windows System Tray proxy (`^`).
- **Spotlight Search (`Alt+Space`):** Low-level keyboard hook thread with fuzzy search over `shell:AppsFolder` apps and `ms-settings:` pages, built-in calculator (`meval`), web search fallback, and launch history.
- **App Switcher (`Alt+Tab` / `Alt+\``):** MRU app and same-app window switcher with 150 ms quick-tap swap, `Shift+Tab` / arrow navigation, `Q` to quit selected app, and `Esc` to cancel.
- **Optional Reversible Tweaks:** `tweaks/tweaks.ps1` (`apply`, `undo`, `status`, `-DryRun`) with `%APPDATA%\MacShell\undo.json` manifest and macOS-inspired PowerShell profile (`tweaks/profile.ps1`).
- **Distribution:** Automated GitHub Actions CI and Release workflows producing standalone portable `macshell.exe` and per-user Windows installer `MacShell-Setup.exe`.
