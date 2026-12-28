use crate::config::{self, Config, DockConfig, NotchIdleStyle, TrayIconStyle, TrayVisibility};
use crate::frameclock;
use crate::gfx::icons::{
    clear_cache, downsample_pixmap_area, get_custom_icon, get_exe_icon_opt, get_icon,
    load_custom_menubar_icon, load_image_file_pixmap, render_menubar_tray_icon,
    windows_apps_aumid_for_path,
};
use crate::gfx::layered::{dip, primary_monitor_info, LayeredWindow};
use crate::gfx::shapes::{
    circle, draw_ssaa_4x, fill_path, rounded_rect, stroke_path, stroke_path_round,
};
use crate::gfx::text::{draw_text, fit_ellipsis, line_metrics, measure, FontKind};
use crate::menubar;
use crate::msg::{
    WM_APP_CHECK_UPDATE, WM_APP_FRAME, WM_APP_QUIT, WM_APP_REFRESH_SYSTRAY, WM_APP_RELOAD_CONFIG,
};
use crate::plugins::{self, DiscoveredPlugin, PluginMode};
use crate::startup;
use crate::systray::{self, RuntimeTrayEntry};
use crate::taskbar;
use crate::theme::{self, Palette};
use crate::updater::{self, UpdateStatus};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::time::{Duration, Instant};
use tiny_skia::{BlendMode, Color, PathBuilder, Pixmap, PixmapPaint, Transform};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    GetLastError, ERROR_ALREADY_EXISTS, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
    DWM_WINDOW_CORNER_PREFERENCE,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::Threading::{
    CreateMutexW, CREATE_NO_WINDOW, DETACHED_PROCESS,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE,
};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FileOpenDialog, IFileOpenDialog, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowW, GetCursorPos, GetMessageW,
    GetWindowRect, KillTimer, LoadCursorW, PostMessageW, PostQuitMessage, SetCursor,
    SetForegroundWindow, SetTimer, SetWindowPos, ShowWindow, TranslateMessage, HTCLIENT, IDC_ARROW,
    IDC_HAND, MSG, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SW_MINIMIZE, SW_RESTORE,
    SW_SHOWNORMAL, WM_CAPTURECHANGED, WM_DESTROY, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_SETCURSOR, WM_SETTINGCHANGE, WM_TIMER,
};

const WM_MOUSELEAVE: u32 = 0x02A3;
const TIMER_STATUS: usize = 1;
const TIMER_TRAY_REFRESH: usize = 52;

const LAUNCHER_CLASS: PCWSTR = w!("CanopyLauncher");
const SHELL_CORE_CLASS: PCWSTR = w!("CanopyCoreWindow");

const SHADOW_PAD_DIP: f32 = 0.0;
const WIN_W_DIP: f32 = 780.0;
const WIN_H_DIP: f32 = 540.0;
const SIDEBAR_W_DIP: f32 = 216.0;
const HEADER_H_DIP: f32 = 56.0;

const CLOCK_PRESETS: &[(&str, &str)] = &[
    ("ddd d MMM  HH:mm", "Day, Date & 24h Time"),
    ("ddd d MMM  h:mm tt", "Day, Date & 12h Time"),
    ("HH:mm", "24h Time Only"),
    ("HH:mm:ss", "24h Time with Seconds"),
    ("dddd, d MMMM  HH:mm", "Full Day & Month"),
];

// ---------------------------------------------------------------------------
// Public IPC & process helpers
// ---------------------------------------------------------------------------

pub fn shell_core_hwnd() -> Option<HWND> {
    let hwnd = unsafe { FindWindowW(SHELL_CORE_CLASS, None).ok() };
    hwnd.filter(|h| !h.is_invalid())
}

pub fn is_shell_running() -> bool {
    shell_core_hwnd().is_some()
}

pub fn start_shell() -> Result<(), String> {
    if is_shell_running() {
        return Ok(());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    std::process::Command::new(exe)
        .arg("--shell")
        .creation_flags((CREATE_NO_WINDOW | DETACHED_PROCESS).0)
        .spawn()
        .map_err(|e| format!("Failed to start Canopy shell: {e}"))?;
    Ok(())
}

pub fn stop_shell() {
    if let Some(hwnd) = shell_core_hwnd() {
        unsafe {
            let _ = PostMessageW(hwnd, WM_APP_QUIT, WPARAM(0), LPARAM(0));
        }
    }
}

pub fn notify_shell_reload() {
    if let Some(hwnd) = shell_core_hwnd() {
        unsafe {
            let _ = PostMessageW(hwnd, WM_APP_RELOAD_CONFIG, WPARAM(0), LPARAM(0));
        }
    }
}

pub fn notify_shell_refresh_systray() {
    if let Some(hwnd) = shell_core_hwnd() {
        unsafe {
            let _ = PostMessageW(hwnd, WM_APP_REFRESH_SYSTRAY, WPARAM(0), LPARAM(0));
        }
    }
}

pub fn focus_existing_launcher() -> bool {
    if let Ok(hwnd) = unsafe { FindWindowW(LAUNCHER_CLASS, None) } {
        if !hwnd.is_invalid() {
            unsafe {
                let _ = ShowWindow(hwnd, SW_RESTORE);
                let _ = SetForegroundWindow(hwnd);
            }
            return true;
        }
    }
    false
}

pub fn open_or_focus_launcher() {
    if focus_existing_launcher() {
        return;
    }
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::process::Command::new(exe)
            .arg("--launcher")
            .creation_flags((CREATE_NO_WINDOW | DETACHED_PROCESS).0)
            .spawn();
    }
}

pub fn open_or_focus_launcher_for_update() {
    if let Ok(hwnd) = unsafe { FindWindowW(LAUNCHER_CLASS, None) } {
        if !hwnd.is_invalid() {
            unsafe {
                let _ = ShowWindow(hwnd, SW_RESTORE);
                let _ = SetForegroundWindow(hwnd);
                let _ = PostMessageW(hwnd, WM_APP_CHECK_UPDATE, WPARAM(0), LPARAM(0));
            }
            return;
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::process::Command::new(exe)
            .args(["--launcher", "--check-update"])
            .creation_flags((CREATE_NO_WINDOW | DETACHED_PROCESS).0)
            .spawn();
    }
}

// ---------------------------------------------------------------------------
// Pure helpers & unit-tested logic
// ---------------------------------------------------------------------------

pub fn friendly_pin_label(entry: &str) -> String {
    if let Some(lbl) = crate::browser_profiles::pinned_profile_label(entry) {
        return lbl;
    }
    let trimmed = entry.trim();
    if trimmed.is_empty() {
        return "Application".to_string();
    }
    let low = trimmed.to_ascii_lowercase();
    if let Some(rest) = low.strip_prefix(r"shell:appsfolder\") {
        let orig_rest = &trimmed[r"shell:AppsFolder\".len()..];
        if rest == "msedge" {
            return "Microsoft Edge".to_string();
        }
        if rest.contains("windowsterminal") {
            return "Windows Terminal".to_string();
        }
        if rest.contains("immersivecontrolpanel") {
            return "Windows Settings".to_string();
        }
        let base = orig_rest.split('!').next().unwrap_or(orig_rest);
        let name = base.split('_').next().unwrap_or(base);
        let short = name.rsplit('.').next().unwrap_or(name);
        if !short.is_empty() {
            return short.to_string();
        }
        return orig_rest.to_string();
    }

    let path = Path::new(trimmed);
    if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
        if stem.eq_ignore_ascii_case("explorer") {
            return "File Explorer".to_string();
        }
        if !stem.is_empty() {
            return stem.to_string();
        }
    }
    trimmed.to_string()
}

pub fn friendly_pin_subtitle(entry: &str) -> String {
    if let Some(sub) = crate::browser_profiles::pinned_profile_subtitle(entry) {
        return sub;
    }
    let trimmed = entry.trim();
    if trimmed.is_empty() {
        return "Application".to_string();
    }
    let low = trimmed.to_ascii_lowercase();
    if let Some(rest) = low.strip_prefix(r"shell:appsfolder\") {
        if rest.contains("immersivecontrolpanel") || rest == "msedge" || rest.contains("windowsterminal") {
            return "Windows System App".to_string();
        }
        return "Installed App".to_string();
    }
    if trimmed.len() <= 44 {
        return trimmed.to_string();
    }
    let path = Path::new(trimmed);
    let file_name = path.file_name().and_then(|s| s.to_str()).unwrap_or(trimmed);
    let parent = path
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|s| s.to_str());
    let prefix = if trimmed.chars().nth(1) == Some(':') {
        &trimmed[..2]
    } else {
        ""
    };
    match (prefix.is_empty(), parent) {
        (false, Some(dir)) if !dir.is_empty() => format!(r"{prefix}\…\{dir}\{file_name}"),
        (false, _) => format!(r"{prefix}\…\{file_name}"),
        (true, Some(dir)) if !dir.is_empty() => format!(r"…\{dir}\{file_name}"),
        _ => file_name.to_string(),
    }
}

pub fn quantize_icon_size(t: f32) -> i32 {
    let t = t.clamp(0.0, 1.0);
    let raw = 36.0 + t * (80.0 - 36.0);
    ((raw / 2.0).round() as i32 * 2).clamp(36, 80)
}

pub fn quantize_magnify(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    let raw = 1.0 + t * (2.25 - 1.0);
    let stepped = (raw * 20.0).round() / 20.0;
    stepped.clamp(1.0, 2.25)
}

pub fn quantize_menubar_height(t: f32) -> i32 {
    let t = t.clamp(0.0, 1.0);
    (22.0 + t * (36.0 - 22.0)).round().clamp(22.0, 36.0) as i32
}

pub fn quantize_notch_width(t: f32) -> i32 {
    let t = t.clamp(0.0, 1.0);
    let raw = 130.0 + t * (320.0 - 130.0);
    ((raw / 2.0).round() as i32 * 2).clamp(130, 320)
}

pub fn quantize_notch_height(t: f32) -> i32 {
    let idx = (t.clamp(0.0, 1.0) * 25.0).round() as i32;
    if idx <= 0 {
        0
    } else {
        (23 + idx).clamp(24, 48)
    }
}

pub fn icon_size_to_frac(px: i32) -> f32 {
    ((px as f32 - 36.0) / (80.0 - 36.0)).clamp(0.0, 1.0)
}

pub fn magnify_to_frac(mag: f32) -> f32 {
    ((mag - 1.0) / (2.25 - 1.0)).clamp(0.0, 1.0)
}

pub fn menubar_height_to_frac(h: i32) -> f32 {
    ((h as f32 - 22.0) / (36.0 - 22.0)).clamp(0.0, 1.0)
}

pub fn notch_width_to_frac(w: i32) -> f32 {
    ((w as f32 - 130.0) / (320.0 - 130.0)).clamp(0.0, 1.0)
}

pub fn notch_height_to_frac(h: i32) -> f32 {
    if h <= 0 {
        0.0
    } else {
        ((h.clamp(24, 48) - 23) as f32 / 25.0).clamp(0.0, 1.0)
    }
}

pub fn exp_smooth(cur: &mut f32, target: f32, rate: f32, dt: f32, snap_eps: f32) -> bool {
    let diff = target - *cur;
    if diff.abs() <= snap_eps {
        *cur = target;
        return false;
    }
    let alpha = 1.0 - (-rate * dt).exp();
    *cur += diff * alpha;
    if (target - *cur).abs() <= snap_eps {
        *cur = target;
        return false;
    }
    true
}

fn lerp_color(a: Color, b: Color, t: f32) -> Color {
    let t = t.clamp(0.0, 1.0);
    Color::from_rgba(
        a.red() + (b.red() - a.red()) * t,
        a.green() + (b.green() - a.green()) * t,
        a.blue() + (b.blue() - a.blue()) * t,
        a.alpha() + (b.alpha() - a.alpha()) * t,
    )
    .unwrap_or(b)
}

