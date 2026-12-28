use crate::applemenu;
use crate::appmenu::{self, AppMenuKind};
use crate::config::{self, Config, TrayIconStyle, TrayVisibility};
use crate::flyout::{self, FlyoutKind};
use crate::gfx::icons;
use crate::gfx::layered::{dip, primary_monitor_info, LayeredWindow};
use crate::gfx::shapes::{
    add_circular_arc, circle, draw_ssaa_4x_shadowed, fill_path, rounded_rect, squircle,
    stroke_path_round,
};
use crate::gfx::text::{draw_text, draw_text_shadow, fit_ellipsis, measure, FontKind};
use crate::msg::{
    WM_APP_APPBAR, WM_APP_OPEN_APPLE_MENU, WM_APP_OPEN_APP_SUBMENU, WM_APP_OPEN_MENUBAR_MENU,
    WM_APP_QUIT, WM_APP_RELOAD_CONFIG, WM_APP_TOGGLE_SPOTLIGHT,
};
use crate::plugins;
use crate::spotlight;
use crate::sysctrl;
use crate::systray::{self, TrayClickKind};
use crate::taskbar;
use crate::theme::{self, Palette};
use crate::tracker;
use crate::tray;
use std::cell::RefCell;
use std::path::Path;
use tiny_skia::{Color, PathBuilder, Pixmap, PixmapPaint, Transform};
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, SYSTEMTIME, WPARAM};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_SHIFT,
};
use windows::Win32::UI::Shell::{ABE_TOP, ABN_FULLSCREENAPP, ABN_POSCHANGED};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DefWindowProcW, DestroyMenu, GetForegroundWindow, KillTimer,
    PostMessageW, SetForegroundWindow, SetTimer, SetWindowPos, ShowWindow, TrackPopupMenuEx,
    HTTRANSPARENT, HWND_BOTTOM, HWND_TOPMOST, MA_NOACTIVATE, MF_SEPARATOR, MF_STRING,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SW_SHOWNA, TPM_LEFTALIGN,
    TPM_RETURNCMD, TPM_RIGHTBUTTON, TPM_TOPALIGN, WM_DPICHANGED, WM_LBUTTONDBLCLK, WM_LBUTTONUP,
    WM_MBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCHITTEST, WM_NULL,
    WM_POWERBROADCAST, WM_RBUTTONUP, WM_TIMER,
};

const WM_MOUSELEAVE: u32 = 0x02A3;

const TIMER_CLOCK: usize = 10;
const TIMER_BATTERY: usize = 11;

const CTX_TASKMGR: usize = 4001;
const CTX_SOUND: usize = 4002;
const CTX_WIFI: usize = 4003;
const CTX_BLUETOOTH: usize = 4004;
const CTX_SETTINGS: usize = 4005;
const CTX_EDIT_CONFIG: usize = 4006;
const CTX_RELOAD_CONFIG: usize = 4007;
const CTX_QUIT: usize = 4008;
const CTX_OPEN_LAUNCHER: usize = 4009;

const CTX_TRAY_HIDE: usize = 4102;
const CTX_TRAY_TOGGLE_STYLE: usize = 4103;
const CTX_TRAY_OPEN_SETTINGS: usize = 4104;

const CTX_PLUGIN_REFRESH: usize = 4201;
const CTX_PLUGIN_OPEN_FOLDER: usize = 4202;
const CTX_PLUGIN_DISABLE: usize = 4203;

#[derive(Clone, Copy, PartialEq, Eq)]
enum HitKind {
    Logo,
    AppMenu(AppMenuKind),
    Plugin(usize),
    PinnedTray(u64),
    Bluetooth,
    Volume,
    Wifi,
    Battery,
    ControlCenter,
    Search,
    Clock,
}

impl HitKind {
    fn flyout_kind(self) -> Option<FlyoutKind> {
        match self {
            HitKind::Plugin(i) => Some(FlyoutKind::Plugin(i)),
            HitKind::Bluetooth => Some(FlyoutKind::Bluetooth),
            HitKind::Volume => Some(FlyoutKind::Volume),
            HitKind::Wifi => Some(FlyoutKind::Wifi),
            HitKind::Battery => Some(FlyoutKind::Battery),
            HitKind::ControlCenter => Some(FlyoutKind::ControlCenter),
            HitKind::Clock => Some(FlyoutKind::Calendar),
            HitKind::Logo | HitKind::AppMenu(_) | HitKind::PinnedTray(_) | HitKind::Search => None,
        }
    }
}

struct HitRect {
    kind: HitKind,
    x0: f32,
    x1: f32,
}

struct MenuBarState {
    win: LayeredWindow,
    core_hwnd: HWND,
    cfg: Config,
    palette: Palette,
    scale: f32,
    mon_left: i32,
    mon_top: i32,
    mon_w: i32,
    mon_h: i32,
    bar_h: i32,
    wallpaper_top_dark: Option<bool>,
    active_app: String,
    battery_pct: Option<u8>,
    battery_charging: bool,
    hits: Vec<HitRect>,
    hovered: Option<HitKind>,
    tracking_leave: bool,
    active_flyout: Option<FlyoutKind>,
    active_app_menu: Option<AppMenuKind>,
    app_menu_pending: Option<(AppMenuKind, i32, i32, HWND)>,
    logo_bottom_screen: (i32, i32),
    rclick_anchor_screen: (i32, i32),
    fullscreen_lowered: bool,
    suppress_next_lbuttonup: bool,
}

thread_local! {
    static MENUBAR: RefCell<Option<MenuBarState>> = const { RefCell::new(None) };
}

#[allow(dead_code)]
pub fn hwnd() -> Option<HWND> {
    MENUBAR.with(|m| m.borrow().as_ref().map(|s| s.win.hwnd))
}

pub fn compute_notch_bounds(wf: f32, scale: f32, notch_reserve_px: f32) -> (f32, f32) {
    if notch_reserve_px <= 0.0 {
        return (wf * 0.62, wf * 0.62);
    }
    let notch_left = ((wf - notch_reserve_px) * 0.5).max(0.0);
    let notch_right = ((wf + notch_reserve_px) * 0.5).min(wf);
    let menu_max_x = (notch_left - 8.0 * scale).min(wf * 0.62).max(0.0);
    let right_min_x = (notch_right + 8.0 * scale).max(menu_max_x).min(wf);
    (menu_max_x, right_min_x)
}

pub fn init(cfg: &Config, core_hwnd: HWND) -> Result<(), String> {
    if !cfg.menu_bar.enabled {
        return Ok(());
    }
    let already = MENUBAR.with(|m| m.borrow().is_some());
    if already {
        return Ok(());
    }

    let win = LayeredWindow::create(
        w!("CanopyMenuBar"),
        w!("Canopy Menu Bar"),
        false,
        Some(menubar_wndproc),
    )?;
    let hwnd = win.hwnd;
    let (mon_left, mon_top, mon_w, mon_h, scale) = primary_monitor_info();
    let palette = theme::current_palette(&cfg.theme);
    let wallpaper_top_dark = theme::wallpaper_top_is_dark(mon_w, mon_h);
    let bar_h = dip(cfg.menu_bar.height.max(20) as f32, scale);
    let (bat_present, pct, chg, _) = sysctrl::read_battery();
    let battery_pct = if bat_present { Some(pct) } else { None };

    let mut state = MenuBarState {
        win,
        core_hwnd,
        cfg: cfg.clone(),
        palette,
        scale,
        mon_left,
        mon_top,
        mon_w,
        mon_h,
        bar_h,
        wallpaper_top_dark,
        active_app: tracker::foreground_app_name(),
        battery_pct,
        battery_charging: chg,
        hits: Vec::new(),
        hovered: None,
        tracking_leave: false,
        active_flyout: None,
        active_app_menu: None,
        app_menu_pending: None,
        logo_bottom_screen: (mon_left + dip(8.0, scale), mon_top + bar_h),
        rclick_anchor_screen: (mon_left + mon_w - dip(80.0, scale), mon_top + bar_h),
        fullscreen_lowered: false,
        suppress_next_lbuttonup: false,
    };

    state.render();

    MENUBAR.with(|m| {
        *m.borrow_mut() = Some(state);
    });

    taskbar::register_appbar(hwnd, WM_APP_APPBAR);
    update_appbar_pos();
    schedule_clock_timer(hwnd, &cfg.menu_bar.clock_format);
    unsafe {
        let _ = SetTimer(hwnd, TIMER_BATTERY, 30_000, None);
        let _ = ShowWindow(hwnd, SW_SHOWNA);
    }
    crate::notch::ensure_above_menubar();
    Ok(())
}

