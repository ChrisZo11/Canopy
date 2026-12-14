use crate::applemenu;
use crate::config::Config;
use crate::gfx::layered::{dip, primary_monitor_info, LayeredWindow};
use crate::gfx::shapes::{fill_path, rounded_rect, stroke_path};
use crate::gfx::text::{draw_text, fit_ellipsis, has_icons_font, measure, FontKind};
use crate::msg::{WM_APP_APPBAR, WM_APP_OPEN_APPLE_MENU, WM_APP_TOGGLE_SPOTLIGHT};
use crate::taskbar;
use crate::theme::{self, Palette};
use crate::tracker;
use std::cell::RefCell;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use tiny_skia::{Color, PathBuilder, Pixmap};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, SYSTEMTIME, WPARAM};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::Shell::{ShellExecuteW, ABE_TOP, ABN_FULLSCREENAPP, ABN_POSCHANGED};
use windows::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, KillTimer, PostMessageW, SetTimer, ShowWindow, MA_NOACTIVATE, SW_HIDE,
    SW_SHOWNA, SW_SHOWNORMAL, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_POWERBROADCAST, WM_TIMER,
};

const TIMER_CLOCK: usize = 10;
const TIMER_BATTERY: usize = 11;

#[derive(Clone, Copy)]
enum HitKind {
    Logo,
    Wifi,
    Battery,
    ControlCenter,
    Search,
    Clock,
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
    bar_h: i32,
    active_app: String,
    battery_pct: Option<u8>,
    battery_charging: bool,
    hits: Vec<HitRect>,
    logo_bottom_screen: (i32, i32),
}

thread_local! {
    static MENUBAR: RefCell<Option<MenuBarState>> = const { RefCell::new(None) };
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
        w!("MacShellMenuBar"),
        w!("MacShell Menu Bar"),
        false,
        Some(menubar_wndproc),
    )?;
    let hwnd = win.hwnd;
    let (mon_left, mon_top, mon_w, _, scale) = primary_monitor_info();
    let palette = theme::current_palette(&cfg.theme);
    let bar_h = dip(cfg.menu_bar.height.max(20) as f32, scale);
    let (battery_pct, battery_charging) = read_battery();

    let mut state = MenuBarState {
        win,
        core_hwnd,
        cfg: cfg.clone(),
        palette,
        scale,
        mon_left,
        mon_top,
        mon_w,
        bar_h,
        active_app: tracker::foreground_app_name(),
        battery_pct,
        battery_charging,
        hits: Vec::new(),
        logo_bottom_screen: (mon_left + dip(8.0, scale), mon_top + bar_h),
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
    Ok(())
}

pub fn destroy() {
    let hwnd = MENUBAR.with(|m| m.borrow().as_ref().map(|s| s.win.hwnd));
    if let Some(h) = hwnd {
        unsafe {
            let _ = KillTimer(h, TIMER_CLOCK);
            let _ = KillTimer(h, TIMER_BATTERY);
        }
        taskbar::unregister_appbar(h);
    }
    MENUBAR.with(|m| {
        *m.borrow_mut() = None;
    });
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
                s.render();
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
        let (mon_left, mon_top, mon_w, _, scale) = primary_monitor_info();
        s.cfg = cfg.clone();
        s.palette = theme::current_palette(&cfg.theme);
        s.mon_left = mon_left;
        s.mon_top = mon_top;
        s.mon_w = mon_w;
        s.scale = scale;
        s.bar_h = dip(cfg.menu_bar.height.max(20) as f32, scale);
        s.render();
        Some((s.win.hwnd, cfg.menu_bar.clock_format.clone()))
    });

    if let Some((h, fmt)) = hwnd_and_fmt {
        update_appbar_pos();
        schedule_clock_timer(h, &fmt);
    }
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

