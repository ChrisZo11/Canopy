use crate::config::{self, Config, DockConfig};
use crate::gfx::icons::{
    clear_cache, downsample_pixmap_area, get_custom_icon, get_icon, windows_apps_aumid_for_path,
};
use crate::gfx::layered::{dip, primary_monitor_info, LayeredWindow};
use crate::gfx::shapes::{
    circle, draw_ssaa_4x, fill_path, rounded_rect, stroke_path, stroke_path_round,
};
use crate::gfx::text::{draw_text, fit_ellipsis, line_metrics, measure, FontKind};
use crate::menubar;
use crate::msg::{WM_APP_CHECK_UPDATE, WM_APP_QUIT, WM_APP_RELOAD_CONFIG};
use crate::startup;
use crate::taskbar;
use crate::theme::{self, Palette};
use crate::updater::{self, UpdateStatus};
use std::cell::RefCell;
use std::ffi::c_void;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::time::{Duration, Instant};
use tiny_skia::{Color, PathBuilder, Pixmap};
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
    SW_SHOWNORMAL, WM_DESTROY, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_MOUSEWHEEL, WM_SETCURSOR, WM_SETTINGCHANGE, WM_TIMER,
};

const WM_MOUSELEAVE: u32 = 0x02A3;
const TIMER_STATUS: usize = 1;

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

// ---------------------------------------------------------------------------
// State & Theme
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    General,
    Dock,
    MenuBar,
    Shortcuts,
    System,
}

impl Tab {
    const ALL: [Tab; 5] = [
        Tab::General,
        Tab::Dock,
        Tab::MenuBar,
        Tab::Shortcuts,
        Tab::System,
    ];

    fn title(self) -> &'static str {
        match self {
            Tab::General => "General",
            Tab::Dock => "Dock",
            Tab::MenuBar => "Menu Bar",
            Tab::Shortcuts => "Shortcuts",
            Tab::System => "System",
        }
    }

    fn subtitle(self) -> &'static str {
        match self {
            Tab::General => "Shell lifecycle, Windows startup, and appearance",
            Tab::Dock => "Icon sizing, hover magnification, and pinned apps",
            Tab::MenuBar => "Top bar visibility, clock format, and status items",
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
    SetTheme(ThemeChoice),
    SetSlider(SliderKind, f32, f32),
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
    ToggleAppTray,
    ToggleVolume,
    ToggleBluetooth,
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
    max_scroll: f32,

    hits: Vec<HitRect>,
    hovered_id: Option<u32>,
    pressed_id: Option<u32>,
    tracking_leave: bool,

    dragging_window: bool,
    drag_start_cursor: POINT,
    drag_start_win: POINT,

    dragging_slider: Option<(SliderKind, f32, f32)>,

    toast_text: Option<(String, bool)>,
    toast_until: Option<Instant>,
    confirm_reset_until: Option<Instant>,
    update_status: UpdateStatus,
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
    let auto_check_updates = cfg.updates.auto_check;
    let auto_install_updates = cfg.updates.auto_install;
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
        run_on_startup: startup::is_enabled(),
        shell_running: is_shell_running(),
        restart_pending_until: None,
        tab: if open_updates_tab { Tab::System } else { Tab::General },
        scroll_y: 0.0,
        max_scroll: 0.0,
        hits: Vec::new(),
        hovered_id: None,
        pressed_id: None,
        tracking_leave: false,
        dragging_window: false,
        drag_start_cursor: POINT::default(),
        drag_start_win: POINT::default(),
        dragging_slider: None,
        toast_text: None,
        toast_until: None,
        confirm_reset_until: None,
        update_status: updater::current_status(),
    };
    state.render();

    LAUNCHER.with(|l| {
        *l.borrow_mut() = Some(state);
    });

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

    LAUNCHER.with(|l| {
        *l.borrow_mut() = None;
    });
    log::info!("Canopy Launcher closed");
}

// ---------------------------------------------------------------------------
// State mutations & actions
// ---------------------------------------------------------------------------