pub fn destroy() {
    let state = MENUBAR.with(|m| m.borrow_mut().take());
    if let Some(s) = state {
        unsafe {
            let _ = KillTimer(s.win.hwnd, TIMER_CLOCK);
            let _ = KillTimer(s.win.hwnd, TIMER_BATTERY);
        }
        taskbar::unregister_appbar(s.win.hwnd);
        drop(s);
    }
}

pub fn reregister_appbar() {
    let hwnd = MENUBAR.with(|m| m.borrow().as_ref().map(|s| s.win.hwnd));
    if let Some(h) = hwnd {
        taskbar::register_appbar(h, WM_APP_APPBAR);
        update_appbar_pos();
    }
}

pub fn update_appbar_pos() {
    let params = MENUBAR.with(|m| {
        let guard = m.borrow();
        let s = guard.as_ref()?;
        let rc = RECT {
            left: s.mon_left,
            top: s.mon_top,
            right: s.mon_left + s.mon_w,
            bottom: s.mon_top + s.bar_h,
        };
        Some((s.win.hwnd, rc))
    });
    if let Some((hwnd, rc)) = params {
        taskbar::position_appbar(hwnd, ABE_TOP, rc);
    }
    crate::notch::ensure_above_menubar();
}

pub fn set_fullscreen_lowered(lowered: bool) {
    let hwnd = MENUBAR.with(|m| {
        let Ok(mut guard) = m.try_borrow_mut() else {
            return None;
        };
        let s = guard.as_mut()?;
        if s.fullscreen_lowered == lowered {
            return None;
        }
        s.fullscreen_lowered = lowered;
        Some(s.win.hwnd)
    });
    if let Some(hwnd) = hwnd {
        if lowered {
            flyout::hide();
        }
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                if lowered { HWND_BOTTOM } else { HWND_TOPMOST },
                0,
                0,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOOWNERZORDER,
            );
        }
        if !lowered {
            crate::notch::ensure_above_menubar();
        }
    }
}

pub fn on_foreground_changed() {
    let name = tracker::foreground_app_name();
    MENUBAR.with(|m| {
        if let Ok(mut guard) = m.try_borrow_mut() {
            if let Some(s) = guard.as_mut() {
                if s.active_app != name {
                    s.active_app = name;
                    s.render();
                }
            }
        }
    });
}

pub fn on_theme_changed() {
    MENUBAR.with(|m| {
        if let Ok(mut guard) = m.try_borrow_mut() {
            if let Some(s) = guard.as_mut() {
                s.palette = theme::current_palette(&s.cfg.theme);
                s.wallpaper_top_dark = theme::wallpaper_top_is_dark(s.mon_w, s.mon_h);
                s.render();
            }
        }
    });
}

pub fn on_display_changed() {
    let hwnd = MENUBAR.with(|m| {
        let Ok(mut guard) = m.try_borrow_mut() else {
            return None;
        };
        let s = guard.as_mut()?;
        let (mon_left, mon_top, mon_w, mon_h, scale) = primary_monitor_info();
        s.mon_left = mon_left;
        s.mon_top = mon_top;
        s.mon_w = mon_w;
        s.mon_h = mon_h;
        s.scale = scale;
        s.bar_h = dip(s.cfg.menu_bar.height.max(20) as f32, scale);
        s.wallpaper_top_dark = theme::wallpaper_top_is_dark(mon_w, mon_h);
        s.render();
        Some(s.win.hwnd)
    });
    if hwnd.is_some() {
        update_appbar_pos();
    }
}

pub fn on_wallpaper_changed() {
    MENUBAR.with(|m| {
        if let Ok(mut guard) = m.try_borrow_mut() {
            if let Some(s) = guard.as_mut() {
                s.wallpaper_top_dark = theme::wallpaper_top_is_dark(s.mon_w, s.mon_h);
                s.render();
            }
        }
    });
}

pub fn on_sysctrl_updated() {
    MENUBAR.with(|m| {
        if let Ok(mut guard) = m.try_borrow_mut() {
            if let Some(s) = guard.as_mut() {
                let (bat_present, pct, chg, _) = sysctrl::read_battery();
                s.battery_pct = if bat_present { Some(pct) } else { None };
                s.battery_charging = chg;
                s.render();
            }
        }
    });
}

pub fn refresh_systray() {
    MENUBAR.with(|m| {
        if let Ok(mut guard) = m.try_borrow_mut() {
            if let Some(s) = guard.as_mut() {
                s.render();
            }
        }
    });
}

pub fn refresh_plugins() {
    MENUBAR.with(|m| {
        if let Ok(mut guard) = m.try_borrow_mut() {
            if let Some(s) = guard.as_mut() {
                s.render();
            }
        }
    });
}

pub fn set_active_flyout(kind: Option<FlyoutKind>) {
    MENUBAR.with(|m| {
        if let Ok(mut guard) = m.try_borrow_mut() {
            if let Some(s) = guard.as_mut() {
                if s.active_flyout != kind {
                    s.active_flyout = kind;
                    s.render();
                }
            }
        }
    });
}

pub fn apply_config(cfg: &Config, core_hwnd: HWND) {
    if !cfg.menu_bar.enabled {
        destroy();
        return;
    }
    let exists = MENUBAR.with(|m| m.borrow().is_some());
    if !exists {
        if let Err(e) = init(cfg, core_hwnd) {
            log::warn!("Failed to initialize menu bar on reload: {e}");
        }
        return;
    }

    let hwnd_and_fmt = MENUBAR.with(|m| {
        let Ok(mut guard) = m.try_borrow_mut() else {
            return None;
        };
        let s = guard.as_mut()?;
        let (mon_left, mon_top, mon_w, mon_h, scale) = primary_monitor_info();
        s.cfg = cfg.clone();
        s.palette = theme::current_palette(&cfg.theme);
        s.mon_left = mon_left;
        s.mon_top = mon_top;
        s.mon_w = mon_w;
        s.mon_h = mon_h;
        s.wallpaper_top_dark = theme::wallpaper_top_is_dark(mon_w, mon_h);
        s.scale = scale;
        s.bar_h = dip(cfg.menu_bar.height.max(20) as f32, scale);
        s.render();
        Some((s.win.hwnd, cfg.menu_bar.clock_format.clone()))
    });

    if let Some((h, fmt)) = hwnd_and_fmt {
        update_appbar_pos();
        schedule_clock_timer(h, &fmt);
    }
    crate::notch::ensure_above_menubar();
}

pub fn open_apple_menu_from_core() {
    let info = MENUBAR.with(|m| {
        m.borrow()
            .as_ref()
            .map(|s| (s.win.hwnd, s.logo_bottom_screen.0, s.logo_bottom_screen.1, s.core_hwnd))
    });
    if let Some((hwnd, x, y, core)) = info {
        applemenu::show(hwnd, x, y, core);
    }
}

pub fn open_app_submenu_from_core() {
    let info = MENUBAR.with(|m| {
        let Ok(mut guard) = m.try_borrow_mut() else {
            return None;
        };
        let s = guard.as_mut()?;
        let (kind, sx, sy, target_hwnd) = s.app_menu_pending.take()?;
        s.active_app_menu = Some(kind);
        s.render();
        Some((s.win.hwnd, s.core_hwnd, kind, sx, sy, target_hwnd))
    });
    if let Some((hwnd, core_hwnd, kind, sx, sy, target_hwnd)) = info {
        appmenu::show(hwnd, sx, sy, core_hwnd, target_hwnd, kind);
        MENUBAR.with(|m| {
            if let Ok(mut guard) = m.try_borrow_mut() {
                if let Some(s) = guard.as_mut() {
                    s.active_app_menu = None;
                    s.render();
                }
            }
        });
    }
}