impl MenuBarState {
    fn render(&mut self) {
        let w = self.mon_w.max(1) as u32;
        let h = self.bar_h.max(1) as u32;
        let Some(mut pm) = Pixmap::new(w, h) else {
            return;
        };

        let s = self.scale;
        let wf = w as f32;
        let hf = h as f32;

        // Translucent bar background + bottom 1px hairline
        if let Some(bg) = rounded_rect(0.0, 0.0, wf, hf, 0.0) {
            fill_path(&mut pm, &bg, self.palette.surface);
        }
        if let Some(line) = rounded_rect(0.0, hf - 1.0, wf, 1.0, 0.0) {
            fill_path(&mut pm, &line, self.palette.border);
        }

        self.hits.clear();

        // Left: 14 dip 2x2 rounded-square logo
        let pad_x = 12.0 * s;
        let logo_sz = 14.0 * s;
        let sq = 6.0 * s;
        let sq_gap = 2.0 * s;
        let lx = pad_x;
        let ly = (hf - logo_sz) * 0.5;
        for idx in 0..4 {
            let col = (idx % 2) as f32;
            let row = (idx / 2) as f32;
            if let Some(p) = rounded_rect(
                lx + col * (sq + sq_gap),
                ly + row * (sq + sq_gap),
                sq,
                sq,
                1.6 * s,
            ) {
                fill_path(&mut pm, &p, self.palette.text);
            }
        }
        self.hits.push(HitRect {
            kind: HitKind::Logo,
            x0: lx - 6.0 * s,
            x1: lx + logo_sz + 8.0 * s,
        });
        self.logo_bottom_screen = (self.mon_left + lx.round() as i32, self.mon_top + self.bar_h);

        // Bold active app name
        let app_font = 13.0 * s;
        let (_, ah) = measure(&self.active_app, app_font, FontKind::Bold);
        let app_x = lx + logo_sz + 14.0 * s;
        let app_y = (hf - ah) * 0.5 - 0.5 * s;
        let fitted_app = fit_ellipsis(&self.active_app, app_font, FontKind::Bold, wf * 0.35);
        draw_text(
            &mut pm,
            &fitted_app,
            app_x,
            app_y,
            app_font,
            FontKind::Bold,
            self.palette.text,
        );

        // Right side, right-to-left
        let mut rx = wf - 12.0 * s;
        let gap = 14.0 * s;

        // 1. Clock
        let st = unsafe { GetLocalTime() };
        let clock_str = format_clock(&st, &self.cfg.menu_bar.clock_format);
        let clock_font = 12.5 * s;
        let (cw, ch) = measure(&clock_str, clock_font, FontKind::Regular);
        let cx = rx - cw;
        let cy = (hf - ch) * 0.5 - 0.5 * s;
        draw_text(
            &mut pm,
            &clock_str,
            cx,
            cy,
            clock_font,
            FontKind::Regular,
            self.palette.text,
        );
        self.hits.push(HitRect {
            kind: HitKind::Clock,
            x0: cx - 4.0 * s,
            x1: rx + 4.0 * s,
        });
        rx = cx - gap;

        // 2. Search glyph U+E721
        let icon_w = 14.0 * s;
        let sx = rx - icon_w;
        draw_search_icon(&mut pm, sx, hf, s, self.palette.text);
        self.hits.push(HitRect {
            kind: HitKind::Search,
            x0: sx - 5.0 * s,
            x1: rx + 5.0 * s,
        });
        rx = sx - gap;

        // 3. Control Center (two pill toggles)
        let cc_w = 16.0 * s;
        let cc_x = rx - cc_w;
        draw_control_center_icon(&mut pm, cc_x, hf, s, self.palette.text);
        self.hits.push(HitRect {
            kind: HitKind::ControlCenter,
            x0: cc_x - 5.0 * s,
            x1: rx + 5.0 * s,
        });
        rx = cc_x - gap;

        // 4. Battery (if present)
        if let Some(pct) = self.battery_pct {
            let pct_str = format!("{pct}%");
            let pct_font = 11.5 * s;
            let (pw, ph) = measure(&pct_str, pct_font, FontKind::Regular);
            let bat_w = 22.0 * s;
            let total_bw = pw + 5.0 * s + bat_w;
            let bx0 = rx - total_bw;
            draw_text(
                &mut pm,
                &pct_str,
                bx0,
                (hf - ph) * 0.5 - 0.5 * s,
                pct_font,
                FontKind::Regular,
                self.palette.text,
            );
            draw_battery_icon(
                &mut pm,
                bx0 + pw + 5.0 * s,
                hf,
                s,
                pct,
                self.battery_charging,
                self.palette.text,
            );
            self.hits.push(HitRect {
                kind: HitKind::Battery,
                x0: bx0 - 4.0 * s,
                x1: rx + 4.0 * s,
            });
            rx = bx0 - gap;
        }

        // 5. Wi-Fi glyph U+E701
        let wx = rx - 15.0 * s;
        draw_wifi_icon(&mut pm, wx, hf, s, self.palette.text);
        self.hits.push(HitRect {
            kind: HitKind::Wifi,
            x0: wx - 5.0 * s,
            x1: rx + 5.0 * s,
        });

        self.win.present(self.mon_left, self.mon_top, &pm);
    }
}