fn offset_hit_rect(mut hr: HitRect, rx: f32, view_y: f32, view_h: f32) -> Option<HitRect> {
    hr.x0 += rx;
    hr.x1 += rx;
    hr.y0 += view_y;
    hr.y1 += view_y;
    if let Action::SetSlider(kind, tx0, tx1) = hr.action {
        hr.action = Action::SetSlider(kind, tx0 + rx, tx1 + rx);
    }
    if hr.y1 > view_y && hr.y0 < view_y + view_h {
        hr.y0 = hr.y0.max(view_y);
        hr.y1 = hr.y1.min(view_y + view_h);
        Some(hr)
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// State & Theme
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    General,
    Dock,
    MenuBar,
    Notch,
    Shortcuts,
    System,
}

impl Tab {
    const ALL: [Tab; 6] = [
        Tab::General,
        Tab::Dock,
        Tab::MenuBar,
        Tab::Notch,
        Tab::Shortcuts,
        Tab::System,
    ];

    fn title(self) -> &'static str {
        match self {
            Tab::General => "General",
            Tab::Dock => "Dock",
            Tab::MenuBar => "Menu Bar",
            Tab::Notch => "Notch",
            Tab::Shortcuts => "Shortcuts",
            Tab::System => "System",
        }
    }

    fn subtitle(self) -> &'static str {
        match self {
            Tab::General => "Shell lifecycle, Windows startup, and appearance",
            Tab::Dock => "Icon sizing, hover magnification, and pinned apps",
            Tab::MenuBar => "Top bar visibility, clock format, and status items",
            Tab::Notch => "Top-center Dynamic Island, media visualizer, and HUD pop-ins",
            Tab::Shortcuts => "Spotlight trigger, Windows key behavior, and hotkeys",
            Tab::System => "Software updates, taskbar recovery, config files, and reset",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SliderKind {
    DockIconSize,
    DockMagnify,
    MenuBarHeight,
    NotchWidth,
    NotchHeight,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum ToggleKey {
    Startup,
    HideTaskbar,
    DockAutoHide,
    MenuBarEnabled,
    MenuBarTransparent,
    Wifi,
    Battery,
    Volume,
    Bluetooth,
    PluginsEnabled,
    NotchEnabled,
    NotchExpandOnHover,
    NotchShowMedia,
    NotchShowHud,
    NotchAlbumAccent,
    NotchShowLyrics,
    NotchIncludeOtherPlayers,
    Switcher,
    AutoCheckUpdates,
    AutoInstallUpdates,
}

impl ToggleKey {
    const ALL: [ToggleKey; 20] = [
        ToggleKey::Startup,
        ToggleKey::HideTaskbar,
        ToggleKey::DockAutoHide,
        ToggleKey::MenuBarEnabled,
        ToggleKey::MenuBarTransparent,
        ToggleKey::Wifi,
        ToggleKey::Battery,
        ToggleKey::Volume,
        ToggleKey::Bluetooth,
        ToggleKey::PluginsEnabled,
        ToggleKey::NotchEnabled,
        ToggleKey::NotchExpandOnHover,
        ToggleKey::NotchShowMedia,
        ToggleKey::NotchShowHud,
        ToggleKey::NotchAlbumAccent,
        ToggleKey::NotchShowLyrics,
        ToggleKey::NotchIncludeOtherPlayers,
        ToggleKey::Switcher,
        ToggleKey::AutoCheckUpdates,
        ToggleKey::AutoInstallUpdates,
    ];
}

#[derive(Clone, Copy)]
struct SliderDrag {
    kind: SliderKind,
    x0: f32,
    x1: f32,
    raw_t: f32,
    dirty: bool,
}

#[derive(Clone, Copy)]
struct ScrollbarDrag {
    track_y0: f32,
    track_h: f32,
    thumb_h: f32,
    grab_offset_y: f32,
}

struct SliderVisuals {
    icon_display: f32,
    icon_target: f32,
    mag_display: f32,
    mag_target: f32,
    menubar_display: f32,
    menubar_target: f32,
    notch_w_display: f32,
    notch_w_target: f32,
    notch_h_display: f32,
    notch_h_target: f32,
}

impl SliderVisuals {
    fn from_cfg(cfg: &Config) -> Self {
        let icon = icon_size_to_frac(cfg.dock.icon_size);
        let mag = magnify_to_frac(cfg.dock.magnify);
        let mb = menubar_height_to_frac(cfg.menu_bar.height);
        let nw = notch_width_to_frac(cfg.notch.width);
        let nh = notch_height_to_frac(cfg.notch.height);
        Self {
            icon_display: icon,
            icon_target: icon,
            mag_display: mag,
            mag_target: mag,
            menubar_display: mb,
            menubar_target: mb,
            notch_w_display: nw,
            notch_w_target: nw,
            notch_h_display: nh,
            notch_h_target: nh,
        }
    }

    fn display(&self, kind: SliderKind) -> f32 {
        match kind {
            SliderKind::DockIconSize => self.icon_display,
            SliderKind::DockMagnify => self.mag_display,
            SliderKind::MenuBarHeight => self.menubar_display,
            SliderKind::NotchWidth => self.notch_w_display,
            SliderKind::NotchHeight => self.notch_h_display,
        }
    }

    fn set_target(&mut self, kind: SliderKind, t: f32) {
        let t = t.clamp(0.0, 1.0);
        match kind {
            SliderKind::DockIconSize => self.icon_target = t,
            SliderKind::DockMagnify => self.mag_target = t,
            SliderKind::MenuBarHeight => self.menubar_target = t,
            SliderKind::NotchWidth => self.notch_w_target = t,
            SliderKind::NotchHeight => self.notch_h_target = t,
        }
    }

    fn set_immediate(&mut self, kind: SliderKind, t: f32) {
        let t = t.clamp(0.0, 1.0);
        match kind {
            SliderKind::DockIconSize => {
                self.icon_display = t;
                self.icon_target = t;
            }
            SliderKind::DockMagnify => {
                self.mag_display = t;
                self.mag_target = t;
            }
            SliderKind::MenuBarHeight => {
                self.menubar_display = t;
                self.menubar_target = t;
            }
            SliderKind::NotchWidth => {
                self.notch_w_display = t;
                self.notch_w_target = t;
            }
            SliderKind::NotchHeight => {
                self.notch_h_display = t;
                self.notch_h_target = t;
            }
        }
    }

    fn sync_targets_from_cfg(&mut self, cfg: &Config) {
        self.icon_target = icon_size_to_frac(cfg.dock.icon_size);
        self.mag_target = magnify_to_frac(cfg.dock.magnify);
        self.menubar_target = menubar_height_to_frac(cfg.menu_bar.height);
        self.notch_w_target = notch_width_to_frac(cfg.notch.width);
        self.notch_h_target = notch_height_to_frac(cfg.notch.height);
    }

    fn step(&mut self, dt: f32) -> (bool, bool) {
        let icon_before = self.icon_display;
        let mag_before = self.mag_display;
        let mb_before = self.menubar_display;
        let nw_before = self.notch_w_display;
        let nh_before = self.notch_h_display;

        let a1 = exp_smooth(&mut self.icon_display, self.icon_target, 24.0, dt, 0.0008);
        let a2 = exp_smooth(&mut self.mag_display, self.mag_target, 24.0, dt, 0.0008);
        let a3 = exp_smooth(&mut self.menubar_display, self.menubar_target, 24.0, dt, 0.0008);
        let a4 = exp_smooth(&mut self.notch_w_display, self.notch_w_target, 24.0, dt, 0.0008);
        let a5 = exp_smooth(&mut self.notch_h_display, self.notch_h_target, 24.0, dt, 0.0008);

        let changed = (self.icon_display - icon_before).abs() > 1e-6
            || (self.mag_display - mag_before).abs() > 1e-6
            || (self.menubar_display - mb_before).abs() > 1e-6
            || (self.notch_w_display - nw_before).abs() > 1e-6
            || (self.notch_h_display - nh_before).abs() > 1e-6;
        (changed, a1 || a2 || a3 || a4 || a5)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Action {
    CloseWin,
    MinWin,
    SelectTab(Tab),
    StartShell,
    StopShell,
    RestartShell,
    ToggleStartup,
    ToggleHideTaskbar,
    ToggleDockAutoHide,
    SetTheme(ThemeChoice),
    SetSlider(SliderKind, f32, f32),
    DragScrollbar,
    AddPinnedApp,
    ResetDefaultPins,
    MovePinUp(usize),
    MovePinDown(usize),
    RemovePin(usize),
    SetPinIcon(usize),
    ResetPinIcon(usize),
    ToggleMenuBarEnabled,
    ToggleMenuBarTransparent,
    SetClockFormat(usize),
    ToggleWifi,
    ToggleBattery,
    ToggleVolume,
    ToggleBluetooth,
    RefreshTrayApps,
    SetTrayVisibility(usize, TrayVisibility),
    ToggleTrayIconStyle(usize),
    SetTrayCustomIcon(usize),
    ResetTrayCustomIcon(usize),
    MoveTrayUp(usize),
    MoveTrayDown(usize),
    RemoveTrayRule(usize),
    OpenPluginsFolder,
    ReloadPlugins,
    TogglePluginsEnabled,
    TogglePluginEnabled(usize),
    ToggleNotchEnabled,
    SetNotchIdleStyle(NotchIdleStyle),
    ToggleNotchExpandOnHover,
    ToggleNotchShowMedia,
    ToggleNotchShowHud,
    ToggleNotchAlbumAccent,
    ToggleNotchShowLyrics,
    ToggleNotchIncludeOtherPlayers,
    SetSpotlightHotkey(usize),
    SetWinKey(bool),
    ToggleSwitcher,
    RestoreTaskbar,
    OpenConfigFile,
    OpenDataFolder,
    OpenLogFile,
    ResetDefaults,
    CheckForUpdates,
    InstallUpdate,
    OpenReleasePage,
    ToggleAutoCheckUpdates,
    ToggleAutoInstallUpdates,
    JumpToUpdates,
    ShowAboutCanopy,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ThemeChoice {
    Auto,
    Dark,
    Light,
}

impl ThemeChoice {
    fn as_str(self) -> &'static str {
        match self {
            ThemeChoice::Auto => "auto",
            ThemeChoice::Dark => "dark",
            ThemeChoice::Light => "light",
        }
    }
}

#[derive(Clone)]
struct HitRect {
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    action: Action,
    id: u32,
}

impl HitRect {
    fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x0 && x <= self.x1 && y >= self.y0 && y <= self.y1
    }
}

#[derive(Clone, Copy)]
struct BtnInteraction {
    hovered: bool,
    pressed: bool,
}

struct LauncherColors {
    is_dark: bool,
    sidebar_bg: Color,
    content_bg: Color,
    card_bg: Color,
    card_border: Color,
    divider: Color,
    hover: Color,
    pressed: Color,
    active_nav: Color,
    active_nav_border: Color,
    text: Color,
    text_dim: Color,
    accent: Color,
    accent_hover: Color,
    accent_soft: Color,
    green: Color,
    red: Color,
    red_soft: Color,
    toggle_off: Color,
    pill_bg: Color,
    pill_hover: Color,
    key_bg: Color,
    rim: Color,
    img_outline: Color,
}

impl LauncherColors {
    fn from_palette(p: Palette) -> Self {
        let accent = Color::from_rgba8(10, 132, 255, 255);
        let accent_hover = Color::from_rgba8(32, 148, 255, 255);
        if p.is_dark {
            Self {
                is_dark: true,
                sidebar_bg: Color::from_rgba8(22, 23, 27, 255),
                content_bg: Color::from_rgba8(28, 29, 34, 255),
                card_bg: Color::from_rgba8(36, 38, 45, 255),
                card_border: Color::from_rgba8(255, 255, 255, 20),
                divider: Color::from_rgba8(255, 255, 255, 15),
                hover: Color::from_rgba8(255, 255, 255, 16),
                pressed: Color::from_rgba8(255, 255, 255, 26),
                active_nav: Color::from_rgba8(10, 132, 255, 36),
                active_nav_border: Color::from_rgba8(10, 132, 255, 80),
                text: Color::from_rgba8(243, 244, 248, 255),
                text_dim: Color::from_rgba8(147, 152, 166, 255),
                accent,
                accent_hover,
                accent_soft: Color::from_rgba8(10, 132, 255, 38),
                green: Color::from_rgba8(48, 209, 88, 255),
                red: Color::from_rgba8(255, 69, 58, 255),
                red_soft: Color::from_rgba8(255, 69, 58, 36),
                toggle_off: Color::from_rgba8(63, 67, 82, 255),
                pill_bg: Color::from_rgba8(46, 49, 59, 255),
                pill_hover: Color::from_rgba8(56, 60, 72, 255),
                key_bg: Color::from_rgba8(45, 48, 58, 255),
                rim: Color::from_rgba8(255, 255, 255, 26),
                img_outline: Color::from_rgba8(255, 255, 255, 26),
            }
        } else {
            Self {
                is_dark: false,
                sidebar_bg: Color::from_rgba8(234, 236, 239, 255),
                content_bg: Color::from_rgba8(244, 245, 248, 255),
                card_bg: Color::from_rgba8(255, 255, 255, 255),
                card_border: Color::from_rgba8(0, 0, 0, 15),
                divider: Color::from_rgba8(0, 0, 0, 14),
                hover: Color::from_rgba8(0, 0, 0, 12),
                pressed: Color::from_rgba8(0, 0, 0, 22),
                active_nav: Color::from_rgba8(10, 132, 255, 26),
                active_nav_border: Color::from_rgba8(10, 132, 255, 64),
                text: Color::from_rgba8(24, 26, 32, 255),
                text_dim: Color::from_rgba8(96, 102, 117, 255),
                accent,
                accent_hover,
                accent_soft: Color::from_rgba8(10, 132, 255, 24),
                green: Color::from_rgba8(40, 180, 76, 255),
                red: Color::from_rgba8(229, 57, 53, 255),
                red_soft: Color::from_rgba8(229, 57, 53, 24),
                toggle_off: Color::from_rgba8(200, 205, 216, 255),
                pill_bg: Color::from_rgba8(229, 231, 238, 255),
                pill_hover: Color::from_rgba8(217, 220, 230, 255),
                key_bg: Color::from_rgba8(236, 238, 244, 255),
                rim: Color::from_rgba8(0, 0, 0, 22),
                img_outline: Color::from_rgba8(0, 0, 0, 26),
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TrayRowItem {
    app_id: String,
    display_name: String,
    exe_path: Option<String>,
    icon_cache_path: Option<String>,
    visibility: TrayVisibility,
    icon_style: TrayIconStyle,
    custom_icon: Option<String>,
    custom_icon_template: bool,
    is_running: bool,
}

impl TrayRowItem {
    fn is_mono(&self) -> bool {
        if self.custom_icon.is_some() {
            self.custom_icon_template
        } else {
            self.icon_style == TrayIconStyle::AutoMono
        }
    }

    fn subtitle(&self) -> String {
        let base = match self.visibility {
            TrayVisibility::MenuBar => {
                if self.is_mono() {
                    "Menu Bar · Auto Mono"
                } else {
                    "Menu Bar · Original"
                }
            }
            TrayVisibility::Hidden => "Not on Menu Bar",
        };
        if self.is_running {
            base.to_string()
        } else {
            format!("{base} · Not running")
        }
    }
}

fn build_tray_rows(cfg: &Config, runtime_tray: &[RuntimeTrayEntry]) -> Vec<TrayRowItem> {
    let mut seen = std::collections::HashSet::new();
    let mut rows = Vec::with_capacity(runtime_tray.len() + cfg.menu_bar.tray_rules.len());

    for entry in runtime_tray {
        let key = entry.app_id.to_ascii_lowercase();
        if !seen.insert(key) {
            continue;
        }
        let rule = cfg.menu_bar.tray_rule(&entry.app_id);
        let display_name = if !entry.display_name.trim().is_empty() {
            entry.display_name.clone()
        } else if let Some(lbl) = rule.and_then(|r| r.label.as_deref()).filter(|s| !s.trim().is_empty()) {
            lbl.to_string()
        } else {
            entry.app_id.clone()
        };
        rows.push(TrayRowItem {
            app_id: entry.app_id.clone(),
            display_name,
            exe_path: entry.exe_path.clone(),
            icon_cache_path: entry.icon_cache_path.clone(),
            visibility: rule.map(|r| r.visibility).unwrap_or(TrayVisibility::Hidden),
            icon_style: rule.map(|r| r.icon_style).unwrap_or(TrayIconStyle::AutoMono),
            custom_icon: rule
                .and_then(|r| r.custom_icon.clone())
                .filter(|s| !s.trim().is_empty()),
            custom_icon_template: rule.map(|r| r.custom_icon_template).unwrap_or(true),
            is_running: true,
        });
    }

    for (rule_key, rule) in &cfg.menu_bar.tray_rules {
        let low = rule_key.to_ascii_lowercase();
        if !seen.insert(low) {
            continue;
        }
        let display_name = rule
            .label
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(rule_key.as_str())
            .to_string();
        rows.push(TrayRowItem {
            app_id: rule_key.clone(),
            display_name,
            exe_path: None,
            icon_cache_path: None,
            visibility: rule.visibility,
            icon_style: rule.icon_style,
            custom_icon: rule.custom_icon.clone().filter(|s| !s.trim().is_empty()),
            custom_icon_template: rule.custom_icon_template,
            is_running: false,
        });
    }

    let vis_rank = |v: TrayVisibility| match v {
        TrayVisibility::MenuBar => 0u8,
        TrayVisibility::Hidden => 1u8,
    };
    let order_pos = |id: &str| {
        cfg.menu_bar
            .pinned_tray_order
            .iter()
            .position(|p| p.eq_ignore_ascii_case(id))
            .unwrap_or(usize::MAX)
    };
    rows.sort_by(|a, b| {
        let ra = vis_rank(a.visibility);
        let rb = vis_rank(b.visibility);
        if ra != rb {
            return ra.cmp(&rb);
        }
        if a.visibility == TrayVisibility::MenuBar {
            let oa = order_pos(&a.app_id);
            let ob = order_pos(&b.app_id);
            if oa != ob {
                return oa.cmp(&ob);
            }
        }
        a.display_name
            .to_ascii_lowercase()
            .cmp(&b.display_name.to_ascii_lowercase())
            .then_with(|| a.app_id.to_ascii_lowercase().cmp(&b.app_id.to_ascii_lowercase()))
    });
    rows
}

struct LauncherState {
    win: LayeredWindow,
    scale: f32,
    win_x: i32,
    win_y: i32,
    win_w: i32,
    win_h: i32,
    card_w_dip: f32,
    card_h_dip: f32,
    pad_px: f32,

    cfg: Config,
    run_on_startup: bool,
    shell_running: bool,
    restart_pending_until: Option<Instant>,

    tab: Tab,
    scroll_y: f32,
    target_scroll_y: f32,
    max_scroll: f32,

    hits: Vec<HitRect>,
    hovered_id: Option<u32>,
    pressed_id: Option<u32>,
    pressed_action: Option<Action>,
    last_mouse: Option<(f32, f32)>,
    tracking_leave: bool,

    dragging_window: bool,
    drag_start_cursor: POINT,
    drag_start_win: POINT,

    dragging_slider: Option<SliderDrag>,
    dragging_scrollbar: Option<ScrollbarDrag>,
    scrollbar_geom: Option<(f32, f32, f32, f32)>,

    sliders: SliderVisuals,
    toggle_anim: HashMap<ToggleKey, f32>,
    needs_render: bool,
    last_frame: Instant,

    frame_pm: Option<Pixmap>,
    content_pm: Option<Pixmap>,
    logo_cache: Option<(u32, Pixmap)>,
    pin_icon_cache: HashMap<String, Pixmap>,
    runtime_tray: Vec<RuntimeTrayEntry>,
    tray_rows: Vec<TrayRowItem>,
    discovered_plugins: Vec<DiscoveredPlugin>,

    toast_text: Option<(String, bool)>,
    toast_until: Option<Instant>,
    confirm_reset_until: Option<Instant>,
    update_status: UpdateStatus,
    manual_update_dialog: bool,
}

thread_local! {
    static LAUNCHER: RefCell<Option<LauncherState>> = const { RefCell::new(None) };
}

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

pub fn run() {
    run_with_options(false);
}

pub fn run_check_update() {
    run_with_options(true);
}

fn run_with_options(open_updates_tab: bool) {
    crate::init_logging();
    log::info!("Canopy Launcher starting");

    unsafe {
        let _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(
            windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        );
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    let mutex_handle = unsafe { CreateMutexW(None, false, w!("Local\\Canopy.Launcher")) };
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        log::info!("Launcher already open; focusing existing window");
        let _ = focus_existing_launcher();
        if open_updates_tab {
            if let Ok(hwnd) = unsafe { FindWindowW(LAUNCHER_CLASS, None) } {
                if !hwnd.is_invalid() {
                    unsafe {
                        let _ = PostMessageW(hwnd, WM_APP_CHECK_UPDATE, WPARAM(0), LPARAM(0));
                    }
                }
            }
        }
        unsafe { CoUninitialize() };
        return;
    }

    let win = match LayeredWindow::create_app_window(LAUNCHER_CLASS, w!("Canopy"), Some(launcher_wndproc)) {
        Ok(w) => w,
        Err(e) => {
            log::error!("Failed to create launcher window: {e}");
            unsafe {
                if let Ok(h) = mutex_handle {
                    let _ = windows::Win32::Foundation::CloseHandle(h);
                }
                CoUninitialize();
            }
            return;
        }
    };

    unsafe {
        let corner = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            win.hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner as *const DWM_WINDOW_CORNER_PREFERENCE as *const c_void,
            std::mem::size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
        );
        let no_border: u32 = 0xFFFF_FFFE; // DWMWA_COLOR_NONE
        let _ = DwmSetWindowAttribute(
            win.hwnd,
            DWMWA_BORDER_COLOR,
            &no_border as *const u32 as *const c_void,
            std::mem::size_of::<u32>() as u32,
        );
    }

    let (ml, mt, mw, mh, scale) = primary_monitor_info();
    let max_card_w = ((mw as f32 / scale) - 48.0).max(620.0);
    let max_card_h = ((mh as f32 / scale) - 48.0).max(440.0);
    let card_w_dip = WIN_W_DIP.min(max_card_w);
    let card_h_dip = WIN_H_DIP.min(max_card_h);
    let pad_px = SHADOW_PAD_DIP * scale;
    let win_w = dip(card_w_dip + SHADOW_PAD_DIP * 2.0, scale);
    let win_h = dip(card_h_dip + SHADOW_PAD_DIP * 2.0, scale);
    let win_x = ml + (mw - win_w) / 2;
    let win_y = mt + (mh - win_h) / 2;

    let hwnd = win.hwnd;
    let cfg = config::load_or_create();
    theme::apply_win32_menu_theme(&cfg.theme);
    let run_on_startup = startup::is_enabled();
    let sliders = SliderVisuals::from_cfg(&cfg);
    let toggle_anim = init_toggle_anim(&cfg, run_on_startup);
    let auto_check_updates = cfg.updates.auto_check;
    let auto_install_updates = cfg.updates.auto_install;
    let runtime_tray = systray::load_runtime_tray_snapshot();
    let tray_rows = build_tray_rows(&cfg, &runtime_tray);
    let discovered_plugins = plugins::discover_plugin_manifests();
    let mut state = LauncherState {
        win,
        scale,
        win_x,
        win_y,
        win_w,
        win_h,
        card_w_dip,
        card_h_dip,
        pad_px,
        cfg,
        run_on_startup,
        shell_running: is_shell_running(),
        restart_pending_until: None,
        tab: if open_updates_tab { Tab::System } else { Tab::General },
        scroll_y: 0.0,
        target_scroll_y: 0.0,
        max_scroll: 0.0,
        hits: Vec::new(),
        hovered_id: None,
        pressed_id: None,
        pressed_action: None,
        last_mouse: None,
        tracking_leave: false,
        dragging_window: false,
        drag_start_cursor: POINT::default(),
        drag_start_win: POINT::default(),
        dragging_slider: None,
        dragging_scrollbar: None,
        scrollbar_geom: None,
        sliders,
        toggle_anim,
        needs_render: false,
        last_frame: Instant::now(),
        frame_pm: None,
        content_pm: None,
        logo_cache: None,
        pin_icon_cache: HashMap::new(),
        runtime_tray,
        tray_rows,
        discovered_plugins,
        toast_text: None,
        toast_until: None,
        confirm_reset_until: None,
        update_status: updater::current_status(),
        manual_update_dialog: open_updates_tab,
    };
    state.render();

    LAUNCHER.with(|l| {
        *l.borrow_mut() = Some(state);
    });
    frameclock::start(hwnd);

    if open_updates_tab {
        updater::check_now(true, false, true, Some(hwnd.0 as isize));
    } else if auto_check_updates {
        updater::check_now(false, auto_install_updates, true, Some(hwnd.0 as isize));
    }

    unsafe {
        let _ = SetTimer(hwnd, TIMER_STATUS, 400, None);
        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
        let _ = SetForegroundWindow(hwnd);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        if let Ok(h) = mutex_handle {
            let _ = windows::Win32::Foundation::CloseHandle(h);
        }
        CoUninitialize();
    }

    frameclock::stop();
    LAUNCHER.with(|l| {
        *l.borrow_mut() = None;
    });
    log::info!("Canopy Launcher closed");
}

// ---------------------------------------------------------------------------
// State mutations & actions
// ---------------------------------------------------------------------------

fn toggle_state_from(cfg: &Config, run_on_startup: bool, key: ToggleKey) -> bool {
    match key {
        ToggleKey::Startup => run_on_startup,
        ToggleKey::HideTaskbar => cfg.hide_taskbar,
        ToggleKey::DockAutoHide => cfg.dock.auto_hide,
        ToggleKey::MenuBarEnabled => cfg.menu_bar.enabled,
        ToggleKey::MenuBarTransparent => cfg.menu_bar.transparent,
        ToggleKey::Wifi => cfg.menu_bar.show_wifi,
        ToggleKey::Battery => cfg.menu_bar.show_battery,
        ToggleKey::Volume => cfg.menu_bar.show_volume,
        ToggleKey::Bluetooth => cfg.menu_bar.show_bluetooth,
        ToggleKey::PluginsEnabled => cfg.menu_bar.plugins_enabled,
        ToggleKey::NotchEnabled => cfg.notch.enabled,
        ToggleKey::NotchExpandOnHover => cfg.notch.expand_on_hover,
        ToggleKey::NotchShowMedia => cfg.notch.show_media,
        ToggleKey::NotchShowHud => cfg.notch.show_hud,
        ToggleKey::NotchAlbumAccent => cfg.notch.album_accent,
        ToggleKey::NotchShowLyrics => cfg.notch.show_lyrics,
        ToggleKey::NotchIncludeOtherPlayers => cfg.notch.include_other_players,
        ToggleKey::Switcher => cfg.switcher.enabled,
        ToggleKey::AutoCheckUpdates => cfg.updates.auto_check,
        ToggleKey::AutoInstallUpdates => cfg.updates.auto_install,
    }
}

fn init_toggle_anim(cfg: &Config, run_on_startup: bool) -> HashMap<ToggleKey, f32> {
    let mut map = HashMap::with_capacity(ToggleKey::ALL.len());
    for key in ToggleKey::ALL {
        let v = if toggle_state_from(cfg, run_on_startup, key) {
            1.0
        } else {
            0.0
        };
        map.insert(key, v);
    }
    map
}

impl LauncherState {
    fn request_anim(&mut self) {
        self.needs_render = true;
        frameclock::set_animating(true);
    }

    fn step_animations(&mut self, dt: f32) -> (bool, bool, bool) {
        let (sliders_changed, sliders_anim) = self.sliders.step(dt);

        let scroll_before = self.scroll_y;
        let scroll_anim = exp_smooth(&mut self.scroll_y, self.target_scroll_y, 18.0, dt, 0.35);
        let scroll_changed = (self.scroll_y - scroll_before).abs() > 1e-4;

        let mut toggles_changed = false;
        let mut toggles_anim = false;
        for key in ToggleKey::ALL {
            let target = if toggle_state_from(&self.cfg, self.run_on_startup, key) {
                1.0
            } else {
                0.0
            };
            let entry = self.toggle_anim.entry(key).or_insert(target);
            let before = *entry;
            if exp_smooth(entry, target, 22.0, dt, 0.005) {
                toggles_anim = true;
            }
            if (*entry - before).abs() > 1e-5 {
                toggles_changed = true;
            }
        }

        let any_changed = sliders_changed || scroll_changed || toggles_changed;
        let still_anim = sliders_anim || scroll_anim || toggles_anim;
        (any_changed, scroll_changed, still_anim)
    }

    fn sync_hover_at_last_mouse(&mut self) {
        if let Some((mx, my)) = self.last_mouse {
            let new_hov = self
                .hits
                .iter()
                .rev()
                .find(|h| h.contains(mx, my))
                .map(|h| h.id);
            if new_hov != self.hovered_id {
                self.hovered_id = new_hov;
                self.render();
            }
        }
    }

    fn apply_scrollbar_at(&mut self, drag: ScrollbarDrag, mouse_y: f32) -> bool {
        if self.max_scroll <= 0.0 {
            return false;
        }
        let travel = (drag.track_h - drag.thumb_h).max(1.0);
        let frac = ((mouse_y - drag.grab_offset_y - drag.track_y0) / travel).clamp(0.0, 1.0);
        let next = frac * self.max_scroll;
        let changed = (next - self.scroll_y).abs() > 0.2;
        self.scroll_y = next;
        self.target_scroll_y = next;
        changed
    }

    fn finish_slider_drag(&mut self) -> bool {
        let Some(drag) = self.dragging_slider.take() else {
            return false;
        };
        self.sliders.sync_targets_from_cfg(&self.cfg);
        if drag.dirty {
            self.save_and_apply("Saved & applied");
        }
        self.request_anim();
        true
    }

    fn set_toast(&mut self, msg: impl Into<String>, is_error: bool) {
        self.toast_text = Some((msg.into(), is_error));
        self.toast_until = Some(Instant::now() + Duration::from_secs(3));
    }

    fn rebuild_tray_rows(&mut self) {
        self.tray_rows = build_tray_rows(&self.cfg, &self.runtime_tray);
    }

    fn clear_tray_icon_cache(&mut self) {
        self.pin_icon_cache.retain(|k, _| !k.starts_with("tray|"));
    }

    fn refresh_menubar_data(&mut self) {
        self.runtime_tray = systray::load_runtime_tray_snapshot();
        self.discovered_plugins = plugins::discover_plugin_manifests();
        self.rebuild_tray_rows();
    }

    fn schedule_tray_refresh_reload(&self) {
        unsafe {
            let _ = SetTimer(self.win.hwnd, TIMER_TRAY_REFRESH, 700, None);
        }
    }

    fn ensure_tray_rule_key(
        &mut self,
        app_id: &str,
        label: &str,
        default_vis: TrayVisibility,
    ) -> String {
        let key = app_id.to_ascii_lowercase();
        let existing_key = if self.cfg.menu_bar.tray_rules.contains_key(&key) {
            None
        } else {
            self.cfg
                .menu_bar
                .tray_rules
                .keys()
                .find(|k| k.eq_ignore_ascii_case(app_id))
                .cloned()
        };
        if let Some(old_key) = existing_key {
            if let Some(rule) = self.cfg.menu_bar.tray_rules.remove(&old_key) {
                self.cfg.menu_bar.tray_rules.insert(key.clone(), rule);
            }
        }
        let rule = self.cfg.menu_bar.tray_rules.entry(key.clone()).or_insert_with(|| {
            let mut r = config::TrayAppRule::default();
            r.visibility = default_vis;
            r.label = Some(label.to_string());
            r
        });
        if rule.label.as_deref().is_none_or(|s| s.trim().is_empty()) && !label.trim().is_empty() {
            rule.label = Some(label.to_string());
        }
        key
    }

    fn normalize_pinned_tray_order(&mut self) {
        let ordered: Vec<String> = self
            .tray_rows
            .iter()
            .filter(|r| r.visibility == TrayVisibility::MenuBar)
            .map(|r| r.app_id.to_ascii_lowercase())
            .collect();
        self.cfg.menu_bar.pinned_tray_order = ordered;
    }

    fn save_and_apply(&mut self, msg: &str) {
        match config::save(&self.cfg) {
            Ok(()) => {
                notify_shell_reload();
                if self.shell_running {
                    self.set_toast(msg, false);
                } else {
                    self.set_toast("Saved", false);
                }
            }
            Err(e) => {
                log::warn!("Launcher failed to save config: {e}");
                self.set_toast(format!("Save failed: {e}"), true);
            }
        }
    }

    fn apply_slider_t(&mut self, kind: SliderKind, t: f32) -> bool {
        let t = t.clamp(0.0, 1.0);
        match kind {
            SliderKind::DockIconSize => {
                let next = quantize_icon_size(t);
                if self.cfg.dock.icon_size != next {
                    self.cfg.dock.icon_size = next;
                    return true;
                }
            }
            SliderKind::DockMagnify => {
                let next = quantize_magnify(t);
                if (self.cfg.dock.magnify - next).abs() > 0.005 {
                    self.cfg.dock.magnify = next;
                    return true;
                }
            }
            SliderKind::MenuBarHeight => {
                let next = quantize_menubar_height(t);
                if self.cfg.menu_bar.height != next {
                    self.cfg.menu_bar.height = next;
                    return true;
                }
            }
            SliderKind::NotchWidth => {
                let next = quantize_notch_width(t);
                if self.cfg.notch.width != next {
                    self.cfg.notch.width = next;
                    return true;
                }
            }
            SliderKind::NotchHeight => {
                let next = quantize_notch_height(t);
                if self.cfg.notch.height != next {
                    self.cfg.notch.height = next;
                    return true;
                }
            }
        }
        false
    }

    fn handle_action(&mut self, action: Action, mouse_x: f32) {
        match action {
            Action::CloseWin => unsafe {
                let _ = DestroyWindow(self.win.hwnd);
                return;
            },
            Action::MinWin => {
                self.hovered_id = None;
                self.pressed_id = None;
                self.pressed_action = None;
                self.render();
                unsafe {
                    let _ = ShowWindow(self.win.hwnd, SW_MINIMIZE);
                }
                return;
            }
            Action::SelectTab(tab) => {
                if self.tab != tab {
                    self.tab = tab;
                    self.scroll_y = 0.0;
                    self.target_scroll_y = 0.0;
                    self.confirm_reset_until = None;
                    if tab == Tab::MenuBar {
                        self.refresh_menubar_data();
                        notify_shell_refresh_systray();
                        self.schedule_tray_refresh_reload();
                    }
                }
            }
            Action::StartShell => match start_shell() {
                Ok(()) => {
                    self.shell_running = true;
                    self.restart_pending_until = None;
                    self.set_toast("Starting Canopy shell…", false);
                }
                Err(e) => self.set_toast(e, true),
            },
            Action::StopShell => {
                stop_shell();
                self.restart_pending_until = None;
                self.set_toast("Stopping Canopy shell…", false);
            }
            Action::RestartShell => {
                if self.shell_running {
                    stop_shell();
                    self.restart_pending_until = Some(Instant::now() + Duration::from_secs(4));
                    self.set_toast("Restarting shell…", false);
                } else {
                    self.handle_action(Action::StartShell, mouse_x);
                    return;
                }
            }
            Action::ToggleStartup => {
                let target = !self.run_on_startup;
                match startup::set_enabled(target) {
                    Ok(()) => {
                        self.run_on_startup = startup::is_enabled();
                        if self.run_on_startup {
                            self.set_toast("Run on startup enabled", false);
                        } else {
                            self.set_toast("Run on startup disabled", false);
                        }
                        self.request_anim();
                    }
                    Err(e) => self.set_toast(e, true),
                }
            }
            Action::ToggleHideTaskbar => {
                self.cfg.hide_taskbar = !self.cfg.hide_taskbar;
                self.save_and_apply("Saved & applied");
                self.request_anim();
            }
            Action::ToggleDockAutoHide => {
                self.cfg.dock.auto_hide = !self.cfg.dock.auto_hide;
                self.save_and_apply("Dock auto-hide updated");
                self.request_anim();
            }
            Action::SetTheme(choice) => {
                self.cfg.theme = choice.as_str().to_string();
                theme::apply_win32_menu_theme(&self.cfg.theme);
                self.save_and_apply("Theme updated");
                crate::about::on_theme_changed(&self.cfg);
            }
            Action::SetSlider(kind, x0, x1) => {
                let w = (x1 - x0).max(1.0);
                let raw_t = ((mouse_x - x0) / w).clamp(0.0, 1.0);
                let dirty = self.apply_slider_t(kind, raw_t);
                self.sliders.set_target(kind, raw_t);
                self.dragging_slider = Some(SliderDrag {
                    kind,
                    x0,
                    x1,
                    raw_t,
                    dirty,
                });
                self.request_anim();
            }
            Action::DragScrollbar => {}
            Action::AddPinnedApp => {
                if let Some(raw_path) = pick_app_file(self.win.hwnd) {
                    let path = windows_apps_aumid_for_path(&raw_path).unwrap_or(raw_path);
                    let already = self
                        .cfg
                        .dock
                        .pinned
                        .iter()
                        .any(|p| p.eq_ignore_ascii_case(&path));
                    if already {
                        self.set_toast("App already pinned", false);
                    } else {
                        self.cfg.dock.pinned.push(path);
                        self.save_and_apply("Pinned app added");
                    }
                }
            }
            Action::ResetDefaultPins => {
                self.cfg.dock.pinned = DockConfig::default().pinned;
                self.save_and_apply("Default pins restored");
            }
            Action::MovePinUp(idx) => {
                if idx > 0 && idx < self.cfg.dock.pinned.len() {
                    self.cfg.dock.pinned.swap(idx, idx - 1);
                    self.save_and_apply("Dock order updated");
                }
            }
            Action::MovePinDown(idx) => {
                if idx + 1 < self.cfg.dock.pinned.len() {
                    self.cfg.dock.pinned.swap(idx, idx + 1);
                    self.save_and_apply("Dock order updated");
                }
            }
            Action::RemovePin(idx) => {
                if idx < self.cfg.dock.pinned.len() {
                    let removed = self.cfg.dock.pinned.remove(idx);
                    if !self
                        .cfg
                        .dock
                        .pinned
                        .iter()
                        .any(|p| p.eq_ignore_ascii_case(&removed))
                    {
                        self.cfg.dock.clear_custom_icon(&removed);
                    }
                    self.save_and_apply("App unpinned");
                }
            }
            Action::SetPinIcon(idx) => {
                if let Some(entry) = self.cfg.dock.pinned.get(idx).cloned() {
                    if let Some(img_path) = pick_icon_file(self.win.hwnd) {
                        self.cfg.dock.set_custom_icon(&entry, img_path);
                        clear_cache();
                        self.pin_icon_cache.clear();
                        self.save_and_apply("Custom icon updated");
                    }
                }
            }
            Action::ResetPinIcon(idx) => {
                if let Some(entry) = self.cfg.dock.pinned.get(idx).cloned() {
                    if self.cfg.dock.clear_custom_icon(&entry) {
                        clear_cache();
                        self.pin_icon_cache.clear();
                        self.save_and_apply("Default icon restored");
                    }
                }
            }
            Action::ToggleMenuBarEnabled => {
                self.cfg.menu_bar.enabled = !self.cfg.menu_bar.enabled;
                self.save_and_apply("Menu bar updated");
                self.request_anim();
            }
            Action::ToggleMenuBarTransparent => {
                self.cfg.menu_bar.transparent = !self.cfg.menu_bar.transparent;
                self.save_and_apply("Menu bar updated");
                self.request_anim();
            }
            Action::SetClockFormat(idx) => {
                if let Some((fmt, _)) = CLOCK_PRESETS.get(idx) {
                    self.cfg.menu_bar.clock_format = (*fmt).to_string();
                    self.save_and_apply("Clock format updated");
                }
            }
            Action::ToggleWifi => {
                self.cfg.menu_bar.show_wifi = !self.cfg.menu_bar.show_wifi;
                self.save_and_apply("Saved & applied");
                self.request_anim();
            }
            Action::ToggleBattery => {
                self.cfg.menu_bar.show_battery = !self.cfg.menu_bar.show_battery;
                self.save_and_apply("Saved & applied");
                self.request_anim();
            }
            Action::ToggleVolume => {
                self.cfg.menu_bar.show_volume = !self.cfg.menu_bar.show_volume;
                self.save_and_apply("Saved & applied");
                self.request_anim();
            }
            Action::ToggleBluetooth => {
                self.cfg.menu_bar.show_bluetooth = !self.cfg.menu_bar.show_bluetooth;
                self.save_and_apply("Saved & applied");
                self.request_anim();
            }
            Action::RefreshTrayApps => {
                notify_shell_refresh_systray();
                self.runtime_tray = systray::load_runtime_tray_snapshot();
                clear_cache();
                self.clear_tray_icon_cache();
                self.rebuild_tray_rows();
                self.schedule_tray_refresh_reload();
                self.set_toast("Tray apps refreshed", false);
            }
            Action::SetTrayVisibility(idx, vis) => {
                if let Some(row) = self.tray_rows.get(idx).cloned() {
                    if row.visibility != vis {
                        self.cfg.menu_bar.set_tray_visibility(
                            &row.app_id,
                            vis,
                            Some(row.display_name),
                        );
                        self.clear_tray_icon_cache();
                        self.rebuild_tray_rows();
                        self.save_and_apply("Tray app updated");
                    }
                }
            }
            Action::ToggleTrayIconStyle(idx) => {
                if let Some(row) = self.tray_rows.get(idx).cloned() {
                    let key = self.ensure_tray_rule_key(
                        &row.app_id,
                        &row.display_name,
                        row.visibility,
                    );
                    let mut next_mono = true;
                    if let Some(rule) = self.cfg.menu_bar.tray_rules.get_mut(&key) {
                        next_mono = if rule.custom_icon.is_some() {
                            !rule.custom_icon_template
                        } else {
                            rule.icon_style != TrayIconStyle::AutoMono
                        };
                        rule.icon_style = if next_mono {
                            TrayIconStyle::AutoMono
                        } else {
                            TrayIconStyle::Original
                        };
                        if rule.custom_icon.is_some() {
                            rule.custom_icon_template = next_mono;
                        }
                    }
                    self.clear_tray_icon_cache();
                    self.rebuild_tray_rows();
                    self.save_and_apply(if next_mono {
                        "Auto Mono enabled"
                    } else {
                        "Original color enabled"
                    });
                }
            }
            Action::SetTrayCustomIcon(idx) => {
                if let Some(row) = self.tray_rows.get(idx).cloned() {
                    if let Some(img_path) = pick_icon_file(self.win.hwnd) {
                        let key = self.ensure_tray_rule_key(
                            &row.app_id,
                            &row.display_name,
                            row.visibility,
                        );
                        if let Some(rule) = self.cfg.menu_bar.tray_rules.get_mut(&key) {
                            rule.custom_icon = Some(img_path);
                        }
                        clear_cache();
                        self.clear_tray_icon_cache();
                        self.rebuild_tray_rows();
                        self.save_and_apply("Custom tray icon updated");
                    }
                }
            }
            Action::ResetTrayCustomIcon(idx) => {
                if let Some(row) = self.tray_rows.get(idx).cloned() {
                    let key = self.ensure_tray_rule_key(
                        &row.app_id,
                        &row.display_name,
                        row.visibility,
                    );
                    if let Some(rule) = self.cfg.menu_bar.tray_rules.get_mut(&key) {
                        rule.custom_icon = None;
                    }
                    clear_cache();
                    self.clear_tray_icon_cache();
                    self.rebuild_tray_rows();
                    self.save_and_apply("Default tray icon restored");
                }
            }
            Action::MoveTrayUp(idx) => {
                if let Some(row) = self.tray_rows.get(idx).cloned() {
                    if row.visibility == TrayVisibility::MenuBar {
                        self.normalize_pinned_tray_order();
                        if let Some(pos) = self
                            .cfg
                            .menu_bar
                            .pinned_tray_order
                            .iter()
                            .position(|p| p.eq_ignore_ascii_case(&row.app_id))
                        {
                            if pos > 0 {
                                self.cfg.menu_bar.pinned_tray_order.swap(pos, pos - 1);
                                self.rebuild_tray_rows();
                                self.save_and_apply("Menu bar order updated");
                            }
                        }
                    }
                }
            }
            Action::MoveTrayDown(idx) => {
                if let Some(row) = self.tray_rows.get(idx).cloned() {
                    if row.visibility == TrayVisibility::MenuBar {
                        self.normalize_pinned_tray_order();
                        if let Some(pos) = self
                            .cfg
                            .menu_bar
                            .pinned_tray_order
                            .iter()
                            .position(|p| p.eq_ignore_ascii_case(&row.app_id))
                        {
                            if pos + 1 < self.cfg.menu_bar.pinned_tray_order.len() {
                                self.cfg.menu_bar.pinned_tray_order.swap(pos, pos + 1);
                                self.rebuild_tray_rows();
                                self.save_and_apply("Menu bar order updated");
                            }
                        }
                    }
                }
            }
            Action::RemoveTrayRule(idx) => {
                if let Some(row) = self.tray_rows.get(idx).cloned() {
                    self.cfg
                        .menu_bar
                        .tray_rules
                        .retain(|k, _| !k.eq_ignore_ascii_case(&row.app_id));
                    self.cfg
                        .menu_bar
                        .pinned_tray_order
                        .retain(|p| !p.eq_ignore_ascii_case(&row.app_id));
                    self.clear_tray_icon_cache();
                    self.rebuild_tray_rows();
                    self.save_and_apply("Saved rule removed");
                }
            }
            Action::OpenPluginsFolder => {
                let dir = plugins::plugins_dir();
                let _ = std::fs::create_dir_all(&dir);
                crate::launcher::open(dir);
            }
            Action::ReloadPlugins => {
                self.discovered_plugins = plugins::discover_plugin_manifests();
                notify_shell_reload();
                let n = self.discovered_plugins.len();
                let msg = if n == 1 {
                    "Reloaded 1 plugin".to_string()
                } else {
                    format!("Reloaded {n} plugins")
                };
                self.set_toast(msg, false);
            }
            Action::TogglePluginsEnabled => {
                self.cfg.menu_bar.plugins_enabled = !self.cfg.menu_bar.plugins_enabled;
                self.save_and_apply("Plugin setting updated");
                self.request_anim();
            }
            Action::TogglePluginEnabled(idx) => {
                if let Some(plugin) = self.discovered_plugins.get(idx) {
                    let id = plugin.manifest.id.clone();
                    let was_disabled = self
                        .cfg
                        .menu_bar
                        .disabled_plugins
                        .iter()
                        .any(|p| p.eq_ignore_ascii_case(&id));
                    if was_disabled {
                        self.cfg
                            .menu_bar
                            .disabled_plugins
                            .retain(|p| !p.eq_ignore_ascii_case(&id));
                        self.save_and_apply("Plugin enabled");
                    } else {
                        self.cfg.menu_bar.disabled_plugins.push(id);
                        self.save_and_apply("Plugin disabled");
                    }
                }
            }
            Action::ToggleNotchEnabled => {
                self.cfg.notch.enabled = !self.cfg.notch.enabled;
                self.save_and_apply("Notch updated");
                self.request_anim();
            }
            Action::SetNotchIdleStyle(style) => {
                if self.cfg.notch.idle_style != style {
                    self.cfg.notch.idle_style = style;
                    self.save_and_apply("Notch style updated");
                }
            }
            Action::ToggleNotchExpandOnHover => {
                self.cfg.notch.expand_on_hover = !self.cfg.notch.expand_on_hover;
                self.save_and_apply("Notch updated");
                self.request_anim();
            }
            Action::ToggleNotchShowMedia => {
                self.cfg.notch.show_media = !self.cfg.notch.show_media;
                self.save_and_apply("Notch updated");
                self.request_anim();
            }
            Action::ToggleNotchShowHud => {
                self.cfg.notch.show_hud = !self.cfg.notch.show_hud;
                self.save_and_apply("Notch updated");
                self.request_anim();
            }
            Action::ToggleNotchAlbumAccent => {
                self.cfg.notch.album_accent = !self.cfg.notch.album_accent;
                self.save_and_apply("Notch updated");
                self.request_anim();
            }
            Action::ToggleNotchShowLyrics => {
                self.cfg.notch.show_lyrics = !self.cfg.notch.show_lyrics;
                self.save_and_apply("Notch updated");
                self.request_anim();
            }
            Action::ToggleNotchIncludeOtherPlayers => {
                self.cfg.notch.include_other_players = !self.cfg.notch.include_other_players;
                self.save_and_apply("Notch updated");
                self.request_anim();
            }
            Action::SetSpotlightHotkey(idx) => {
                let choices = ["Alt+Space", "Win+Space", "Ctrl+Space"];
                if let Some(hk) = choices.get(idx) {
                    self.cfg.spotlight.hotkey = (*hk).to_string();
                    self.save_and_apply("Spotlight hotkey updated");
                }
            }
            Action::SetWinKey(to_spotlight) => {
                self.cfg.win_key = if to_spotlight {
                    "spotlight".to_string()
                } else {
                    "start".to_string()
                };
                self.save_and_apply("Windows key updated");
            }
            Action::ToggleSwitcher => {
                self.cfg.switcher.enabled = !self.cfg.switcher.enabled;
                self.save_and_apply("Switcher updated");
                self.request_anim();
            }
            Action::RestoreTaskbar => {
                let restored = taskbar::restore_from_runtime_file();
                if restored {
                    self.set_toast("Windows taskbar restored", false);
                } else {
                    self.set_toast("Taskbar restore checked", false);
                }
            }
            Action::OpenConfigFile => {
                if !config::config_path().exists() {
                    let _ = config::save(&self.cfg);
                }
                crate::launcher::open(config::config_path());
            }
            Action::OpenDataFolder => {
                let dir = config::app_data_dir();
                let _ = std::fs::create_dir_all(&dir);
                crate::launcher::open(dir);
            }
            Action::OpenLogFile => {
                let log_path = config::app_data_dir().join("canopy.log");
                if log_path.exists() {
                    crate::launcher::open(log_path);
                } else {
                    self.set_toast("No log file yet", false);
                }
            }
            Action::ResetDefaults => {
                let armed = self
                    .confirm_reset_until
                    .map(|t| Instant::now() < t)
                    .unwrap_or(false);
                if !armed {
                    self.confirm_reset_until = Some(Instant::now() + Duration::from_secs(4));
                    self.set_toast("Click again to confirm reset", false);
                } else {
                    self.confirm_reset_until = None;
                    self.cfg = Config::default();
                    self.scroll_y = 0.0;
                    self.target_scroll_y = 0.0;
                    clear_cache();
                    self.pin_icon_cache.clear();
                    self.rebuild_tray_rows();
                    self.sliders.sync_targets_from_cfg(&self.cfg);
                    self.save_and_apply("Reset to defaults");
                    self.request_anim();
                }
            }
            Action::CheckForUpdates => {
                self.manual_update_dialog = true;
                updater::check_now(true, false, true, Some(self.win.hwnd.0 as isize));
                self.update_status = updater::current_status();
            }
            Action::InstallUpdate => {
                updater::start_install(true, Some(self.win.hwnd.0 as isize));
                self.update_status = updater::current_status();
            }
            Action::OpenReleasePage => {
                let url = match &self.update_status {
                    UpdateStatus::Available(rel) => rel.html_url.as_str(),
                    _ => updater::RELEASES_PAGE_URL,
                };
                crate::launcher::open(url);
            }
            Action::ToggleAutoCheckUpdates => {
                self.cfg.updates.auto_check = !self.cfg.updates.auto_check;
                self.save_and_apply("Update settings saved");
                self.request_anim();
            }
            Action::ToggleAutoInstallUpdates => {
                self.cfg.updates.auto_install = !self.cfg.updates.auto_install;
                self.save_and_apply("Update settings saved");
                self.request_anim();
            }
            Action::JumpToUpdates => {
                self.tab = Tab::System;
                self.scroll_y = 0.0;
                self.target_scroll_y = 0.0;
                self.confirm_reset_until = None;
            }
            Action::ShowAboutCanopy => {
                crate::about::show_canopy(&self.cfg, true);
            }
        }
        self.render();
    }

    fn on_timer(&mut self) -> Option<UpdateStatus> {
        let mut dirty = false;
        let now = Instant::now();

        let running = is_shell_running();
        if running != self.shell_running {
            self.shell_running = running;
            dirty = true;
        }

        if let Some(deadline) = self.restart_pending_until {
            if !running {
                self.restart_pending_until = None;
                match start_shell() {
                    Ok(()) => {
                        self.shell_running = true;
                        self.set_toast("Shell restarted", false);
                    }
                    Err(e) => self.set_toast(e, true),
                }
                dirty = true;
            } else if now >= deadline {
                self.restart_pending_until = None;
                self.set_toast("Restart timed out", true);
                dirty = true;
            }
        }

        if let Some(until) = self.toast_until {
            if now >= until {
                self.toast_until = None;
                self.toast_text = None;
                dirty = true;
            }
        }

        if let Some(until) = self.confirm_reset_until {
            if now >= until {
                self.confirm_reset_until = None;
                dirty = true;
            }
        }

        if self.dragging_slider.is_none() {
            if let Some(new_cfg) = config::poll_reload() {
                self.cfg = new_cfg;
                self.clear_tray_icon_cache();
                self.rebuild_tray_rows();
                self.sliders.sync_targets_from_cfg(&self.cfg);
                self.request_anim();
                dirty = true;
            }
        }

        let startup_now = startup::is_enabled();
        if startup_now != self.run_on_startup {
            self.run_on_startup = startup_now;
            self.request_anim();
            dirty = true;
        }

        let st_now = updater::current_status();
        if st_now != self.update_status {
            self.update_status = st_now;
            dirty = true;
        }

        let mut dialog_status = None;
        if self.manual_update_dialog
            && !matches!(
                self.update_status,
                UpdateStatus::Idle | UpdateStatus::Checking
            )
        {
            self.manual_update_dialog = false;
            dialog_status = Some(self.update_status.clone());
        }

        if updater::should_exit_after_update() {
            unsafe {
                let _ = DestroyWindow(self.win.hwnd);
            }
            return None;
        }

        if dirty {
            self.render();
        }
        dialog_status
    }
}

fn pick_app_file(parent: HWND) -> Option<String> {
    pick_file_with_filters(
        parent,
        w!("Pin Application to Canopy Dock"),
        &[
            COMDLG_FILTERSPEC {
                pszName: w!("Applications & Shortcuts (*.exe;*.lnk)"),
                pszSpec: w!("*.exe;*.lnk"),
            },
            COMDLG_FILTERSPEC {
                pszName: w!("All Files (*.*)"),
                pszSpec: w!("*.*"),
            },
        ],
    )
}

fn pick_icon_file(parent: HWND) -> Option<String> {
    pick_file_with_filters(
        parent,
        w!("Choose Custom App Icon"),
        &[
            COMDLG_FILTERSPEC {
                pszName: w!("Images & Icons (*.png;*.ico;*.jpg;*.jpeg;*.webp;*.bmp)"),
                pszSpec: w!("*.png;*.ico;*.jpg;*.jpeg;*.webp;*.bmp"),
            },
            COMDLG_FILTERSPEC {
                pszName: w!("All Files (*.*)"),
                pszSpec: w!("*.*"),
            },
        ],
    )
}

fn pick_file_with_filters(
    parent: HWND,
    title: PCWSTR,
    filters: &[COMDLG_FILTERSPEC],
) -> Option<String> {
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL).ok()?;
        let _ = dialog.SetFileTypes(filters);
        let _ = dialog.SetTitle(title);
        if dialog.Show(parent).is_err() {
            return None;
        }
        let item = dialog.GetResult().ok()?;
        let pwstr = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = pwstr.to_string().ok();
        CoTaskMemFree(Some(pwstr.0 as *const core::ffi::c_void));
        s.map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
    }
}

// ---------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------

impl LauncherState {
    fn push_hit(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, action: Action) -> BtnInteraction {
        let id = self.hits.len() as u32 + 1;
        let hovered = self.hovered_id == Some(id);
        let pressed = self.pressed_id == Some(id) && hovered;
        self.hits.push(HitRect {
            x0,
            y0,
            x1,
            y1,
            action,
            id,
        });
        BtnInteraction { hovered, pressed }
    }

    fn render(&mut self) {
        self.needs_render = false;
        let w = self.win_w.max(1) as u32;
        let h = self.win_h.max(1) as u32;
        let Some(mut pm) = self
            .frame_pm
            .take()
            .filter(|p| p.width() == w && p.height() == h)
            .or_else(|| Pixmap::new(w, h))
        else {
            return;
        };
        pm.fill(Color::TRANSPARENT);

        self.hits.clear();
        self.scrollbar_geom = None;
        let s = self.scale;
        let pad = self.pad_px;
        let cw = self.card_w_dip * s;
        let ch = self.card_h_dip * s;
        let c = LauncherColors::from_palette(theme::current_palette(&self.cfg.theme));
        let outer_r = 8.0 * s;

        // Main container background flush to HWND bounds (DWM provides native corners & shadow)
        if let Some(bg) = rounded_rect(pad, pad, cw, ch, outer_r) {
            fill_path(&mut pm, &bg, c.content_bg);
        }

        let side_w = SIDEBAR_W_DIP * s;
        self.draw_sidebar(&mut pm, pad, pad, side_w, ch, outer_r, &c);

        // Vertical divider between sidebar and content
        if let Some(div) = rounded_rect(pad + side_w, pad, 1.0 * s, ch, 0.0) {
            fill_path(&mut pm, &div, c.divider);
        }

        // Right pane: header + scrollable content
        let rx = pad + side_w + 1.0 * s;
        let rw = cw - side_w - 1.0 * s;
        let hdr_h = HEADER_H_DIP * s;

        self.draw_header(&mut pm, rx, pad, rw, hdr_h, &c);
        if let Some(hdiv) = rounded_rect(rx, pad + hdr_h, rw, 1.0 * s, 0.0) {
            fill_path(&mut pm, &hdiv, c.divider);
        }

        let view_y = pad + hdr_h + 1.0 * s;
        let view_h = ch - hdr_h - 1.0 * s;

        let vw_u = rw.ceil().max(1.0) as u32;
        let vh_u = view_h.ceil().max(1.0) as u32;
        if let Some(mut content_pm) = self
            .content_pm
            .take()
            .filter(|p| p.width() == vw_u && p.height() == vh_u)
            .or_else(|| Pixmap::new(vw_u, vh_u))
        {
            content_pm.fill(Color::TRANSPARENT);
            let mut pin_icon_cache = std::mem::take(&mut self.pin_icon_cache);
            let mut inner_hits = Vec::new();
            let mut total_h = self.draw_tab_content(
                &mut content_pm,
                rw,
                view_h,
                &c,
                &mut inner_hits,
                &mut pin_icon_cache,
            );
            self.max_scroll = (total_h - view_h).max(0.0);
            self.target_scroll_y = self.target_scroll_y.clamp(0.0, self.max_scroll);
            if self.scroll_y > self.max_scroll || self.scroll_y < 0.0 {
                self.scroll_y = self.scroll_y.clamp(0.0, self.max_scroll);
                content_pm.fill(Color::TRANSPARENT);
                inner_hits.clear();
                total_h = self.draw_tab_content(
                    &mut content_pm,
                    rw,
                    view_h,
                    &c,
                    &mut inner_hits,
                    &mut pin_icon_cache,
                );
                self.max_scroll = (total_h - view_h).max(0.0);
                self.target_scroll_y = self.target_scroll_y.clamp(0.0, self.max_scroll);
            }
            self.pin_icon_cache = pin_icon_cache;

            // Smooth top/bottom scroll fades so overflowing cards never clip harshly
            if self.scroll_y > 1.0 {
                let fade_h = (16.0 * s).round() as i32;
                paint_vertical_fade(&mut content_pm, c.content_bg, 0, fade_h, true);
            }
            if self.scroll_y + 1.0 < self.max_scroll {
                let fade_h = (22.0 * s).round() as i32;
                let y0 = (content_pm.height() as i32 - fade_h).max(0);
                paint_vertical_fade(&mut content_pm, c.content_bg, y0, fade_h, false);
            }

            let mut sb_pending: Option<(f32, f32, f32, f32, f32, f32)> = None;
            if self.max_scroll > 1.0 {
                let track_y0_local = 8.0 * s;
                let track_h = view_h - 16.0 * s;
                let thumb_h = ((view_h / total_h) * track_h).clamp(24.0 * s, track_h);
                let frac = (self.scroll_y / self.max_scroll).clamp(0.0, 1.0);
                let thumb_y_local = track_y0_local + frac * (track_h - thumb_h);
                sb_pending = Some((
                    rx + rw - 14.0 * s,
                    rx + rw - 2.0 * s,
                    view_y + track_y0_local,
                    track_h,
                    thumb_y_local,
                    thumb_h,
                ));
            }

            for hr in inner_hits {
                if let Some(mapped) = offset_hit_rect(hr, rx, view_y, view_h) {
                    self.hits.push(mapped);
                }
            }
            if let Some((sx0, sx1, track_y0_cli, track_h, thumb_y_local, thumb_h)) = sb_pending {
                let st_sb = self.push_hit(
                    sx0,
                    track_y0_cli,
                    sx1,
                    track_y0_cli + track_h,
                    Action::DragScrollbar,
                );
                let sb_hovered = st_sb.hovered || st_sb.pressed || self.dragging_scrollbar.is_some();
                self.scrollbar_geom = Some((
                    track_y0_cli,
                    track_h,
                    view_y + thumb_y_local,
                    thumb_h,
                ));
                let bar_w = if sb_hovered { 5.0 * s } else { 3.0 * s };
                let bar_x = rw - 5.0 * s - bar_w;
                let sb_col = if sb_hovered {
                    if c.is_dark {
                        Color::from_rgba8(255, 255, 255, 118)
                    } else {
                        Color::from_rgba8(0, 0, 0, 108)
                    }
                } else if c.is_dark {
                    Color::from_rgba8(255, 255, 255, 58)
                } else {
                    Color::from_rgba8(0, 0, 0, 52)
                };
                if let Some(sb) = rounded_rect(bar_x, thumb_y_local, bar_w, thumb_h, bar_w * 0.5) {
                    fill_path(&mut content_pm, &sb, sb_col);
                }
            }

            pm.draw_pixmap(
                rx.round() as i32,
                view_y.round() as i32,
                content_pm.as_ref(),
                &PixmapPaint {
                    blend_mode: BlendMode::SourceAtop,
                    ..PixmapPaint::default()
                },
                Transform::identity(),
                None,
            );
            self.content_pm = Some(content_pm);
        }

        // Single crisp 1px inset rim stroke inside window bounds
        let rim_inset = 0.5 * s;
        if let Some(rim) = rounded_rect(
            pad + rim_inset,
            pad + rim_inset,
            cw - rim_inset * 2.0,
            ch - rim_inset * 2.0,
            (outer_r - rim_inset).max(0.0),
        ) {
            stroke_path(&mut pm, &rim, c.rim, 1.0 * s);
        }

        self.win.present(self.win_x, self.win_y, &pm);
        self.frame_pm = Some(pm);
    }

    fn draw_sidebar(
        &mut self,
        pm: &mut Pixmap,
        x0: f32,
        y0: f32,
        w: f32,
        h: f32,
        r: f32,
        c: &LauncherColors,
    ) {
        let s = self.scale;
        if let Some(sb) = left_rounded_rect(x0, y0, w, h, r) {
            fill_path(pm, &sb, c.sidebar_bg);
        }

        // Traffic lights (top-left) — clean plain circles with subtle hover/press tint
        let tl_y = y0 + 20.0 * s;
        let close_cx = x0 + 20.0 * s;
        let min_cx = x0 + 40.0 * s;
        let tl_r = 6.0 * s;

        let close_st = self.push_hit(
            close_cx - 8.0 * s,
            tl_y - 8.0 * s,
            close_cx + 8.0 * s,
            tl_y + 8.0 * s,
            Action::CloseWin,
        );
        let min_st = self.push_hit(
            min_cx - 8.0 * s,
            tl_y - 8.0 * s,
            min_cx + 8.0 * s,
            tl_y + 8.0 * s,
            Action::MinWin,
        );

        let close_fill = if close_st.pressed {
            Color::from_rgba8(224, 72, 66, 255)
        } else if close_st.hovered {
            Color::from_rgba8(255, 114, 106, 255)
        } else {
            Color::from_rgba8(255, 95, 87, 255)
        };
        if let Some(p) = circle(close_cx, tl_y, tl_r) {
            fill_path(pm, &p, close_fill);
            stroke_path(pm, &p, Color::from_rgba8(0, 0, 0, 46), 0.7 * s);
        }

        let min_fill = if min_st.pressed {
            Color::from_rgba8(222, 162, 34, 255)
        } else if min_st.hovered {
            Color::from_rgba8(255, 203, 82, 255)
        } else {
            Color::from_rgba8(254, 188, 46, 255)
        };
        if let Some(p) = circle(min_cx, tl_y, tl_r) {
            fill_path(pm, &p, min_fill);
            stroke_path(pm, &p, Color::from_rgba8(0, 0, 0, 46), 0.7 * s);
        }

        // Brand header: cached 4x-SSAA Canopy logo + title + version (click opens About Canopy)
        let logo_x = x0 + 18.0 * s;
        let logo_y = y0 + 46.0 * s;
        let logo_sz = 36.0 * s;
        let st_brand = self.push_hit(
            x0 + 12.0 * s,
            logo_y - 4.0 * s,
            x0 + w - 12.0 * s,
            logo_y + logo_sz + 4.0 * s,
            Action::ShowAboutCanopy,
        );
        if st_brand.hovered || st_brand.pressed {
            if let Some(bg) = rounded_rect(
                x0 + 12.0 * s,
                logo_y - 4.0 * s,
                w - 24.0 * s,
                logo_sz + 8.0 * s,
                8.0 * s,
            ) {
                fill_path(
                    pm,
                    &bg,
                    if st_brand.pressed {
                        c.pressed
                    } else {
                        c.hover
                    },
                );
            }
        }
        let logo_px = logo_sz.round().max(16.0) as u32;
        if self.logo_cache.as_ref().map(|(p, _)| *p) != Some(logo_px) {
            self.logo_cache = render_canopy_logo(logo_px, s).map(|p| (logo_px, p));
        }
        if let Some((_, ref logo_pm)) = self.logo_cache {
            pm.draw_pixmap(
                logo_x.round() as i32,
                logo_y.round() as i32,
                logo_pm.as_ref(),
                &PixmapPaint {
                    blend_mode: BlendMode::SourceOver,
                    ..PixmapPaint::default()
                },
                Transform::identity(),
                None,
            );
        }

        draw_text(
            pm,
            "Canopy",
            logo_x + logo_sz + 10.0 * s,
            logo_y + 1.0 * s,
            16.0 * s,
            FontKind::Bold,
            c.text,
        );
        let ver = concat!("v", env!("CARGO_PKG_VERSION"));
        let ver_x = logo_x + logo_sz + 10.0 * s;
        let ver_y = logo_y + 20.5 * s;
        draw_text(
            pm,
            ver,
            ver_x,
            ver_y,
            11.0 * s,
            FontKind::Regular,
            c.text_dim,
        );
        if matches!(
            self.update_status,
            UpdateStatus::Available(_)
                | UpdateStatus::Downloading { .. }
                | UpdateStatus::Verifying { .. }
                | UpdateStatus::Installing { .. }
                | UpdateStatus::Restarting { .. }
        ) {
            let (vw, _) = measure(ver, 11.0 * s, FontKind::Regular);
            let pill_x = ver_x + vw + 7.0 * s;
            let pill_y = ver_y - 1.5 * s;
            let pill_w = 50.0 * s;
            let pill_h = 16.0 * s;
            let st_upd = self.push_hit(
                pill_x,
                pill_y,
                pill_x + pill_w,
                pill_y + pill_h,
                Action::JumpToUpdates,
            );
            draw_pill_button(
                pm,
                pill_x,
                pill_y,
                pill_w,
                pill_h,
                pill_h * 0.5,
                "Update",
                9.5 * s,
                if st_upd.pressed {
                    c.pressed
                } else if st_upd.hovered {
                    c.accent
                } else {
                    c.accent_soft
                },
                if st_upd.hovered { Color::WHITE } else { c.accent },
            );
        }

        // Status & Power Card inside sidebar (concentric: outer r=14 = inner r=6 + padding=8)
        let card_x = x0 + 14.0 * s;
        let card_y = y0 + 96.0 * s;
        let card_w = w - 28.0 * s;
        let card_pad = 8.0 * s;
        let btn_h = 28.0 * s;
        let card_h = 38.0 * s + btn_h + card_pad;
        if let Some(sc) = rounded_rect(card_x, card_y, card_w, card_h, 14.0 * s) {
            fill_path(pm, &sc, c.card_bg);
            stroke_path(pm, &sc, c.card_border, 1.0 * s);
        }

        let dot_col = if self.restart_pending_until.is_some() {
            Color::from_rgba8(255, 159, 10, 255)
        } else if self.shell_running {
            c.green
        } else {
            c.text_dim
        };
        let status_cy = card_y + 18.0 * s;
        if let Some(dot) = circle(card_x + 16.0 * s, status_cy, 4.0 * s) {
            fill_path(pm, &dot, dot_col);
        }
        let status_label = if self.restart_pending_until.is_some() {
            "Restarting…"
        } else if self.shell_running {
            "Shell Running"
        } else {
            "Shell Stopped"
        };
        draw_text_vcentered(
            pm,
            status_label,
            card_x + 26.0 * s,
            status_cy,
            12.0 * s,
            FontKind::Medium,
            c.text,
        );

        let btn_y = card_y + 36.0 * s;
        let inner_r = 6.0 * s;
        if self.shell_running {
            let gap = 6.0 * s;
            let bw = (card_w - card_pad * 2.0 - gap) * 0.5;
            let bx1 = card_x + card_pad;
            let bx2 = bx1 + bw + gap;
            let st_stop = self.push_hit(bx1, btn_y, bx1 + bw, btn_y + btn_h, Action::StopShell);
            let stop_bg = if st_stop.pressed {
                Color::from_rgba8(225, 52, 42, 255)
            } else if st_stop.hovered {
                c.red
            } else {
                c.red_soft
            };
            let stop_fg = if st_stop.hovered || st_stop.pressed {
                Color::WHITE
            } else {
                c.red
            };
            draw_icon_pill_button(
                pm,
                bx1,
                btn_y,
                bw,
                btn_h,
                inner_r,
                "Stop",
                12.0 * s,
                stop_bg,
                stop_fg,
                s,
                ActionIcon::Stop,
            );

            let st_rst =
                self.push_hit(bx2, btn_y, bx2 + bw, btn_y + btn_h, Action::RestartShell);
            let rst_bg = if st_rst.pressed {
                c.pressed
            } else if st_rst.hovered {
                c.pill_hover
            } else {
                c.pill_bg
            };
            draw_icon_pill_button(
                pm,
                bx2,
                btn_y,
                bw,
                btn_h,
                inner_r,
                "Restart",
                12.0 * s,
                rst_bg,
                c.text,
                s,
                ActionIcon::Restart,
            );
        } else {
            let bx = card_x + card_pad;
            let bw = card_w - card_pad * 2.0;
            let st_start = self.push_hit(bx, btn_y, bx + bw, btn_y + btn_h, Action::StartShell);
            let bg = if st_start.pressed {
                Color::from_rgba8(8, 114, 224, 255)
            } else if st_start.hovered {
                c.accent_hover
            } else {
                c.accent
            };
            draw_icon_pill_button(
                pm,
                bx,
                btn_y,
                bw,
                btn_h,
                inner_r,
                "Start Canopy",
                12.0 * s,
                bg,
                Color::WHITE,
                s,
                ActionIcon::Play,
            );
        }

        // Navigation items (4x-SSAA outline inactive / filled active)
        let mut ny = card_y + card_h + 16.0 * s;
        let item_h = 36.0 * s;
        let item_x = x0 + 12.0 * s;
        let item_w = w - 24.0 * s;
        for tab in Tab::ALL {
            let active = self.tab == tab;
            let st = self.push_hit(
                item_x,
                ny,
                item_x + item_w,
                ny + item_h,
                Action::SelectTab(tab),
            );
            if active || st.hovered || st.pressed {
                if let Some(bg) = rounded_rect(item_x, ny, item_w, item_h, 8.0 * s) {
                    let fill_col = if active {
                        c.active_nav
                    } else if st.pressed {
                        c.pressed
                    } else {
                        c.hover
                    };
                    fill_path(pm, &bg, fill_col);
                    if active {
                        stroke_path(pm, &bg, c.active_nav_border, 1.0 * s);
                    }
                }
            }
            let icon_col = if active { c.accent } else { c.text_dim };
            draw_tab_icon(
                pm,
                tab,
                item_x + 11.0 * s,
                ny + 10.0 * s,
                16.0 * s,
                s,
                icon_col,
                active,
            );
            draw_text_vcentered(
                pm,
                tab.title(),
                item_x + 36.0 * s,
                ny + item_h * 0.5,
                13.0 * s,
                if active { FontKind::Bold } else { FontKind::Medium },
                if active { c.text } else { c.text_dim },
            );
            ny += item_h + 4.0 * s;
        }

        // Clickable Startup Status Pill at sidebar footer
        let pill_x = x0 + 14.0 * s;
        let pill_w = w - 28.0 * s;
        let pill_h = 28.0 * s;
        let pill_y = y0 + h - 14.0 * s - pill_h;
        let st_pill = self.push_hit(
            pill_x,
            pill_y,
            pill_x + pill_w,
            pill_y + pill_h,
            Action::ToggleStartup,
        );
        if let Some(pr) = rounded_rect(pill_x, pill_y, pill_w, pill_h, 8.0 * s) {
            let bg = if st_pill.pressed {
                c.pressed
            } else if st_pill.hovered {
                c.pill_hover
            } else {
                c.card_bg
            };
            fill_path(pm, &pr, bg);
            stroke_path(pm, &pr, c.card_border, 1.0 * s);
        }
        let s_dot_cx = pill_x + 14.0 * s;
        let s_dot_cy = pill_y + pill_h * 0.5;
        if let Some(dc) = circle(s_dot_cx, s_dot_cy, 3.5 * s) {
            if self.run_on_startup {
                fill_path(pm, &dc, c.green);
            } else {
                stroke_path(pm, &dc, c.text_dim, 1.3 * s);
            }
        }
        let startup_tag = if self.run_on_startup {
            "Startup: On"
        } else {
            "Startup: Off"
        };
        draw_text_vcentered(
            pm,
            startup_tag,
            pill_x + 24.0 * s,
            s_dot_cy,
            11.5 * s,
            FontKind::Medium,
            if self.run_on_startup { c.text } else { c.text_dim },
        );
    }

    fn draw_header(
        &self,
        pm: &mut Pixmap,
        x0: f32,
        y0: f32,
        w: f32,
        _h: f32,
        c: &LauncherColors,
    ) {
        let s = self.scale;
        draw_text(
            pm,
            self.tab.title(),
            x0 + 24.0 * s,
            y0 + 11.0 * s,
            17.0 * s,
            FontKind::Bold,
            c.text,
        );
        draw_text(
            pm,
            self.tab.subtitle(),
            x0 + 24.0 * s,
            y0 + 32.5 * s,
            11.5 * s,
            FontKind::Regular,
            c.text_dim,
        );

        if let Some((ref msg, is_err)) = self.toast_text {
            let font_px = 11.5 * s;
            let (tw, _) = measure(msg, font_px, FontKind::Medium);
            let pw = (tw + 22.0 * s).min(220.0 * s);
            let ph = 24.0 * s;
            let px = x0 + w - 20.0 * s - pw;
            let py = y0 + 16.0 * s;
            let bg = if is_err { c.red_soft } else { c.accent_soft };
            let fg = if is_err { c.red } else { c.accent };
            if let Some(pill) = rounded_rect(px, py, pw, ph, ph * 0.5) {
                fill_path(pm, &pill, bg);
            }
            let fitted = fit_ellipsis(msg, font_px, FontKind::Medium, pw - 16.0 * s);
            let (fw, _) = measure(&fitted, font_px, FontKind::Medium);
            draw_text_vcentered(
                pm,
                &fitted,
                px + (pw - fw) * 0.5,
                py + ph * 0.5,
                font_px,
                FontKind::Medium,
                fg,
            );
        }
    }

    fn draw_tab_content(
        &self,
        pm: &mut Pixmap,
        pane_w: f32,
        _view_h: f32,
        c: &LauncherColors,
        hits: &mut Vec<HitRect>,
        pin_icon_cache: &mut HashMap<String, Pixmap>,
    ) -> f32 {
        let s = self.scale;
        let cx = 24.0 * s;
        let cw = pane_w - 48.0 * s;
        let base_id = self.hits.len() as u32 + 1;
        let mut ctx = ContentCtx {
            pm,
            s,
            c,
            hits,
            hovered_id: self.hovered_id,
            pressed_id: self.pressed_id,
            next_id: base_id,
            scroll_y: self.scroll_y,
            toggle_anim: &self.toggle_anim,
            pin_icon_cache,
        };

        let mut y = 18.0 * s;
        match self.tab {
            Tab::General => {
                y = self.draw_tab_general(&mut ctx, cx, y, cw);
            }
            Tab::Dock => {
                y = self.draw_tab_dock(&mut ctx, cx, y, cw);
            }
            Tab::MenuBar => {
                y = self.draw_tab_menubar(&mut ctx, cx, y, cw);
            }
            Tab::Notch => {
                y = self.draw_tab_notch(&mut ctx, cx, y, cw);
            }
            Tab::Shortcuts => {
                y = self.draw_tab_shortcuts(&mut ctx, cx, y, cw);
            }
            Tab::System => {
                y = self.draw_tab_system(&mut ctx, cx, y, cw);
            }
        }
        y + 18.0 * s
    }

    fn draw_tab_general(&self, ctx: &mut ContentCtx<'_>, x: f32, mut y: f32, w: f32) -> f32 {
        let s = ctx.s;
        if let Some(banner_h) = self.draw_general_update_banner(ctx, x, y, w) {
            y += banner_h + 14.0 * s;
        }
        let card_h = 74.0 * s;
        ctx.draw_card(x, y, w, card_h);
        let sy = y - ctx.scroll_y;
        let title = if self.shell_running {
            "Canopy Desktop Shell is active"
        } else {
            "Canopy Desktop Shell is stopped"
        };
        let sub = if self.shell_running {
            "Dock, Menu Bar, Spotlight, and Switcher are running"
        } else {
            "Click Start Canopy to launch the clear-glass shell"
        };
        draw_text(
            ctx.pm,
            title,
            x + 16.0 * s,
            sy + 16.0 * s,
            13.5 * s,
            FontKind::Bold,
            ctx.c.text,
        );
        draw_text(
            ctx.pm,
            sub,
            x + 16.0 * s,
            sy + 38.0 * s,
            11.5 * s,
            FontKind::Regular,
            ctx.c.text_dim,
        );

        if self.shell_running {
            let bw = 78.0 * s;
            let bh = 30.0 * s;
            let by = sy + 22.0 * s;
            let rx = x + w - 16.0 * s - bw;
            let sx_b = rx - 8.0 * s - bw;
            let st_s = ctx.push_hit(sx_b, by, sx_b + bw, by + bh, Action::StopShell);
            draw_icon_pill_button(
                ctx.pm,
                sx_b,
                by,
                bw,
                bh,
                8.0 * s,
                "Stop",
                12.5 * s,
                if st_s.pressed {
                    Color::from_rgba8(225, 52, 42, 255)
                } else if st_s.hovered {
                    ctx.c.red
                } else {
                    ctx.c.red_soft
                },
                if st_s.hovered || st_s.pressed {
                    Color::WHITE
                } else {
                    ctx.c.red
                },
                s,
                ActionIcon::Stop,
            );
            let st_r = ctx.push_hit(rx, by, rx + bw, by + bh, Action::RestartShell);
            draw_icon_pill_button(
                ctx.pm,
                rx,
                by,
                bw,
                bh,
                8.0 * s,
                "Restart",
                12.5 * s,
                if st_r.pressed {
                    ctx.c.pressed
                } else if st_r.hovered {
                    ctx.c.pill_hover
                } else {
                    ctx.c.pill_bg
                },
                ctx.c.text,
                s,
                ActionIcon::Restart,
            );
        } else {
            let bw = 118.0 * s;
            let bh = 30.0 * s;
            let by = sy + 22.0 * s;
            let bx = x + w - 16.0 * s - bw;
            let st = ctx.push_hit(bx, by, bx + bw, by + bh, Action::StartShell);
            draw_icon_pill_button(
                ctx.pm,
                bx,
                by,
                bw,
                bh,
                8.0 * s,
                "Start Canopy",
                12.5 * s,
                if st.pressed {
                    Color::from_rgba8(8, 114, 224, 255)
                } else if st.hovered {
                    ctx.c.accent_hover
                } else {
                    ctx.c.accent
                },
                Color::WHITE,
                s,
                ActionIcon::Play,
            );
        }
        y += card_h + 16.0 * s;

        ctx.section_label(x, y, "Startup & Windows");
        y += 22.0 * s;
        let row_h = 56.0 * s;
        ctx.draw_card(x, y, w, row_h * 2.0);
        ctx.draw_toggle_row(
            x,
            y,
            w,
            row_h,
            "Run on Windows Startup",
            "Start the Canopy desktop shell silently when you sign in",
            self.run_on_startup,
            ToggleKey::Startup,
            Action::ToggleStartup,
        );
        ctx.draw_divider(x + 16.0 * s, y + row_h, w - 32.0 * s);
        ctx.draw_toggle_row(
            x,
            y + row_h,
            w,
            row_h,
            "Hide Windows Taskbar",
            "Automatically hide the native taskbar while Canopy is running",
            self.cfg.hide_taskbar,
            ToggleKey::HideTaskbar,
            Action::ToggleHideTaskbar,
        );
        y += row_h * 2.0 + 16.0 * s;

        ctx.section_label(x, y, "Appearance");
        y += 22.0 * s;
        let app_h = 60.0 * s;
        ctx.draw_card(x, y, w, app_h);
        let theme_idx = match self.cfg.theme.to_ascii_lowercase().as_str() {
            "dark" => 1,
            "light" => 2,
            _ => 0,
        };
        ctx.draw_segmented_row(
            x,
            y,
            w,
            app_h,
            "Theme",
            "Match Windows or force Dark / Light glass",
            &[
                ("Auto", Action::SetTheme(ThemeChoice::Auto)),
                ("Dark", Action::SetTheme(ThemeChoice::Dark)),
                ("Light", Action::SetTheme(ThemeChoice::Light)),
            ],
            theme_idx,
        );
        y += app_h;
        y
    }

    fn draw_tab_dock(&self, ctx: &mut ContentCtx<'_>, x: f32, mut y: f32, w: f32) -> f32 {
        let s = ctx.s;
        ctx.section_label(x, y, "Size & Magnification");
        y += 22.0 * s;

        let slider_row_h = 58.0 * s;
        let preview_h = 98.0 * s;
        let card1_h = slider_row_h * 2.0 + preview_h;
        ctx.draw_card(x, y, w, card1_h);

        let icon_t = self.sliders.display(SliderKind::DockIconSize);
        let icon_dragging = self
            .dragging_slider
            .is_some_and(|d| d.kind == SliderKind::DockIconSize);
        ctx.draw_slider_row(
            x,
            y,
            w,
            slider_row_h,
            "Icon Size",
            &format!("{} px", self.cfg.dock.icon_size),
            icon_t,
            SliderKind::DockIconSize,
            icon_dragging,
        );
        ctx.draw_divider(x + 16.0 * s, y + slider_row_h, w - 32.0 * s);

        let mag_t = self.sliders.display(SliderKind::DockMagnify);
        let mag_dragging = self
            .dragging_slider
            .is_some_and(|d| d.kind == SliderKind::DockMagnify);
        let mag_label = if self.cfg.dock.magnify <= 1.01 {
            "Off".to_string()
        } else {
            format!("{:.2}×", self.cfg.dock.magnify)
        };
        ctx.draw_slider_row(
            x,
            y + slider_row_h,
            w,
            slider_row_h,
            "Hover Magnification",
            &mag_label,
            mag_t,
            SliderKind::DockMagnify,
            mag_dragging,
        );
        ctx.draw_divider(x + 16.0 * s, y + slider_row_h * 2.0, w - 32.0 * s);

        // Recessed miniature desktop stage for Live Dock Preview (concentric radii)
        let py = y + slider_row_h * 2.0 - ctx.scroll_y;
        let stage_x = x + 12.0 * s;
        let stage_y = py + 10.0 * s;
        let stage_w = w - 24.0 * s;
        let stage_h = preview_h - 20.0 * s;
        let stage_bg = if ctx.c.is_dark {
            Color::from_rgba8(22, 23, 28, 255)
        } else {
            Color::from_rgba8(232, 235, 242, 255)
        };
        if let Some(st_r) = rounded_rect(stage_x, stage_y, stage_w, stage_h, 8.0 * s) {
            fill_path(ctx.pm, &st_r, stage_bg);
            stroke_path(ctx.pm, &st_r, ctx.c.card_border, 1.0 * s);
        }
        // Subtle miniature menu bar strip across top of stage
        let mini_bar_col = if ctx.c.is_dark {
            Color::from_rgba8(255, 255, 255, 16)
        } else {
            Color::from_rgba8(255, 255, 255, 140)
        };
        if let Some(mb) = rounded_rect(stage_x + 1.0 * s, stage_y + 1.0 * s, stage_w - 2.0 * s, 9.0 * s, 4.0 * s) {
            fill_path(ctx.pm, &mb, mini_bar_col);
        }

        let preview_icon = 36.0 + icon_t * (80.0 - 36.0);
        let preview_mag = 1.0 + mag_t * (2.25 - 1.0);
        let base_tile = (preview_icon * 0.40).clamp(15.0, 31.0) * s;
        let mag_scale = (preview_mag.clamp(1.0, 2.25) - 1.0) * 0.50 + 1.0;
        let tile_colors = [
            Color::from_rgba8(100, 210, 255, 255),
            Color::from_rgba8(10, 132, 255, 255),
            Color::from_rgba8(94, 92, 230, 255),
            Color::from_rgba8(48, 209, 88, 255),
            Color::from_rgba8(255, 159, 10, 255),
        ];
        let scales = [
            1.0f32,
            1.0 + (mag_scale - 1.0) * 0.45,
            mag_scale,
            1.0 + (mag_scale - 1.0) * 0.45,
            1.0,
        ];
        let gap = 7.0 * s;
        let mut total_tiles_w = gap * (tile_colors.len().saturating_sub(1) as f32);
        for sc in &scales {
            total_tiles_w += base_tile * sc;
        }
        let dock_pad_v = 6.0 * s;
        let dock_pad_h = 10.0 * s;
        let dock_w = total_tiles_w + dock_pad_h * 2.0;
        let dock_h = base_tile + dock_pad_v * 2.0;
        let dock_x = stage_x + (stage_w - dock_w) * 0.5;
        let dock_y = stage_y + stage_h - 8.0 * s - dock_h;
        let tile_r_base = base_tile * 0.26;
        let dock_r = (tile_r_base + dock_pad_v).min(dock_h * 0.5);

        let dock_fill = if ctx.c.is_dark {
            Color::from_rgba8(255, 255, 255, 26)
        } else {
            Color::from_rgba8(255, 255, 255, 196)
        };
        if let Some(dp) = rounded_rect(dock_x, dock_y, dock_w, dock_h, dock_r) {
            fill_path(ctx.pm, &dp, dock_fill);
            stroke_path(ctx.pm, &dp, ctx.c.card_border, 1.0 * s);
        }

        let mut tx = dock_x + dock_pad_h;
        let baseline_y = dock_y + dock_h - dock_pad_v;
        for (i, &col) in tile_colors.iter().enumerate() {
            let tw = base_tile * scales[i];
            let ty = baseline_y - tw;
            if let Some(tp) = rounded_rect(tx, ty, tw, tw, tw * 0.26) {
                fill_path(ctx.pm, &tp, col);
                stroke_path(ctx.pm, &tp, Color::from_rgba8(255, 255, 255, 46), 0.8 * s);
            }
            if i == 2 {
                if let Some(dot) = circle(tx + tw * 0.5, baseline_y + 3.2 * s, 1.4 * s) {
                    fill_path(ctx.pm, &dot, ctx.c.text_dim);
                }
            }
            tx += tw + gap;
        }

        y += card1_h + 18.0 * s;

        // Card 1b: Dock Behavior
        ctx.section_label(x, y, "Behavior");
        y += 22.0 * s;
        let beh_row_h = 60.0 * s;
        ctx.draw_card(x, y, w, beh_row_h);
        ctx.draw_toggle_row(
            x,
            y,
            w,
            beh_row_h,
            "Auto-Hide Dock",
            "Release bottom screen space and reveal on bottom edge hover",
            self.cfg.dock.auto_hide,
            ToggleKey::DockAutoHide,
            Action::ToggleDockAutoHide,
        );
        y += beh_row_h + 18.0 * s;

        // Card 2: Pinned Applications
        let hdr_y = y - ctx.scroll_y;
        draw_text(
            ctx.pm,
            "Pinned Applications",
            x + 4.0 * s,
            hdr_y + 5.0 * s,
            12.0 * s,
            FontKind::Bold,
            ctx.c.text_dim,
        );

        let add_w = 104.0 * s;
        let def_w = 72.0 * s;
        let btn_h = 26.0 * s;
        let add_x = x + w - add_w;
        let def_x = add_x - 8.0 * s - def_w;
        let st_def =
            ctx.push_hit(def_x, hdr_y, def_x + def_w, hdr_y + btn_h, Action::ResetDefaultPins);
        draw_pill_button(
            ctx.pm,
            def_x,
            hdr_y,
            def_w,
            btn_h,
            7.0 * s,
            "Defaults",
            11.5 * s,
            if st_def.pressed {
                ctx.c.pressed
            } else if st_def.hovered {
                ctx.c.pill_hover
            } else {
                ctx.c.pill_bg
            },
            ctx.c.text,
        );
        let st_add =
            ctx.push_hit(add_x, hdr_y, add_x + add_w, hdr_y + btn_h, Action::AddPinnedApp);
        draw_icon_pill_button(
            ctx.pm,
            add_x,
            hdr_y,
            add_w,
            btn_h,
            7.0 * s,
            "Add App…",
            11.5 * s,
            if st_add.pressed {
                Color::from_rgba8(8, 114, 224, 255)
            } else if st_add.hovered {
                ctx.c.accent_hover
            } else {
                ctx.c.accent
            },
            Color::WHITE,
            s,
            ActionIcon::Plus,
        );

        y += 34.0 * s;
        let pin_count = self.cfg.dock.pinned.len();
        let pin_row_h = 54.0 * s;
        let card2_h = if pin_count == 0 {
            64.0 * s
        } else {
            (pin_count as f32) * pin_row_h
        };
        ctx.draw_card(x, y, w, card2_h);

        if pin_count == 0 {
            let ey = y - ctx.scroll_y;
            draw_text_vcentered(
                ctx.pm,
                "No pinned apps. Click \"Add App…\" or \"Defaults\".",
                x + 16.0 * s,
                ey + card2_h * 0.5,
                12.5 * s,
                FontKind::Regular,
                ctx.c.text_dim,
            );
        } else {
            let icon_dip = 28.0;
            let icon_px = (icon_dip * s).round().max(16.0) as u32;
            for (i, entry) in self.cfg.dock.pinned.iter().enumerate() {
                let ry = y + (i as f32) * pin_row_h;
                if i > 0 {
                    ctx.draw_divider(x + 16.0 * s, ry, w - 32.0 * s);
                }
                let sy = ry - ctx.scroll_y;
                let label = friendly_pin_label(entry);
                let subtitle = friendly_pin_subtitle(entry);
                let custom_icon = self.cfg.dock.custom_icon_for(entry).map(str::to_string);

                // Real cached (or customized) app icon + clickable icon picker hit target
                let ix = x + 14.0 * s;
                let iy = sy + (pin_row_h - icon_px as f32) * 0.5;
                let st_icon = ctx.push_hit(
                    ix,
                    iy,
                    ix + icon_px as f32,
                    iy + icon_px as f32,
                    Action::SetPinIcon(i),
                );
                let cache_key = format!(
                    "{}|{}|{}",
                    entry.to_ascii_lowercase(),
                    custom_icon.as_deref().unwrap_or(""),
                    icon_px
                );
                if !ctx.pin_icon_cache.contains_key(&cache_key) {
                    let resolved_prof = crate::browser_profiles::resolve_pinned_profile(entry);
                    let icon_src = if let Some(ref c) = custom_icon {
                        let fallback = resolved_prof
                            .as_ref()
                            .map(|p| p.spec.exe.as_str())
                            .unwrap_or(entry.as_str());
                        get_custom_icon(c, fallback, &label)
                    } else if let Some(prof) = resolved_prof {
                        if prof.show_profile_identity {
                            (*crate::browser_profiles::get_badged_icon_rc(
                                &prof.spec.exe,
                                &prof.browser_name,
                                self.cfg.dock.custom_icon_for(&prof.spec.exe),
                                &prof.badge,
                            ))
                            .clone()
                        } else {
                            get_icon(&prof.spec.exe, &label)
                        }
                    } else {
                        get_icon(entry, &label)
                    };
                    if let Some(scaled_icon) = downsample_pixmap_area(&icon_src, icon_px, icon_px) {
                        ctx.pin_icon_cache.insert(cache_key.clone(), scaled_icon);
                    }
                }
                if let Some(scaled_icon) = ctx.pin_icon_cache.get(&cache_key) {
                    ctx.pm.draw_pixmap(
                        ix.round() as i32,
                        iy.round() as i32,
                        scaled_icon.as_ref(),
                        &PixmapPaint {
                            blend_mode: BlendMode::SourceOver,
                            ..PixmapPaint::default()
                        },
                        Transform::identity(),
                        None,
                    );
                }
                if let Some(ir) = rounded_rect(
                    ix + 0.5 * s,
                    iy + 0.5 * s,
                    icon_px as f32 - 1.0 * s,
                    icon_px as f32 - 1.0 * s,
                    6.0 * s,
                ) {
                    let outline = if st_icon.hovered || st_icon.pressed {
                        ctx.c.accent
                    } else {
                        ctx.c.img_outline
                    };
                    stroke_path(ctx.pm, &ir, outline, 1.0 * s);
                }

                // 4x-SSAA vector action buttons: [Reset Icon], Custom Icon, Up, Down, Remove
                let bsz = 24.0 * s;
                let by = sy + (pin_row_h - bsz) * 0.5;
                let rx_del = x + w - 12.0 * s - bsz;
                let rx_dn = rx_del - 6.0 * s - bsz;
                let rx_up = rx_dn - 6.0 * s - bsz;
                let rx_img = rx_up - 6.0 * s - bsz;
                let rx_rst = rx_img - 6.0 * s - bsz;
                let leftmost_btn_x = if custom_icon.is_some() { rx_rst } else { rx_img };

                let text_x = ix + icon_px as f32 + 12.0 * s;
                let text_max_w = (leftmost_btn_x - text_x - 10.0 * s).max(40.0 * s);
                let fitted_name = fit_ellipsis(&label, 13.0 * s, FontKind::Medium, text_max_w);
                let fitted_sub = fit_ellipsis(&subtitle, 11.0 * s, FontKind::Regular, text_max_w);
                draw_text(
                    ctx.pm,
                    &fitted_name,
                    text_x,
                    sy + 11.0 * s,
                    13.0 * s,
                    FontKind::Medium,
                    ctx.c.text,
                );
                draw_text(
                    ctx.pm,
                    &fitted_sub,
                    text_x,
                    sy + 30.0 * s,
                    11.0 * s,
                    FontKind::Regular,
                    ctx.c.text_dim,
                );

                if custom_icon.is_some() {
                    let st_rst = ctx.push_hit(
                        rx_rst,
                        by,
                        rx_rst + bsz,
                        by + bsz,
                        Action::ResetPinIcon(i),
                    );
                    draw_icon_only_button(
                        ctx.pm,
                        rx_rst,
                        by,
                        bsz,
                        6.0 * s,
                        if st_rst.pressed {
                            ctx.c.pressed
                        } else if st_rst.hovered {
                            ctx.c.pill_hover
                        } else {
                            ctx.c.pill_bg
                        },
                        ctx.c.text,
                        s,
                        ActionIcon::Restart,
                    );
                }

                let st_img =
                    ctx.push_hit(rx_img, by, rx_img + bsz, by + bsz, Action::SetPinIcon(i));
                draw_icon_only_button(
                    ctx.pm,
                    rx_img,
                    by,
                    bsz,
                    6.0 * s,
                    if st_img.pressed {
                        ctx.c.pressed
                    } else if st_img.hovered {
                        ctx.c.pill_hover
                    } else if custom_icon.is_some() {
                        ctx.c.accent
                    } else {
                        ctx.c.pill_bg
                    },
                    if custom_icon.is_some() && !st_img.hovered && !st_img.pressed {
                        Color::WHITE
                    } else {
                        ctx.c.text
                    },
                    s,
                    ActionIcon::Image,
                );

                if i > 0 {
                    let st = ctx.push_hit(rx_up, by, rx_up + bsz, by + bsz, Action::MovePinUp(i));
                    draw_icon_only_button(
                        ctx.pm,
                        rx_up,
                        by,
                        bsz,
                        6.0 * s,
                        if st.pressed {
                            ctx.c.pressed
                        } else if st.hovered {
                            ctx.c.pill_hover
                        } else {
                            ctx.c.pill_bg
                        },
                        ctx.c.text,
                        s,
                        ActionIcon::Up,
                    );
                }
                if i + 1 < pin_count {
                    let st = ctx.push_hit(rx_dn, by, rx_dn + bsz, by + bsz, Action::MovePinDown(i));
                    draw_icon_only_button(
                        ctx.pm,
                        rx_dn,
                        by,
                        bsz,
                        6.0 * s,
                        if st.pressed {
                            ctx.c.pressed
                        } else if st.hovered {
                            ctx.c.pill_hover
                        } else {
                            ctx.c.pill_bg
                        },
                        ctx.c.text,
                        s,
                        ActionIcon::Down,
                    );
                }
                let st_x = ctx.push_hit(rx_del, by, rx_del + bsz, by + bsz, Action::RemovePin(i));
                draw_icon_only_button(
                    ctx.pm,
                    rx_del,
                    by,
                    bsz,
                    6.0 * s,
                    if st_x.pressed {
                        Color::from_rgba8(225, 52, 42, 255)
                    } else if st_x.hovered {
                        ctx.c.red
                    } else {
                        ctx.c.red_soft
                    },
                    if st_x.hovered || st_x.pressed {
                        Color::WHITE
                    } else {
                        ctx.c.red
                    },
                    s,
                    ActionIcon::Close,
                );
            }
        }
        y += card2_h;
        y
    }

    fn draw_tab_menubar(&self, ctx: &mut ContentCtx<'_>, x: f32, mut y: f32, w: f32) -> f32 {
        let s = ctx.s;
        ctx.section_label(x, y, "Bar Layout");
        y += 22.0 * s;
        let row_h = 54.0 * s;
        let slider_h = 58.0 * s;
        let card1_h = row_h * 2.0 + slider_h;
        ctx.draw_card(x, y, w, card1_h);

        ctx.draw_toggle_row(
            x,
            y,
            w,
            row_h,
            "Enable Menu Bar",
            "Disable if running another top bar such as yasb",
            self.cfg.menu_bar.enabled,
            ToggleKey::MenuBarEnabled,
            Action::ToggleMenuBarEnabled,
        );
        ctx.draw_divider(x + 16.0 * s, y + row_h, w - 32.0 * s);
        ctx.draw_toggle_row(
            x,
            y + row_h,
            w,
            row_h,
            "Transparent Overlay",
            "Clear translucent bar over your desktop wallpaper",
            self.cfg.menu_bar.transparent,
            ToggleKey::MenuBarTransparent,
            Action::ToggleMenuBarTransparent,
        );
        ctx.draw_divider(x + 16.0 * s, y + row_h * 2.0, w - 32.0 * s);

        let h_t = self.sliders.display(SliderKind::MenuBarHeight);
        let h_dragging = self
            .dragging_slider
            .is_some_and(|d| d.kind == SliderKind::MenuBarHeight);
        ctx.draw_slider_row(
            x,
            y + row_h * 2.0,
            w,
            slider_h,
            "Bar Height",
            &format!("{} px", self.cfg.menu_bar.height),
            h_t,
            SliderKind::MenuBarHeight,
            h_dragging,
        );
        y += card1_h + 16.0 * s;

        ctx.section_label(x, y, "Clock Format");
        y += 22.0 * s;
        let clk_row_h = 42.0 * s;
        let clk_h = (CLOCK_PRESETS.len() as f32) * clk_row_h;
        ctx.draw_card(x, y, w, clk_h);
        let now = unsafe { GetLocalTime() };
        for (i, (fmt, desc)) in CLOCK_PRESETS.iter().enumerate() {
            let ry = y + (i as f32) * clk_row_h;
            if i > 0 {
                ctx.draw_divider(x + 16.0 * s, ry, w - 32.0 * s);
            }
            let sy = ry - ctx.scroll_y;
            let selected = self.cfg.menu_bar.clock_format == *fmt;
            let st = ctx.push_hit(x, sy, x + w, sy + clk_row_h, Action::SetClockFormat(i));
            if (st.hovered || st.pressed) && !selected {
                if let Some(hl) = rounded_rect(
                    x + 4.0 * s,
                    sy + 4.0 * s,
                    w - 8.0 * s,
                    clk_row_h - 8.0 * s,
                    8.0 * s,
                ) {
                    fill_path(ctx.pm, &hl, if st.pressed { ctx.c.pressed } else { ctx.c.hover });
                }
            }

            let rcx = x + 22.0 * s;
            let rcy = sy + clk_row_h * 0.5;
            if let Some(outer) = circle(rcx, rcy, 7.0 * s) {
                stroke_path(
                    ctx.pm,
                    &outer,
                    if selected { ctx.c.accent } else { ctx.c.text_dim },
                    1.5 * s,
                );
            }
            if selected {
                if let Some(inner) = circle(rcx, rcy, 3.8 * s) {
                    fill_path(ctx.pm, &inner, ctx.c.accent);
                }
            }

            let preview = menubar::format_clock(&now, fmt);
            draw_text_vcentered(
                ctx.pm,
                &preview,
                x + 40.0 * s,
                rcy,
                12.5 * s,
                FontKind::Medium,
                ctx.c.text,
            );
            let (dw, _) = measure(desc, 11.5 * s, FontKind::Regular);
            draw_text_vcentered(
                ctx.pm,
                desc,
                x + w - 16.0 * s - dw,
                rcy,
                11.5 * s,
                FontKind::Regular,
                ctx.c.text_dim,
            );
        }
        y += clk_h + 16.0 * s;

        ctx.section_label(x, y, "Status Indicators");
        y += 22.0 * s;
        let ind_row_h = 48.0 * s;
        let ind_items: [(&str, &str, bool, ToggleKey, Action); 4] = [
            ("Wi-Fi Indicator", "Show Wi-Fi icon & network flyout", self.cfg.menu_bar.show_wifi, ToggleKey::Wifi, Action::ToggleWifi),
            ("Battery Percentage", "Show battery level & power details flyout", self.cfg.menu_bar.show_battery, ToggleKey::Battery, Action::ToggleBattery),
            ("Volume Icon", "Show dedicated volume slider in menu bar", self.cfg.menu_bar.show_volume, ToggleKey::Volume, Action::ToggleVolume),
            ("Bluetooth Icon", "Show dedicated Bluetooth icon in menu bar", self.cfg.menu_bar.show_bluetooth, ToggleKey::Bluetooth, Action::ToggleBluetooth),
        ];
        let ind_h = (ind_items.len() as f32) * ind_row_h;
        ctx.draw_card(x, y, w, ind_h);
        for (i, (title, sub, val, key, act)) in ind_items.into_iter().enumerate() {
            let ry = y + (i as f32) * ind_row_h;
            if i > 0 {
                ctx.draw_divider(x + 16.0 * s, ry, w - 32.0 * s);
            }
            ctx.draw_toggle_row(x, ry, w, ind_row_h, title, sub, val, key, act);
        }
        y += ind_h + 18.0 * s;

        y = self.draw_menubar_tray_apps_card(ctx, x, y, w);
        y += 18.0 * s;

        y = self.draw_menubar_plugins_card(ctx, x, y, w);
        y
    }

    fn draw_menubar_tray_apps_card(
        &self,
        ctx: &mut ContentCtx<'_>,
        x: f32,
        mut y: f32,
        w: f32,
    ) -> f32 {
        let s = ctx.s;
        let hdr_y = y - ctx.scroll_y;
        draw_text(
            ctx.pm,
            "System Tray Apps",
            x + 4.0 * s,
            hdr_y + 5.0 * s,
            12.0 * s,
            FontKind::Bold,
            ctx.c.text_dim,
        );

        let ref_w = 82.0 * s;
        let btn_h = 26.0 * s;
        let ref_x = x + w - ref_w;
        let st_ref = ctx.push_hit(
            ref_x,
            hdr_y,
            ref_x + ref_w,
            hdr_y + btn_h,
            Action::RefreshTrayApps,
        );
        draw_icon_pill_button(
            ctx.pm,
            ref_x,
            hdr_y,
            ref_w,
            btn_h,
            7.0 * s,
            "Refresh",
            11.5 * s,
            if st_ref.pressed {
                ctx.c.pressed
            } else if st_ref.hovered {
                ctx.c.pill_hover
            } else {
                ctx.c.pill_bg
            },
            ctx.c.text,
            s,
            ActionIcon::Restart,
        );

        y += 34.0 * s;
        let row_count = self.tray_rows.len();
        let row_h = 54.0 * s;
        let card_h = if row_count == 0 {
            64.0 * s
        } else {
            (row_count as f32) * row_h
        };
        ctx.draw_card(x, y, w, card_h);

        if row_count == 0 {
            let ey = y - ctx.scroll_y;
            draw_text_vcentered(
                ctx.pm,
                "Start Canopy shell to detect Windows system tray apps.",
                x + 16.0 * s,
                ey + card_h * 0.5,
                12.0 * s,
                FontKind::Regular,
                ctx.c.text_dim,
            );
            return y + card_h;
        }

        let pinned_count = self
            .tray_rows
            .iter()
            .filter(|r| r.visibility == TrayVisibility::MenuBar)
            .count();
        let icon_px = (22.0 * s).round().max(16.0) as u32;
        let bsz = 22.0 * s;
        let gap = 4.0 * s;
        let mono_w = 44.0 * s;
        let tw = 40.0 * s;
        let th = 22.0 * s;

        for (i, row) in self.tray_rows.iter().enumerate() {
            let ry = y + (i as f32) * row_h;
            if i > 0 {
                ctx.draw_divider(x + 16.0 * s, ry, w - 32.0 * s);
            }
            let sy = ry - ctx.scroll_y;
            let is_menubar = row.visibility == TrayVisibility::MenuBar;
            let is_mono = row.is_mono();
            let has_custom = row.custom_icon.is_some();

            // Clickable icon preview (custom icon > cached tray PNG > exe icon > letter badge)
            let ix = x + 14.0 * s;
            let iy = sy + (row_h - icon_px as f32) * 0.5;
            let st_icon = ctx.push_hit(
                ix,
                iy,
                ix + icon_px as f32,
                iy + icon_px as f32,
                Action::SetTrayCustomIcon(i),
            );
            let cache_key = format!(
                "tray|{}|{}|{}|{}|{}|{}|{}|{}",
                row.app_id.to_ascii_lowercase(),
                row.custom_icon.as_deref().unwrap_or(""),
                row.icon_cache_path.as_deref().unwrap_or(""),
                row.exe_path.as_deref().unwrap_or(""),
                is_menubar as u8,
                is_mono as u8,
                icon_px,
                ctx.c.is_dark as u8,
            );
            if !ctx.pin_icon_cache.contains_key(&cache_key) {
                let preview = if let Some(ref cpath) = row.custom_icon {
                    if is_menubar {
                        load_custom_menubar_icon(cpath, icon_px, ctx.c.text, None, row.custom_icon_template)
                    } else {
                        load_image_file_pixmap(cpath, icon_px)
                    }
                } else {
                    let raw = row
                        .icon_cache_path
                        .as_deref()
                        .and_then(|p| load_image_file_pixmap(p, icon_px.max(32)))
                        .or_else(|| row.exe_path.as_deref().and_then(get_exe_icon_opt));
                    raw.and_then(|src| {
                        if is_menubar && is_mono {
                            Some(render_menubar_tray_icon(
                                &src,
                                icon_px,
                                ctx.c.text,
                                None,
                                TrayIconStyle::AutoMono,
                            ))
                        } else if src.width() == icon_px && src.height() == icon_px {
                            Some(src)
                        } else {
                            downsample_pixmap_area(&src, icon_px, icon_px)
                        }
                    })
                };
                if let Some(pm_icon) = preview {
                    ctx.pin_icon_cache.insert(cache_key.clone(), pm_icon);
                }
            }
            if let Some(pm_icon) = ctx.pin_icon_cache.get(&cache_key) {
                ctx.pm.draw_pixmap(
                    ix.round() as i32,
                    iy.round() as i32,
                    pm_icon.as_ref(),
                    &PixmapPaint {
                        blend_mode: BlendMode::SourceOver,
                        ..PixmapPaint::default()
                    },
                    Transform::identity(),
                    None,
                );
            } else {
                if let Some(badge) = rounded_rect(ix, iy, icon_px as f32, icon_px as f32, 5.0 * s) {
                    fill_path(ctx.pm, &badge, ctx.c.pill_bg);
                }
                let letter = row
                    .display_name
                    .chars()
                    .next()
                    .map(|ch| ch.to_ascii_uppercase().to_string())
                    .unwrap_or_else(|| "?".to_string());
                let (lw, _) = measure(&letter, 11.0 * s, FontKind::Bold);
                draw_text_vcentered(
                    ctx.pm,
                    &letter,
                    ix + (icon_px as f32 - lw) * 0.5,
                    iy + icon_px as f32 * 0.5,
                    11.0 * s,
                    FontKind::Bold,
                    ctx.c.text_dim,
                );
            }
            if let Some(ir) = rounded_rect(
                ix + 0.5 * s,
                iy + 0.5 * s,
                icon_px as f32 - 1.0 * s,
                icon_px as f32 - 1.0 * s,
                5.0 * s,
            ) {
                let outline = if st_icon.hovered || st_icon.pressed {
                    ctx.c.accent
                } else {
                    ctx.c.img_outline
                };
                stroke_path(ctx.pm, &ir, outline, 0.9 * s);
            }

            // Lay out right-side controls right-to-left (pin toggle stays aligned on the far right)
            let mut cursor_r = x + w - 14.0 * s;
            let by = sy + (row_h - bsz) * 0.5;

            let tx = cursor_r - tw;
            let ty = sy + (row_h - th) * 0.5;
            let next_vis = if is_menubar {
                TrayVisibility::Hidden
            } else {
                TrayVisibility::MenuBar
            };
            ctx.push_hit(tx, ty, tx + tw, ty + th, Action::SetTrayVisibility(i, next_vis));
            ctx.draw_toggle_switch(tx, ty, tw, th, if is_menubar { 1.0 } else { 0.0 }, 1.0);
            cursor_r = tx - 10.0 * s;

            if !row.is_running {
                let bx = cursor_r - bsz;
                let st_x = ctx.push_hit(bx, by, bx + bsz, by + bsz, Action::RemoveTrayRule(i));
                draw_icon_only_button(
                    ctx.pm,
                    bx,
                    by,
                    bsz,
                    6.0 * s,
                    if st_x.pressed {
                        Color::from_rgba8(225, 52, 42, 255)
                    } else if st_x.hovered {
                        ctx.c.red
                    } else {
                        ctx.c.red_soft
                    },
                    if st_x.hovered || st_x.pressed {
                        Color::WHITE
                    } else {
                        ctx.c.red
                    },
                    s,
                    ActionIcon::Close,
                );
                cursor_r = bx - gap;
            }

            if is_menubar {
                let can_down = i + 1 < pinned_count;
                let dn_x = cursor_r - bsz;
                if can_down {
                    let st_dn =
                        ctx.push_hit(dn_x, by, dn_x + bsz, by + bsz, Action::MoveTrayDown(i));
                    draw_icon_only_button(
                        ctx.pm,
                        dn_x,
                        by,
                        bsz,
                        6.0 * s,
                        if st_dn.pressed {
                            ctx.c.pressed
                        } else if st_dn.hovered {
                            ctx.c.pill_hover
                        } else {
                            ctx.c.pill_bg
                        },
                        ctx.c.text,
                        s,
                        ActionIcon::Down,
                    );
                } else {
                    draw_icon_only_button(
                        ctx.pm,
                        dn_x,
                        by,
                        bsz,
                        6.0 * s,
                        ctx.c.pill_bg,
                        Color::from_rgba(
                            ctx.c.text_dim.red(),
                            ctx.c.text_dim.green(),
                            ctx.c.text_dim.blue(),
                            0.35,
                        )
                        .unwrap_or(ctx.c.text_dim),
                        s,
                        ActionIcon::Down,
                    );
                }
                cursor_r = dn_x - gap;

                let can_up = i > 0;
                let up_x = cursor_r - bsz;
                if can_up {
                    let st_up =
                        ctx.push_hit(up_x, by, up_x + bsz, by + bsz, Action::MoveTrayUp(i));
                    draw_icon_only_button(
                        ctx.pm,
                        up_x,
                        by,
                        bsz,
                        6.0 * s,
                        if st_up.pressed {
                            ctx.c.pressed
                        } else if st_up.hovered {
                            ctx.c.pill_hover
                        } else {
                            ctx.c.pill_bg
                        },
                        ctx.c.text,
                        s,
                        ActionIcon::Up,
                    );
                } else {
                    draw_icon_only_button(
                        ctx.pm,
                        up_x,
                        by,
                        bsz,
                        6.0 * s,
                        ctx.c.pill_bg,
                        Color::from_rgba(
                            ctx.c.text_dim.red(),
                            ctx.c.text_dim.green(),
                            ctx.c.text_dim.blue(),
                            0.35,
                        )
                        .unwrap_or(ctx.c.text_dim),
                        s,
                        ActionIcon::Up,
                    );
                }
                cursor_r = up_x - gap;
            }

            if has_custom {
                let rst_x = cursor_r - bsz;
                let st_rst = ctx.push_hit(
                    rst_x,
                    by,
                    rst_x + bsz,
                    by + bsz,
                    Action::ResetTrayCustomIcon(i),
                );
                draw_icon_only_button(
                    ctx.pm,
                    rst_x,
                    by,
                    bsz,
                    6.0 * s,
                    if st_rst.pressed {
                        ctx.c.pressed
                    } else if st_rst.hovered {
                        ctx.c.pill_hover
                    } else {
                        ctx.c.pill_bg
                    },
                    ctx.c.text,
                    s,
                    ActionIcon::Restart,
                );
                cursor_r = rst_x - gap;
            }

            let img_x = cursor_r - bsz;
            let st_img =
                ctx.push_hit(img_x, by, img_x + bsz, by + bsz, Action::SetTrayCustomIcon(i));
            draw_icon_only_button(
                ctx.pm,
                img_x,
                by,
                bsz,
                6.0 * s,
                if st_img.pressed {
                    ctx.c.pressed
                } else if st_img.hovered {
                    ctx.c.pill_hover
                } else if has_custom {
                    ctx.c.accent
                } else {
                    ctx.c.pill_bg
                },
                if has_custom && !st_img.hovered && !st_img.pressed {
                    Color::WHITE
                } else {
                    ctx.c.text
                },
                s,
                ActionIcon::Image,
            );
            cursor_r = img_x - 5.0 * s;

            if is_menubar {
                let mx = cursor_r - mono_w;
                let st_m = ctx.push_hit(
                    mx,
                    by,
                    mx + mono_w,
                    by + bsz,
                    Action::ToggleTrayIconStyle(i),
                );
                draw_pill_button(
                    ctx.pm,
                    mx,
                    by,
                    mono_w,
                    bsz,
                    6.0 * s,
                    if is_mono { "Mono" } else { "Color" },
                    10.5 * s,
                    if st_m.pressed {
                        ctx.c.pressed
                    } else if st_m.hovered {
                        ctx.c.pill_hover
                    } else if is_mono {
                        ctx.c.accent_soft
                    } else {
                        ctx.c.pill_bg
                    },
                    if is_mono && !st_m.pressed {
                        ctx.c.accent
                    } else {
                        ctx.c.text
                    },
                );
                cursor_r = mx - 6.0 * s;
            }

            // Title & subtitle fitted strictly before leftmost control
            let text_x = ix + icon_px as f32 + 10.0 * s;
            let text_max_w = (cursor_r - text_x - 10.0 * s).max(40.0 * s);
            let title_col = if row.is_running {
                ctx.c.text
            } else {
                ctx.c.text_dim
            };
            let fitted_name = fit_ellipsis(&row.display_name, 12.5 * s, FontKind::Medium, text_max_w);
            let sub = row.subtitle();
            let fitted_sub = fit_ellipsis(&sub, 10.8 * s, FontKind::Regular, text_max_w);
            draw_text(
                ctx.pm,
                &fitted_name,
                text_x,
                sy + 11.0 * s,
                12.5 * s,
                FontKind::Medium,
                title_col,
            );
            draw_text(
                ctx.pm,
                &fitted_sub,
                text_x,
                sy + 29.5 * s,
                10.8 * s,
                FontKind::Regular,
                ctx.c.text_dim,
            );
        }

        y + card_h
    }

    fn draw_menubar_plugins_card(
        &self,
        ctx: &mut ContentCtx<'_>,
        x: f32,
        mut y: f32,
        w: f32,
    ) -> f32 {
        let s = ctx.s;
        let hdr_y = y - ctx.scroll_y;
        draw_text(
            ctx.pm,
            "Status Plugins",
            x + 4.0 * s,
            hdr_y + 5.0 * s,
            12.0 * s,
            FontKind::Bold,
            ctx.c.text_dim,
        );

        let reload_w = 68.0 * s;
        let open_w = 92.0 * s;
        let btn_h = 26.0 * s;
        let reload_x = x + w - reload_w;
        let open_x = reload_x - 8.0 * s - open_w;

        let st_open = ctx.push_hit(
            open_x,
            hdr_y,
            open_x + open_w,
            hdr_y + btn_h,
            Action::OpenPluginsFolder,
        );
        draw_pill_button(
            ctx.pm,
            open_x,
            hdr_y,
            open_w,
            btn_h,
            7.0 * s,
            "Open Folder",
            11.5 * s,
            if st_open.pressed {
                ctx.c.pressed
            } else if st_open.hovered {
                ctx.c.pill_hover
            } else {
                ctx.c.pill_bg
            },
            ctx.c.text,
        );

        let st_rel = ctx.push_hit(
            reload_x,
            hdr_y,
            reload_x + reload_w,
            hdr_y + btn_h,
            Action::ReloadPlugins,
        );
        draw_pill_button(
            ctx.pm,
            reload_x,
            hdr_y,
            reload_w,
            btn_h,
            7.0 * s,
            "Reload",
            11.5 * s,
            if st_rel.pressed {
                ctx.c.pressed
            } else if st_rel.hovered {
                ctx.c.pill_hover
            } else {
                ctx.c.pill_bg
            },
            ctx.c.text,
        );

        y += 34.0 * s;
        let master_h = 52.0 * s;
        let p_row_h = 52.0 * s;
        let empty_h = 58.0 * s;
        let body_h = if self.discovered_plugins.is_empty() {
            empty_h
        } else {
            (self.discovered_plugins.len() as f32) * p_row_h
        };
        let card_h = master_h + body_h;
        ctx.draw_card(x, y, w, card_h);

        ctx.draw_toggle_row(
            x,
            y,
            w,
            master_h,
            "Enable Status Plugins",
            "Run declarative menu bar status plugins from the plugins folder",
            self.cfg.menu_bar.plugins_enabled,
            ToggleKey::PluginsEnabled,
            Action::TogglePluginsEnabled,
        );
        ctx.draw_divider(x + 16.0 * s, y + master_h, w - 32.0 * s);

        let list_y = y + master_h;
        if self.discovered_plugins.is_empty() {
            let ey = list_y - ctx.scroll_y;
            let l1 = fit_ellipsis(
                "No plugins installed.",
                12.0 * s,
                FontKind::Medium,
                w - 32.0 * s,
            );
            let l2 = fit_ellipsis(
                r"Place a folder with plugin.json in %APPDATA%\Canopy\plugins\.",
                11.0 * s,
                FontKind::Regular,
                w - 32.0 * s,
            );
            draw_text(
                ctx.pm,
                &l1,
                x + 16.0 * s,
                ey + 13.0 * s,
                12.0 * s,
                FontKind::Medium,
                ctx.c.text_dim,
            );
            draw_text(
                ctx.pm,
                &l2,
                x + 16.0 * s,
                ey + 31.0 * s,
                11.0 * s,
                FontKind::Regular,
                ctx.c.text_dim,
            );
        } else {
            for (i, plugin) in self.discovered_plugins.iter().enumerate() {
                let ry = list_y + (i as f32) * p_row_h;
                if i > 0 {
                    ctx.draw_divider(x + 16.0 * s, ry, w - 32.0 * s);
                }
                let sy = ry - ctx.scroll_y;
                let individual_on = !self
                    .cfg
                    .menu_bar
                    .disabled_plugins
                    .iter()
                    .any(|p| p.eq_ignore_ascii_case(&plugin.manifest.id));
                let st = ctx.push_hit(x, sy, x + w, sy + p_row_h, Action::TogglePluginEnabled(i));
                if st.hovered || st.pressed {
                    if let Some(hl) = rounded_rect(
                        x + 4.0 * s,
                        sy + 4.0 * s,
                        w - 8.0 * s,
                        p_row_h - 8.0 * s,
                        8.0 * s,
                    ) {
                        fill_path(
                            ctx.pm,
                            &hl,
                            if st.pressed { ctx.c.pressed } else { ctx.c.hover },
                        );
                    }
                }

                let text_max_w = (w - 86.0 * s).max(60.0 * s);
                let title = fit_ellipsis(
                    &plugin.manifest.name,
                    12.8 * s,
                    FontKind::Medium,
                    text_max_w,
                );
                let sub_raw = if !plugin.manifest.description.trim().is_empty() {
                    plugin.manifest.description.trim().to_string()
                } else {
                    let mode_str = match plugin.manifest.mode {
                        PluginMode::Poll => "poll",
                        PluginMode::File => "file",
                    };
                    format!("{mode_str} · every {}s", plugin.manifest.interval_seconds)
                };
                let sub = fit_ellipsis(&sub_raw, 11.0 * s, FontKind::Regular, text_max_w);
                let name_col = if self.cfg.menu_bar.plugins_enabled {
                    ctx.c.text
                } else {
                    ctx.c.text_dim
                };
                draw_text(
                    ctx.pm,
                    &title,
                    x + 16.0 * s,
                    sy + p_row_h * 0.5 - 15.0 * s,
                    12.8 * s,
                    FontKind::Medium,
                    name_col,
                );
                draw_text(
                    ctx.pm,
                    &sub,
                    x + 16.0 * s,
                    sy + p_row_h * 0.5 + 3.0 * s,
                    11.0 * s,
                    FontKind::Regular,
                    ctx.c.text_dim,
                );

                let tw = 40.0 * s;
                let th = 22.0 * s;
                let tx = x + w - 16.0 * s - tw;
                let ty = sy + (p_row_h - th) * 0.5;
                let t = if individual_on { 1.0 } else { 0.0 };
                let alpha_scale = if self.cfg.menu_bar.plugins_enabled { 1.0 } else { 0.5 };
                ctx.draw_toggle_switch(tx, ty, tw, th, t, alpha_scale);
            }
        }

        y + card_h
    }

    fn draw_tab_notch(&self, ctx: &mut ContentCtx<'_>, x: f32, mut y: f32, w: f32) -> f32 {
        let s = ctx.s;
        ctx.section_label(x, y, "Layout & Style");
        y += 22.0 * s;

        let row_h = 54.0 * s;
        let seg_h = 58.0 * s;
        let slider_h = 58.0 * s;
        let card1_h = row_h + seg_h + slider_h * 2.0;
        ctx.draw_card(x, y, w, card1_h);

        ctx.draw_toggle_row(
            x,
            y,
            w,
            row_h,
            "Enable Dynamic Notch",
            "Show the top-center Dynamic Island overlay",
            self.cfg.notch.enabled,
            ToggleKey::NotchEnabled,
            Action::ToggleNotchEnabled,
        );
        ctx.draw_divider(x + 16.0 * s, y + row_h, w - 32.0 * s);

        let style_idx = match self.cfg.notch.idle_style {
            NotchIdleStyle::Notch => 0,
            NotchIdleStyle::Pill => 1,
            NotchIdleStyle::AutoHide => 2,
        };
        ctx.draw_segmented_row(
            x,
            y + row_h,
            w,
            seg_h,
            "Idle Style",
            "Appearance when idle at top edge",
            &[
                ("Notch", Action::SetNotchIdleStyle(NotchIdleStyle::Notch)),
                ("Pill", Action::SetNotchIdleStyle(NotchIdleStyle::Pill)),
                (
                    "Auto-Hide",
                    Action::SetNotchIdleStyle(NotchIdleStyle::AutoHide),
                ),
            ],
            style_idx,
        );
        ctx.draw_divider(x + 16.0 * s, y + row_h + seg_h, w - 32.0 * s);

        let w_t = self.sliders.display(SliderKind::NotchWidth);
        let w_dragging = self
            .dragging_slider
            .is_some_and(|d| d.kind == SliderKind::NotchWidth);
        ctx.draw_slider_row(
            x,
            y + row_h + seg_h,
            w,
            slider_h,
            "Compact Width",
            &format!("{} px", self.cfg.notch.width),
            w_t,
            SliderKind::NotchWidth,
            w_dragging,
        );
        ctx.draw_divider(x + 16.0 * s, y + row_h + seg_h + slider_h, w - 32.0 * s);

        let h_t = self.sliders.display(SliderKind::NotchHeight);
        let h_dragging = self
            .dragging_slider
            .is_some_and(|d| d.kind == SliderKind::NotchHeight);
        let h_label = if self.cfg.notch.height <= 0 {
            "Auto".to_string()
        } else {
            format!("{} px", self.cfg.notch.height)
        };
        ctx.draw_slider_row(
            x,
            y + row_h + seg_h + slider_h,
            w,
            slider_h,
            "Compact Height",
            &h_label,
            h_t,
            SliderKind::NotchHeight,
            h_dragging,
        );
        y += card1_h + 18.0 * s;

        ctx.section_label(x, y, "Features");
        y += 22.0 * s;
        let feat_row_h = 52.0 * s;
        let feat_items: [(&str, &str, bool, ToggleKey, Action); 6] = [
            (
                "Expand on Hover",
                "Open the compact notch when the cursor hovers over it",
                self.cfg.notch.expand_on_hover,
                ToggleKey::NotchExpandOnHover,
                Action::ToggleNotchExpandOnHover,
            ),
            (
                "Media Player & Visualizer",
                "Show album art, playback controls, and live audio bars",
                self.cfg.notch.show_media,
                ToggleKey::NotchShowMedia,
                Action::ToggleNotchShowMedia,
            ),
            (
                "System HUD Pop-ins",
                "Show volume, mute, and brightness overlays in the notch",
                self.cfg.notch.show_hud,
                ToggleKey::NotchShowHud,
                Action::ToggleNotchShowHud,
            ),
            (
                "Album Art Accent",
                "Tint the visualizer and glow to match current track art",
                self.cfg.notch.album_accent,
                ToggleKey::NotchAlbumAccent,
                Action::ToggleNotchAlbumAccent,
            ),
            (
                "Synced Song Lyrics",
                "Fetch and display time-synced lyrics for the active track",
                self.cfg.notch.show_lyrics,
                ToggleKey::NotchShowLyrics,
                Action::ToggleNotchShowLyrics,
            ),
            (
                "Include Other Media Players",
                "Fall back to other active players in Automatic mode",
                self.cfg.notch.include_other_players,
                ToggleKey::NotchIncludeOtherPlayers,
                Action::ToggleNotchIncludeOtherPlayers,
            ),
        ];
        let feat_h = (feat_items.len() as f32) * feat_row_h;
        ctx.draw_card(x, y, w, feat_h);
        for (i, (title, sub, val, key, act)) in feat_items.into_iter().enumerate() {
            let ry = y + (i as f32) * feat_row_h;
            if i > 0 {
                ctx.draw_divider(x + 16.0 * s, ry, w - 32.0 * s);
            }
            ctx.draw_toggle_row(x, ry, w, feat_row_h, title, sub, val, key, act);
        }
        y += feat_h;
        y
    }

    fn draw_tab_shortcuts(&self, ctx: &mut ContentCtx<'_>, x: f32, mut y: f32, w: f32) -> f32 {
        let s = ctx.s;
        ctx.section_label(x, y, "Spotlight & Switcher");
        y += 22.0 * s;

        let seg_h = 58.0 * s;
        let tog_h = 54.0 * s;
        let card1_h = seg_h * 2.0 + tog_h;
        ctx.draw_card(x, y, w, card1_h);

        let hk_idx = match self.cfg.spotlight.hotkey.to_ascii_lowercase().as_str() {
            "win+space" => 1,
            "ctrl+space" => 2,
            _ => 0,
        };
        ctx.draw_segmented_row(
            x,
            y,
            w,
            seg_h,
            "Spotlight Hotkey",
            "Global shortcut to open Canopy Spotlight search",
            &[
                ("Alt+Space", Action::SetSpotlightHotkey(0)),
                ("Win+Space", Action::SetSpotlightHotkey(1)),
                ("Ctrl+Space", Action::SetSpotlightHotkey(2)),
            ],
            hk_idx,
        );
        ctx.draw_divider(x + 16.0 * s, y + seg_h, w - 32.0 * s);

        let wk_idx = if self.cfg.win_key.eq_ignore_ascii_case("spotlight") {
            1
        } else {
            0
        };
        ctx.draw_segmented_row(
            x,
            y + seg_h,
            w,
            seg_h,
            "Windows Key",
            "Action when tapping the bare Windows key",
            &[
                ("Start Menu", Action::SetWinKey(false)),
                ("Spotlight", Action::SetWinKey(true)),
            ],
            wk_idx,
        );
        ctx.draw_divider(x + 16.0 * s, y + seg_h * 2.0, w - 32.0 * s);

        ctx.draw_toggle_row(
            x,
            y + seg_h * 2.0,
            w,
            tog_h,
            "App Switcher (Alt+Tab)",
            "Enable macOS-style MRU app & window switcher",
            self.cfg.switcher.enabled,
            ToggleKey::Switcher,
            Action::ToggleSwitcher,
        );
        y += card1_h + 18.0 * s;

        ctx.section_label(x, y, "Keyboard Reference");
        y += 22.0 * s;
        let ref_rows = [
            ("Open Spotlight Search", self.cfg.spotlight.hotkey.as_str()),
            ("Switch Applications", "Alt+Tab / Alt+Shift+Tab"),
            ("Cycle Windows of Active App", "Alt+`"),
            ("Emergency Quit & Restore Taskbar", "Ctrl+Alt+Shift+Q"),
        ];
        let ref_row_h = 42.0 * s;
        let ref_h = (ref_rows.len() as f32) * ref_row_h;
        ctx.draw_card(x, y, w, ref_h);
        for (i, (label, keys)) in ref_rows.into_iter().enumerate() {
            let ry = y + (i as f32) * ref_row_h;
            if i > 0 {
                ctx.draw_divider(x + 16.0 * s, ry, w - 32.0 * s);
            }
            let sy = ry - ctx.scroll_y;
            let row_cy = sy + ref_row_h * 0.5;
            draw_text_vcentered(
                ctx.pm,
                label,
                x + 16.0 * s,
                row_cy,
                12.5 * s,
                FontKind::Regular,
                ctx.c.text,
            );
            let (kw, _) = measure(keys, 11.5 * s, FontKind::Medium);
            let badge_w = kw + 18.0 * s;
            let badge_h = 24.0 * s;
            let bx = x + w - 16.0 * s - badge_w;
            let by = sy + (ref_row_h - badge_h) * 0.5;
            if let Some(kb) = rounded_rect(bx, by, badge_w, badge_h, 6.0 * s) {
                fill_path(ctx.pm, &kb, ctx.c.key_bg);
                stroke_path(ctx.pm, &kb, ctx.c.card_border, 1.0 * s);
            }
            draw_text_vcentered(
                ctx.pm,
                keys,
                bx + 9.0 * s,
                by + badge_h * 0.5,
                11.5 * s,
                FontKind::Medium,
                ctx.c.text,
            );
        }
        y += ref_h;
        y
    }

    fn draw_tab_system(&self, ctx: &mut ContentCtx<'_>, x: f32, mut y: f32, w: f32) -> f32 {
        let s = ctx.s;
        ctx.section_label(x, y, "Software Update");
        y += 22.0 * s;
        let upd_status_h = if matches!(self.update_status, UpdateStatus::Downloading { .. }) {
            82.0 * s
        } else {
            68.0 * s
        };
        let tog_h = 54.0 * s;
        let upd_card_h = upd_status_h + tog_h * 2.0;
        ctx.draw_card(x, y, w, upd_card_h);
        self.draw_software_update_row(ctx, x, y, w, upd_status_h);
        ctx.draw_divider(x + 16.0 * s, y + upd_status_h, w - 32.0 * s);
        ctx.draw_toggle_row(
            x,
            y + upd_status_h,
            w,
            tog_h,
            "Check for Updates Automatically",
            "Periodically check for new Canopy versions",
            self.cfg.updates.auto_check,
            ToggleKey::AutoCheckUpdates,
            Action::ToggleAutoCheckUpdates,
        );
        ctx.draw_divider(x + 16.0 * s, y + upd_status_h + tog_h, w - 32.0 * s);
        ctx.draw_toggle_row(
            x,
            y + upd_status_h + tog_h,
            w,
            tog_h,
            "Install Updates Automatically",
            "Download and apply verified updates in the background",
            self.cfg.updates.auto_install,
            ToggleKey::AutoInstallUpdates,
            Action::ToggleAutoInstallUpdates,
        );
        y += upd_card_h + 18.0 * s;

        ctx.section_label(x, y, "Emergency Recovery");
        y += 22.0 * s;
        let rec_h = 64.0 * s;
        ctx.draw_card(x, y, w, rec_h);
        let sy = y - ctx.scroll_y;
        draw_text(
            ctx.pm,
            "Restore Windows Taskbar",
            x + 16.0 * s,
            sy + 13.0 * s,
            13.0 * s,
            FontKind::Medium,
            ctx.c.text,
        );
        draw_text(
            ctx.pm,
            "Bring back the native taskbar if Canopy was force-closed",
            x + 16.0 * s,
            sy + 33.0 * s,
            11.5 * s,
            FontKind::Regular,
            ctx.c.text_dim,
        );
        let bw = 132.0 * s;
        let bh = 30.0 * s;
        let bx = x + w - 16.0 * s - bw;
        let by = sy + (rec_h - bh) * 0.5;
        let st = ctx.push_hit(bx, by, bx + bw, by + bh, Action::RestoreTaskbar);
        draw_pill_button(
            ctx.pm,
            bx,
            by,
            bw,
            bh,
            8.0 * s,
            "Restore Taskbar",
            12.0 * s,
            if st.pressed {
                ctx.c.pressed
            } else if st.hovered {
                ctx.c.pill_hover
            } else {
                ctx.c.pill_bg
            },
            ctx.c.text,
        );
        y += rec_h + 18.0 * s;

        ctx.section_label(x, y, "Files & Diagnostics");
        y += 22.0 * s;
        let file_h = 94.0 * s;
        ctx.draw_card(x, y, w, file_h);
        let fsy = y - ctx.scroll_y;
        let cfg_str = config::config_path().to_string_lossy().to_string();
        let fitted_cfg = fit_ellipsis(&cfg_str, 11.5 * s, FontKind::Regular, w - 32.0 * s);
        draw_text(
            ctx.pm,
            "Configuration File",
            x + 16.0 * s,
            fsy + 12.0 * s,
            12.5 * s,
            FontKind::Medium,
            ctx.c.text,
        );
        draw_text(
            ctx.pm,
            &fitted_cfg,
            x + 16.0 * s,
            fsy + 30.0 * s,
            11.5 * s,
            FontKind::Regular,
            ctx.c.text_dim,
        );

        let gap = 8.0 * s;
        let fbw = 120.0 * s;
        let fbh = 28.0 * s;
        let fby = fsy + 52.0 * s;
        let fx1 = x + 16.0 * s;
        let fx2 = fx1 + fbw + gap;
        let fx3 = fx2 + fbw + gap;

        let st1 = ctx.push_hit(fx1, fby, fx1 + fbw, fby + fbh, Action::OpenConfigFile);
        draw_pill_button(
            ctx.pm,
            fx1,
            fby,
            fbw,
            fbh,
            7.0 * s,
            "Open config.json",
            11.5 * s,
            if st1.pressed {
                ctx.c.pressed
            } else if st1.hovered {
                ctx.c.pill_hover
            } else {
                ctx.c.pill_bg
            },
            ctx.c.text,
        );
        let st2 = ctx.push_hit(fx2, fby, fx2 + fbw, fby + fbh, Action::OpenDataFolder);
        draw_pill_button(
            ctx.pm,
            fx2,
            fby,
            fbw,
            fbh,
            7.0 * s,
            "Open Data Folder",
            11.5 * s,
            if st2.pressed {
                ctx.c.pressed
            } else if st2.hovered {
                ctx.c.pill_hover
            } else {
                ctx.c.pill_bg
            },
            ctx.c.text,
        );
        let st3 = ctx.push_hit(fx3, fby, fx3 + fbw, fby + fbh, Action::OpenLogFile);
        draw_pill_button(
            ctx.pm,
            fx3,
            fby,
            fbw,
            fbh,
            7.0 * s,
            "Open Log File",
            11.5 * s,
            if st3.pressed {
                ctx.c.pressed
            } else if st3.hovered {
                ctx.c.pill_hover
            } else {
                ctx.c.pill_bg
            },
            ctx.c.text,
        );
        y += file_h + 18.0 * s;

        ctx.section_label(x, y, "Reset");
        y += 22.0 * s;
        let rst_h = 64.0 * s;
        ctx.draw_card(x, y, w, rst_h);
        let rsy = y - ctx.scroll_y;
        draw_text(
            ctx.pm,
            "Reset Settings to Defaults",
            x + 16.0 * s,
            rsy + 13.0 * s,
            13.0 * s,
            FontKind::Medium,
            ctx.c.text,
        );
        draw_text(
            ctx.pm,
            "Restore default theme, dock pins, menu bar, and hotkeys",
            x + 16.0 * s,
            rsy + 33.0 * s,
            11.5 * s,
            FontKind::Regular,
            ctx.c.text_dim,
        );
        let armed = self
            .confirm_reset_until
            .map(|t| Instant::now() < t)
            .unwrap_or(false);
        let rbw = if armed { 142.0 * s } else { 128.0 * s };
        let rbh = 30.0 * s;
        let rbx = x + w - 16.0 * s - rbw;
        let rby = rsy + (rst_h - rbh) * 0.5;
        let st_rst = ctx.push_hit(rbx, rby, rbx + rbw, rby + rbh, Action::ResetDefaults);
        draw_pill_button(
            ctx.pm,
            rbx,
            rby,
            rbw,
            rbh,
            8.0 * s,
            if armed { "Confirm Reset?" } else { "Reset Defaults" },
            12.0 * s,
            if st_rst.pressed {
                Color::from_rgba8(225, 52, 42, 255)
            } else if armed || st_rst.hovered {
                ctx.c.red
            } else {
                ctx.c.red_soft
            },
            if armed || st_rst.hovered || st_rst.pressed {
                Color::WHITE
            } else {
                ctx.c.red
            },
        );
        y += rst_h;
        y
    }

    fn draw_general_update_banner(
        &self,
        ctx: &mut ContentCtx<'_>,
        x: f32,
        y: f32,
        w: f32,
    ) -> Option<f32> {
        let s = ctx.s;
        let (title, sub, progress_frac, can_install, pill_label) = match &self.update_status {
            UpdateStatus::Available(rel) => (
                format!("Canopy v{} is available", rel.version),
                "A newer version is ready to install".to_string(),
                None,
                true,
                None,
            ),
            UpdateStatus::Downloading {
                version,
                downloaded,
                total,
            } => {
                let frac = total
                    .filter(|&t| t > 0)
                    .map(|t| (*downloaded as f32 / t as f32).clamp(0.0, 1.0))
                    .unwrap_or(0.0);
                let pct = (frac * 100.0).round() as u32;
                (
                    format!("Downloading Canopy v{version}…"),
                    format!("{pct}% complete"),
                    Some(frac),
                    false,
                    None,
                )
            }
            UpdateStatus::Verifying { version } => (
                format!("Updating to Canopy v{version}"),
                "Verifying SHA-256 checksum…".to_string(),
                None,
                false,
                Some("Verifying…"),
            ),
            UpdateStatus::Installing { version } => (
                format!("Updating to Canopy v{version}"),
                "Replacing executable…".to_string(),
                None,
                false,
                Some("Installing…"),
            ),
            UpdateStatus::Restarting { version } => (
                format!("Updating to Canopy v{version}"),
                "Restarting Canopy…".to_string(),
                None,
                false,
                Some("Restarting…"),
            ),
            _ => return None,
        };

        let card_h = 66.0 * s;
        let sy = y - ctx.scroll_y;
        if let Some(rect) = rounded_rect(x, sy, w, card_h, 12.0 * s) {
            fill_path(ctx.pm, &rect, ctx.c.card_bg);
            stroke_path(ctx.pm, &rect, ctx.c.active_nav_border, 1.0 * s);
        }

        let right_reserve = if can_install {
            132.0 * s
        } else if progress_frac.is_some() {
            160.0 * s
        } else {
            124.0 * s
        };
        let text_max_w = (w - 32.0 * s - right_reserve).max(80.0 * s);
        let fitted_title = fit_ellipsis(&title, 13.0 * s, FontKind::Bold, text_max_w);
        let fitted_sub = fit_ellipsis(&sub, 11.2 * s, FontKind::Regular, text_max_w);
        draw_text(
            ctx.pm,
            &fitted_title,
            x + 16.0 * s,
            sy + 14.0 * s,
            13.0 * s,
            FontKind::Bold,
            ctx.c.text,
        );
        draw_text(
            ctx.pm,
            &fitted_sub,
            x + 16.0 * s,
            sy + 35.0 * s,
            11.2 * s,
            FontKind::Regular,
            ctx.c.text_dim,
        );

        if can_install {
            let bw = 108.0 * s;
            let bh = 30.0 * s;
            let bx = x + w - 16.0 * s - bw;
            let by = sy + (card_h - bh) * 0.5;
            let st = ctx.push_hit(bx, by, bx + bw, by + bh, Action::InstallUpdate);
            draw_pill_button(
                ctx.pm,
                bx,
                by,
                bw,
                bh,
                8.0 * s,
                "Update Now",
                12.0 * s,
                if st.pressed {
                    Color::from_rgba8(8, 114, 224, 255)
                } else if st.hovered {
                    ctx.c.accent_hover
                } else {
                    ctx.c.accent
                },
                Color::WHITE,
            );
        } else if let Some(frac) = progress_frac {
            let bar_w = 136.0 * s;
            let bar_h = 6.0 * s;
            let bx = x + w - 16.0 * s - bar_w;
            let by = sy + (card_h - bar_h) * 0.5;
            if let Some(track) = rounded_rect(bx, by, bar_w, bar_h, bar_h * 0.5) {
                fill_path(ctx.pm, &track, ctx.c.toggle_off);
            }
            let fw = (bar_w * frac).max(bar_h);
            if let Some(fill) = rounded_rect(bx, by, fw, bar_h, bar_h * 0.5) {
                fill_path(ctx.pm, &fill, ctx.c.accent);
            }
        } else if let Some(label) = pill_label {
            let bw = 100.0 * s;
            let bh = 28.0 * s;
            let bx = x + w - 16.0 * s - bw;
            let by = sy + (card_h - bh) * 0.5;
            draw_pill_button(
                ctx.pm,
                bx,
                by,
                bw,
                bh,
                8.0 * s,
                label,
                11.5 * s,
                ctx.c.pill_bg,
                ctx.c.text_dim,
            );
        }

        Some(card_h)
    }

    fn draw_software_update_row(
        &self,
        ctx: &mut ContentCtx<'_>,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
    ) {
        let s = ctx.s;
        let sy = y - ctx.scroll_y;
        let title = format!("Canopy v{}", updater::CURRENT_VERSION);

        let (sub, is_error, progress_frac) = match &self.update_status {
            UpdateStatus::Idle => (None, false, None),
            UpdateStatus::Checking => (Some("Checking for updates…".to_string()), false, None),
            UpdateStatus::UpToDate => (
                Some("You are running the latest version".to_string()),
                false,
                None,
            ),
            UpdateStatus::Available(rel) => (
                Some(format!("Version {} is available to install", rel.version)),
                false,
                None,
            ),
            UpdateStatus::Downloading {
                version,
                downloaded,
                total,
            } => {
                let dl_mb = *downloaded as f64 / (1024.0 * 1024.0);
                let msg = if let Some(tot) = total.filter(|&t| t > 0) {
                    let tot_mb = tot as f64 / (1024.0 * 1024.0);
                    let pct = ((*downloaded as f64 / tot as f64) * 100.0).round() as u32;
                    format!("Downloading v{version}… {dl_mb:.1} / {tot_mb:.1} MB ({pct}%)")
                } else {
                    format!("Downloading v{version}… {dl_mb:.1} MB")
                };
                let frac = total
                    .filter(|&t| t > 0)
                    .map(|t| (*downloaded as f32 / t as f32).clamp(0.0, 1.0))
                    .unwrap_or(0.0);
                (Some(msg), false, Some(frac))
            }
            UpdateStatus::Verifying { version } => (
                Some(format!("Verifying v{version} SHA-256 checksum…")),
                false,
                None,
            ),
            UpdateStatus::Installing { version } => (
                Some(format!("Installing Canopy v{version}…")),
                false,
                None,
            ),
            UpdateStatus::Restarting { version } => (
                Some(format!("Restarting into Canopy v{version}…")),
                false,
                None,
            ),
            UpdateStatus::Error(err) => (Some(err.clone()), true, None),
        };

        let right_reserve = match &self.update_status {
            UpdateStatus::Available(_) => 196.0 * s,
            UpdateStatus::Idle | UpdateStatus::UpToDate | UpdateStatus::Error(_) => 156.0 * s,
            _ => 126.0 * s,
        };
        let text_max_w = (w - 32.0 * s - right_reserve).max(90.0 * s);

        if let Some(sub_text) = sub {
            let fitted_sub = fit_ellipsis(&sub_text, 11.5 * s, FontKind::Regular, text_max_w);
            draw_text(
                ctx.pm,
                &title,
                x + 16.0 * s,
                sy + 14.0 * s,
                13.0 * s,
                FontKind::Medium,
                ctx.c.text,
            );
            draw_text(
                ctx.pm,
                &fitted_sub,
                x + 16.0 * s,
                sy + 34.0 * s,
                11.5 * s,
                FontKind::Regular,
                if is_error { ctx.c.red } else { ctx.c.text_dim },
            );
        } else {
            draw_text_vcentered(
                ctx.pm,
                &title,
                x + 16.0 * s,
                sy + h * 0.5,
                13.0 * s,
                FontKind::Medium,
                ctx.c.text,
            );
        }

        let bh = 30.0 * s;
        let by = sy + if progress_frac.is_some() { 16.0 * s } else { (h - bh) * 0.5 };
        match &self.update_status {
            UpdateStatus::Idle | UpdateStatus::UpToDate | UpdateStatus::Error(_) => {
                let bw = 138.0 * s;
                let bx = x + w - 16.0 * s - bw;
                let st = ctx.push_hit(bx, by, bx + bw, by + bh, Action::CheckForUpdates);
                draw_pill_button(
                    ctx.pm,
                    bx,
                    by,
                    bw,
                    bh,
                    8.0 * s,
                    "Check for Updates",
                    12.0 * s,
                    if st.pressed {
                        ctx.c.pressed
                    } else if st.hovered {
                        ctx.c.pill_hover
                    } else {
                        ctx.c.pill_bg
                    },
                    ctx.c.text,
                );
            }
            UpdateStatus::Checking => {
                let bw = 104.0 * s;
                let bx = x + w - 16.0 * s - bw;
                draw_pill_button(
                    ctx.pm,
                    bx,
                    by,
                    bw,
                    bh,
                    8.0 * s,
                    "Checking…",
                    12.0 * s,
                    ctx.c.pill_bg,
                    ctx.c.text_dim,
                );
            }
            UpdateStatus::Available(_) => {
                let upd_w = 106.0 * s;
                let notes_w = 66.0 * s;
                let gap = 8.0 * s;
                let upd_x = x + w - 16.0 * s - upd_w;
                let notes_x = upd_x - gap - notes_w;

                let st_n = ctx.push_hit(notes_x, by, notes_x + notes_w, by + bh, Action::OpenReleasePage);
                draw_pill_button(
                    ctx.pm,
                    notes_x,
                    by,
                    notes_w,
                    bh,
                    8.0 * s,
                    "Notes",
                    12.0 * s,
                    if st_n.pressed {
                        ctx.c.pressed
                    } else if st_n.hovered {
                        ctx.c.pill_hover
                    } else {
                        ctx.c.pill_bg
                    },
                    ctx.c.text,
                );

                let st_u = ctx.push_hit(upd_x, by, upd_x + upd_w, by + bh, Action::InstallUpdate);
                draw_pill_button(
                    ctx.pm,
                    upd_x,
                    by,
                    upd_w,
                    bh,
                    8.0 * s,
                    "Update Now",
                    12.0 * s,
                    if st_u.pressed {
                        Color::from_rgba8(8, 114, 224, 255)
                    } else if st_u.hovered {
                        ctx.c.accent_hover
                    } else {
                        ctx.c.accent
                    },
                    Color::WHITE,
                );
            }
            UpdateStatus::Downloading { .. } => {
                let bw = 108.0 * s;
                let bx = x + w - 16.0 * s - bw;
                draw_pill_button(
                    ctx.pm,
                    bx,
                    by,
                    bw,
                    bh,
                    8.0 * s,
                    "Downloading…",
                    11.5 * s,
                    ctx.c.pill_bg,
                    ctx.c.text_dim,
                );
                if let Some(frac) = progress_frac {
                    let bar_x = x + 16.0 * s;
                    let bar_w = w - 32.0 * s;
                    let bar_h = 5.0 * s;
                    let bar_y = sy + h - 16.0 * s;
                    if let Some(tr) = rounded_rect(bar_x, bar_y, bar_w, bar_h, bar_h * 0.5) {
                        fill_path(ctx.pm, &tr, ctx.c.toggle_off);
                    }
                    let fw = (bar_w * frac).max(bar_h);
                    if let Some(fl) = rounded_rect(bar_x, bar_y, fw, bar_h, bar_h * 0.5) {
                        fill_path(ctx.pm, &fl, ctx.c.accent);
                    }
                }
            }
            UpdateStatus::Verifying { .. }
            | UpdateStatus::Installing { .. }
            | UpdateStatus::Restarting { .. } => {
                let label = match &self.update_status {
                    UpdateStatus::Verifying { .. } => "Verifying…",
                    UpdateStatus::Installing { .. } => "Installing…",
                    _ => "Restarting…",
                };
                let bw = 108.0 * s;
                let bx = x + w - 16.0 * s - bw;
                draw_pill_button(
                    ctx.pm,
                    bx,
                    by,
                    bw,
                    bh,
                    8.0 * s,
                    label,
                    11.5 * s,
                    ctx.c.pill_bg,
                    ctx.c.text_dim,
                );
            }
        }
    }
}

struct ContentCtx<'a> {
    pm: &'a mut Pixmap,
    s: f32,
    c: &'a LauncherColors,
    hits: &'a mut Vec<HitRect>,
    hovered_id: Option<u32>,
    pressed_id: Option<u32>,
    next_id: u32,
    scroll_y: f32,
    toggle_anim: &'a HashMap<ToggleKey, f32>,
    pin_icon_cache: &'a mut HashMap<String, Pixmap>,
}

impl<'a> ContentCtx<'a> {
    fn push_hit(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, action: Action) -> BtnInteraction {
        let id = self.next_id;
        self.next_id += 1;
        let hovered = self.hovered_id == Some(id);
        let pressed = self.pressed_id == Some(id) && hovered;
        self.hits.push(HitRect {
            x0,
            y0,
            x1,
            y1,
            action,
            id,
        });
        BtnInteraction { hovered, pressed }
    }

    fn section_label(&mut self, x: f32, y: f32, text: &str) {
        let sy = y - self.scroll_y;
        draw_text(
            self.pm,
            text,
            x + 4.0 * self.s,
            sy + 2.0 * self.s,
            12.0 * self.s,
            FontKind::Bold,
            self.c.text_dim,
        );
    }

    fn draw_card(&mut self, x: f32, y: f32, w: f32, h: f32) {
        let sy = y - self.scroll_y;
        let r = 12.0 * self.s;
        if !self.c.is_dark {
            // Subtle 2-layer lift shadow in light mode (better-ui shadow recipe)
            if let Some(sh2) = rounded_rect(x, sy + 2.0 * self.s, w, h, r) {
                fill_path(self.pm, &sh2, Color::from_rgba8(0, 0, 0, 7));
            }
            if let Some(sh1) = rounded_rect(x, sy + 1.0 * self.s, w, h, r) {
                fill_path(self.pm, &sh1, Color::from_rgba8(0, 0, 0, 10));
            }
        }
        if let Some(rect) = rounded_rect(x, sy, w, h, r) {
            fill_path(self.pm, &rect, self.c.card_bg);
            stroke_path(self.pm, &rect, self.c.card_border, 1.0 * self.s);
        }
    }

    fn draw_divider(&mut self, x: f32, y: f32, w: f32) {
        let sy = y - self.scroll_y;
        if let Some(d) = rounded_rect(x, sy, w, 1.0 * self.s, 0.0) {
            fill_path(self.pm, &d, self.c.divider);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_toggle_row(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        title: &str,
        sub: &str,
        on: bool,
        toggle_key: ToggleKey,
        action: Action,
    ) {
        let s = self.s;
        let sy = y - self.scroll_y;
        let tw = 40.0 * s;
        let th = 22.0 * s;
        let tx = x + w - 16.0 * s - tw;
        let ty = sy + (h - th) * 0.5;
        let st = self.push_hit(x, sy, x + w, sy + h, action);

        if st.hovered || st.pressed {
            if let Some(hl) = rounded_rect(x + 4.0 * s, sy + 4.0 * s, w - 8.0 * s, h - 8.0 * s, 8.0 * s) {
                fill_path(self.pm, &hl, if st.pressed { self.c.pressed } else { self.c.hover });
            }
        }

        if sub.is_empty() {
            draw_text_vcentered(
                self.pm,
                title,
                x + 16.0 * s,
                sy + h * 0.5,
                13.0 * s,
                FontKind::Medium,
                self.c.text,
            );
        } else {
            draw_text(
                self.pm,
                title,
                x + 16.0 * s,
                sy + h * 0.5 - 15.5 * s,
                13.0 * s,
                FontKind::Medium,
                self.c.text,
            );
            let fitted = fit_ellipsis(sub, 11.2 * s, FontKind::Regular, w - 90.0 * s);
            draw_text(
                self.pm,
                &fitted,
                x + 16.0 * s,
                sy + h * 0.5 + 3.0 * s,
                11.2 * s,
                FontKind::Regular,
                self.c.text_dim,
            );
        }

        let t = self
            .toggle_anim
            .get(&toggle_key)
            .copied()
            .unwrap_or(if on { 1.0 } else { 0.0 })
            .clamp(0.0, 1.0);
        self.draw_toggle_switch(tx, ty, tw, th, t, 1.0);
    }

    fn draw_toggle_switch(&mut self, tx: f32, ty: f32, tw: f32, th: f32, t: f32, alpha_scale: f32) {
        let s = self.s;
        let t = t.clamp(0.0, 1.0);
        let a = alpha_scale.clamp(0.0, 1.0);
        let raw_track = lerp_color(self.c.toggle_off, self.c.accent, t);
        let track_col = Color::from_rgba(
            raw_track.red(),
            raw_track.green(),
            raw_track.blue(),
            raw_track.alpha() * a,
        )
        .unwrap_or(raw_track);
        if let Some(tr) = rounded_rect(tx, ty, tw, th, th * 0.5) {
            fill_path(self.pm, &tr, track_col);
            if t < 0.99 {
                let border_col = Color::from_rgba(
                    self.c.card_border.red(),
                    self.c.card_border.green(),
                    self.c.card_border.blue(),
                    self.c.card_border.alpha() * (1.0 - t) * a,
                )
                .unwrap_or(self.c.card_border);
                stroke_path(self.pm, &tr, border_col, 0.8 * s);
            }
        }
        let knob_r = 8.5 * s;
        let off_cx = tx + 2.5 * s + knob_r;
        let on_cx = tx + tw - 2.5 * s - knob_r;
        let knob_cx = off_cx + (on_cx - off_cx) * t;
        let knob_cy = ty + th * 0.5;
        if let Some(sh) = circle(knob_cx, knob_cy + 0.8 * s, knob_r) {
            fill_path(self.pm, &sh, Color::from_rgba8(0, 0, 0, (42.0 * a) as u8));
        }
        if let Some(kb) = circle(knob_cx, knob_cy, knob_r) {
            fill_path(
                self.pm,
                &kb,
                Color::from_rgba(1.0, 1.0, 1.0, a).unwrap_or(Color::WHITE),
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_segmented_row(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        title: &str,
        sub: &str,
        options: &[(&str, Action)],
        active_idx: usize,
    ) {
        let s = self.s;
        let sy = y - self.scroll_y;

        draw_text(
            self.pm,
            title,
            x + 16.0 * s,
            sy + h * 0.5 - 15.5 * s,
            13.0 * s,
            FontKind::Medium,
            self.c.text,
        );
        draw_text(
            self.pm,
            sub,
            x + 16.0 * s,
            sy + h * 0.5 + 3.0 * s,
            11.2 * s,
            FontKind::Regular,
            self.c.text_dim,
        );

        let seg_w = if options.len() == 2 { 168.0 * s } else { 222.0 * s };
        let seg_h = 28.0 * s;
        let sx = x + w - 16.0 * s - seg_w;
        let seg_y = sy + (h - seg_h) * 0.5;
        // Concentric: outer r=8, inset=2, inner pill r=6
        if let Some(bg) = rounded_rect(sx, seg_y, seg_w, seg_h, 8.0 * s) {
            fill_path(self.pm, &bg, self.c.pill_bg);
            stroke_path(self.pm, &bg, self.c.card_border, 0.8 * s);
        }

        let item_w = (seg_w - 4.0 * s) / (options.len().max(1) as f32);
        for (i, (label, act)) in options.iter().enumerate() {
            let ix = sx + 2.0 * s + (i as f32) * item_w;
            let iy = seg_y + 2.0 * s;
            let ih = seg_h - 4.0 * s;
            let active = i == active_idx;
            let st = self.push_hit(ix, iy, ix + item_w, iy + ih, *act);
            if active || st.hovered || st.pressed {
                let col = if active {
                    self.c.accent
                } else if st.pressed {
                    self.c.pressed
                } else {
                    self.c.hover
                };
                if let Some(pill) = rounded_rect(ix, iy, item_w, ih, 6.0 * s) {
                    fill_path(self.pm, &pill, col);
                }
            }
            let (lw, _) = measure(label, 11.5 * s, FontKind::Medium);
            draw_text_vcentered(
                self.pm,
                label,
                ix + (item_w - lw) * 0.5,
                iy + ih * 0.5,
                11.5 * s,
                FontKind::Medium,
                if active { Color::WHITE } else { self.c.text },
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_slider_row(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        _h: f32,
        title: &str,
        value_label: &str,
        frac: f32,
        kind: SliderKind,
        is_dragging: bool,
    ) {
        let s = self.s;
        let sy = y - self.scroll_y;
        draw_text(
            self.pm,
            title,
            x + 16.0 * s,
            sy + 12.0 * s,
            13.0 * s,
            FontKind::Medium,
            self.c.text,
        );
        let (vw, _) = measure(value_label, 12.0 * s, FontKind::Medium);
        draw_text(
            self.pm,
            value_label,
            x + w - 16.0 * s - vw,
            sy + 12.5 * s,
            12.0 * s,
            FontKind::Medium,
            self.c.accent,
        );

        let track_x0 = x + 16.0 * s;
        let track_x1 = x + w - 16.0 * s;
        let track_w = (track_x1 - track_x0).max(10.0);
        let track_h = 5.0 * s;
        let track_y = sy + 37.5 * s;
        let st = self.push_hit(
            track_x0 - 8.0 * s,
            track_y - 10.0 * s,
            track_x1 + 8.0 * s,
            track_y + 15.0 * s,
            Action::SetSlider(kind, track_x0, track_x1),
        );

        if let Some(bg) = rounded_rect(track_x0, track_y, track_w, track_h, track_h * 0.5) {
            fill_path(self.pm, &bg, self.c.toggle_off);
        }
        let clamped_frac = frac.clamp(0.0, 1.0);
        let fill_w = (track_w * clamped_frac).max(track_h);
        if let Some(fl) = rounded_rect(track_x0, track_y, fill_w, track_h, track_h * 0.5) {
            fill_path(self.pm, &fl, self.c.accent);
        }
        let knob_cx = track_x0 + track_w * clamped_frac;
        let knob_cy = track_y + track_h * 0.5;
        let active = st.hovered || st.pressed || is_dragging;
        if active {
            if let Some(halo) = circle(knob_cx, knob_cy, 12.0 * s) {
                fill_path(self.pm, &halo, Color::from_rgba8(10, 132, 255, 55));
            }
        }
        let knob_r = if is_dragging || st.pressed {
            8.5 * s
        } else if st.hovered {
            8.2 * s
        } else {
            7.6 * s
        };
        if let Some(sh) = circle(knob_cx, knob_cy + 1.0 * s, knob_r + 0.3 * s) {
            fill_path(self.pm, &sh, Color::from_rgba8(0, 0, 0, 56));
        }
        if let Some(kb) = circle(knob_cx, knob_cy, knob_r) {
            fill_path(self.pm, &kb, Color::WHITE);
            stroke_path(self.pm, &kb, Color::from_rgba8(0, 0, 0, 32), 0.8 * s);
        }
    }
}

// ---------------------------------------------------------------------------
// Drawing & Optical Typography Helpers
// ---------------------------------------------------------------------------

#[inline]
fn draw_text_vcentered(
    pm: &mut Pixmap,
    text: &str,
    x: f32,
    center_y: f32,
    px: f32,
    kind: FontKind,
    color: Color,
) -> f32 {
    let (ascent, _) = line_metrics(px, kind);
    let cap_h = ascent * 0.72;
    let top_y = center_y + cap_h * 0.5 - ascent;
    draw_text(pm, text, x, top_y, px, kind, color)
}

#[derive(Clone, Copy)]
enum ActionIcon {
    Play,
    Stop,
    Restart,
    Plus,
    Up,
    Down,
    Close,
    Image,
}

#[allow(clippy::too_many_arguments)]
fn draw_pill_button(
    pm: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    label: &str,
    font_px: f32,
    bg: Color,
    fg: Color,
) {
    if let Some(rect) = rounded_rect(x, y, w, h, r) {
        fill_path(pm, &rect, bg);
    }
    let (tw, _) = measure(label, font_px, FontKind::Medium);
    draw_text_vcentered(
        pm,
        label,
        x + (w - tw) * 0.5,
        y + h * 0.5,
        font_px,
        FontKind::Medium,
        fg,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_icon_pill_button(
    pm: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    label: &str,
    font_px: f32,
    bg: Color,
    fg: Color,
    scale: f32,
    icon: ActionIcon,
) {
    if let Some(rect) = rounded_rect(x, y, w, h, r) {
        fill_path(pm, &rect, bg);
    }
    let icon_sz = (12.0 * scale).round().max(8.0);
    let gap = 5.0 * scale;
    let (tw, _) = measure(label, font_px, FontKind::Medium);
    let content_w = icon_sz + gap + tw;
    // Optical nudge: -1px toward icon side so icon+text visually balances
    let start_x = x + (w - content_w) * 0.5 - 1.0 * scale;
    let icon_y = y + (h - icon_sz) * 0.5;
    draw_action_icon_ssaa(pm, icon, start_x, icon_y, icon_sz, scale, fg);
    draw_text_vcentered(
        pm,
        label,
        start_x + icon_sz + gap,
        y + h * 0.5,
        font_px,
        FontKind::Medium,
        fg,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_icon_only_button(
    pm: &mut Pixmap,
    x: f32,
    y: f32,
    sz: f32,
    r: f32,
    bg: Color,
    fg: Color,
    scale: f32,
    icon: ActionIcon,
) {
    if let Some(rect) = rounded_rect(x, y, sz, sz, r) {
        fill_path(pm, &rect, bg);
    }
    let icon_sz = (sz * 0.52).round().max(8.0);
    let ix = x + (sz - icon_sz) * 0.5;
    let iy = y + (sz - icon_sz) * 0.5;
    draw_action_icon_ssaa(pm, icon, ix, iy, icon_sz, scale, fg);
}

fn draw_action_icon_ssaa(
    pm: &mut Pixmap,
    icon: ActionIcon,
    x: f32,
    y: f32,
    sz: f32,
    scale: f32,
    col: Color,
) {
    let px = sz.round().max(8.0) as u32;
    let k = 4.0;
    let u = px as f32 * k;
    let stroke_w = 1.75 * scale * k;
    draw_ssaa_4x(pm, x.round() as i32, y.round() as i32, px, px, |hi| match icon {
        ActionIcon::Play => {
            // Play triangle shifted +1*scale*k toward its point for optical centering
            let ox = 1.0 * scale * k;
            let mut pb = PathBuilder::new();
            pb.move_to(u * 0.25 + ox, u * 0.16);
            pb.line_to(u * 0.80 + ox, u * 0.50);
            pb.line_to(u * 0.25 + ox, u * 0.84);
            pb.close();
            if let Some(p) = pb.finish() {
                fill_path(hi, &p, col);
            }
        }
        ActionIcon::Stop => {
            if let Some(p) = rounded_rect(u * 0.22, u * 0.22, u * 0.56, u * 0.56, u * 0.12) {
                fill_path(hi, &p, col);
            }
        }
        ActionIcon::Restart => {
            let cx = u * 0.50;
            let cy = u * 0.50;
            let rad = u * 0.33;
            let mut pb = PathBuilder::new();
            let steps = 20;
            for i in 0..=steps {
                let deg = -55.0 + (i as f32 / steps as f32) * 290.0;
                let a = deg.to_radians();
                let px_i = cx + a.cos() * rad;
                let py_i = cy + a.sin() * rad;
                if i == 0 {
                    pb.move_to(px_i, py_i);
                } else {
                    pb.line_to(px_i, py_i);
                }
            }
            if let Some(arc) = pb.finish() {
                stroke_path_round(hi, &arc, col, stroke_w * 0.9);
            }
            // Arrow head at -55 deg
            let a_end = (-55.0f32).to_radians();
            let hx = cx + a_end.cos() * rad;
            let hy = cy + a_end.sin() * rad;
            let mut ah = PathBuilder::new();
            ah.move_to(hx - u * 0.16, hy - u * 0.02);
            ah.line_to(hx + u * 0.04, hy + u * 0.04);
            ah.line_to(hx + u * 0.02, hy - u * 0.16);
            if let Some(ahp) = ah.finish() {
                stroke_path_round(hi, &ahp, col, stroke_w * 0.9);
            }
        }
        ActionIcon::Plus => {
            let mut pb = PathBuilder::new();
            pb.move_to(u * 0.5, u * 0.18);
            pb.line_to(u * 0.5, u * 0.82);
            pb.move_to(u * 0.18, u * 0.5);
            pb.line_to(u * 0.82, u * 0.5);
            if let Some(p) = pb.finish() {
                stroke_path_round(hi, &p, col, stroke_w);
            }
        }
        ActionIcon::Up => {
            let mut pb = PathBuilder::new();
            pb.move_to(u * 0.5, u * 0.20);
            pb.line_to(u * 0.5, u * 0.80);
            pb.move_to(u * 0.24, u * 0.45);
            pb.line_to(u * 0.5, u * 0.20);
            pb.line_to(u * 0.76, u * 0.45);
            if let Some(p) = pb.finish() {
                stroke_path_round(hi, &p, col, stroke_w);
            }
        }
        ActionIcon::Down => {
            let mut pb = PathBuilder::new();
            pb.move_to(u * 0.5, u * 0.20);
            pb.line_to(u * 0.5, u * 0.80);
            pb.move_to(u * 0.24, u * 0.55);
            pb.line_to(u * 0.5, u * 0.80);
            pb.line_to(u * 0.76, u * 0.55);
            if let Some(p) = pb.finish() {
                stroke_path_round(hi, &p, col, stroke_w);
            }
        }
        ActionIcon::Close => {
            let mut pb = PathBuilder::new();
            pb.move_to(u * 0.24, u * 0.24);
            pb.line_to(u * 0.76, u * 0.76);
            pb.move_to(u * 0.76, u * 0.24);
            pb.line_to(u * 0.24, u * 0.76);
            if let Some(p) = pb.finish() {
                stroke_path_round(hi, &p, col, stroke_w);
            }
        }
        ActionIcon::Image => {
            if let Some(frame) = rounded_rect(u * 0.16, u * 0.20, u * 0.68, u * 0.60, u * 0.12) {
                stroke_path(hi, &frame, col, stroke_w * 0.85);
            }
            if let Some(sun) = circle(u * 0.34, u * 0.38, u * 0.065) {
                fill_path(hi, &sun, col);
            }
            let mut pb = PathBuilder::new();
            pb.move_to(u * 0.22, u * 0.72);
            pb.line_to(u * 0.44, u * 0.50);
            pb.line_to(u * 0.56, u * 0.62);
            pb.line_to(u * 0.66, u * 0.52);
            pb.line_to(u * 0.78, u * 0.72);
            pb.close();
            if let Some(peaks) = pb.finish() {
                fill_path(hi, &peaks, col);
            }
        }
    });
}

pub(crate) fn render_canopy_logo(px: u32, scale: f32) -> Option<Pixmap> {
    let mut pm = Pixmap::new(px, px)?;
    let k = 4.0;
    let u = px as f32 * k;
    draw_ssaa_4x(&mut pm, 0, 0, px, px, |hi| {
        if let Some(bg) = rounded_rect(u * 0.03, u * 0.03, u * 0.94, u * 0.94, u * 0.24) {
            fill_path(hi, &bg, Color::from_rgba8(20, 25, 34, 255));
            stroke_path(hi, &bg, Color::from_rgba8(255, 255, 255, 58), 1.0 * scale * k);
        }
        let arch_h = u * 0.12;
        if let Some(arch) = rounded_rect(u * 0.20, u * 0.21, u * 0.60, arch_h, arch_h * 0.5) {
            fill_path(hi, &arch, Color::from_rgba8(10, 132, 255, 255));
        }
        let tx0 = u * 0.25;
        let ty0 = u * 0.41;
        let tw = u * 0.21;
        let th = u * 0.17;
        let gap = u * 0.08;
        let cols = [
            Color::from_rgba8(100, 210, 255, 245),
            Color::from_rgba8(10, 132, 255, 245),
            Color::from_rgba8(94, 92, 230, 235),
            Color::from_rgba8(100, 210, 255, 235),
        ];
        for idx in 0..4 {
            let col = (idx % 2) as f32;
            let row = (idx / 2) as f32;
            if let Some(p) = rounded_rect(
                tx0 + col * (tw + gap),
                ty0 + row * (th + gap),
                tw,
                th,
                u * 0.055,
            ) {
                fill_path(hi, &p, cols[idx]);
            }
        }
    });
    Some(pm)
}

#[allow(clippy::too_many_arguments)]
fn draw_tab_icon(
    pm: &mut Pixmap,
    tab: Tab,
    x: f32,
    y: f32,
    sz: f32,
    scale: f32,
    col: Color,
    active: bool,
) {
    let px = sz.round().max(12.0) as u32;
    let k = 4.0;
    let u = px as f32 * k;
    // Match icon stroke to adjacent text weight: 1.5px Medium (inactive) vs 2.0px Bold (active)
    let sw = if active { 2.0 } else { 1.5 } * scale * k;

    draw_ssaa_4x(pm, x.round() as i32, y.round() as i32, px, px, |hi| match tab {
        Tab::General => {
            let th = u * 0.26;
            if active {
                if let Some(t1) = rounded_rect(u * 0.12, u * 0.18, u * 0.76, th, th * 0.5) {
                    fill_path(hi, &t1, col);
                }
                if let Some(k1) = circle(u * 0.74, u * 0.31, u * 0.09) {
                    fill_path(hi, &k1, Color::WHITE);
                }
                if let Some(t2) = rounded_rect(u * 0.12, u * 0.56, u * 0.76, th, th * 0.5) {
                    stroke_path(hi, &t2, col, sw * 0.85);
                }
                if let Some(k2) = circle(u * 0.26, u * 0.69, u * 0.08) {
                    fill_path(hi, &k2, col);
                }
            } else {
                if let Some(t1) = rounded_rect(u * 0.12, u * 0.18, u * 0.76, th, th * 0.5) {
                    stroke_path(hi, &t1, col, sw * 0.85);
                }
                if let Some(k1) = circle(u * 0.74, u * 0.31, u * 0.07) {
                    fill_path(hi, &k1, col);
                }
                if let Some(t2) = rounded_rect(u * 0.12, u * 0.56, u * 0.76, th, th * 0.5) {
                    stroke_path(hi, &t2, col, sw * 0.85);
                }
                if let Some(k2) = circle(u * 0.26, u * 0.69, u * 0.07) {
                    fill_path(hi, &k2, col);
                }
            }
        }
        Tab::Dock => {
            if let Some(tray) = rounded_rect(u * 0.08, u * 0.56, u * 0.84, u * 0.30, u * 0.14) {
                if active {
                    fill_path(hi, &tray, col);
                } else {
                    stroke_path_round(hi, &tray, col, sw);
                }
            }
            for i in 0..3 {
                let bx = u * (0.20 + i as f32 * 0.22);
                if let Some(sq) = rounded_rect(bx, u * 0.20, u * 0.16, u * 0.22, u * 0.05) {
                    if active {
                        fill_path(hi, &sq, col);
                    } else {
                        stroke_path_round(hi, &sq, col, sw * 0.8);
                    }
                }
            }
        }
        Tab::MenuBar => {
            if let Some(frame) = rounded_rect(u * 0.09, u * 0.16, u * 0.82, u * 0.68, u * 0.14) {
                stroke_path_round(hi, &frame, col, sw);
            }
            if let Some(bar) = rounded_rect(u * 0.12, u * 0.19, u * 0.76, u * 0.21, u * 0.09) {
                if active {
                    fill_path(hi, &bar, col);
                } else {
                    let mut pb = PathBuilder::new();
                    pb.move_to(u * 0.11, u * 0.40);
                    pb.line_to(u * 0.89, u * 0.40);
                    if let Some(line) = pb.finish() {
                        stroke_path_round(hi, &line, col, sw * 0.85);
                    }
                }
            }
        }
        Tab::Notch => {
            if let Some(frame) = rounded_rect(u * 0.09, u * 0.16, u * 0.82, u * 0.68, u * 0.14) {
                stroke_path_round(hi, &frame, col, sw);
            }
            let (nw, nh) = if active { (0.44, 0.24) } else { (0.38, 0.20) };
            let nx = (1.0 - nw) * 0.5;
            if let Some(pill) = rounded_rect(u * nx, u * 0.18, u * nw, u * nh, u * (nh * 0.48)) {
                fill_path(hi, &pill, col);
            }
        }
        Tab::Shortcuts => {
            if let Some(cap) = rounded_rect(u * 0.10, u * 0.18, u * 0.80, u * 0.64, u * 0.16) {
                if active {
                    fill_path(hi, &cap, col);
                    if let Some(bar) = rounded_rect(u * 0.30, u * 0.58, u * 0.40, u * 0.10, u * 0.05) {
                        fill_path(hi, &bar, Color::WHITE);
                    }
                } else {
                    stroke_path_round(hi, &cap, col, sw);
                    if let Some(bar) = rounded_rect(u * 0.30, u * 0.58, u * 0.40, u * 0.09, u * 0.045) {
                        fill_path(hi, &bar, col);
                    }
                }
            }
        }
        Tab::System => {
            if let Some(scr) = rounded_rect(u * 0.11, u * 0.14, u * 0.78, u * 0.54, u * 0.11) {
                if active {
                    fill_path(hi, &scr, col);
                } else {
                    stroke_path_round(hi, &scr, col, sw);
                }
            }
            let mut pb = PathBuilder::new();
            pb.move_to(u * 0.50, u * 0.68);
            pb.line_to(u * 0.50, u * 0.84);
            pb.move_to(u * 0.30, u * 0.84);
            pb.line_to(u * 0.70, u * 0.84);
            if let Some(stand) = pb.finish() {
                stroke_path_round(hi, &stand, col, sw);
            }
        }
    });
}

fn left_rounded_rect(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<tiny_skia::Path> {
    let r = r.min(w * 0.5).min(h * 0.5).max(0.0);
    let k = 0.552_284_8 * r;
    let x1 = x + w;
    let y1 = y + h;
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x1, y);
    pb.line_to(x1, y1);
    pb.line_to(x + r, y1);
    pb.cubic_to(x + r - k, y1, x, y1 - r + k, x, y1 - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
    pb.finish()
}

fn paint_vertical_fade(pm: &mut Pixmap, bg: Color, y_start: i32, height: i32, fade_out_down: bool) {
    if height <= 0 {
        return;
    }
    let pw = pm.width() as i32;
    let ph = pm.height() as i32;
    let data = pm.data_mut();
    let br = (bg.red() * 255.0).round() as u32;
    let bg_g = (bg.green() * 255.0).round() as u32;
    let bb = (bg.blue() * 255.0).round() as u32;

    for i in 0..height {
        let py = y_start + i;
        if py < 0 || py >= ph {
            continue;
        }
        let t = (i as f32 + 0.5) / (height as f32);
        let alpha_f = if fade_out_down {
            (1.0 - t) * (1.0 - t)
        } else {
            t * t
        };
        let sa = (alpha_f * 255.0).round().clamp(0.0, 255.0) as u32;
        if sa == 0 {
            continue;
        }
        let sr = (br * sa + 127) / 255;
        let sg = (bg_g * sa + 127) / 255;
        let sb = (bb * sa + 127) / 255;
        let inv = 255 - sa;
        let row_off = (py as usize) * (pw as usize) * 4;
        for px in 0..pw as usize {
            let idx = row_off + px * 4;
            if data[idx + 3] == 0 {
                continue;
            }
            data[idx] = (sr + (data[idx] as u32 * inv + 127) / 255).min(255) as u8;
            data[idx + 1] = (sg + (data[idx + 1] as u32 * inv + 127) / 255).min(255) as u8;
            data[idx + 2] = (sb + (data[idx + 2] as u32 * inv + 127) / 255).min(255) as u8;
        }
    }
}

// ---------------------------------------------------------------------------
// Win32 Window Procedure
// ---------------------------------------------------------------------------

unsafe extern "system" fn launcher_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_APP_FRAME => {
            frameclock::mark_consumed();
            let keep = LAUNCHER.with(|l| {
                let Ok(mut guard) = l.try_borrow_mut() else {
                    return false;
                };
                let Some(s) = guard.as_mut() else {
                    return false;
                };
                let now = Instant::now();
                let dt = now
                    .duration_since(s.last_frame)
                    .as_secs_f32()
                    .clamp(0.001, 0.05);
                s.last_frame = now;
                let (anim_changed, scroll_changed, still_anim) = s.step_animations(dt);
                if s.needs_render || anim_changed {
                    s.needs_render = false;
                    s.render();
                    if scroll_changed {
                        s.sync_hover_at_last_mouse();
                    }
                }
                still_anim || s.dragging_slider.is_some() || s.dragging_scrollbar.is_some()
            });
            frameclock::set_animating(keep);
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_STATUS {
                let dialog_status = LAUNCHER.with(|l| {
                    if let Ok(mut guard) = l.try_borrow_mut() {
                        if let Some(s) = guard.as_mut() {
                            return s.on_timer();
                        }
                    }
                    None
                });
                if let Some(status) = dialog_status {
                    if updater::show_check_result_dialog(hwnd, &status) {
                        updater::start_install(true, Some(hwnd.0 as isize));
                        LAUNCHER.with(|l| {
                            if let Ok(mut guard) = l.try_borrow_mut() {
                                if let Some(s) = guard.as_mut() {
                                    s.update_status = updater::current_status();
                                    s.render();
                                }
                            }
                        });
                    }
                }
            } else if wparam.0 == TIMER_TRAY_REFRESH {
                let _ = KillTimer(hwnd, TIMER_TRAY_REFRESH);
                LAUNCHER.with(|l| {
                    if let Ok(mut guard) = l.try_borrow_mut() {
                        if let Some(s) = guard.as_mut() {
                            s.runtime_tray = systray::load_runtime_tray_snapshot();
                            s.clear_tray_icon_cache();
                            s.rebuild_tray_rows();
                            s.render();
                        }
                    }
                });
            }
            LRESULT(0)
        }
        WM_SETCURSOR => {
            if (lparam.0 & 0xFFFF) as u32 == HTCLIENT {
                let use_hand = LAUNCHER.with(|l| {
                    l.try_borrow()
                        .ok()
                        .and_then(|g| {
                            g.as_ref().map(|s| {
                                s.hovered_id.is_some()
                                    || s.dragging_slider.is_some()
                                    || s.dragging_scrollbar.is_some()
                            })
                        })
                        .unwrap_or(false)
                });
                let cursor_id = if use_hand { IDC_HAND } else { IDC_ARROW };
                if let Ok(hcur) = LoadCursorW(None, cursor_id) {
                    SetCursor(hcur);
                }
                return LRESULT(1);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_MOUSEMOVE => {
            let mx = (lparam.0 & 0xFFFF) as i16 as f32;
            let my = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;

            enum MoveAction {
                None,
                DragWindow(POINT),
                HoverChanged,
            }

            let action = LAUNCHER.with(|l| {
                let Ok(mut guard) = l.try_borrow_mut() else {
                    return MoveAction::None;
                };
                let Some(s) = guard.as_mut() else {
                    return MoveAction::None;
                };
                s.last_mouse = Some((mx, my));

                if !s.tracking_leave {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut tme);
                    s.tracking_leave = true;
                }

                if s.dragging_window {
                    let mut pt = POINT::default();
                    let _ = GetCursorPos(&mut pt);
                    let nx = s.drag_start_win.x + (pt.x - s.drag_start_cursor.x);
                    let ny = s.drag_start_win.y + (pt.y - s.drag_start_cursor.y);
                    s.win_x = nx;
                    s.win_y = ny;
                    return MoveAction::DragWindow(POINT { x: nx, y: ny });
                }

                if let Some(mut drag) = s.dragging_slider {
                    let w = (drag.x1 - drag.x0).max(1.0);
                    let raw_t = ((mx - drag.x0) / w).clamp(0.0, 1.0);
                    drag.raw_t = raw_t;
                    s.sliders.set_immediate(drag.kind, raw_t);
                    if s.apply_slider_t(drag.kind, raw_t) {
                        drag.dirty = true;
                    }
                    s.dragging_slider = Some(drag);
                    s.request_anim();
                    return MoveAction::None;
                }

                if let Some(drag) = s.dragging_scrollbar {
                    if s.apply_scrollbar_at(drag, my) {
                        s.request_anim();
                    }
                    return MoveAction::None;
                }

                let new_hov = s
                    .hits
                    .iter()
                    .rev()
                    .find(|h| h.contains(mx, my))
                    .map(|h| h.id);
                if new_hov != s.hovered_id {
                    s.hovered_id = new_hov;
                    return MoveAction::HoverChanged;
                }
                MoveAction::None
            });

            match action {
                MoveAction::DragWindow(pt) => {
                    let _ = SetWindowPos(
                        hwnd,
                        None,
                        pt.x,
                        pt.y,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
                MoveAction::HoverChanged => {
                    LAUNCHER.with(|l| {
                        if let Ok(mut guard) = l.try_borrow_mut() {
                            if let Some(s) = guard.as_mut() {
                                s.render();
                            }
                        }
                    });
                }
                MoveAction::None => {}
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            LAUNCHER.with(|l| {
                if let Ok(mut guard) = l.try_borrow_mut() {
                    if let Some(s) = guard.as_mut() {
                        s.tracking_leave = false;
                        s.last_mouse = None;
                        let had_hov = s.hovered_id.take().is_some();
                        if had_hov && s.pressed_id.is_none() {
                            s.render();
                        }
                    }
                }
            });
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let mx = (lparam.0 & 0xFFFF) as i16 as f32;
            let my = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;

            enum ClickOutcome {
                None,
                StartSlider(Action),
                StartScrollbar,
                PressButton,
                StartWindowDrag,
            }

            let outcome = LAUNCHER.with(|l| {
                let Ok(mut guard) = l.try_borrow_mut() else {
                    return ClickOutcome::None;
                };
                let Some(s) = guard.as_mut() else {
                    return ClickOutcome::None;
                };
                s.last_mouse = Some((mx, my));
                if let Some(hit) = s.hits.iter().rev().find(|h| h.contains(mx, my)) {
                    let act = hit.action;
                    s.hovered_id = Some(hit.id);
                    s.pressed_id = Some(hit.id);
                    match act {
                        Action::SetSlider(_, _, _) => {
                            s.pressed_action = None;
                            return ClickOutcome::StartSlider(act);
                        }
                        Action::DragScrollbar => {
                            s.pressed_action = None;
                            if let Some((track_y0, track_h, thumb_y, thumb_h)) = s.scrollbar_geom {
                                let on_thumb = my >= thumb_y && my <= thumb_y + thumb_h;
                                let grab_offset_y = if on_thumb {
                                    my - thumb_y
                                } else {
                                    thumb_h * 0.5
                                };
                                let drag = ScrollbarDrag {
                                    track_y0,
                                    track_h,
                                    thumb_h,
                                    grab_offset_y,
                                };
                                s.dragging_scrollbar = Some(drag);
                                if !on_thumb {
                                    s.apply_scrollbar_at(drag, my);
                                }
                                s.request_anim();
                            }
                            return ClickOutcome::StartScrollbar;
                        }
                        _ => {
                            s.pressed_action = Some(act);
                            return ClickOutcome::PressButton;
                        }
                    }
                }
                let in_header = mx >= s.pad_px
                    && mx <= s.pad_px + s.card_w_dip * s.scale
                    && my >= s.pad_px
                    && my <= s.pad_px + HEADER_H_DIP * s.scale;
                if in_header {
                    let mut pt = POINT::default();
                    let _ = GetCursorPos(&mut pt);
                    let mut rc = RECT::default();
                    let _ = GetWindowRect(hwnd, &mut rc);
                    s.dragging_window = true;
                    s.drag_start_cursor = pt;
                    s.drag_start_win = POINT {
                        x: rc.left,
                        y: rc.top,
                    };
                    return ClickOutcome::StartWindowDrag;
                }
                ClickOutcome::None
            });

            match outcome {
                ClickOutcome::StartWindowDrag => {
                    let _ = SetCapture(hwnd);
                }
                ClickOutcome::StartSlider(act) => {
                    let _ = SetCapture(hwnd);
                    LAUNCHER.with(|l| {
                        if let Ok(mut guard) = l.try_borrow_mut() {
                            if let Some(s) = guard.as_mut() {
                                s.handle_action(act, mx);
                            }
                        }
                    });
                }
                ClickOutcome::StartScrollbar => {
                    let _ = SetCapture(hwnd);
                    LAUNCHER.with(|l| {
                        if let Ok(mut guard) = l.try_borrow_mut() {
                            if let Some(s) = guard.as_mut() {
                                s.render();
                            }
                        }
                    });
                }
                ClickOutcome::PressButton => {
                    let _ = SetCapture(hwnd);
                    LAUNCHER.with(|l| {
                        if let Ok(mut guard) = l.try_borrow_mut() {
                            if let Some(s) = guard.as_mut() {
                                s.render();
                            }
                        }
                    });
                }
                ClickOutcome::None => {}
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let mx = (lparam.0 & 0xFFFF) as i16 as f32;
            let my = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            let mut release_cap = false;
            let mut fire_action: Option<Action> = None;
            let mut need_render = false;

            LAUNCHER.with(|l| {
                if let Ok(mut guard) = l.try_borrow_mut() {
                    if let Some(s) = guard.as_mut() {
                        s.last_mouse = Some((mx, my));
                        if s.dragging_window {
                            s.dragging_window = false;
                            release_cap = true;
                        }
                        if s.dragging_slider.is_some() {
                            release_cap = true;
                            s.finish_slider_drag();
                            need_render = true;
                        }
                        if s.dragging_scrollbar.take().is_some() {
                            release_cap = true;
                            need_render = true;
                        }
                        let pid = s.pressed_id.take();
                        let pact = s.pressed_action.take();
                        if pid.is_some() {
                            release_cap = true;
                            need_render = true;
                        }
                        if let (Some(id), Some(act)) = (pid, pact) {
                            let still_inside = s
                                .hits
                                .iter()
                                .rev()
                                .find(|h| h.contains(mx, my))
                                .is_some_and(|h| h.id == id);
                            if still_inside {
                                fire_action = Some(act);
                            }
                        }
                    }
                }
            });
            if release_cap {
                let _ = ReleaseCapture();
            }
            if let Some(act) = fire_action {
                LAUNCHER.with(|l| {
                    if let Ok(mut guard) = l.try_borrow_mut() {
                        if let Some(s) = guard.as_mut() {
                            s.handle_action(act, mx);
                        }
                    }
                });
            } else if need_render {
                LAUNCHER.with(|l| {
                    if let Ok(mut guard) = l.try_borrow_mut() {
                        if let Some(s) = guard.as_mut() {
                            s.render();
                        }
                    }
                });
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            LAUNCHER.with(|l| {
                if let Ok(mut guard) = l.try_borrow_mut() {
                    if let Some(s) = guard.as_mut() {
                        let mut changed = false;
                        if s.dragging_window {
                            s.dragging_window = false;
                            changed = true;
                        }
                        if s.finish_slider_drag() {
                            changed = true;
                        }
                        if s.dragging_scrollbar.take().is_some() {
                            changed = true;
                        }
                        if s.pressed_id.take().is_some() {
                            changed = true;
                        }
                        s.pressed_action = None;
                        if changed {
                            s.render();
                        }
                    }
                }
            });
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) as i16) as f32;
            LAUNCHER.with(|l| {
                if let Ok(mut guard) = l.try_borrow_mut() {
                    if let Some(s) = guard.as_mut() {
                        if s.max_scroll > 0.0 {
                            let step = -delta / 120.0 * 44.0 * s.scale;
                            let next = (s.target_scroll_y + step).clamp(0.0, s.max_scroll);
                            if (next - s.target_scroll_y).abs() > 0.25 {
                                s.target_scroll_y = next;
                                s.request_anim();
                            }
                        }
                    }
                }
            });
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if wparam.0 as u16 == VK_ESCAPE.0 {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_SETTINGCHANGE => {
            if lparam.0 != 0 {
                let ptr = lparam.0 as *const u16;
                let mut len = 0usize;
                while *ptr.add(len) != 0 && len < 64 {
                    len += 1;
                }
                let s = String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len));
                if s == "ImmersiveColorSet" {
                    LAUNCHER.with(|l| {
                        if let Ok(mut guard) = l.try_borrow_mut() {
                            if let Some(st) = guard.as_mut() {
                                theme::apply_win32_menu_theme(&st.cfg.theme);
                                st.render();
                                crate::about::on_theme_changed(&st.cfg);
                            }
                        }
                    });
                }
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            frameclock::stop();
            let _ = KillTimer(hwnd, TIMER_STATUS);
            let _ = KillTimer(hwnd, TIMER_TRAY_REFRESH);
            crate::about::destroy();
            PostQuitMessage(0);
            LRESULT(0)
        }
        WM_APP_CHECK_UPDATE => {
            LAUNCHER.with(|l| {
                if let Ok(mut guard) = l.try_borrow_mut() {
                    if let Some(st) = guard.as_mut() {
                        st.tab = Tab::System;
                        st.scroll_y = 0.0;
                        st.target_scroll_y = 0.0;
                        st.confirm_reset_until = None;
                        st.manual_update_dialog = true;
                        updater::check_now(true, false, true, Some(hwnd.0 as isize));
                        st.update_status = updater::current_status();
                        st.render();
                    }
                }
            });
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn friendly_pin_label_formats_paths_and_aumids() {
        assert_eq!(
            friendly_pin_label(r"C:\Windows\explorer.exe"),
            "File Explorer"
        );
        assert_eq!(
            friendly_pin_label(r"shell:AppsFolder\MSEdge"),
            "Microsoft Edge"
        );
        assert_eq!(
            friendly_pin_label(
                r"shell:AppsFolder\Microsoft.WindowsTerminal_8wekyb3d8bbwe!App"
            ),
            "Windows Terminal"
        );
        assert_eq!(
            friendly_pin_label(
                r"shell:AppsFolder\windows.immersivecontrolpanel_cw5n1h2txyewy!microsoft.windows.immersivecontrolpanel"
            ),
            "Windows Settings"
        );
        assert_eq!(
            friendly_pin_label(r"C:\Users\me\Desktop\MyApp.lnk"),
            "MyApp"
        );
    }

    #[test]
    fn friendly_pin_formats_browser_profile_entries() {
        let cr = r"canopy-profile:chromium|C:\Apps\Helium\helium.exe|Profile 1";
        assert_eq!(friendly_pin_label(cr), "Helium — Profile 1");
        assert_eq!(friendly_pin_subtitle(cr), "Chromium Profile · Profile 1");

        let gk = r"canopy-profile:gecko|C:\Apps\Zen\zen.exe|name:Work";
        assert_eq!(friendly_pin_label(gk), "Zen — Work");
        assert_eq!(friendly_pin_subtitle(gk), "Gecko Profile · Work");

        let guest = r"canopy-profile:chromium|C:\Apps\Helium\helium.exe|__guest__";
        assert_eq!(friendly_pin_label(guest), "Helium — Guest");
        assert_eq!(friendly_pin_subtitle(guest), "Chromium Profile · Guest");
    }

    #[test]
    fn friendly_pin_subtitle_cleans_aumids_and_long_paths() {
        assert_eq!(
            friendly_pin_subtitle(
                r"shell:AppsFolder\windows.immersivecontrolpanel_cw5n1h2txyewy!microsoft.windows.immersivecontrolpanel"
            ),
            "Windows System App"
        );
        assert_eq!(
            friendly_pin_subtitle(r"shell:AppsFolder\Microsoft.Calculator_8wekyb3d8bbwe!App"),
            "Installed App"
        );
        assert_eq!(
            friendly_pin_subtitle(r"C:\Windows\explorer.exe"),
            r"C:\Windows\explorer.exe"
        );
        assert_eq!(
            friendly_pin_subtitle(
                r"C:\Users\me\AppData\Local\Programs\SomeVeryLongFolder\Spotify\Spotify.exe"
            ),
            r"C:\…\Spotify\Spotify.exe"
        );
    }

    #[test]
    fn slider_quantizers_respect_bounds_and_steps() {
        assert_eq!(quantize_icon_size(-0.5), 36);
        assert_eq!(quantize_icon_size(0.0), 36);
        assert_eq!(quantize_icon_size(0.5), 58);
        assert_eq!(quantize_icon_size(1.0), 80);
        assert_eq!(quantize_icon_size(1.5), 80);

        assert!((quantize_magnify(-1.0) - 1.0).abs() < 1e-6);
        assert!((quantize_magnify(0.0) - 1.0).abs() < 1e-6);
        assert!((quantize_magnify(0.5) - 1.65).abs() < 1e-6);
        assert!((quantize_magnify(1.0) - 2.25).abs() < 1e-6);
        assert!((quantize_magnify(2.0) - 2.25).abs() < 1e-6);

        assert_eq!(quantize_menubar_height(-0.2), 22);
        assert_eq!(quantize_menubar_height(0.0), 22);
        assert_eq!(quantize_menubar_height(0.5), 29);
        assert_eq!(quantize_menubar_height(1.0), 36);
        assert_eq!(quantize_menubar_height(1.4), 36);

        assert_eq!(quantize_notch_width(-0.5), 130);
        assert_eq!(quantize_notch_width(0.0), 130);
        assert_eq!(quantize_notch_width(0.5), 226);
        assert_eq!(quantize_notch_width(1.0), 320);
        assert_eq!(quantize_notch_width(1.5), 320);

        assert_eq!(quantize_notch_height(-0.5), 0);
        assert_eq!(quantize_notch_height(0.0), 0);
        assert_eq!(quantize_notch_height(0.04), 24);
        assert_eq!(quantize_notch_height(0.52), 36);
        assert_eq!(quantize_notch_height(1.0), 48);
        assert_eq!(quantize_notch_height(1.5), 48);
    }

    #[test]
    fn offset_hit_rect_translates_slider_bounds_and_clips_vertically() {
        let hr = HitRect {
            x0: 32.0,
            y0: 10.0,
            x1: 531.0,
            y1: 60.0,
            action: Action::SetSlider(SliderKind::DockIconSize, 40.0, 523.0),
            id: 7,
        };
        let mapped = offset_hit_rect(hr, 217.0, 57.0, 100.0).expect("should remain visible");
        assert!((mapped.x0 - 249.0).abs() < 1e-4);
        assert!((mapped.x1 - 748.0).abs() < 1e-4);
        assert!((mapped.y0 - 67.0).abs() < 1e-4);
        assert!((mapped.y1 - 117.0).abs() < 1e-4);
        match mapped.action {
            Action::SetSlider(SliderKind::DockIconSize, tx0, tx1) => {
                assert!((tx0 - 257.0).abs() < 1e-4);
                assert!((tx1 - 740.0).abs() < 1e-4);
            }
            _ => panic!("expected SetSlider action"),
        }

        // Clipped partially at top edge
        let top_clip = HitRect {
            x0: 0.0,
            y0: -20.0,
            x1: 100.0,
            y1: 20.0,
            action: Action::ToggleStartup,
            id: 1,
        };
        let clipped = offset_hit_rect(top_clip, 200.0, 50.0, 100.0).expect("partially visible");
        assert!((clipped.y0 - 50.0).abs() < 1e-4);
        assert!((clipped.y1 - 70.0).abs() < 1e-4);

        // Completely above viewport -> None
        let hidden = HitRect {
            x0: 0.0,
            y0: -50.0,
            x1: 100.0,
            y1: -10.0,
            action: Action::ToggleStartup,
            id: 2,
        };
        assert!(offset_hit_rect(hidden, 200.0, 50.0, 100.0).is_none());
    }

    #[test]
    fn slider_frac_helpers_clamp_and_roundtrip_quantizers() {
        assert_eq!(icon_size_to_frac(10), 0.0);
        assert_eq!(icon_size_to_frac(36), 0.0);
        assert_eq!(icon_size_to_frac(80), 1.0);
        assert_eq!(icon_size_to_frac(120), 1.0);
        for px in (36..=80).step_by(2) {
            assert_eq!(quantize_icon_size(icon_size_to_frac(px)), px);
        }

        assert_eq!(magnify_to_frac(0.5), 0.0);
        assert_eq!(magnify_to_frac(1.0), 0.0);
        assert_eq!(magnify_to_frac(2.25), 1.0);
        assert_eq!(magnify_to_frac(3.0), 1.0);
        for i in 0..=25 {
            let mag = 1.0 + i as f32 * 0.05;
            assert!((quantize_magnify(magnify_to_frac(mag)) - mag).abs() < 1e-4);
        }

        assert_eq!(menubar_height_to_frac(10), 0.0);
        assert_eq!(menubar_height_to_frac(22), 0.0);
        assert_eq!(menubar_height_to_frac(36), 1.0);
        assert_eq!(menubar_height_to_frac(60), 1.0);
        for h in 22..=36 {
            assert_eq!(quantize_menubar_height(menubar_height_to_frac(h)), h);
        }

        assert_eq!(notch_width_to_frac(50), 0.0);
        assert_eq!(notch_width_to_frac(130), 0.0);
        assert_eq!(notch_width_to_frac(320), 1.0);
        assert_eq!(notch_width_to_frac(500), 1.0);
        for w in (130..=320).step_by(2) {
            assert_eq!(quantize_notch_width(notch_width_to_frac(w)), w);
        }

        assert_eq!(notch_height_to_frac(-5), 0.0);
        assert_eq!(notch_height_to_frac(0), 0.0);
        assert_eq!(notch_height_to_frac(24), 1.0 / 25.0);
        assert_eq!(notch_height_to_frac(48), 1.0);
        assert_eq!(notch_height_to_frac(80), 1.0);
        assert_eq!(quantize_notch_height(notch_height_to_frac(0)), 0);
        for h in 24..=48 {
            assert_eq!(quantize_notch_height(notch_height_to_frac(h)), h);
        }
    }

    #[test]
    fn exp_smooth_converges_monotonically_and_snaps() {
        let mut v = 0.0f32;
        let mut prev = v;
        let mut snapped = false;
        for _ in 0..200 {
            let active = exp_smooth(&mut v, 1.0, 24.0, 1.0 / 60.0, 0.001);
            assert!(v >= prev);
            assert!(v <= 1.0);
            prev = v;
            if !active {
                assert_eq!(v, 1.0);
                snapped = true;
                break;
            }
        }
        assert!(snapped);
        assert!(!exp_smooth(&mut v, 1.0, 24.0, 1.0 / 60.0, 0.001));
    }

    #[test]
    fn build_tray_rows_merges_offline_and_sorts_cleanly() {
        let mut cfg = Config::default();
        cfg.menu_bar.set_tray_visibility("guid:b", TrayVisibility::MenuBar, Some("Bravo".into()));
        cfg.menu_bar.set_tray_visibility("guid:a", TrayVisibility::MenuBar, Some("Alpha".into()));
        cfg.menu_bar.set_tray_visibility("guid:offline", TrayVisibility::Hidden, Some("OldApp".into()));
        cfg.menu_bar.pinned_tray_order = vec!["guid:b".into(), "guid:a".into()];

        let live = vec![
            RuntimeTrayEntry {
                app_id: "guid:a".into(),
                display_name: "Alpha".into(),
                tooltip: "Alpha".into(),
                exe_path: None,
                icon_cache_path: None,
            },
            RuntimeTrayEntry {
                app_id: "guid:b".into(),
                display_name: "Bravo".into(),
                tooltip: "Bravo".into(),
                exe_path: None,
                icon_cache_path: None,
            },
            RuntimeTrayEntry {
                app_id: "exe:zeta.exe:1".into(),
                display_name: "Zeta".into(),
                tooltip: "Zeta".into(),
                exe_path: None,
                icon_cache_path: None,
            },
            RuntimeTrayEntry {
                app_id: "exe:beta.exe:2".into(),
                display_name: "Beta".into(),
                tooltip: "Beta".into(),
                exe_path: None,
                icon_cache_path: None,
            },
        ];

        let rows = build_tray_rows(&cfg, &live);
        let ids: Vec<&str> = rows.iter().map(|r| r.app_id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["guid:b", "guid:a", "exe:beta.exe:2", "guid:offline", "exe:zeta.exe:1"]
        );
        assert!(rows[0].is_running);
        assert_eq!(rows[0].subtitle(), "Menu Bar · Auto Mono");
        assert!(rows[2].is_running);
        assert_eq!(rows[2].subtitle(), "Not on Menu Bar");
        assert!(!rows[3].is_running);
        assert_eq!(rows[3].subtitle(), "Not on Menu Bar · Not running");
    }
}