pub fn open_context_menu_from_core() {
    let info = MENUBAR.with(|m| {
        m.borrow()
            .as_ref()
            .map(|s| (s.win.hwnd, s.rclick_anchor_screen.0, s.rclick_anchor_screen.1, s.core_hwnd))
    });
    let Some((hwnd, sx, sy, core_hwnd)) = info else {
        return;
    };

    unsafe {
        let Ok(hmenu) = CreatePopupMenu() else {
            return;
        };
        let _ = AppendMenuW(hmenu, MF_STRING, CTX_TASKMGR, w!("Task Manager"));
        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(hmenu, MF_STRING, CTX_SOUND, w!("Sound Settings…"));
        let _ = AppendMenuW(hmenu, MF_STRING, CTX_WIFI, w!("Wi-Fi Settings…"));
        let _ = AppendMenuW(hmenu, MF_STRING, CTX_BLUETOOTH, w!("Bluetooth Settings…"));
        let _ = AppendMenuW(hmenu, MF_STRING, CTX_SETTINGS, w!("System Settings…"));
        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(hmenu, MF_STRING, CTX_OPEN_LAUNCHER, w!("Canopy Settings…"));
        let _ = AppendMenuW(hmenu, MF_STRING, CTX_EDIT_CONFIG, w!("Edit Canopy Config"));
        let _ = AppendMenuW(hmenu, MF_STRING, CTX_RELOAD_CONFIG, w!("Reload Config"));
        let _ = AppendMenuW(hmenu, MF_STRING, CTX_QUIT, w!("Quit Canopy"));

        let _ = SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenuEx(
            hmenu,
            (TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RIGHTBUTTON | TPM_RETURNCMD).0,
            sx,
            sy,
            hwnd,
            None,
        );
        let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(hmenu);

        match cmd.0 as usize {
            CTX_TASKMGR => crate::launcher::open("taskmgr.exe"),
            CTX_SOUND => crate::launcher::open("ms-settings:sound"),
            CTX_WIFI => crate::launcher::open("ms-settings:network-wifi"),
            CTX_BLUETOOTH => crate::launcher::open("ms-settings:bluetooth"),
            CTX_SETTINGS => crate::launcher::open("ms-settings:"),
            CTX_OPEN_LAUNCHER => crate::launcher_ui::open_or_focus_launcher(),
            CTX_EDIT_CONFIG => tray::open_config_in_editor(),
            CTX_RELOAD_CONFIG => {
                let _ = PostMessageW(core_hwnd, WM_APP_RELOAD_CONFIG, WPARAM(0), LPARAM(0));
            }
            CTX_QUIT => {
                let _ = PostMessageW(core_hwnd, WM_APP_QUIT, WPARAM(0), LPARAM(0));
            }
            _ => {}
        }
    }
}

impl MenuBarState {
    fn pill_highlight_color(&self, active: bool) -> Color {
        let dark_bg = if self.cfg.menu_bar.transparent {
            self.wallpaper_top_dark.unwrap_or(self.palette.is_dark)
        } else {
            self.palette.is_dark
        };
        if dark_bg {
            Color::from_rgba8(255, 255, 255, if active { 56 } else { 34 })
        } else {
            Color::from_rgba8(0, 0, 0, if active { 38 } else { 20 })
        }
    }

    fn draw_item_pill(&self, pm: &mut Pixmap, kind: HitKind, x0: f32, x1: f32, hf: f32) {
        let is_active = (kind.flyout_kind().is_some() && kind.flyout_kind() == self.active_flyout)
            || matches!(kind, HitKind::AppMenu(k) if Some(k) == self.active_app_menu);
        let is_hovered = self.hovered == Some(kind);
        if is_active || is_hovered {
            let s = self.scale;
            let py = 3.0 * s;
            let ph = (hf - 6.0 * s).max(4.0);
            if let Some(p) = rounded_rect(x0, py, x1 - x0, ph, 5.0 * s) {
                fill_path(pm, &p, self.pill_highlight_color(is_active));
            }
        }
    }