fn draw_search_icon(pm: &mut Pixmap, x: f32, bar_h: f32, s: f32, color: Color) {
    if has_icons_font() {
        let px = 13.0 * s;
        let (_, th) = measure("\u{E721}", px, FontKind::Icons);
        draw_text(pm, "\u{E721}", x, (bar_h - th) * 0.5, px, FontKind::Icons, color);
        return;
    }
    let cy = bar_h * 0.5 - 1.5 * s;
    let cx = x + 5.5 * s;
    let r = 4.5 * s;
    if let Some(c) = crate::gfx::shapes::circle(cx, cy, r) {
        stroke_path(pm, &c, color, 1.5 * s);
    }
    let mut pb = PathBuilder::new();
    pb.move_to(cx + 3.2 * s, cy + 3.2 * s);
    pb.line_to(cx + 7.2 * s, cy + 7.2 * s);
    if let Some(line) = pb.finish() {
        stroke_path(pm, &line, color, 1.6 * s);
    }
}

fn draw_wifi_icon(pm: &mut Pixmap, x: f32, bar_h: f32, s: f32, color: Color) {
    if has_icons_font() {
        let px = 13.0 * s;
        let (_, th) = measure("\u{E701}", px, FontKind::Icons);
        draw_text(pm, "\u{E701}", x, (bar_h - th) * 0.5, px, FontKind::Icons, color);
        return;
    }
    let cx = x + 7.5 * s;
    let base_y = bar_h * 0.5 + 4.5 * s;
    if let Some(dot) = crate::gfx::shapes::circle(cx, base_y, 1.4 * s) {
        fill_path(pm, &dot, color);
    }
    for radius in [4.5 * s, 8.0 * s] {
        let mut pb = PathBuilder::new();
        pb.move_to(cx - radius * 0.72, base_y - radius * 0.65);
        pb.quad_to(cx, base_y - radius * 1.15, cx + radius * 0.72, base_y - radius * 0.65);
        if let Some(arc) = pb.finish() {
            stroke_path(pm, &arc, color, 1.4 * s);
        }
    }
}

fn draw_control_center_icon(pm: &mut Pixmap, x: f32, bar_h: f32, s: f32, color: Color) {
    let pill_w = 15.0 * s;
    let pill_h = 6.2 * s;
    let top_y = bar_h * 0.5 - 7.0 * s;
    let bot_y = bar_h * 0.5 + 0.8 * s;

    for (py, knob_right) in [(top_y, true), (bot_y, false)] {
        if let Some(track) = rounded_rect(x, py, pill_w, pill_h, pill_h * 0.5) {
            stroke_path(pm, &track, color, 1.15 * s);
        }
        let kx = if knob_right {
            x + pill_w - pill_h * 0.5
        } else {
            x + pill_h * 0.5
        };
        if let Some(knob) = crate::gfx::shapes::circle(kx, py + pill_h * 0.5, pill_h * 0.34) {
            fill_path(pm, &knob, color);
        }
    }
}

