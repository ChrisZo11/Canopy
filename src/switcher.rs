use crate::activate;
use crate::config::Config;
use crate::gfx::icons;
use crate::gfx::layered::{primary_monitor_info, LayeredWindow};
use crate::gfx::shapes::{fill_path, rounded_rect, stroke_path};
use crate::gfx::text::{draw_text, fit_ellipsis, measure, FontKind};
use crate::hooks;
use crate::theme::{self, Palette};
use crate::tracker::{self, AppGroup};
use std::cell::RefCell;
use tiny_skia::{Color, FilterQuality, Pixmap, PixmapPaint, Transform};
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_MENU};
use windows::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, GetForegroundWindow, KillTimer, PostMessageW, SetTimer, ShowWindow, SW_HIDE,
    SW_SHOWNA, WM_CLOSE, WM_TIMER,
};

const TIMER_SHOW_PANEL: usize = 20;
const TIMER_SAFETY: usize = 21;
const TIMER_DEMO_HIDE: usize = 22;

struct SwitcherState {
    win: LayeredWindow,
    cfg: Config,
    palette: Palette,
    active: bool,
    visible: bool,
    apps: Vec<AppGroup>,
    selected: usize,
    scale: f32,
    mon_left: i32,
    mon_top: i32,
    mon_w: i32,
    mon_h: i32,
}

thread_local! {
    static SWITCHER: RefCell<Option<SwitcherState>> = const { RefCell::new(None) };
}

pub fn init(cfg: &Config) -> Result<(), String> {
    let win = LayeredWindow::create(
        w!("CanopySwitcher"),
        w!("Canopy Switcher"),
        false,
        Some(switcher_wndproc),
    )?;
    let (mon_left, mon_top, mon_w, mon_h, scale) = primary_monitor_info();
    let palette = theme::current_palette(&cfg.theme);
    SWITCHER.with(|s| {
        *s.borrow_mut() = Some(SwitcherState {
            win,
            cfg: cfg.clone(),
            palette,
            active: false,
            visible: false,
            apps: Vec::new(),
            selected: 0,
            scale,
            mon_left,
            mon_top,
            mon_w,
            mon_h,
        });
    });
    Ok(())
}

pub fn destroy() {
    SWITCHER.with(|s| {
        if let Some(st) = s.borrow_mut().take() {
            unsafe {
                let _ = KillTimer(st.win.hwnd, TIMER_SHOW_PANEL);
                let _ = KillTimer(st.win.hwnd, TIMER_SAFETY);
                let _ = KillTimer(st.win.hwnd, TIMER_DEMO_HIDE);
            }
        }
    });
}

pub fn next() {
    step(1);
}

pub fn prev() {
    step(-1);
}

fn step(delta: isize) {
    let timer_hwnd = SWITCHER.with(|s| {
        let Ok(mut guard) = s.try_borrow_mut() else {
            return None;
        };
        let st = guard.as_mut()?;
        if !st.active {
            st.apps = tracker::snapshot();
            if st.apps.is_empty() {
                hooks::clear_switcher_active();
                return None;
            }
            st.active = true;
            st.visible = false;
            st.selected = if st.apps.len() > 1 {
                if delta >= 0 {
                    1
                } else {
                    st.apps.len() - 1
                }
            } else {
                0
            };
            return Some((st.win.hwnd, true));
        }

        if !st.apps.is_empty() {
            let len = st.apps.len() as isize;
            st.selected = ((st.selected as isize + delta).rem_euclid(len)) as usize;
            if st.visible {
                st.render_and_present();
            }
        }
        Some((st.win.hwnd, false))
    });

    if let Some((hwnd, first_press)) = timer_hwnd {
        if first_press {
            unsafe {
                let _ = SetTimer(hwnd, TIMER_SHOW_PANEL, 150, None);
                if !crate::is_demo_mode() {
                    let _ = SetTimer(hwnd, TIMER_SAFETY, 100, None);
                }
            }
        }
    }
}