    fn render(&mut self) {
        let w = self.mon_w.max(1) as u32;
        let h = self.bar_h.max(1) as u32;
        let Some(mut pm) = Pixmap::new(w, h) else {
            return;
        };

        let s = self.scale;
        let wf = w as f32;
        let hf = h as f32;
        let transparent = self.cfg.menu_bar.transparent;

        let (bg_color, border_color, fg_color, shadow_col) =
            menubar_style(&self.palette, transparent, self.wallpaper_top_dark);
        if let Some(bg) = rounded_rect(0.0, 0.0, wf, hf, 0.0) {
            fill_path(&mut pm, &bg, bg_color);
        }
        if let Some(bc) = border_color {
            if let Some(line) = rounded_rect(0.0, hf - 1.0, wf, 1.0, 0.0) {
                fill_path(&mut pm, &line, bc);
            }
        }

        self.hits.clear();

        let notch_reserve = crate::notch::reserved_center_width_px(&self.cfg, s);
        let (menu_max_x, right_min_x) = compute_notch_bounds(wf, s, notch_reserve);

        // Left: 14 dip 2x2 squircle logo rendered via 4x SSAA
        let pad_x = 12.0 * s;
        let logo_w = 18.0 * s;
        let logo_h = 18.0 * s;
        let lx = pad_x;
        let lx0 = lx - 6.0 * s;
        let lx1 = lx + logo_w + 6.0 * s;
        self.draw_item_pill(&mut pm, HitKind::Logo, lx0, lx1, hf);
        draw_logo_ssaa(
            &mut pm,
            lx.round() as i32,
            ((hf - logo_h) * 0.5).round() as i32,
            s,
            fg_color,
            shadow_col,
        );
        self.hits.push(HitRect {
            kind: HitKind::Logo,
            x0: lx0,
            x1: lx1,
        });
        self.logo_bottom_screen = (self.mon_left + lx.round() as i32, self.mon_top + self.bar_h);

        // Bold (Geist SemiBold) active app name
        let app_font = 13.0 * s;
        let (_, ah) = measure(&self.active_app, app_font, FontKind::Bold);
        let app_x = lx + logo_w + 12.0 * s;
        let app_y = (hf - ah) * 0.5 - 0.5 * s;
        let app_max_w = if notch_reserve > 0.0 {
            (menu_max_x - app_x - 8.0 * s).max(40.0 * s).min(wf * 0.22)
        } else {
            wf * 0.22
        };
        let fitted_app = fit_ellipsis(&self.active_app, app_font, FontKind::Bold, app_max_w);
        let fitted_w = draw_bar_text(
            &mut pm,
            &fitted_app,
            app_x,
            app_y,
            app_font,
            FontKind::Bold,
            fg_color,
            shadow_col,
        );

        // Left app submenus: File, Edit, View, Window, Help
        let mut menu_x = app_x + fitted_w + 16.0 * s;
        let menu_font = 13.0 * s;
        let (_, mh) = measure("File", menu_font, FontKind::Medium);
        let menu_y = (hf - mh) * 0.5 - 0.5 * s;
        for kind in AppMenuKind::ALL {
            let lbl = kind.label();
            let (mw, _) = measure(lbl, menu_font, FontKind::Medium);
            if menu_x + mw >= menu_max_x {
                break;
            }
            let mx0 = menu_x - 6.0 * s;
            let mx1 = menu_x + mw + 6.0 * s;
            self.draw_item_pill(&mut pm, HitKind::AppMenu(kind), mx0, mx1, hf);
            draw_bar_text(
                &mut pm,
                lbl,
                menu_x,
                menu_y,
                menu_font,
                FontKind::Medium,
                fg_color,
                shadow_col,
            );
            self.hits.push(HitRect {
                kind: HitKind::AppMenu(kind),
                x0: mx0,
                x1: mx1,
            });
            menu_x += mw + 14.0 * s;
        }

        // Right side, right-to-left
        let snap = sysctrl::snapshot();
        let mut dimmed_text = fg_color;
        dimmed_text.set_alpha(0.45);

        let mut rx = wf - 12.0 * s;
        let gap = 15.0 * s;

        // 1. Clock (Geist Medium)
        let st = unsafe { GetLocalTime() };
        let clock_str = format_clock(&st, &self.cfg.menu_bar.clock_format);
        let clock_font = 12.5 * s;
        let (cw, ch) = measure(&clock_str, clock_font, FontKind::Medium);
        let cx = rx - cw;
        let cx0 = cx - 6.0 * s;
        let cx1 = rx + 6.0 * s;
        self.draw_item_pill(&mut pm, HitKind::Clock, cx0, cx1, hf);
        let cy = (hf - ch) * 0.5 - 0.5 * s;
        draw_bar_text(
            &mut pm,
            &clock_str,
            cx,
            cy,
            clock_font,
            FontKind::Medium,
            fg_color,
            shadow_col,
        );
        self.hits.push(HitRect {
            kind: HitKind::Clock,
            x0: cx0,
            x1: cx1,
        });
        rx = cx - gap;

        // 2. Search (16x16 dip 4x SSAA)
        let search_w = 16.0 * s;
        let sx = rx - search_w;
        let sx0 = sx - 5.0 * s;
        let sx1 = rx + 5.0 * s;
        self.draw_item_pill(&mut pm, HitKind::Search, sx0, sx1, hf);
        draw_search_ssaa(
            &mut pm,
            sx.round() as i32,
            ((hf - 16.0 * s) * 0.5).round() as i32,
            s,
            fg_color,
            shadow_col,
        );
        self.hits.push(HitRect {
            kind: HitKind::Search,
            x0: sx0,
            x1: sx1,
        });
        rx = sx - gap;

        // 3. Control Center (18x16 dip 4x SSAA)
        let cc_w = 18.0 * s;
        let cc_x = rx - cc_w;
        let cc_x0 = cc_x - 5.0 * s;
        let cc_x1 = rx + 5.0 * s;
        self.draw_item_pill(&mut pm, HitKind::ControlCenter, cc_x0, cc_x1, hf);
        draw_control_center_ssaa(
            &mut pm,
            cc_x.round() as i32,
            ((hf - 16.0 * s) * 0.5).round() as i32,
            s,
            fg_color,
            shadow_col,
        );
        self.hits.push(HitRect {
            kind: HitKind::ControlCenter,
            x0: cc_x0,
            x1: cc_x1,
        });
        rx = cc_x - gap;

        // 4. Battery (24x14 dip 4x SSAA)
        if self.cfg.menu_bar.show_battery {
            if let Some(pct) = self.battery_pct {
                let pct_str = format!("{pct}%");
                let pct_font = 11.5 * s;
                let (pw, ph) = measure(&pct_str, pct_font, FontKind::Medium);
                let bat_w = 24.0 * s;
                let total_bw = pw + 5.0 * s + bat_w;
                let bx0 = rx - total_bw;
                let hit_x0 = bx0 - 5.0 * s;
                let hit_x1 = rx + 5.0 * s;
                if hit_x0 >= right_min_x {
                    self.draw_item_pill(&mut pm, HitKind::Battery, hit_x0, hit_x1, hf);
                    draw_bar_text(
                        &mut pm,
                        &pct_str,
                        bx0,
                        (hf - ph) * 0.5 - 0.5 * s,
                        pct_font,
                        FontKind::Medium,
                        fg_color,
                        shadow_col,
                    );
                    draw_battery_ssaa(
                        &mut pm,
                        (bx0 + pw + 5.0 * s).round() as i32,
                        ((hf - 14.0 * s) * 0.5).round() as i32,
                        s,
                        pct,
                        self.battery_charging,
                        fg_color,
                        shadow_col,
                    );
                    self.hits.push(HitRect {
                        kind: HitKind::Battery,
                        x0: hit_x0,
                        x1: hit_x1,
                    });
                    rx = bx0 - gap;
                }
            }
        }

        // 5. Wi-Fi (17x15 dip 4x SSAA)
        if self.cfg.menu_bar.show_wifi {
            let wifi_w = 17.0 * s;
            let wx = rx - wifi_w;
            let wx0 = wx - 5.0 * s;
            let wx1 = rx + 5.0 * s;
            if wx0 >= right_min_x {
                self.draw_item_pill(&mut pm, HitKind::Wifi, wx0, wx1, hf);
                let wifi_off = snap.wifi_available && !snap.wifi_on;
                let wifi_col = if wifi_off { dimmed_text } else { fg_color };
                draw_wifi_ssaa(
                    &mut pm,
                    wx.round() as i32,
                    ((hf - 15.0 * s) * 0.5).round() as i32,
                    s,
                    wifi_col,
                    wifi_off,
                    shadow_col,
                );
                self.hits.push(HitRect {
                    kind: HitKind::Wifi,
                    x0: wx0,
                    x1: wx1,
                });
                rx = wx - gap;
            }
        }

        // 6. Volume (17x15 dip 4x SSAA)
        if self.cfg.menu_bar.show_volume {
            let vol_w = 17.0 * s;
            let vx = rx - vol_w;
            let vx0 = vx - 5.0 * s;
            let vx1 = rx + 5.0 * s;
            if vx0 >= right_min_x {
                self.draw_item_pill(&mut pm, HitKind::Volume, vx0, vx1, hf);
                draw_volume_ssaa(
                    &mut pm,
                    vx.round() as i32,
                    ((hf - 15.0 * s) * 0.5).round() as i32,
                    s,
                    snap.muted,
                    snap.volume,
                    fg_color,
                    shadow_col,
                );
                self.hits.push(HitRect {
                    kind: HitKind::Volume,
                    x0: vx0,
                    x1: vx1,
                });
                rx = vx - gap;
            }
        }

        // 7. Bluetooth (13x16 dip 4x SSAA)
        if self.cfg.menu_bar.show_bluetooth && snap.bt_available {
            let bt_w = 13.0 * s;
            let btx = rx - bt_w;
            let btx0 = btx - 5.0 * s;
            let btx1 = rx + 5.0 * s;
            if btx0 >= right_min_x {
                self.draw_item_pill(&mut pm, HitKind::Bluetooth, btx0, btx1, hf);
                let bt_col = if snap.bt_on { fg_color } else { dimmed_text };
                draw_bluetooth_ssaa(
                    &mut pm,
                    btx.round() as i32,
                    ((hf - 16.0 * s) * 0.5).round() as i32,
                    s,
                    bt_col,
                    shadow_col,
                );
                self.hits.push(HitRect {
                    kind: HitKind::Bluetooth,
                    x0: btx0,
                    x1: btx1,
                });
                rx = btx - gap;
            }
        }

        // 8. Pinned System Tray Icons (ordered left-to-right per pinned_tray_order, laid out right-to-left)
        let mut pinned_tray: Vec<systray::TrayAppIcon> = systray::snapshot()
            .into_iter()
            .filter(|icon| self.cfg.menu_bar.tray_visibility(&icon.app_id) == TrayVisibility::MenuBar)
            .collect();
        sort_pinned_tray_icons(&mut pinned_tray, &self.cfg.menu_bar.pinned_tray_order);

        let icon_px = dip(16.0, s).max(1) as u32;
        let tray_pad = 5.0 * s;
        let tray_gap = 12.0 * s;
        let mut drew_any_tray = false;
        let mut hit_collision = false;
        for tray_icon in pinned_tray.iter().rev() {
            let slot_w = icon_px as f32;
            let px = rx - slot_w;
            let px0 = px - tray_pad;
            let px1 = rx + tray_pad;
            if px0 < right_min_x {
                hit_collision = true;
                break;
            }
            self.draw_item_pill(&mut pm, HitKind::PinnedTray(tray_icon.key), px0, px1, hf);
            let rule = self.cfg.menu_bar.tray_rule(&tray_icon.app_id);
            let style = rule.map(|r| r.icon_style).unwrap_or(TrayIconStyle::AutoMono);
            let rendered = rule
                .and_then(|r| r.custom_icon.as_deref())
                .filter(|p| !p.is_empty())
                .and_then(|p| {
                    icons::load_custom_menubar_icon(
                        p,
                        icon_px,
                        fg_color,
                        shadow_col,
                        rule.map(|r| r.custom_icon_template).unwrap_or(true),
                    )
                })
                .unwrap_or_else(|| {
                    icons::render_menubar_tray_icon(
                        &tray_icon.icon,
                        icon_px,
                        fg_color,
                        shadow_col,
                        style,
                    )
                });
            let dst_x = px.round() as i32;
            let dst_y = ((hf - rendered.height() as f32) * 0.5).round() as i32;
            pm.draw_pixmap(
                dst_x,
                dst_y,
                rendered.as_ref(),
                &PixmapPaint::default(),
                Transform::identity(),
                None,
            );
            self.hits.push(HitRect {
                kind: HitKind::PinnedTray(tray_icon.key),
                x0: px0,
                x1: px1,
            });
            rx = px - tray_gap;
            drew_any_tray = true;
        }
        if drew_any_tray && !hit_collision {
            rx -= gap - tray_gap;
        }

        // 9. Status Plugins (first plugin leftmost, laid out right-to-left)
        if !hit_collision {
            let plugin_snaps = plugins::snapshot();
            let plugin_font = 12.0 * s;
            let plugin_icon_sz = 14.0 * s;
            let plugin_pad = 6.0 * s;
            let plugin_max_text_w = 160.0 * s;
            for (idx, plug) in plugin_snaps.iter().enumerate().rev() {
                let bar = plug.payload.as_ref().map(|p| &p.bar);
                let icon_str = bar
                    .and_then(|b| b.icon.as_deref())
                    .filter(|val| !val.is_empty());
                let template_icon = bar.map(|b| b.template_icon).unwrap_or(true);
                let raw_text = bar
                    .and_then(|b| b.text.as_deref())
                    .filter(|val| !val.is_empty())
                    .or_else(|| {
                        if icon_str.is_none() {
                            Some(plug.name.as_str())
                        } else {
                            None
                        }
                    });
                let fitted_text =
                    raw_text.map(|t| fit_ellipsis(t, plugin_font, FontKind::Medium, plugin_max_text_w));
                let (text_w, text_h) = fitted_text
                    .as_deref()
                    .map(|t| measure(t, plugin_font, FontKind::Medium))
                    .unwrap_or((0.0, 0.0));
                let inner_gap = if icon_str.is_some() && fitted_text.is_some() {
                    5.0 * s
                } else {
                    0.0
                };
                let content_w = if icon_str.is_some() { plugin_icon_sz } else { 0.0 }
                    + inner_gap
                    + text_w;
                let px = rx - content_w;
                let px0 = px - plugin_pad;
                let px1 = rx + plugin_pad;
                if px0 < right_min_x {
                    break;
                }
                self.draw_item_pill(&mut pm, HitKind::Plugin(idx), px0, px1, hf);
                let mut draw_x = px;
                if let Some(icon_name) = icon_str {
                    let iy = (hf - plugin_icon_sz) * 0.5;
                    if plugins::draw_plugin_icon(
                        &mut pm,
                        icon_name,
                        &plug.dir,
                        template_icon,
                        draw_x,
                        iy,
                        plugin_icon_sz,
                        fg_color,
                        shadow_col,
                    ) {
                        draw_x += plugin_icon_sz + inner_gap;
                    }
                }
                if let Some(ref txt) = fitted_text {
                    let ty = (hf - text_h) * 0.5 - 0.5 * s;
                    draw_bar_text(
                        &mut pm,
                        txt,
                        draw_x,
                        ty,
                        plugin_font,
                        FontKind::Medium,
                        fg_color,
                        shadow_col,
                    );
                }
                self.hits.push(HitRect {
                    kind: HitKind::Plugin(idx),
                    x0: px0,
                    x1: px1,
                });
                rx = px - gap;
            }
        }

        self.win.present(self.mon_left, self.mon_top, &pm);
    }
}