impl LauncherState {
    fn set_toast(&mut self, msg: impl Into<String>, is_error: bool) {
        self.toast_text = Some((msg.into(), is_error));
        self.toast_until = Some(Instant::now() + Duration::from_secs(3));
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

    fn apply_slider_at(&mut self, kind: SliderKind, x0: f32, x1: f32, mouse_x: f32) -> bool {
        let w = (x1 - x0).max(1.0);
        let t = ((mouse_x - x0) / w).clamp(0.0, 1.0);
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
        }
        false
    }

    fn handle_action(&mut self, action: Action, mouse_x: f32) {
        match action {
            Action::CloseWin => unsafe {
                let _ = DestroyWindow(self.win.hwnd);
            },
            Action::MinWin => unsafe {
                let _ = ShowWindow(self.win.hwnd, SW_MINIMIZE);
            },
            Action::SelectTab(tab) => {
                if self.tab != tab {
                    self.tab = tab;
                    self.scroll_y = 0.0;
                    self.confirm_reset_until = None;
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
                    }
                    Err(e) => self.set_toast(e, true),
                }
            }
            Action::ToggleHideTaskbar => {
                self.cfg.hide_taskbar = !self.cfg.hide_taskbar;
                self.save_and_apply("Saved & applied");
            }
            Action::SetTheme(choice) => {
                self.cfg.theme = choice.as_str().to_string();
                self.save_and_apply("Theme updated");
            }
            Action::SetSlider(kind, x0, x1) => {
                if self.apply_slider_at(kind, x0, x1, mouse_x) {
                    self.save_and_apply("Saved & applied");
                }
                self.dragging_slider = Some((kind, x0, x1));
            }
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
                        self.save_and_apply("Custom icon updated");
                    }
                }
            }
            Action::ResetPinIcon(idx) => {
                if let Some(entry) = self.cfg.dock.pinned.get(idx).cloned() {
                    if self.cfg.dock.clear_custom_icon(&entry) {
                        clear_cache();
                        self.save_and_apply("Default icon restored");
                    }
                }
            }
            Action::ToggleMenuBarEnabled => {
                self.cfg.menu_bar.enabled = !self.cfg.menu_bar.enabled;
                self.save_and_apply("Menu bar updated");
            }
            Action::ToggleMenuBarTransparent => {
                self.cfg.menu_bar.transparent = !self.cfg.menu_bar.transparent;
                self.save_and_apply("Menu bar updated");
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
            }
            Action::ToggleBattery => {
                self.cfg.menu_bar.show_battery = !self.cfg.menu_bar.show_battery;
                self.save_and_apply("Saved & applied");
            }
            Action::ToggleAppTray => {
                self.cfg.menu_bar.show_app_tray = !self.cfg.menu_bar.show_app_tray;
                self.save_and_apply("Saved & applied");
            }
            Action::ToggleVolume => {
                self.cfg.menu_bar.show_volume = !self.cfg.menu_bar.show_volume;
                self.save_and_apply("Saved & applied");
            }
            Action::ToggleBluetooth => {
                self.cfg.menu_bar.show_bluetooth = !self.cfg.menu_bar.show_bluetooth;
                self.save_and_apply("Saved & applied");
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
                    self.save_and_apply("Reset to defaults");
                }
            }
            Action::CheckForUpdates => {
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
            }
            Action::ToggleAutoInstallUpdates => {
                self.cfg.updates.auto_install = !self.cfg.updates.auto_install;
                self.save_and_apply("Update settings saved");
            }
            Action::JumpToUpdates => {
                self.tab = Tab::System;
                self.scroll_y = 0.0;
                self.confirm_reset_until = None;
            }
        }
        self.render();
    }

    fn on_timer(&mut self) {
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
                dirty = true;
            }
        }

        let startup_now = startup::is_enabled();
        if startup_now != self.run_on_startup {
            self.run_on_startup = startup_now;
            dirty = true;
        }

        let st_now = updater::current_status();
        if st_now != self.update_status {
            self.update_status = st_now;
            dirty = true;
        }

        if updater::should_exit_after_update() {
            unsafe {
                let _ = DestroyWindow(self.win.hwnd);
            }
            return;
        }

        if dirty {
            self.render();
        }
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
        let pressed = self.pressed_id == Some(id);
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
        let w = self.win_w.max(1) as u32;
        let h = self.win_h.max(1) as u32;
        let Some(mut pm) = Pixmap::new(w, h) else {
            return;
        };

        self.hits.clear();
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
        if let Some(mut content_pm) = Pixmap::new(vw_u, vh_u) {
            let mut inner_hits = Vec::new();
            let mut total_h = self.draw_tab_content(&mut content_pm, rw, view_h, &c, &mut inner_hits);
            self.max_scroll = (total_h - view_h).max(0.0);
            if self.scroll_y > self.max_scroll || self.scroll_y < 0.0 {
                self.scroll_y = self.scroll_y.clamp(0.0, self.max_scroll);
                content_pm.fill(Color::TRANSPARENT);
                inner_hits.clear();
                total_h = self.draw_tab_content(&mut content_pm, rw, view_h, &c, &mut inner_hits);
                self.max_scroll = (total_h - view_h).max(0.0);
            }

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

            // Thin scrollbar pill
            if self.max_scroll > 1.0 {
                let track_h = view_h - 16.0 * s;
                let thumb_h = ((view_h / total_h) * track_h).clamp(24.0 * s, track_h);
                let frac = self.scroll_y / self.max_scroll;
                let thumb_y = 8.0 * s + frac * (track_h - thumb_h);
                let sb_col = if c.is_dark {
                    Color::from_rgba8(255, 255, 255, 58)
                } else {
                    Color::from_rgba8(0, 0, 0, 52)
                };
                if let Some(sb) = rounded_rect(rw - 8.0 * s, thumb_y, 3.0 * s, thumb_h, 1.5 * s) {
                    fill_path(&mut content_pm, &sb, sb_col);
                }
            }

            blit_clipped(&mut pm, &content_pm, rx.round() as i32, view_y.round() as i32);

            for mut hr in inner_hits {
                hr.x0 += rx;
                hr.x1 += rx;
                hr.y0 += view_y;
                hr.y1 += view_y;
                if hr.y1 > view_y && hr.y0 < view_y + view_h {
                    hr.y0 = hr.y0.max(view_y);
                    hr.y1 = hr.y1.min(view_y + view_h);
                    self.hits.push(hr);
                }
            }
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

        // Traffic lights (top-left) — reveal both glyphs when hovering either dot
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
        let show_tl_glyphs = close_st.hovered || min_st.hovered;

        let close_fill = if close_st.pressed {
            Color::from_rgba8(224, 72, 66, 255)
        } else {
            Color::from_rgba8(255, 95, 87, 255)
        };
        if let Some(p) = circle(close_cx, tl_y, tl_r) {
            fill_path(pm, &p, close_fill);
            stroke_path(pm, &p, Color::from_rgba8(0, 0, 0, 46), 0.7 * s);
        }

        let min_fill = if min_st.pressed {
            Color::from_rgba8(222, 162, 34, 255)
        } else {
            Color::from_rgba8(254, 188, 46, 255)
        };
        if let Some(p) = circle(min_cx, tl_y, tl_r) {
            fill_path(pm, &p, min_fill);
            stroke_path(pm, &p, Color::from_rgba8(0, 0, 0, 46), 0.7 * s);
        }

        if show_tl_glyphs {
            let g_sz = (12.0 * s).round().max(8.0) as u32;
            let k = 4.0;
            draw_ssaa_4x(
                pm,
                (close_cx - g_sz as f32 * 0.5).round() as i32,
                (tl_y - g_sz as f32 * 0.5).round() as i32,
                g_sz,
                g_sz,
                |hi| {
                    let cxy = g_sz as f32 * 0.5 * k;
                    let d = 2.6 * s * k;
                    let mut pb = PathBuilder::new();
                    pb.move_to(cxy - d, cxy - d);
                    pb.line_to(cxy + d, cxy + d);
                    pb.move_to(cxy + d, cxy - d);
                    pb.line_to(cxy - d, cxy + d);
                    if let Some(xp) = pb.finish() {
                        stroke_path_round(hi, &xp, Color::from_rgba8(78, 12, 10, 230), 1.35 * s * k);
                    }
                },
            );
            draw_ssaa_4x(
                pm,
                (min_cx - g_sz as f32 * 0.5).round() as i32,
                (tl_y - g_sz as f32 * 0.5).round() as i32,
                g_sz,
                g_sz,
                |hi| {
                    let cxy = g_sz as f32 * 0.5 * k;
                    let d = 2.9 * s * k;
                    let mut pb = PathBuilder::new();
                    pb.move_to(cxy - d, cxy);
                    pb.line_to(cxy + d, cxy);
                    if let Some(mp) = pb.finish() {
                        stroke_path_round(hi, &mp, Color::from_rgba8(90, 56, 4, 230), 1.35 * s * k);
                    }
                },
            );
        }

        // Brand header: 4x-SSAA Canopy logo + title + version
        let logo_x = x0 + 18.0 * s;
        let logo_y = y0 + 46.0 * s;
        let logo_sz = 36.0 * s;
        draw_canopy_logo(pm, logo_x, logo_y, logo_sz, s);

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

        let icon_t = ((self.cfg.dock.icon_size as f32 - 36.0) / (80.0 - 36.0)).clamp(0.0, 1.0);
        ctx.draw_slider_row(
            x,
            y,
            w,
            slider_row_h,
            "Icon Size",
            &format!("{} px", self.cfg.dock.icon_size),
            icon_t,
            SliderKind::DockIconSize,
        );
        ctx.draw_divider(x + 16.0 * s, y + slider_row_h, w - 32.0 * s);

        let mag_t = ((self.cfg.dock.magnify - 1.0) / (2.25 - 1.0)).clamp(0.0, 1.0);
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

        let base_tile = (self.cfg.dock.icon_size as f32 * 0.40).clamp(15.0, 31.0) * s;
        let mag_scale = (self.cfg.dock.magnify.clamp(1.0, 2.25) - 1.0) * 0.50 + 1.0;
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
                let icon_src = if let Some(ref c) = custom_icon {
                    get_custom_icon(c, entry, &label)
                } else {
                    get_icon(entry, &label)
                };
                if let Some(scaled_icon) = downsample_pixmap_area(&icon_src, icon_px, icon_px) {
                    blit_pixmap_alpha(ctx.pm, &scaled_icon, ix.round() as i32, iy.round() as i32);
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
            Action::ToggleMenuBarTransparent,
        );
        ctx.draw_divider(x + 16.0 * s, y + row_h * 2.0, w - 32.0 * s);

        let h_t = ((self.cfg.menu_bar.height as f32 - 22.0) / (36.0 - 22.0)).clamp(0.0, 1.0);
        ctx.draw_slider_row(
            x,
            y + row_h * 2.0,
            w,
            slider_h,
            "Bar Height",
            &format!("{} px", self.cfg.menu_bar.height),
            h_t,
            SliderKind::MenuBarHeight,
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
        let ind_items: [(&str, &str, bool, Action); 5] = [
            ("Wi-Fi Indicator", "Show Wi-Fi icon & network flyout", self.cfg.menu_bar.show_wifi, Action::ToggleWifi),
            ("Battery Percentage", "Show battery level & power details flyout", self.cfg.menu_bar.show_battery, Action::ToggleBattery),
            ("System Tray Flyout (^)", "Show Windows tray icons popup", self.cfg.menu_bar.show_app_tray, Action::ToggleAppTray),
            ("Volume Icon", "Show dedicated volume slider in menu bar", self.cfg.menu_bar.show_volume, Action::ToggleVolume),
            ("Bluetooth Icon", "Show dedicated Bluetooth icon in menu bar", self.cfg.menu_bar.show_bluetooth, Action::ToggleBluetooth),
        ];
        let ind_h = (ind_items.len() as f32) * ind_row_h;
        ctx.draw_card(x, y, w, ind_h);
        for (i, (title, sub, val, act)) in ind_items.into_iter().enumerate() {
            let ry = y + (i as f32) * ind_row_h;
            if i > 0 {
                ctx.draw_divider(x + 16.0 * s, ry, w - 32.0 * s);
            }
            ctx.draw_toggle_row(x, ry, w, ind_row_h, title, sub, val, act);
        }
        y += ind_h;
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
            "Periodically look for new Canopy releases on GitHub",
            self.cfg.updates.auto_check,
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
                "A newer release is ready on GitHub".to_string(),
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
            UpdateStatus::Idle => ("Check GitHub Releases for updates".to_string(), false, None),
            UpdateStatus::Checking => ("Checking GitHub Releases…".to_string(), false, None),
            UpdateStatus::UpToDate => ("You're up to date".to_string(), false, None),
            UpdateStatus::Available(rel) => (
                format!("Version {} is available to install", rel.version),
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
                (msg, false, Some(frac))
            }
            UpdateStatus::Verifying { version } => (
                format!("Verifying v{version} SHA-256 checksum…"),
                false,
                None,
            ),
            UpdateStatus::Installing { version } => {
                (format!("Installing Canopy v{version}…"), false, None)
            }
            UpdateStatus::Restarting { version } => {
                (format!("Restarting into Canopy v{version}…"), false, None)
            }
            UpdateStatus::Error(err) => (err.clone(), true, None),
        };

        let right_reserve = match &self.update_status {
            UpdateStatus::Available(_) => 196.0 * s,
            UpdateStatus::Idle | UpdateStatus::UpToDate | UpdateStatus::Error(_) => 156.0 * s,
            _ => 126.0 * s,
        };
        let text_max_w = (w - 32.0 * s - right_reserve).max(90.0 * s);
        let fitted_sub = fit_ellipsis(&sub, 11.5 * s, FontKind::Regular, text_max_w);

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
}