pub fn commit() {
    let target = SWITCHER.with(|s| {
        let Ok(mut guard) = s.try_borrow_mut() else {
            return None;
        };
        let st = guard.as_mut()?;
        if !st.active {
            return None;
        }
        st.active = false;
        let was_visible = st.visible;
        st.visible = false;
        let top_win = st
            .apps
            .get(st.selected)
            .and_then(|a| a.windows.first().copied());
        st.apps.clear();
        st.win.release_surface();
        Some((st.win.hwnd, was_visible, top_win))
    });

    hooks::clear_switcher_active();

    if let Some((hwnd, was_visible, top_win)) = target {
        unsafe {
            let _ = KillTimer(hwnd, TIMER_SHOW_PANEL);
            let _ = KillTimer(hwnd, TIMER_SAFETY);
            if was_visible {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
        }
        if was_visible {
            crate::trim_working_set();
        }
        if !crate::is_demo_mode() {
            if let Some(win) = top_win {
                activate::activate(win);
            }
        }
    }
}

pub fn cancel() {
    let hwnd = SWITCHER.with(|s| {
        let Ok(mut guard) = s.try_borrow_mut() else {
            return None;
        };
        let st = guard.as_mut()?;
        st.active = false;
        st.visible = false;
        st.apps.clear();
        st.win.release_surface();
        Some(st.win.hwnd)
    });
    hooks::clear_switcher_active();

    if let Some(h) = hwnd {
        unsafe {
            let _ = KillTimer(h, TIMER_SHOW_PANEL);
            let _ = KillTimer(h, TIMER_SAFETY);
            let _ = ShowWindow(h, SW_HIDE);
        }
        crate::trim_working_set();
    }
}

pub fn quit_selected() {
    let windows_to_close = SWITCHER.with(|s| {
        let Ok(mut guard) = s.try_borrow_mut() else {
            return Vec::new();
        };
        let Some(st) = guard.as_mut() else {
            return Vec::new();
        };
        if !st.active || st.apps.is_empty() {
            return Vec::new();
        }
        let app = st.apps.remove(st.selected);
        if st.apps.is_empty() {
            st.active = false;
            st.visible = false;
            st.win.release_surface();
            unsafe {
                let _ = ShowWindow(st.win.hwnd, SW_HIDE);
            }
            hooks::clear_switcher_active();
        } else {
            if st.selected >= st.apps.len() {
                st.selected = st.apps.len() - 1;
            }
            if st.visible {
                st.render_and_present();
            }
        }
        app.windows
    });

    for w in windows_to_close {
        unsafe {
            let _ = PostMessageW(w, WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
}

pub fn on_theme_changed(cfg: &Config) {
    SWITCHER.with(|s| {
        if let Ok(mut guard) = s.try_borrow_mut() {
            if let Some(st) = guard.as_mut() {
                st.cfg = cfg.clone();
                st.palette = theme::current_palette(&cfg.theme);
                if st.visible {
                    st.render_and_present();
                }
            }
        }
    });
}

pub fn on_windows_changed() {
    SWITCHER.with(|s| {
        if let Ok(mut guard) = s.try_borrow_mut() {
            if let Some(st) = guard.as_mut() {
                if st.active && st.visible {
                    let selected_key = st.apps.get(st.selected).map(|a| a.key.clone());
                    let new_apps = tracker::snapshot();
                    if new_apps.is_empty() {
                        st.active = false;
                        st.visible = false;
                        unsafe {
                            let _ = ShowWindow(st.win.hwnd, SW_HIDE);
                        }
                        hooks::clear_switcher_active();
                        return;
                    }
                    st.selected = selected_key
                        .and_then(|k| new_apps.iter().position(|a| a.key == k))
                        .unwrap_or(0)
                        .min(new_apps.len() - 1);
                    st.apps = new_apps;
                    st.render_and_present();
                }
            }
        }
    });
}

pub fn same_app_next() {
    let fg = unsafe { GetForegroundWindow() };
    let apps = tracker::snapshot();
    for app in apps {
        if app.windows.contains(&fg) && app.windows.len() > 1 {
            // EnumWindows Z-order puts current foreground first; pick next window (or wrap).
            let pos = app.windows.iter().position(|&w| w == fg).unwrap_or(0);
            let next_w = app.windows[(pos + 1) % app.windows.len()];
            activate::activate(next_w);
            return;
        }
    }
}

/// Shows the switcher panel immediately in `--demo switcher` without activating any window.
pub fn show_demo() {
    let hwnd = SWITCHER.with(|s| {
        let Ok(mut guard) = s.try_borrow_mut() else {
            return None;
        };
        let st = guard.as_mut()?;
        st.apps = tracker::snapshot();
        if st.apps.is_empty() {
            return None;
        }
        st.active = true;
        st.visible = true;
        st.selected = if st.apps.len() > 1 { 1 } else { 0 };
        st.render_and_present();
        Some(st.win.hwnd)
    });
    if let Some(h) = hwnd {
        unsafe {
            let _ = ShowWindow(h, SW_SHOWNA);
            let _ = SetTimer(h, TIMER_DEMO_HIDE, 3000, None);
        }
    }
}

impl SwitcherState {
    fn render_and_present(&mut self) {
        if self.apps.is_empty() {
            return;
        }
        let (ml, mt, mw, mh, scale) = primary_monitor_info();
        self.mon_left = ml;
        self.mon_top = mt;
        self.mon_w = mw;
        self.mon_h = mh;
        self.scale = scale;

        let max_show = self.apps.len().min(10);
        let pad_x = 22.0 * scale;
        let pad_top = 20.0 * scale;
        let pad_bot = 16.0 * scale;
        let label_h = 24.0 * scale;

        let max_panel_w = (mw as f32 - 80.0 * scale).max(200.0);
        let mut icon_sz = 64.0 * scale;
        let mut gap = 16.0 * scale;
        let needed_w = max_show as f32 * icon_sz + (max_show.saturating_sub(1) as f32) * gap + pad_x * 2.0;
        if needed_w > max_panel_w && max_show > 0 {
            let factor = (max_panel_w - pad_x * 2.0) / (needed_w - pad_x * 2.0);
            icon_sz *= factor;
            gap *= factor;
        }

        let win_w = (max_show as f32 * icon_sz + (max_show.saturating_sub(1) as f32) * gap + pad_x * 2.0)
            .ceil() as i32;
        let win_h = (pad_top + icon_sz + 14.0 * scale + label_h + pad_bot).ceil() as i32;

        let win_x = ml + (mw - win_w) / 2;
        let win_y = mt + (mh - win_h) / 2;

        let Some(mut pm) = Pixmap::new(win_w.max(1) as u32, win_h.max(1) as u32) else {
            return;
        };
        let wf = win_w as f32;
        let hf = win_h as f32;

        let (panel_bg, panel_border, hl_fill, hl_border) = if self.palette.is_dark {
            (
                Color::from_rgba8(28, 28, 32, 232),
                Color::from_rgba8(255, 255, 255, 38),
                Color::from_rgba8(255, 255, 255, 38),
                Color::from_rgba8(255, 255, 255, 64),
            )
        } else {
            (
                Color::from_rgba8(246, 247, 250, 240),
                Color::from_rgba8(0, 0, 0, 28),
                Color::from_rgba8(0, 0, 0, 20),
                Color::from_rgba8(0, 0, 0, 38),
            )
        };

        if let Some(bg) = rounded_rect(1.0, 1.0, wf - 2.0, hf - 2.0, 18.0 * scale) {
            fill_path(&mut pm, &bg, panel_bg);
            stroke_path(&mut pm, &bg, panel_border, 1.0 * scale);
        }

        // Window start index if more than max_show apps
        let start = if self.selected >= max_show {
            self.selected + 1 - max_show
        } else {
            0
        };
        let end = (start + max_show).min(self.apps.len());

        let mut x = pad_x;
        let y = pad_top;
        for idx in start..end {
            let app = &self.apps[idx];
            if idx == self.selected {
                let hl_pad = 7.0 * scale;
                if let Some(hl) = rounded_rect(
                    x - hl_pad,
                    y - hl_pad,
                    icon_sz + hl_pad * 2.0,
                    icon_sz + hl_pad * 2.0,
                    12.0 * scale,
                ) {
                    fill_path(&mut pm, &hl, hl_fill);
                    stroke_path(&mut pm, &hl, hl_border, 1.0 * scale);
                }
            }

            let icon_path = app
                .aumid
                .as_ref()
                .map(|a| format!(r"shell:AppsFolder\{a}"))
                .unwrap_or_else(|| app.exe.clone());
            let icon_pm = icons::get_icon(&icon_path, &app.name);
            let sx = icon_sz / icon_pm.width() as f32;
            let sy = icon_sz / icon_pm.height() as f32;
            let paint = PixmapPaint {
                opacity: 1.0,
                blend_mode: tiny_skia::BlendMode::SourceOver,
                quality: FilterQuality::Bicubic,
            };
            pm.draw_pixmap(
                0,
                0,
                icon_pm.as_ref(),
                &paint,
                Transform::from_scale(sx, sy).post_translate(x, y),
                None,
            );
            x += icon_sz + gap;
        }

        if let Some(sel_app) = self.apps.get(self.selected) {
            let font_px = 13.0 * scale;
            let label = fit_ellipsis(&sel_app.name, font_px, FontKind::Bold, wf - 32.0 * scale);
            let (tw, _) = measure(&label, font_px, FontKind::Bold);
            draw_text(
                &mut pm,
                &label,
                (wf - tw) * 0.5,
                pad_top + icon_sz + 14.0 * scale,
                font_px,
                FontKind::Bold,
                self.palette.text,
            );
        }

        self.win.present(win_x, win_y, &pm);
    }
}

unsafe extern "system" fn switcher_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_TIMER => {
            match wparam.0 {
                TIMER_SHOW_PANEL => {
                    let _ = KillTimer(hwnd, TIMER_SHOW_PANEL);
                    let show = SWITCHER.with(|s| {
                        let Ok(mut guard) = s.try_borrow_mut() else {
                            return false;
                        };
                        let Some(st) = guard.as_mut() else {
                            return false;
                        };
                        if !st.active || st.apps.is_empty() {
                            return false;
                        }
                        st.visible = true;
                        st.render_and_present();
                        true
                    });
                    if show {
                        let _ = ShowWindow(hwnd, SW_SHOWNA);
                    }
                }
                TIMER_SAFETY => {
                    if !crate::is_demo_mode() {
                        let alt_pressed = (GetAsyncKeyState(VK_MENU.0 as i32) as u16 & 0x8000) != 0;
                        if !alt_pressed {
                            commit();
                        }
                    }
                }
                TIMER_DEMO_HIDE => {
                    let _ = KillTimer(hwnd, TIMER_DEMO_HIDE);
                    cancel();
                }
                _ => {}
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