fn sort_pinned_tray_icons(icons: &mut [systray::TrayAppIcon], order: &[String]) {
    icons.sort_by(|a, b| {
        let pos_a = order
            .iter()
            .position(|id| id.eq_ignore_ascii_case(&a.app_id))
            .unwrap_or(usize::MAX);
        let pos_b = order
            .iter()
            .position(|id| id.eq_ignore_ascii_case(&b.app_id))
            .unwrap_or(usize::MAX);
        pos_a
            .cmp(&pos_b)
            .then_with(|| {
                a.display_name
                    .to_ascii_lowercase()
                    .cmp(&b.display_name.to_ascii_lowercase())
            })
            .then_with(|| {
                a.app_id
                    .to_ascii_lowercase()
                    .cmp(&b.app_id.to_ascii_lowercase())
            })
            .then_with(|| a.key.cmp(&b.key))
    });
}

fn show_pinned_tray_menu(hwnd: HWND, core_hwnd: HWND, sx: i32, sy: i32, key: u64) {
    let Some(icon) = systray::icon_by_key(key) else {
        return;
    };
    let app_id = icon.app_id;
    let display_name = icon.display_name;
    let cur_style = config::load_or_create().menu_bar.tray_icon_style(&app_id);
    let toggle_label = match cur_style {
        TrayIconStyle::AutoMono => w!("Switch to Original Color"),
        TrayIconStyle::Original => w!("Switch to Auto-Mono"),
    };

    unsafe {
        let Ok(hmenu) = CreatePopupMenu() else {
            return;
        };
        let _ = AppendMenuW(
            hmenu,
            MF_STRING,
            CTX_TRAY_HIDE,
            w!("Remove from Menu Bar"),
        );
        let _ = AppendMenuW(hmenu, MF_STRING, CTX_TRAY_TOGGLE_STYLE, toggle_label);
        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(
            hmenu,
            MF_STRING,
            CTX_TRAY_OPEN_SETTINGS,
            w!("Open Menu Bar Settings…"),
        );

        let _ = SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenuEx(
            hmenu,
            (TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RIGHTBUTTON | TPM_RETURNCMD).0,
            sx,
            sy,
            hwnd,
            None,
        );
        let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(hmenu);

        match cmd.0 as usize {
            CTX_TRAY_HIDE => {
                let mut cfg = config::load_or_create();
                cfg.menu_bar
                    .set_tray_visibility(&app_id, TrayVisibility::Hidden, Some(display_name));
                if let Err(e) = config::save(&cfg) {
                    log::warn!("Failed to save config after removing tray icon from menu bar: {e}");
                } else {
                    let _ = PostMessageW(core_hwnd, WM_APP_RELOAD_CONFIG, WPARAM(0), LPARAM(0));
                }
            }
            CTX_TRAY_TOGGLE_STYLE => {
                let mut cfg = config::load_or_create();
                let next_style = match cfg.menu_bar.tray_icon_style(&app_id) {
                    TrayIconStyle::AutoMono => TrayIconStyle::Original,
                    TrayIconStyle::Original => TrayIconStyle::AutoMono,
                };
                let mut rule = cfg
                    .menu_bar
                    .tray_rule(&app_id)
                    .cloned()
                    .unwrap_or_default();
                rule.visibility = TrayVisibility::MenuBar;
                rule.icon_style = next_style;
                if rule.custom_icon.is_some() {
                    rule.custom_icon_template = next_style == TrayIconStyle::AutoMono;
                }
                if rule.label.is_none() {
                    rule.label = Some(display_name);
                }
                cfg.menu_bar
                    .tray_rules
                    .retain(|k, _| !k.eq_ignore_ascii_case(&app_id));
                cfg.menu_bar
                    .tray_rules
                    .insert(app_id.to_ascii_lowercase(), rule);
                if let Err(e) = config::save(&cfg) {
                    log::warn!("Failed to save config after toggling tray icon style: {e}");
                } else {
                    let _ = PostMessageW(core_hwnd, WM_APP_RELOAD_CONFIG, WPARAM(0), LPARAM(0));
                }
            }
            CTX_TRAY_OPEN_SETTINGS => crate::launcher_ui::open_or_focus_launcher(),
            _ => {}
        }
    }
}