fn draw_battery_icon(
    pm: &mut Pixmap,
    x: f32,
    bar_h: f32,
    s: f32,
    pct: u8,
    charging: bool,
    color: Color,
) {
    let bw = 20.0 * s;
    let bh = 10.5 * s;
    let by = (bar_h - bh) * 0.5;
    if let Some(outline) = rounded_rect(x, by, bw, bh, 2.5 * s) {
        stroke_path(pm, &outline, color, 1.2 * s);
    }
    if let Some(nub) = rounded_rect(x + bw + 1.0 * s, by + 3.0 * s, 1.8 * s, 4.5 * s, 0.8 * s) {
        fill_path(pm, &nub, color);
    }

    let frac = (pct as f32 / 100.0).clamp(0.05, 1.0);
    let fill_w = (bw - 4.0 * s) * frac;
    let fill_color = if charging {
        Color::from_rgba8(52, 199, 89, 255)
    } else if pct <= 20 {
        Color::from_rgba8(255, 69, 58, 255)
    } else {
        color
    };
    if let Some(fill) = rounded_rect(x + 2.0 * s, by + 2.0 * s, fill_w, bh - 4.0 * s, 1.2 * s) {
        fill_path(pm, &fill, fill_color);
    }

    if charging {
        let mx = x + bw * 0.5;
        let my = by + bh * 0.5;
        let mut pb = PathBuilder::new();
        pb.move_to(mx + 1.0 * s, my - 4.0 * s);
        pb.line_to(mx - 2.2 * s, my + 0.5 * s);
        pb.line_to(mx + 0.2 * s, my + 0.5 * s);
        pb.line_to(mx - 1.0 * s, my + 4.0 * s);
        pb.line_to(mx + 2.2 * s, my - 0.5 * s);
        pb.line_to(mx - 0.2 * s, my - 0.5 * s);
        pb.close();
        if let Some(bolt) = pb.finish() {
            fill_path(pm, &bolt, Color::from_rgba8(255, 255, 255, 255));
        }
    }
}

fn read_battery() -> (Option<u8>, bool) {
    let mut sps = SYSTEM_POWER_STATUS::default();
    unsafe {
        if GetSystemPowerStatus(&mut sps).is_err() {
            return (None, false);
        }
    }
    if (sps.BatteryFlag & 128) != 0 || sps.BatteryLifePercent == 255 {
        return (None, false);
    }
    (
        Some(sps.BatteryLifePercent.min(100)),
        sps.ACLineStatus == 1,
    )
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

fn open_uri(uri: &str) {
    let wide: Vec<u16> = OsStr::new(uri).encode_wide().chain(Some(0)).collect();
    unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(wide.as_ptr()),
            None,
            None,
            SW_SHOWNORMAL,
        );
    }
}

unsafe extern "system" fn menubar_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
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
                    let (pct, chg) = read_battery();
                    MENUBAR.with(|m| {
                        if let Ok(mut guard) = m.try_borrow_mut() {
                            if let Some(s) = guard.as_mut() {
                                if s.battery_pct != pct || s.battery_charging != chg {
                                    s.battery_pct = pct;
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
            let (pct, chg) = read_battery();
            MENUBAR.with(|m| {
                if let Ok(mut guard) = m.try_borrow_mut() {
                    if let Some(s) = guard.as_mut() {
                        s.battery_pct = pct;
                        s.battery_charging = chg;
                        s.render();
                    }
                }
            });
            LRESULT(1)
        }
        WM_LBUTTONUP => {
            let mx = (lparam.0 as i16) as f32;
            let hit = MENUBAR.with(|m| {
                let Ok(guard) = m.try_borrow() else {
                    return None;
                };
                let s = guard.as_ref()?;
                let kind = s
                    .hits
                    .iter()
                    .find(|h| mx >= h.x0 && mx <= h.x1)
                    .map(|h| h.kind)?;
                Some((kind, s.core_hwnd))
            });

            if let Some((kind, core_hwnd)) = hit {
                match kind {
                    HitKind::Logo => {
                        let _ = PostMessageW(core_hwnd, WM_APP_OPEN_APPLE_MENU, WPARAM(0), LPARAM(0));
                    }
                    HitKind::Search => {
                        let _ =
                            PostMessageW(core_hwnd, WM_APP_TOGGLE_SPOTLIGHT, WPARAM(0), LPARAM(0));
                    }
                    HitKind::Wifi => open_uri("ms-availablenetworks:"),
                    HitKind::Battery => open_uri("ms-settings:batterysaver"),
                    HitKind::ControlCenter => {
                        open_uri("ms-actioncenter:controlcenter/&showFooter=true");
                    }
                    HitKind::Clock => open_uri("ms-actioncenter:"),
                }
            }
            LRESULT(0)
        }
        WM_APP_APPBAR => {
            let code = wparam.0 as u32;
            if code == ABN_POSCHANGED {
                update_appbar_pos();
            } else if code == ABN_FULLSCREENAPP {
                let is_fs = lparam.0 != 0;
                let _ = ShowWindow(hwnd, if is_fs { SW_HIDE } else { SW_SHOWNA });
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
