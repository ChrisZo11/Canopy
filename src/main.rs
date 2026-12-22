#![windows_subsystem = "windows"]

mod about;
mod activate;
mod appindex;
mod applemenu;
mod appmenu;
mod config;
mod crash;
mod dock;
mod flyout;
mod forcequit;
mod frameclock;
mod gfx;
mod hooks;
mod launcher;
mod launcher_ui;
mod logger;
mod menubar;
mod msg;
mod plugins;
mod runtime;
mod spotlight;
mod startup;
mod switcher;
mod sysctrl;
mod systray;
mod taskbar;
mod theme;
mod tracker;
mod tray;
mod updater;
mod watchdog;

use crate::config::Config;
use crate::msg::{
    HOTKEY_EMERGENCY_QUIT, TIMER_CONFIG_POLL, TIMER_DEMO, TIMER_FULLSCREEN_SYNC,
    TIMER_TASKBAR_GUARD, TIMER_TASKBAR_RESHOW, TIMER_TRACKER_COALESCE, TIMER_UPDATE_CHECK,
    WM_APP_FOREGROUND_CHANGED, WM_APP_FRAME, WM_APP_INDEX_READY, WM_APP_OPEN_APPLE_MENU,
    WM_APP_OPEN_APP_SUBMENU, WM_APP_OPEN_MENUBAR_MENU, WM_APP_QUIT, WM_APP_REFRESH_SYSTRAY,
    WM_APP_RELOAD_CONFIG,
    WM_APP_SHOW_ABOUT, WM_APP_SHOW_ABOUT_CANOPY, WM_APP_SHOW_FORCE_QUIT, WM_APP_SWITCHER_CANCEL,
    WM_APP_SWITCHER_COMMIT,
    WM_APP_SWITCHER_NEXT, WM_APP_SWITCHER_PREV, WM_APP_SWITCHER_QUIT_SELECTED,
    WM_APP_SWITCHER_SAME_APP_NEXT, WM_APP_PLUGINS_UPDATED, WM_APP_SYSCTRL_UPDATED,
    WM_APP_SYSTRAY_UPDATED, WM_APP_TOGGLE_SPOTLIGHT, WM_APP_TRAY,
};
use crate::tray::TrayIcon;
use std::cell::RefCell;
use std::fs::{self, OpenOptions};
use std::sync::atomic::{AtomicU32, Ordering};
use windows::core::w;
use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_CONTROL, MOD_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, KillTimer,
    PostMessageW, PostQuitMessage, RegisterClassExW, RegisterWindowMessageW, SetTimer,
    TranslateMessage, MSG, SPI_SETDESKWALLPAPER, WM_CLOSE, WM_DESTROY, WM_ENDSESSION, WM_HOTKEY,
    WM_LBUTTONUP, WM_POWERBROADCAST, WM_RBUTTONUP, WM_SETTINGCHANGE, WM_TIMER, WNDCLASSEXW,
    WS_POPUP,
};

const PBT_APMSUSPEND: usize = 4;
const PBT_APMRESUMESUSPEND: usize = 7;
const PBT_APMRESUMEAUTOMATIC: usize = 18;

static TASKBAR_CREATED_MSG: AtomicU32 = AtomicU32::new(0);

#[derive(Clone, Copy, PartialEq, Eq)]
enum DemoMode {
    None,
    About,
    Spotlight,
    Switcher,
    ControlCenter,
    Wifi,
    Calendar,
    Battery,
}

static DEMO_MODE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

pub fn is_demo_mode() -> bool {
    DEMO_MODE.load(std::sync::atomic::Ordering::Acquire) != 0
}

struct CoreState {
    hwnd: HWND,
    cfg: Config,
    tray: TrayIcon,
}

thread_local! {
    static CORE: RefCell<Option<CoreState>> = const { RefCell::new(None) };
}