fn show_plugin_menu(hwnd: HWND, core_hwnd: HWND, sx: i32, sy: i32, plugin_id: &str, dir: &Path) {
    unsafe {
        let Ok(hmenu) = CreatePopupMenu() else {
            return;
        };
        let _ = AppendMenuW(hmenu, MF_STRING, CTX_PLUGIN_REFRESH, w!("Refresh Now"));
        let _ = AppendMenuW(
            hmenu,
            MF_STRING,
            CTX_PLUGIN_OPEN_FOLDER,
            w!("Open Plugin Folder"),
        );
        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(hmenu, MF_STRING, CTX_PLUGIN_DISABLE, w!("Disable Plugin"));

        let _ = SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenuEx(
            hmenu,
            (TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RIGHTBUTTON | TPM_RETURNCMD).0,
            sx,
            sy,
            hwnd,
            None,
        );
        let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(hmenu);

        match cmd.0 as usize {
            CTX_PLUGIN_REFRESH => plugins::trigger_refresh(plugin_id),
            CTX_PLUGIN_OPEN_FOLDER => crate::launcher::open(dir),
            CTX_PLUGIN_DISABLE => {
                let mut cfg = config::load_or_create();
                if !cfg
                    .menu_bar
                    .disabled_plugins
                    .iter()
                    .any(|p| p.eq_ignore_ascii_case(plugin_id))
                {
                    cfg.menu_bar.disabled_plugins.push(plugin_id.to_string());
                }
                if let Err(e) = config::save(&cfg) {
                    log::warn!("Failed to save config after disabling plugin: {e}");
                } else {
                    let _ = PostMessageW(core_hwnd, WM_APP_RELOAD_CONFIG, WPARAM(0), LPARAM(0));
                }
            }
            _ => {}
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_bar_text(
    pm: &mut Pixmap,
    text: &str,
    x: f32,
    y: f32,
    px: f32,
    kind: FontKind,
    color: Color,
    shadow: Option<Color>,
) -> f32 {
    if let Some(sc) = shadow {
        draw_text_shadow(pm, text, x, y, px, kind, color, sc, 1.0)
    } else {
        draw_text(pm, text, x, y, px, kind, color)
    }
}

fn draw_logo_ssaa(pm: &mut Pixmap, dst_x: i32, dst_y: i32, s: f32, color: Color, shadow: Option<Color>) {
    let w = (18.0 * s).round().max(1.0) as u32;
    let h = (18.0 * s).round().max(1.0) as u32;
    let k = 4.0 * s;
    draw_ssaa_4x_shadowed(pm, dst_x, dst_y, w, h, shadow, |hi| {
        let sq = 6.2 * k;
        let gap = 2.0 * k;
        let ox = 1.8 * k;
        let oy = 1.8 * k;
        for idx in 0..4 {
            let col = (idx % 2) as f32;
            let row = (idx / 2) as f32;
            if let Some(p) = squircle(ox + col * (sq + gap), oy + row * (sq + gap), sq, sq) {
                fill_path(hi, &p, color);
            }
        }
    });
}

fn draw_search_ssaa(pm: &mut Pixmap, dst_x: i32, dst_y: i32, s: f32, color: Color, shadow: Option<Color>) {
    let w = (16.0 * s).round().max(1.0) as u32;
    let h = (16.0 * s).round().max(1.0) as u32;
    let k = 4.0 * s;
    draw_ssaa_4x_shadowed(pm, dst_x, dst_y, w, h, shadow, |hi| {
        let cx = 6.6 * k;
        let cy = 6.6 * k;
        let r = 4.5 * k;
        if let Some(c) = circle(cx, cy, r) {
            stroke_path_round(hi, &c, color, 1.55 * k);
        }
        let mut pb = PathBuilder::new();
        pb.move_to(cx + 3.3 * k, cy + 3.3 * k);
        pb.line_to(cx + 7.2 * k, cy + 7.2 * k);
        if let Some(handle) = pb.finish() {
            stroke_path_round(hi, &handle, color, 1.65 * k);
        }
    });
}

fn draw_control_center_ssaa(
    pm: &mut Pixmap,
    dst_x: i32,
    dst_y: i32,
    s: f32,
    color: Color,
    shadow: Option<Color>,
) {
    let w = (18.0 * s).round().max(1.0) as u32;
    let h = (16.0 * s).round().max(1.0) as u32;
    let k = 4.0 * s;
    draw_ssaa_4x_shadowed(pm, dst_x, dst_y, w, h, shadow, |hi| {
        let pill_w = 15.0 * k;
        let pill_h = 6.2 * k;
        let ox = 1.5 * k;
        let top_y = 0.9 * k;
        let bot_y = top_y + pill_h + 1.8 * k;

        // Top pill: crisp outline + right knob
        if let Some(track) = rounded_rect(ox, top_y, pill_w, pill_h, pill_h * 0.5) {
            stroke_path_round(hi, &track, color, 1.2 * k);
        }
        if let Some(knob) = circle(ox + pill_w - pill_h * 0.5, top_y + pill_h * 0.5, pill_h * 0.34) {
            fill_path(hi, &knob, color);
        }

        // Bottom pill: translucent fill + thin border + left knob
        let mut pill_fill = color;
        pill_fill.set_alpha(color.alpha() * 0.32);
        if let Some(track) = rounded_rect(ox, bot_y, pill_w, pill_h, pill_h * 0.5) {
            fill_path(hi, &track, pill_fill);
            stroke_path_round(hi, &track, color, 1.05 * k);
        }
        if let Some(knob) = circle(ox + pill_h * 0.5, bot_y + pill_h * 0.5, pill_h * 0.34) {
            fill_path(hi, &knob, color);
        }
    });
}

fn draw_wifi_ssaa(
    pm: &mut Pixmap,
    dst_x: i32,
    dst_y: i32,
    s: f32,
    color: Color,
    off: bool,
    shadow: Option<Color>,
) {
    let w = (17.0 * s).round().max(1.0) as u32;
    let h = (15.0 * s).round().max(1.0) as u32;
    let k = 4.0 * s;
    draw_ssaa_4x_shadowed(pm, dst_x, dst_y, w, h, shadow, |hi| {
        let cx = 8.5 * k;
        let base_y = 12.2 * k;
        if let Some(dot) = circle(cx, base_y, 1.35 * k) {
            fill_path(hi, &dot, color);
        }
        for rad in [4.0 * k, 7.2 * k, 10.4 * k] {
            let mut pb = PathBuilder::new();
            add_circular_arc(&mut pb, cx, base_y, rad, -135.0, -45.0);
            if let Some(arc) = pb.finish() {
                stroke_path_round(hi, &arc, color, 1.45 * k);
            }
        }
        if off {
            let mut pb = PathBuilder::new();
            pb.move_to(2.5 * k, 12.5 * k);
            pb.line_to(14.5 * k, 2.2 * k);
            if let Some(slash) = pb.finish() {
                stroke_path_round(hi, &slash, color, 1.45 * k);
            }
        }
    });
}

fn draw_volume_ssaa(
    pm: &mut Pixmap,
    dst_x: i32,
    dst_y: i32,
    s: f32,
    muted: bool,
    vol: f32,
    color: Color,
    shadow: Option<Color>,
) {
    let w = (17.0 * s).round().max(1.0) as u32;
    let h = (15.0 * s).round().max(1.0) as u32;
    let k = 4.0 * s;
    draw_ssaa_4x_shadowed(pm, dst_x, dst_y, w, h, shadow, |hi| {
        let cy = 7.5 * k;
        let mut pb = PathBuilder::new();
        pb.move_to(1.4 * k, cy - 2.3 * k);
        pb.line_to(4.2 * k, cy - 2.3 * k);
        pb.line_to(7.8 * k, cy - 5.1 * k);
        pb.line_to(7.8 * k, cy + 5.1 * k);
        pb.line_to(4.2 * k, cy + 2.3 * k);
        pb.line_to(1.4 * k, cy + 2.3 * k);
        pb.close();
        if let Some(body) = pb.finish() {
            fill_path(hi, &body, color);
            stroke_path_round(hi, &body, color, 0.7 * k);
        }
        if muted || vol <= 0.01 {
            let mut xs = PathBuilder::new();
            xs.move_to(10.5 * k, cy - 2.6 * k);
            xs.line_to(14.8 * k, cy + 2.6 * k);
            xs.move_to(14.8 * k, cy - 2.6 * k);
            xs.line_to(10.5 * k, cy + 2.6 * k);
            if let Some(xp) = xs.finish() {
                stroke_path_round(hi, &xp, Color::from_rgba8(255, 69, 58, 255), 1.4 * k);
            }
        } else {
            let mut w1 = PathBuilder::new();
            add_circular_arc(&mut w1, 7.6 * k, cy, 3.6 * k, -42.0, 42.0);
            if let Some(p1) = w1.finish() {
                stroke_path_round(hi, &p1, color, 1.35 * k);
            }
            if vol > 0.45 {
                let mut w2 = PathBuilder::new();
                add_circular_arc(&mut w2, 7.6 * k, cy, 6.4 * k, -44.0, 44.0);
                if let Some(p2) = w2.finish() {
                    stroke_path_round(hi, &p2, color, 1.35 * k);
                }
            }
        }
    });
}

fn draw_bluetooth_ssaa(
    pm: &mut Pixmap,
    dst_x: i32,
    dst_y: i32,
    s: f32,
    color: Color,
    shadow: Option<Color>,
) {
    let w = (13.0 * s).round().max(1.0) as u32;
    let h = (16.0 * s).round().max(1.0) as u32;
    let k = 4.0 * s;
    draw_ssaa_4x_shadowed(pm, dst_x, dst_y, w, h, shadow, |hi| {
        let cx = 6.2 * k;
        let cy = 8.0 * k;
        let mut pb = PathBuilder::new();
        pb.move_to(cx - 3.0 * k, cy - 2.8 * k);
        pb.line_to(cx + 3.0 * k, cy + 2.6 * k);
        pb.line_to(cx, cy + 5.6 * k);
        pb.line_to(cx, cy - 5.6 * k);
        pb.line_to(cx + 3.0 * k, cy - 2.6 * k);
        pb.line_to(cx - 3.0 * k, cy + 2.8 * k);
        if let Some(p) = pb.finish() {
            stroke_path_round(hi, &p, color, 1.35 * k);
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn draw_battery_ssaa(
    pm: &mut Pixmap,
    dst_x: i32,
    dst_y: i32,
    s: f32,
    pct: u8,
    charging: bool,
    color: Color,
    shadow: Option<Color>,
) {
    let w = (24.0 * s).round().max(1.0) as u32;
    let h = (14.0 * s).round().max(1.0) as u32;
    let k = 4.0 * s;
    draw_ssaa_4x_shadowed(pm, dst_x, dst_y, w, h, shadow, |hi| {
        let ox = 0.8 * k;
        let bw = 20.5 * k;
        let bh = 10.8 * k;
        let by = (14.0 * k - bh) * 0.5;
        if let Some(outline) = rounded_rect(ox, by, bw, bh, 3.0 * k) {
            stroke_path_round(hi, &outline, color, 1.2 * k);
        }
        if let Some(nub) = rounded_rect(ox + bw + 1.0 * k, by + 3.2 * k, 1.8 * k, 4.4 * k, 0.9 * k) {
            fill_path(hi, &nub, color);
        }

        let frac = (pct as f32 / 100.0).clamp(0.08, 1.0);
        let fill_w = (bw - 4.0 * k) * frac;
        let fill_color = if charging {
            Color::from_rgba8(52, 199, 89, 255)
        } else if pct <= 20 {
            Color::from_rgba8(255, 69, 58, 255)
        } else {
            color
        };
        if let Some(fill) = rounded_rect(ox + 2.0 * k, by + 2.0 * k, fill_w, bh - 4.0 * k, 1.4 * k) {
            fill_path(hi, &fill, fill_color);
        }

        if charging {
            let mx = ox + bw * 0.5;
            let my = by + bh * 0.5;
            let mut pb = PathBuilder::new();
            pb.move_to(mx + 1.0 * k, my - 3.8 * k);
            pb.line_to(mx - 2.1 * k, my + 0.4 * k);
            pb.line_to(mx + 0.2 * k, my + 0.4 * k);
            pb.line_to(mx - 1.0 * k, my + 3.8 * k);
            pb.line_to(mx + 2.1 * k, my - 0.4 * k);
            pb.line_to(mx - 0.2 * k, my - 0.4 * k);
            pb.close();
            if let Some(bolt) = pb.finish() {
                fill_path(hi, &bolt, Color::from_rgba8(255, 255, 255, 255));
            }
        }
    });
}

fn schedule_clock_timer(hwnd: HWND, fmt: &str) {
    let ms = if fmt.contains("ss") {
        1000
    } else {
        let st = unsafe { GetLocalTime() };
        let rem = (60_i32 - st.wSecond as i32) * 1000 - st.wMilliseconds as i32;
        rem.clamp(100, 60_000) as u32
    };
    unsafe {
        let _ = SetTimer(hwnd, TIMER_CLOCK, ms, None);
    }
}

pub fn format_clock(st: &SYSTEMTIME, fmt: &str) -> String {
    const DAYS_SHORT: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const DAYS_FULL: [&str; 7] = [
        "Sunday",
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
    ];
    const MONTHS_SHORT: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    const MONTHS_FULL: [&str; 12] = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];

    let dow = (st.wDayOfWeek as usize).min(6);
    let mon = (st.wMonth as usize).saturating_sub(1).min(11);
    let h24 = st.wHour;
    let h12 = match h24 % 12 {
        0 => 12,
        v => v,
    };
    let ampm = if h24 < 12 { "AM" } else { "PM" };

    let tokens: [(&str, String); 13] = [
        ("dddd", DAYS_FULL[dow].to_string()),
        ("ddd", DAYS_SHORT[dow].to_string()),
        ("dd", format!("{:02}", st.wDay)),
        ("d", format!("{}", st.wDay)),
        ("MMMM", MONTHS_FULL[mon].to_string()),
        ("MMM", MONTHS_SHORT[mon].to_string()),
        ("HH", format!("{:02}", h24)),
        ("H", format!("{}", h24)),
        ("hh", format!("{:02}", h12)),
        ("h", format!("{}", h12)),
        ("mm", format!("{:02}", st.wMinute)),
        ("ss", format!("{:02}", st.wSecond)),
        ("tt", ampm.to_string()),
    ];

    let mut out = String::new();
    let mut rest = fmt;
    while !rest.is_empty() {
        let mut matched = false;
        for (tok, val) in &tokens {
            if rest.starts_with(tok) {
                out.push_str(val);
                rest = &rest[tok.len()..];
                matched = true;
                break;
            }
        }
        if !matched {
            if let Some(ch) = rest.chars().next() {
                out.push(ch);
                rest = &rest[ch.len_utf8()..];
            }
        }
    }
    out
}

unsafe extern "system" fn menubar_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_NCHITTEST => {
            let sx = (lparam.0 as u32 & 0xFFFF) as i16 as i32;
            let sy = ((lparam.0 as u32 >> 16) & 0xFFFF) as i16 as i32;
            if crate::notch::contains_screen_point(sx, sy) {
                return LRESULT(HTTRANSPARENT as isize);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_TIMER => {
            match wparam.0 {
                TIMER_CLOCK => {
                    let fmt = MENUBAR.with(|m| {
                        if let Ok(mut guard) = m.try_borrow_mut() {
                            if let Some(s) = guard.as_mut() {
                                s.render();
                                return Some(s.cfg.menu_bar.clock_format.clone());
                            }
                        }
                        None
                    });
                    if let Some(f) = fmt {
                        schedule_clock_timer(hwnd, &f);
                    }
                }
                TIMER_BATTERY => {
                    let (bat_present, pct, chg, _) = sysctrl::read_battery();
                    let next_pct = if bat_present { Some(pct) } else { None };
                    MENUBAR.with(|m| {
                        if let Ok(mut guard) = m.try_borrow_mut() {
                            if let Some(s) = guard.as_mut() {
                                if s.battery_pct != next_pct || s.battery_charging != chg {
                                    s.battery_pct = next_pct;
                                    s.battery_charging = chg;
                                    s.render();
                                }
                            }
                        }
                    });
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_POWERBROADCAST => {
            let (bat_present, pct, chg, _) = sysctrl::read_battery();
            let next_pct = if bat_present { Some(pct) } else { None };
            MENUBAR.with(|m| {
                if let Ok(mut guard) = m.try_borrow_mut() {
                    if let Some(s) = guard.as_mut() {
                        s.battery_pct = next_pct;
                        s.battery_charging = chg;
                        s.render();
                    }
                }
            });
            LRESULT(1)
        }
        WM_MOUSEMOVE => {
            let mx = (lparam.0 as i16) as f32;
            let need_track = MENUBAR.with(|m| {
                let Ok(mut guard) = m.try_borrow_mut() else {
                    return false;
                };
                let Some(s) = guard.as_mut() else {
                    return false;
                };
                let next = s
                    .hits
                    .iter()
                    .find(|h| mx >= h.x0 && mx <= h.x1)
                    .map(|h| h.kind);
                if next != s.hovered {
                    s.hovered = next;
                    s.render();
                }
                if !s.tracking_leave {
                    s.tracking_leave = true;
                    true
                } else {
                    false
                }
            });
            if need_track {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut tme);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            MENUBAR.with(|m| {
                if let Ok(mut guard) = m.try_borrow_mut() {
                    if let Some(s) = guard.as_mut() {
                        s.tracking_leave = false;
                        if s.hovered.take().is_some() {
                            s.render();
                        }
                    }
                }
            });
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let screen_x = (lparam.0 as i16) as i32;
            let delta = ((wparam.0 >> 16) as i16) as i32;
            let on_vol = MENUBAR.with(|m| {
                let Ok(guard) = m.try_borrow() else {
                    return false;
                };
                let Some(s) = guard.as_ref() else {
                    return false;
                };
                let mx = (screen_x - s.mon_left) as f32;
                s.hits
                    .iter()
                    .find(|h| mx >= h.x0 && mx <= h.x1)
                    .map(|h| h.kind == HitKind::Volume)
                    .unwrap_or(false)
            });
            if on_vol && delta != 0 {
                sysctrl::step_volume(if delta > 0 { 0.05 } else { -0.05 });
                on_sysctrl_updated();
                flyout::on_sysctrl_updated();
                let (vol, muted, _) = sysctrl::read_volume();
                crate::notch::trigger_hud_volume(vol, muted);
            }
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            let mx = (lparam.0 as i16) as f32;
            let hit = MENUBAR.with(|m| {
                let Ok(mut guard) = m.try_borrow_mut() else {
                    return None;
                };
                let s = guard.as_mut()?;
                let h = s.hits.iter().find(|h| mx >= h.x0 && mx <= h.x1)?;
                if let HitKind::PinnedTray(key) = h.kind {
                    s.suppress_next_lbuttonup = true;
                    let rect = RECT {
                        left: s.mon_left + h.x0.round() as i32,
                        top: s.mon_top,
                        right: s.mon_left + h.x1.round() as i32,
                        bottom: s.mon_top + s.bar_h,
                    };
                    Some((key, rect))
                } else {
                    None
                }
            });
            if let Some((key, rect)) = hit {
                flyout::hide();
                systray::send_click(key, TrayClickKind::DoubleLeft, rect);
            }
            LRESULT(0)
        }
        WM_MBUTTONUP => {
            let mx = (lparam.0 as i16) as f32;
            let hit = MENUBAR.with(|m| {
                let Ok(guard) = m.try_borrow() else {
                    return None;
                };
                let s = guard.as_ref()?;
                let h = s.hits.iter().find(|h| mx >= h.x0 && mx <= h.x1)?;
                if let HitKind::PinnedTray(key) = h.kind {
                    let rect = RECT {
                        left: s.mon_left + h.x0.round() as i32,
                        top: s.mon_top,
                        right: s.mon_left + h.x1.round() as i32,
                        bottom: s.mon_top + s.bar_h,
                    };
                    Some((key, rect))
                } else {
                    None
                }
            });
            if let Some((key, rect)) = hit {
                flyout::hide();
                systray::send_click(key, TrayClickKind::Middle, rect);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let suppressed = MENUBAR.with(|m| {
                let Ok(mut guard) = m.try_borrow_mut() else {
                    return false;
                };
                let Some(s) = guard.as_mut() else {
                    return false;
                };
                if s.suppress_next_lbuttonup {
                    s.suppress_next_lbuttonup = false;
                    true
                } else {
                    false
                }
            });
            if suppressed {
                return LRESULT(0);
            }

            let mx = (lparam.0 as i16) as f32;
            let fg_now = GetForegroundWindow();
            let hit = MENUBAR.with(|m| {
                let Ok(mut guard) = m.try_borrow_mut() else {
                    return None;
                };
                let s = guard.as_mut()?;
                let h = s.hits.iter().find(|h| mx >= h.x0 && mx <= h.x1)?;
                let kind = h.kind;
                let x0 = h.x0;
                let x1 = h.x1;
                let anchor_cx = s.mon_left + ((x0 + x1) * 0.5).round() as i32;
                let bar_bottom = s.mon_top + s.bar_h;
                let item_rect = RECT {
                    left: s.mon_left + x0.round() as i32,
                    top: s.mon_top,
                    right: s.mon_left + x1.round() as i32,
                    bottom: bar_bottom,
                };
                if let HitKind::AppMenu(am_kind) = kind {
                    s.app_menu_pending =
                        Some((am_kind, s.mon_left + x0.round() as i32, bar_bottom, fg_now));
                }
                Some((kind, s.core_hwnd, anchor_cx, bar_bottom, item_rect))
            });

            if let Some((kind, core_hwnd, anchor_cx, bar_bottom, item_rect)) = hit {
                match kind {
                    HitKind::Logo => {
                        flyout::hide();
                        let _ = PostMessageW(core_hwnd, WM_APP_OPEN_APPLE_MENU, WPARAM(0), LPARAM(0));
                    }
                    HitKind::AppMenu(_) => {
                        flyout::hide();
                        let _ =
                            PostMessageW(core_hwnd, WM_APP_OPEN_APP_SUBMENU, WPARAM(0), LPARAM(0));
                    }
                    HitKind::Search => {
                        flyout::hide();
                        let _ =
                            PostMessageW(core_hwnd, WM_APP_TOGGLE_SPOTLIGHT, WPARAM(0), LPARAM(0));
                    }
                    HitKind::PinnedTray(key) => {
                        flyout::hide();
                        systray::send_click(key, TrayClickKind::Left, item_rect);
                    }
                    _ => {
                        if let Some(fk) = kind.flyout_kind() {
                            spotlight::hide();
                            flyout::toggle(fk, anchor_cx, bar_bottom);
                        }
                    }
                }
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            let mx = (lparam.0 as i16) as i32;
            let mxf = mx as f32;
            let shift_held = (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;
            let info = MENUBAR.with(|m| {
                let Ok(mut guard) = m.try_borrow_mut() else {
                    return None;
                };
                let s = guard.as_mut()?;
                let sx = s.mon_left + mx;
                let bar_bottom = s.mon_top + s.bar_h;
                s.rclick_anchor_screen = (sx, bar_bottom);
                let hit = s
                    .hits
                    .iter()
                    .find(|h| mxf >= h.x0 && mxf <= h.x1)
                    .map(|h| {
                        let rect = RECT {
                            left: s.mon_left + h.x0.round() as i32,
                            top: s.mon_top,
                            right: s.mon_left + h.x1.round() as i32,
                            bottom: bar_bottom,
                        };
                        (h.kind, rect)
                    });
                Some((s.core_hwnd, sx, bar_bottom, hit))
            });
            if let Some((ch, sx, sy, hit)) = info {
                match hit {
                    Some((HitKind::PinnedTray(key), rect)) => {
                        flyout::hide();
                        if shift_held {
                            show_pinned_tray_menu(hwnd, ch, sx, sy, key);
                        } else {
                            systray::send_click(key, TrayClickKind::Right, rect);
                        }
                    }
                    Some((HitKind::Plugin(idx), _)) => {
                        flyout::hide();
                        if let Some(plug) = plugins::snapshot().into_iter().nth(idx) {
                            show_plugin_menu(hwnd, ch, sx, sy, &plug.id, &plug.dir);
                        }
                    }
                    _ => {
                        flyout::hide();
                        let _ = PostMessageW(ch, WM_APP_OPEN_MENUBAR_MENU, WPARAM(0), LPARAM(0));
                    }
                }
            }
            LRESULT(0)
        }
        WM_DPICHANGED => {
            on_display_changed();
            LRESULT(0)
        }
        WM_APP_APPBAR => {
            let code = wparam.0 as u32;
            if code == ABN_POSCHANGED {
                update_appbar_pos();
            } else if code == ABN_FULLSCREENAPP {
                let is_fs = lparam.0 != 0;
                set_fullscreen_lowered(is_fs);
                tracker::schedule_fullscreen_sync(150);
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn menubar_style(
    palette: &Palette,
    transparent: bool,
    wallpaper_top_dark: Option<bool>,
) -> (Color, Option<Color>, Color, Option<Color>) {
    if transparent {
        // 1/255 alpha keeps the whole bar visually transparent while preserving Win32 mouse hit-testing
        let bg = Color::from_rgba8(0, 0, 0, 1);
        let dark_bg = wallpaper_top_dark.unwrap_or(palette.is_dark);
        if dark_bg {
            (
                bg,
                None,
                Color::from_rgba8(255, 255, 255, 248),
                Some(Color::from_rgba8(0, 0, 0, 130)),
            )
        } else {
            (
                bg,
                None,
                Color::from_rgba8(24, 24, 28, 255),
                Some(Color::from_rgba8(255, 255, 255, 110)),
            )
        }
    } else {
        (palette.surface, Some(palette.border), palette.text, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menubar_style_light_transparent_adapts_to_dark_wallpaper() {
        let light = theme::current_palette("light");
        let (bg, border, fg, shadow) = menubar_style(&light, true, Some(true));
        assert_eq!((bg.alpha() * 255.0).round() as u8, 1);
        assert!(border.is_none());
        assert!(fg.red() > 0.9 && fg.green() > 0.9 && fg.blue() > 0.9);
        assert!(shadow.is_some());
        assert!(shadow.unwrap().red() < 0.1);
    }

    #[test]
    fn menubar_style_light_transparent_adapts_to_bright_wallpaper() {
        let light = theme::current_palette("light");
        let (bg, border, fg, shadow) = menubar_style(&light, true, Some(false));
        assert_eq!((bg.alpha() * 255.0).round() as u8, 1);
        assert!(border.is_none());
        assert!(fg.red() < 0.2);
        assert!(shadow.is_some());
        assert!(shadow.unwrap().red() > 0.9);
    }

    #[test]
    fn menubar_style_non_transparent_uses_surface_and_border() {
        let light = theme::current_palette("light");
        let (bg, border, fg, shadow) = menubar_style(&light, false, Some(true));
        assert_eq!(bg, light.surface);
        assert_eq!(border, Some(light.border));
        assert_eq!(fg, light.text);
        assert!(shadow.is_none());
    }

    #[test]
    fn compute_notch_bounds_zero_reserve_legacy() {
        let (left, right) = compute_notch_bounds(1920.0, 1.0, 0.0);
        assert!((left - 1920.0 * 0.62).abs() < 0.01);
        assert!((right - 1920.0 * 0.62).abs() < 0.01);
    }

    #[test]
    fn compute_notch_bounds_1920_at_dpi_scales() {
        for scale in [1.0_f32, 1.25, 1.5, 2.0] {
            let reserve = (236.0 + 24.0) * scale;
            let wf = 1920.0;
            let (menu_max_x, right_min_x) = compute_notch_bounds(wf, scale, reserve);
            let notch_left = (wf - reserve) * 0.5;
            let notch_right = (wf + reserve) * 0.5;
            assert!(menu_max_x <= notch_left - 8.0 * scale + 0.01, "scale={scale}");
            assert!(menu_max_x <= wf * 0.62 + 0.01, "scale={scale}");
            assert!(right_min_x >= notch_right + 8.0 * scale - 0.01, "scale={scale}");
            assert!(right_min_x >= menu_max_x, "scale={scale}");
            assert!(right_min_x <= wf, "scale={scale}");
        }
    }

    #[test]
    fn compute_notch_bounds_1920_at_125_pct_exact() {
        let reserve = 260.0 * 1.25; // 325.0 px
        let (menu_max_x, right_min_x) = compute_notch_bounds(1920.0, 1.25, reserve);
        assert!((menu_max_x - 787.5).abs() < 0.01); // (1920-325)/2 - 10 = 797.5 - 10
        assert!((right_min_x - 1132.5).abs() < 0.01); // (1920+325)/2 + 10 = 1122.5 + 10
    }
}