impl<'a> ContentCtx<'a> {
    fn push_hit(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, action: Action) -> BtnInteraction {
        let id = self.next_id;
        self.next_id += 1;
        let hovered = self.hovered_id == Some(id);
        let pressed = self.pressed_id == Some(id);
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

        let track_col = if on { self.c.accent } else { self.c.toggle_off };
        if let Some(tr) = rounded_rect(tx, ty, tw, th, th * 0.5) {
            fill_path(self.pm, &tr, track_col);
            if !on {
                stroke_path(self.pm, &tr, self.c.card_border, 0.8 * s);
            }
        }
        let knob_r = 8.5 * s;
        let knob_cx = if on {
            tx + tw - 2.5 * s - knob_r
        } else {
            tx + 2.5 * s + knob_r
        };
        let knob_cy = ty + th * 0.5;
        if let Some(sh) = circle(knob_cx, knob_cy + 0.8 * s, knob_r) {
            fill_path(self.pm, &sh, Color::from_rgba8(0, 0, 0, 42));
        }
        if let Some(kb) = circle(knob_cx, knob_cy, knob_r) {
            fill_path(self.pm, &kb, Color::WHITE);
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
        let track_y = sy + 38.0 * s;
        let track_h = 4.0 * s;
        let st = self.push_hit(
            track_x0 - 8.0 * s,
            track_y - 10.0 * s,
            track_x1 + 8.0 * s,
            track_y + 14.0 * s,
            Action::SetSlider(kind, track_x0, track_x1),
        );

        if let Some(bg) = rounded_rect(track_x0, track_y, track_w, track_h, track_h * 0.5) {
            fill_path(self.pm, &bg, self.c.toggle_off);
        }
        let fill_w = (track_w * frac.clamp(0.0, 1.0)).max(track_h);
        if let Some(fl) = rounded_rect(track_x0, track_y, fill_w, track_h, track_h * 0.5) {
            fill_path(self.pm, &fl, self.c.accent);
        }
        let knob_cx = track_x0 + track_w * frac.clamp(0.0, 1.0);
        let knob_cy = track_y + track_h * 0.5;
        if st.hovered || st.pressed {
            if let Some(halo) = circle(knob_cx, knob_cy, 11.5 * s) {
                fill_path(self.pm, &halo, Color::from_rgba8(10, 132, 255, 55));
            }
        }
        if let Some(sh) = circle(knob_cx, knob_cy + 1.0 * s, 8.2 * s) {
            fill_path(self.pm, &sh, Color::from_rgba8(0, 0, 0, 56));
        }
        if let Some(kb) = circle(knob_cx, knob_cy, 8.0 * s) {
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

fn draw_canopy_logo(pm: &mut Pixmap, x: f32, y: f32, sz: f32, scale: f32) {
    let px = sz.round().max(16.0) as u32;
    let k = 4.0;
    let u = px as f32 * k;
    draw_ssaa_4x(pm, x.round() as i32, y.round() as i32, px, px, |hi| {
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

fn blit_pixmap_alpha(dst: &mut Pixmap, src: &Pixmap, dx: i32, dy: i32) {
    let dw = dst.width() as i32;
    let dh = dst.height() as i32;
    let sw = src.width() as i32;
    let sh = src.height() as i32;
    let src_data = src.data();
    let dst_data = dst.data_mut();

    for sy in 0..sh {
        let py = dy + sy;
        if py < 0 || py >= dh {
            continue;
        }
        for sx in 0..sw {
            let px = dx + sx;
            if px < 0 || px >= dw {
                continue;
            }
            let si = ((sy as usize) * (sw as usize) + (sx as usize)) * 4;
            let sa = src_data[si + 3] as u32;
            if sa == 0 {
                continue;
            }
            let di = ((py as usize) * (dw as usize) + (px as usize)) * 4;
            let inv = 255 - sa;
            dst_data[di] = (src_data[si] as u32 + (dst_data[di] as u32 * inv + 127) / 255).min(255) as u8;
            dst_data[di + 1] =
                (src_data[si + 1] as u32 + (dst_data[di + 1] as u32 * inv + 127) / 255).min(255) as u8;
            dst_data[di + 2] =
                (src_data[si + 2] as u32 + (dst_data[di + 2] as u32 * inv + 127) / 255).min(255) as u8;
            dst_data[di + 3] =
                (sa + (dst_data[di + 3] as u32 * inv + 127) / 255).min(255) as u8;
        }
    }
}

fn blit_clipped(dst: &mut Pixmap, src: &Pixmap, dx: i32, dy: i32) {
    let dw = dst.width() as i32;
    let dh = dst.height() as i32;
    let sw = src.width() as i32;
    let sh = src.height() as i32;
    let src_data = src.data();
    let dst_data = dst.data_mut();

    for sy in 0..sh {
        let py = dy + sy;
        if py < 0 || py >= dh {
            continue;
        }
        for sx in 0..sw {
            let px = dx + sx;
            if px < 0 || px >= dw {
                continue;
            }
            let si = ((sy as usize) * (sw as usize) + (sx as usize)) * 4;
            let sa = src_data[si + 3] as u32;
            if sa == 0 {
                continue;
            }
            let di = ((py as usize) * (dw as usize) + (px as usize)) * 4;
            let da = dst_data[di + 3] as u32;
            if da == 0 {
                continue;
            }
            let inv = 255 - sa;
            dst_data[di] = (src_data[si] as u32 + (dst_data[di] as u32 * inv + 127) / 255).min(255) as u8;
            dst_data[di + 1] =
                (src_data[si + 1] as u32 + (dst_data[di + 1] as u32 * inv + 127) / 255).min(255) as u8;
            dst_data[di + 2] =
                (src_data[si + 2] as u32 + (dst_data[di + 2] as u32 * inv + 127) / 255).min(255) as u8;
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
        WM_TIMER => {
            if wparam.0 == TIMER_STATUS {
                LAUNCHER.with(|l| {
                    if let Ok(mut guard) = l.try_borrow_mut() {
                        if let Some(s) = guard.as_mut() {
                            s.on_timer();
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
                            g.as_ref()
                                .map(|s| s.hovered_id.is_some() || s.dragging_slider.is_some())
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
                DragSlider(SliderKind, f32, f32),
                HoverChanged,
            }

            let action = LAUNCHER.with(|l| {
                let Ok(mut guard) = l.try_borrow_mut() else {
                    return MoveAction::None;
                };
                let Some(s) = guard.as_mut() else {
                    return MoveAction::None;
                };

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

                if let Some((kind, x0, x1)) = s.dragging_slider {
                    return MoveAction::DragSlider(kind, x0, x1);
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
                MoveAction::DragSlider(kind, x0, x1) => {
                    LAUNCHER.with(|l| {
                        if let Ok(mut guard) = l.try_borrow_mut() {
                            if let Some(s) = guard.as_mut() {
                                if s.apply_slider_at(kind, x0, x1, mx) {
                                    s.render();
                                }
                            }
                        }
                    });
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
                        let had_hov = s.hovered_id.take().is_some();
                        let had_press = s.pressed_id.take().is_some();
                        if had_hov || had_press {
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
                Action(Action),
                StartWindowDrag,
            }

            let outcome = LAUNCHER.with(|l| {
                let Ok(mut guard) = l.try_borrow_mut() else {
                    return ClickOutcome::None;
                };
                let Some(s) = guard.as_mut() else {
                    return ClickOutcome::None;
                };
                if let Some(hit) = s.hits.iter().rev().find(|h| h.contains(mx, my)) {
                    s.pressed_id = Some(hit.id);
                    return ClickOutcome::Action(hit.action);
                }
                let in_header = mx >= s.pad_px
                    && mx <= s.pad_px + s.card_w_dip * s.scale
                    && my >= s.pad_px
                    && my <= s.pad_px + 48.0 * s.scale;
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
                ClickOutcome::Action(act) => {
                    if matches!(act, Action::SetSlider(_, _, _)) {
                        let _ = SetCapture(hwnd);
                    }
                    LAUNCHER.with(|l| {
                        if let Ok(mut guard) = l.try_borrow_mut() {
                            if let Some(s) = guard.as_mut() {
                                s.handle_action(act, mx);
                            }
                        }
                    });
                }
                ClickOutcome::None => {}
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let (need_save, had_press) = LAUNCHER.with(|l| {
                let Ok(mut guard) = l.try_borrow_mut() else {
                    return (false, false);
                };
                let Some(s) = guard.as_mut() else {
                    return (false, false);
                };
                let had_press = s.pressed_id.take().is_some();
                if s.dragging_window {
                    s.dragging_window = false;
                    let _ = ReleaseCapture();
                }
                if s.dragging_slider.take().is_some() {
                    let _ = ReleaseCapture();
                    return (true, had_press);
                }
                (false, had_press)
            });
            if need_save || had_press {
                LAUNCHER.with(|l| {
                    if let Ok(mut guard) = l.try_borrow_mut() {
                        if let Some(s) = guard.as_mut() {
                            if need_save {
                                s.save_and_apply("Saved & applied");
                            }
                            s.render();
                        }
                    }
                });
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) as i16) as f32;
            LAUNCHER.with(|l| {
                if let Ok(mut guard) = l.try_borrow_mut() {
                    if let Some(s) = guard.as_mut() {
                        if s.max_scroll > 0.0 {
                            let step = -delta / 120.0 * 38.0 * s.scale;
                            let next = (s.scroll_y + step).clamp(0.0, s.max_scroll);
                            if (next - s.scroll_y).abs() > 0.5 {
                                s.scroll_y = next;
                                s.render();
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
                                st.render();
                            }
                        }
                    });
                }
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = KillTimer(hwnd, TIMER_STATUS);
            PostQuitMessage(0);
            LRESULT(0)
        }
        WM_APP_CHECK_UPDATE => {
            LAUNCHER.with(|l| {
                if let Ok(mut guard) = l.try_borrow_mut() {
                    if let Some(st) = guard.as_mut() {
                        st.tab = Tab::System;
                        st.scroll_y = 0.0;
                        st.confirm_reset_until = None;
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
            friendly_pin_label(r"C:\Users\chris\Desktop\MyApp.lnk"),
            "MyApp"
        );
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
                r"C:\Users\chris\AppData\Local\Programs\SomeVeryLongFolder\Spotify\Spotify.exe"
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
    }
}