pub(crate) fn init_logging() {
    let dir = config::app_data_dir();
    let _ = fs::create_dir_all(&dir);
    let log_path = dir.join("canopy.log");
    if let Ok(meta) = fs::metadata(&log_path) {
        if meta.len() > 1_048_576 {
            let _ = fs::write(&log_path, b"");
        }
    }
    if let Ok(file) = OpenOptions::new().create(true).append(true).open(&log_path) {
        logger::init(file);
    }
}

fn wait_for_pid_exit(pid: u32) {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};
    unsafe {
        if let Ok(handle) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            let _ = WaitForSingleObject(handle, 10_000);
            let _ = CloseHandle(handle);
        }
    }
}

fn main() {
    let raw_args: Vec<String> = std::env::args().collect();
    let mut args: Vec<String> = Vec::with_capacity(raw_args.len());
    let mut wait_pid: Option<u32> = None;
    let mut check_update_flag = false;

    let mut i = 0;
    while i < raw_args.len() {
        let a = raw_args[i].as_str();
        if a == "--wait-pid" {
            if let Some(pid_str) = raw_args.get(i + 1) {
                if let Ok(pid) = pid_str.parse::<u32>() {
                    wait_pid = Some(pid);
                }
                i += 2;
                continue;
            }
        } else if a == "--check-update" {
            check_update_flag = true;
            i += 1;
            continue;
        }
        args.push(raw_args[i].clone());
        i += 1;
    }

    if let Some(pid) = wait_pid {
        wait_for_pid_exit(pid);
    }

    runtime::init_path();

    let mode = args.get(1).map(|s| s.as_str());
    if mode != Some("--watchdog") {
        updater::cleanup_old_binaries();
    }

    match mode {
        Some("--restore") => {
            init_logging();
            let restored = taskbar::restore_from_runtime_file();
            log::info!("Manual --restore completed (restored={restored})");
        }
        Some("--watchdog") => {
            if let Some(pid) = args.get(2).and_then(|s| s.parse::<u32>().ok()) {
                init_logging();
                watchdog::run_watchdog(pid);
            }
        }
        Some("--shell") => {
            run_shell(DemoMode::None);
        }
        Some("--demo") => {
            if args.get(2).map(|s| s.as_str()) == Some("launcher") {
                launcher_ui::run();
                return;
            }
            let demo = match args.get(2).map(|s| s.as_str()) {
                Some("about") => DemoMode::About,
                Some("spotlight") => DemoMode::Spotlight,
                Some("switcher") => DemoMode::Switcher,
                Some("controlcenter") => DemoMode::ControlCenter,
                Some("wifi") => DemoMode::Wifi,
                Some("calendar") => DemoMode::Calendar,
                Some("battery") => DemoMode::Battery,
                _ => {
                    launcher_ui::run();
                    return;
                }
            };
            run_shell(demo);
        }
        None | Some("--launcher") | Some("--settings") => {
            if check_update_flag {
                launcher_ui::run_check_update();
            } else {
                launcher_ui::run();
            }
        }
        _ => {
            if check_update_flag {
                launcher_ui::run_check_update();
            } else {
                launcher_ui::run();
            }
        }
    }
}

fn run_shell(demo: DemoMode) {
    DEMO_MODE.store(
        match demo {
            DemoMode::None => 0,
            DemoMode::About => 1,
            DemoMode::Spotlight => 2,
            DemoMode::Switcher => 3,
            DemoMode::ControlCenter => 4,
            DemoMode::Wifi => 5,
            DemoMode::Calendar => 6,
            DemoMode::Battery => 7,
        },
        Ordering::Release,
    );

    init_logging();
    log::info!("Canopy starting");

    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    let mutex_handle = unsafe { CreateMutexW(None, false, w!("Local\\Canopy.Instance")) };
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        log::warn!("Another Canopy instance is already running; exiting");
        unsafe { CoUninitialize() };
        return;
    }

    if runtime::load().dirty {
        log::warn!("Found dirty runtime.json at startup; restoring taskbar first");
        taskbar::restore_from_runtime_file();
    }

    let cfg = config::load_or_create();
    theme::apply_win32_menu_theme(&cfg.theme);
    crash::install();

    let core_hwnd = match create_core_window() {
        Ok(h) => h,
        Err(e) => {
            log::error!("Failed to create core window: {e}");
            unsafe { CoUninitialize() };
            return;
        }
    };

    unsafe {
        TASKBAR_CREATED_MSG.store(
            RegisterWindowMessageW(w!("TaskbarCreated")),
            Ordering::Release,
        );
        let _ = RegisterHotKey(
            core_hwnd,
            HOTKEY_EMERGENCY_QUIT,
            MOD_CONTROL | MOD_ALT | MOD_SHIFT,
            b'Q' as u32,
        );
        let _ = SetTimer(core_hwnd, TIMER_CONFIG_POLL, 2000, None);
    }

    let mut tray = TrayIcon::new(core_hwnd);
    if !cfg.hide_taskbar {
        tray.show();
    }

    CORE.with(|c| {
        *c.borrow_mut() = Some(CoreState {
            hwnd: core_hwnd,
            cfg: cfg.clone(),
            tray,
        });
    });

    watchdog::spawn_self_watchdog();
    tracker::install_hooks(core_hwnd);

    if cfg.hide_taskbar {
        taskbar::hide();
    }

    sysctrl::init(core_hwnd);

    if let Err(e) = dock::init(&cfg) {
        log::error!("Failed to initialize dock: {e}");
    }
    if let Err(e) = menubar::init(&cfg, core_hwnd) {
        log::error!("Failed to initialize menu bar: {e}");
    }
    sync_fullscreen_zorder();
    if let Err(e) = flyout::init(&cfg, core_hwnd) {
        log::error!("Failed to initialize flyout: {e}");
    }
    if let Err(e) = systray::init(core_hwnd) {
        log::error!("Failed to initialize systray: {e}");
    }
    plugins::init(&cfg, core_hwnd);
    if let Err(e) = spotlight::init(&cfg, core_hwnd) {
        log::error!("Failed to initialize spotlight: {e}");
    }
    if let Err(e) = switcher::init(&cfg) {
        log::error!("Failed to initialize switcher: {e}");
    }
    appindex::start_index(core_hwnd);
    hooks::install(core_hwnd, &cfg);
    if cfg.hide_taskbar {
        taskbar::rehide_only();
        unsafe {
            let _ = SetTimer(core_hwnd, TIMER_TASKBAR_RESHOW, 250, None);
            let _ = SetTimer(core_hwnd, TIMER_TASKBAR_GUARD, 500, None);
        }
    }
    if demo != DemoMode::None {
        unsafe {
            let _ = SetTimer(core_hwnd, TIMER_DEMO, 2000, None);
        }
    } else if cfg.updates.auto_check {
        unsafe {
            let _ = SetTimer(core_hwnd, TIMER_UPDATE_CHECK, 30_000, None);
        }
    }
    frameclock::start(core_hwnd);

    unsafe {
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    // Clean shutdown
    frameclock::stop();
    hooks::uninstall();
    systray::destroy();
    flyout::destroy();
    spotlight::destroy();
    switcher::destroy();
    plugins::shutdown();
    menubar::destroy();
    dock::destroy();
    forcequit::destroy();
    about::destroy();
    sysctrl::shutdown();
    tracker::uninstall_hooks();
    CORE.with(|c| {
        if let Some(mut state) = c.borrow_mut().take() {
            state.tray.remove();
        }
    });
    taskbar::emergency_restore();

    unsafe {
        if let Ok(h) = mutex_handle {
            let _ = windows::Win32::Foundation::CloseHandle(h);
        }
        CoUninitialize();
    }
    log::info!("Canopy exited cleanly");
}

fn create_core_window() -> Result<HWND, String> {
    unsafe {
        let hinst = GetModuleHandleW(None).map_err(|e| e.to_string())?;
        let cls = w!("CanopyCoreWindow");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(core_wndproc),
            hInstance: hinst.into(),
            lpszClassName: cls,
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);
        CreateWindowExW(
            Default::default(),
            cls,
            w!("Canopy Core"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            hinst,
            None,
        )
        .map_err(|e| format!("CreateWindowExW core failed: {e}"))
    }
}

enum CoreAction {
    None,
    ShowTrayMenu,
    ApplyConfig(Config),
}

unsafe extern "system" fn core_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let tb_created = TASKBAR_CREATED_MSG.load(Ordering::Acquire);
    if tb_created != 0 && msg == tb_created {
        if systray::is_recent_self_broadcast() {
            return LRESULT(0);
        }
        let hide = CORE
            .with(|c| c.borrow().as_ref().map(|s| s.cfg.hide_taskbar).unwrap_or(false));
        if hide {
            taskbar::rehide_only();
        }
        dock::reregister_appbar();
        menubar::reregister_appbar();
        sync_fullscreen_zorder();
        systray::on_explorer_restarted();
        return LRESULT(0);
    }

    match msg {
        WM_TIMER => {
            match wparam.0 {
                TIMER_CONFIG_POLL => {
                    if let Some(new_cfg) = config::poll_reload() {
                        log::info!("Config reloaded from disk");
                        apply_new_config(new_cfg);
                    }
                }
                TIMER_TASKBAR_RESHOW => {
                    if !taskbar::is_start_or_search_foreground() {
                        let _ = KillTimer(hwnd, TIMER_TASKBAR_RESHOW);
                        taskbar::rehide_only();
                    }
                }
                TIMER_TASKBAR_GUARD => {
                    if taskbar::is_hide_enabled() && !taskbar::is_start_or_search_foreground() {
                        taskbar::rehide_only();
                    }
                    sync_fullscreen_zorder();
                }
                TIMER_FULLSCREEN_SYNC => {
                    let _ = KillTimer(hwnd, TIMER_FULLSCREEN_SYNC);
                    sync_fullscreen_zorder();
                }
                TIMER_TRACKER_COALESCE => {
                    let _ = KillTimer(hwnd, TIMER_TRACKER_COALESCE);
                    tracker::rebuild();
                    dock::on_windows_changed();
                    forcequit::on_windows_changed();
                    switcher::on_windows_changed();
                    sync_fullscreen_zorder();
                }
                TIMER_DEMO => {
                    let _ = KillTimer(hwnd, TIMER_DEMO);
                    match DEMO_MODE.load(Ordering::Acquire) {
                        1 => {
                            let cfg = CORE.with(|c| c.borrow().as_ref().map(|s| s.cfg.clone()));
                            if let Some(cfg) = cfg {
                                about::show(&cfg, false);
                            }
                        }
                        2 => spotlight::show_demo(),
                        3 => switcher::show_demo(),
                        4 => flyout::show_demo(flyout::FlyoutKind::ControlCenter),
                        5 => flyout::show_demo(flyout::FlyoutKind::Wifi),
                        6 => flyout::show_demo(flyout::FlyoutKind::Calendar),
                        7 => flyout::show_demo(flyout::FlyoutKind::Battery),
                        _ => {}
                    }
                }
                TIMER_UPDATE_CHECK => {
                    let _ = SetTimer(hwnd, TIMER_UPDATE_CHECK, 3_600_000, None);
                    let updates = CORE
                        .with(|c| c.borrow().as_ref().map(|s| s.cfg.updates.clone()));
                    if let Some(u) = updates {
                        if u.auto_check {
                            updater::check_now(false, u.auto_install, false, Some(hwnd.0 as isize));
                        }
                    }
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_HOTKEY => {
            if wparam.0 as i32 == HOTKEY_EMERGENCY_QUIT {
                log::info!("Emergency quit hotkey pressed");
                let _ = PostMessageW(hwnd, WM_APP_QUIT, WPARAM(0), LPARAM(0));
            }
            LRESULT(0)
        }
        WM_APP_TRAY => {
            let ev = (lparam.0 as u32) & 0xFFFF;
            if ev == WM_LBUTTONUP {
                launcher_ui::open_or_focus_launcher();
            } else if ev == WM_RBUTTONUP {
                let action = CORE.with(|c| {
                    if let Ok(guard) = c.try_borrow() {
                        if guard.is_some() {
                            return CoreAction::ShowTrayMenu;
                        }
                    }
                    CoreAction::None
                });
                if matches!(action, CoreAction::ShowTrayMenu) {
                    CORE.with(|c| {
                        if let Ok(guard) = c.try_borrow() {
                            if let Some(s) = guard.as_ref() {
                                s.tray.handle_menu();
                            }
                        }
                    });
                }
            }
            LRESULT(0)
        }
        WM_APP_RELOAD_CONFIG => {
            let new_cfg = config::load_or_create();
            apply_new_config(new_cfg);
            LRESULT(0)
        }
        WM_APP_FOREGROUND_CHANGED => {
            menubar::on_foreground_changed();
            sync_fullscreen_zorder();
            LRESULT(0)
        }
        WM_APP_OPEN_APPLE_MENU => {
            menubar::open_apple_menu_from_core();
            LRESULT(0)
        }
        WM_APP_OPEN_APP_SUBMENU => {
            menubar::open_app_submenu_from_core();
            LRESULT(0)
        }
        WM_APP_OPEN_MENUBAR_MENU => {
            menubar::open_context_menu_from_core();
            LRESULT(0)
        }
        WM_APP_SYSCTRL_UPDATED => {
            menubar::on_sysctrl_updated();
            flyout::on_sysctrl_updated();
            LRESULT(0)
        }
        WM_APP_SYSTRAY_UPDATED => {
            menubar::refresh_systray();
            LRESULT(0)
        }
        WM_APP_REFRESH_SYSTRAY => {
            systray::refresh();
            LRESULT(0)
        }
        WM_APP_PLUGINS_UPDATED => {
            menubar::refresh_plugins();
            flyout::refresh_plugins();
            LRESULT(0)
        }
        WM_POWERBROADCAST => {
            match wparam.0 {
                PBT_APMSUSPEND => plugins::set_paused(true),
                PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND => {
                    plugins::set_paused(tracker::is_primary_monitor_fullscreen());
                }
                _ => {}
            }
            LRESULT(1)
        }
        WM_APP_SHOW_ABOUT => {
            let cfg = CORE.with(|c| c.borrow().as_ref().map(|s| s.cfg.clone()));
            if let Some(cfg) = cfg {
                about::show(&cfg, true);
            }
            LRESULT(0)
        }
        WM_APP_SHOW_ABOUT_CANOPY => {
            let cfg = CORE.with(|c| c.borrow().as_ref().map(|s| s.cfg.clone()));
            if let Some(cfg) = cfg {
                about::show_canopy(&cfg, true);
            }
            LRESULT(0)
        }
        WM_APP_SHOW_FORCE_QUIT => {
            forcequit::show();
            LRESULT(0)
        }
        WM_APP_TOGGLE_SPOTLIGHT => {
            spotlight::toggle();
            LRESULT(0)
        }
        WM_APP_INDEX_READY => {
            appindex::on_index_ready();
            spotlight::on_index_ready();
            LRESULT(0)
        }
        WM_APP_SWITCHER_NEXT => {
            switcher::next();
            LRESULT(0)
        }
        WM_APP_SWITCHER_PREV => {
            switcher::prev();
            LRESULT(0)
        }
        WM_APP_SWITCHER_COMMIT => {
            switcher::commit();
            LRESULT(0)
        }
        WM_APP_SWITCHER_CANCEL => {
            switcher::cancel();
            LRESULT(0)
        }
        WM_APP_SWITCHER_QUIT_SELECTED => {
            switcher::quit_selected();
            LRESULT(0)
        }
        WM_APP_SWITCHER_SAME_APP_NEXT => {
            switcher::same_app_next();
            LRESULT(0)
        }
        WM_APP_FRAME => {
            frameclock::mark_consumed();
            let keep = dock::on_frame();
            frameclock::set_animating(keep);
            LRESULT(0)
        }
        WM_SETTINGCHANGE => {
            if wparam.0 as u32 == SPI_SETDESKWALLPAPER.0 {
                log::info!("Wallpaper setting changed");
                menubar::on_wallpaper_changed();
            }
            if lparam.0 != 0 {
                let ptr = lparam.0 as *const u16;
                let mut len = 0usize;
                while *ptr.add(len) != 0 && len < 64 {
                    len += 1;
                }
                let s = String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len));
                if s == "ImmersiveColorSet" {
                    log::info!("Theme setting changed");
                    let cfg = CORE.with(|c| c.borrow().as_ref().map(|st| st.cfg.clone()));
                    if let Some(cfg) = cfg {
                        theme::apply_win32_menu_theme(&cfg.theme);
                        about::on_theme_changed(&cfg);
                        spotlight::on_theme_changed(&cfg);
                        flyout::on_theme_changed(&cfg);
                        switcher::on_theme_changed(&cfg);
                    }
                    dock::on_theme_changed();
                    menubar::on_theme_changed();
                }
            }
            LRESULT(0)
        }
        WM_APP_QUIT | WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_ENDSESSION => {
            if wparam.0 != 0 {
                taskbar::emergency_restore();
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = KillTimer(hwnd, TIMER_CONFIG_POLL);
            let _ = KillTimer(hwnd, TIMER_TASKBAR_RESHOW);
            let _ = KillTimer(hwnd, TIMER_TASKBAR_GUARD);
            let _ = KillTimer(hwnd, TIMER_FULLSCREEN_SYNC);
            let _ = KillTimer(hwnd, TIMER_UPDATE_CHECK);
            let _ = UnregisterHotKey(hwnd, HOTKEY_EMERGENCY_QUIT);
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn apply_new_config(new_cfg: Config) {
    let action = CORE.with(|c| {
        let Ok(mut guard) = c.try_borrow_mut() else {
            return CoreAction::None;
        };
        let Some(state) = guard.as_mut() else {
            return CoreAction::None;
        };
        state.cfg = new_cfg.clone();
        if new_cfg.hide_taskbar {
            state.tray.remove();
        } else {
            state.tray.show();
        }
        CoreAction::ApplyConfig(new_cfg)
    });

    if let CoreAction::ApplyConfig(cfg) = action {
        let core_hwnd = CORE.with(|c| c.borrow().as_ref().map(|s| s.hwnd));
        if cfg.hide_taskbar {
            taskbar::hide();
            if let Some(h) = core_hwnd {
                unsafe {
                    let _ = SetTimer(h, TIMER_TASKBAR_GUARD, 500, None);
                }
            }
        } else {
            if let Some(h) = core_hwnd {
                unsafe {
                    let _ = KillTimer(h, TIMER_TASKBAR_GUARD);
                }
            }
            taskbar::restore_taskbar_only();
        }
        theme::apply_win32_menu_theme(&cfg.theme);
        dock::apply_config(&cfg);
        hooks::apply_config(&cfg);
        plugins::on_config_changed(&cfg);
        about::on_theme_changed(&cfg);
        spotlight::on_theme_changed(&cfg);
        flyout::on_theme_changed(&cfg);
        switcher::on_theme_changed(&cfg);
        if let Some(h) = core_hwnd {
            menubar::apply_config(&cfg, h);
            if !is_demo_mode() {
                unsafe {
                    if cfg.updates.auto_check {
                        let _ = SetTimer(h, TIMER_UPDATE_CHECK, 3_600_000, None);
                    } else {
                        let _ = KillTimer(h, TIMER_UPDATE_CHECK);
                    }
                }
            }
        }
    }
}

fn sync_fullscreen_zorder() {
    let is_fs = tracker::is_primary_monitor_fullscreen();
    menubar::set_fullscreen_lowered(is_fs);
    plugins::set_paused(is_fs);
    dock::set_fullscreen_lowered(is_fs);
}

pub fn update_core_config(cfg: Config) {
    CORE.with(|c| {
        if let Ok(mut guard) = c.try_borrow_mut() {
            if let Some(s) = guard.as_mut() {
                s.cfg = cfg;
            }
        }
    });
}
