use crate::activate;
use crate::config::{self, Config};
use crate::frameclock;
use crate::gfx::icons;
use crate::gfx::layered::{dip, primary_monitor_info, LayeredWindow};
use crate::gfx::shapes::{circle, fill_path, rounded_rect, stroke_path};
use crate::gfx::text::{draw_text, fit_ellipsis, measure, FontKind};
use crate::msg::WM_APP_APPBAR;
use crate::taskbar;
use crate::theme::{self, Palette};
use crate::tracker::{self, AppGroup};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use tiny_skia::{Color, FilterQuality, Pixmap, PixmapPaint, Transform};
use windows::core::{w, Interface, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::System::Com::{
    CoCreateInstance, IPersistFile, CLSCTX_INPROC_SERVER, STGM_READ,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};

const WM_MOUSELEAVE: u32 = 0x02A3;
use windows::Win32::UI::Shell::{
    IShellLinkW, ShellExecuteW, ShellLink, ABE_BOTTOM, ABN_FULLSCREENAPP, ABN_POSCHANGED,
    SLGP_RAWPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DefWindowProcW, DestroyMenu, GetForegroundWindow,
    PostMessageW, SetForegroundWindow, ShowWindow, TrackPopupMenuEx, MA_NOACTIVATE, MF_SEPARATOR,
    MF_STRING, SW_HIDE, SW_MINIMIZE, SW_SHOWNA, SW_SHOWNORMAL, TPM_BOTTOMALIGN, TPM_LEFTALIGN,
    TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE,
    WM_NULL, WM_RBUTTONUP,
};

#[derive(Clone)]
struct DockItem {
    id: String,
    pinned_index: Option<usize>,
    pinned_path: Option<String>,
    label: String,
    icon_path: String,
    running: Option<AppGroup>,
    is_divider_before: bool,
    base_center_x: f32,
    cur_scale: f32,
    target_scale: f32,
    hit_rect: [f32; 4], // x, y, w, h in pixmap coords
}

struct DockState {
    win: LayeredWindow,
    cfg: Config,
    palette: Palette,
    scale: f32,
    mon_left: i32,
    mon_top: i32,
    mon_w: i32,
    mon_h: i32,
    win_x: i32,
    win_y: i32,
    win_w: i32,
    win_h: i32,
    items: Vec<DockItem>,
    mouse_inside: bool,
    tracking_leave: bool,
    mouse_x: f32,
    hovered_idx: Option<usize>,
    lnk_cache: HashMap<String, String>,
    hidden_for_fullscreen: bool,
}

thread_local! {
    static DOCK: RefCell<Option<DockState>> = const { RefCell::new(None) };
}

enum DockAction {
    None,
    Launch(String),
    Activate(HWND),
    MinimizeAll(Vec<HWND>),
    ShowContextMenu {
        hwnd: HWND,
        screen_x: i32,
        screen_y: i32,
        item: DockItem,
    },
    SaveConfig(Config),
}

pub fn init(cfg: &Config) -> Result<(), String> {
    let win = LayeredWindow::create(
        w!("MacShellDock"),
        w!("MacShell Dock"),
        false,
        Some(dock_wndproc),
    )?;
    let hwnd = win.hwnd;
    let (mon_left, mon_top, mon_w, mon_h, scale) = primary_monitor_info();
    let palette = theme::current_palette(&cfg.theme);

    let mut state = DockState {
        win,
        cfg: cfg.clone(),
        palette,
        scale,
        mon_left,
        mon_top,
        mon_w,
        mon_h,
        win_x: 0,
        win_y: 0,
        win_w: 1,
        win_h: 1,
        items: Vec::new(),
        mouse_inside: false,
        tracking_leave: false,
        mouse_x: 0.0,
        hovered_idx: None,
        lnk_cache: HashMap::new(),
        hidden_for_fullscreen: false,
    };

    state.rebuild_items();
    state.recompute_geometry();
    state.render();

    DOCK.with(|d| {
        *d.borrow_mut() = Some(state);
    });

    taskbar::register_appbar(hwnd, WM_APP_APPBAR);
    update_appbar_pos();

    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNA);
    }
    Ok(())
}

pub fn destroy() {
    let hwnd = DOCK.with(|d| d.borrow().as_ref().map(|s| s.win.hwnd));
    if let Some(h) = hwnd {
        taskbar::unregister_appbar(h);
    }
    DOCK.with(|d| {
        *d.borrow_mut() = None;
    });
}

pub fn reregister_appbar() {
    let hwnd = DOCK.with(|d| d.borrow().as_ref().map(|s| s.win.hwnd));
    if let Some(h) = hwnd {
        taskbar::register_appbar(h, WM_APP_APPBAR);
        update_appbar_pos();
    }
}

pub fn update_appbar_pos() {
    let params = DOCK.with(|d| {
        let guard = d.borrow();
        let s = guard.as_ref()?;
        let icon = s.cfg.dock.icon_size as f32;
        let pad = 8.0f32;
        let margin = 6.0f32;
        let bar_h = dip(icon + 2.0 * pad + margin, s.scale);
        let rc = RECT {
            left: s.mon_left,
            top: s.mon_top + s.mon_h - bar_h,
            right: s.mon_left + s.mon_w,
            bottom: s.mon_top + s.mon_h,
        };
        Some((s.win.hwnd, rc))
    });
    if let Some((hwnd, rc)) = params {
        taskbar::position_appbar(hwnd, ABE_BOTTOM, rc);
    }
}

pub fn on_windows_changed() {
    DOCK.with(|d| {
        if let Ok(mut guard) = d.try_borrow_mut() {
            if let Some(s) = guard.as_mut() {
                s.rebuild_items();
                s.recompute_geometry();
                s.render();
            }
        }
    });
}

pub fn on_theme_changed() {
    DOCK.with(|d| {
        if let Ok(mut guard) = d.try_borrow_mut() {
            if let Some(s) = guard.as_mut() {
                s.palette = theme::current_palette(&s.cfg.theme);
                s.render();
            }
        }
    });
}

pub fn apply_config(cfg: &Config) {
    DOCK.with(|d| {
        if let Ok(mut guard) = d.try_borrow_mut() {
            if let Some(s) = guard.as_mut() {
                s.cfg = cfg.clone();
                s.palette = theme::current_palette(&cfg.theme);
                s.rebuild_items();
                s.recompute_geometry();
                s.render();
            }
        }
    });
    update_appbar_pos();
}

pub fn on_frame() -> bool {
    DOCK.with(|d| {
        let Ok(mut guard) = d.try_borrow_mut() else {
            return false;
        };
        let Some(s) = guard.as_mut() else {
            return false;
        };
        if s.items.is_empty() {
            return false;
        }
        let still_animating = s.step_animation();
        s.render();
        still_animating || s.mouse_inside
    })
}

impl DockState {
    fn resolve_lnk(&mut self, path: &str) -> String {
        let lower = path.to_ascii_lowercase();
        if !lower.ends_with(".lnk") {
            return lower;
        }
        if let Some(cached) = self.lnk_cache.get(&lower) {
            return cached.clone();
        }
        let resolved = unsafe { resolve_shell_link(path) }
            .unwrap_or_else(|| path.to_string())
            .to_ascii_lowercase();
        self.lnk_cache.insert(lower, resolved.clone());
        resolved
    }

    fn matches_pinned(&mut self, pinned: &str, app: &AppGroup) -> bool {
        let p_low = pinned.to_ascii_lowercase();
        if let Some(aumid_suffix) = p_low.strip_prefix("shell:appsfolder\\") {
            if let Some(app_aumid) = &app.aumid {
                if app_aumid.to_ascii_lowercase() == aumid_suffix {
                    return true;
                }
            }
        }
        if let Some(app_aumid) = &app.aumid {
            if app_aumid.to_ascii_lowercase() == p_low {
                return true;
            }
        }
        let resolved = self.resolve_lnk(pinned);
        if !app.exe.is_empty() && app.exe.to_ascii_lowercase() == resolved {
            return true;
        }
        false
    }

    fn rebuild_items(&mut self) {
        let prev_scales: HashMap<String, f32> = self
            .items
            .iter()
            .map(|it| (it.id.clone(), it.cur_scale))
            .collect();

        let running_apps = tracker::snapshot();
        let mut matched_app_indices = vec![false; running_apps.len()];
        let mut new_items = Vec::new();

        let pinned_list = self.cfg.dock.pinned.clone();
        for (idx, pinned) in pinned_list.iter().enumerate() {
            let mut matched: Option<AppGroup> = None;
            for (r_idx, app) in running_apps.iter().enumerate() {
                if !matched_app_indices[r_idx] && self.matches_pinned(pinned, app) {
                    matched_app_indices[r_idx] = true;
                    matched = Some(app.clone());
                    break;
                }
            }
            let id = format!("pin:{idx}:{}", pinned.to_ascii_lowercase());
            let cur = *prev_scales.get(&id).unwrap_or(&1.0);
            let label = matched
                .as_ref()
                .map(|a| a.name.clone())
                .unwrap_or_else(|| friendly_pinned_name(pinned));
            let icon_path = matched
                .as_ref()
                .map(|a| {
                    a.aumid
                        .as_ref()
                        .map(|u| format!(r"shell:AppsFolder\{u}"))
                        .unwrap_or_else(|| a.exe.clone())
                })
                .unwrap_or_else(|| pinned.clone());

            new_items.push(DockItem {
                id,
                pinned_index: Some(idx),
                pinned_path: Some(pinned.clone()),
                label,
                icon_path,
                running: matched,
                is_divider_before: false,
                base_center_x: 0.0,
                cur_scale: cur,
                target_scale: 1.0,
                hit_rect: [0.0; 4],
            });
        }

        let has_pinned = !new_items.is_empty();
        let mut first_unpinned = true;
        for (r_idx, app) in running_apps.into_iter().enumerate() {
            if matched_app_indices[r_idx] {
                continue;
            }
            let icon_path = app
                .aumid
                .as_ref()
                .map(|u| format!(r"shell:AppsFolder\{u}"))
                .unwrap_or_else(|| app.exe.clone());
            let id = format!("run:{}", app.key);
            let cur = *prev_scales.get(&id).unwrap_or(&1.0);
            new_items.push(DockItem {
                id,
                pinned_index: None,
                pinned_path: None,
                label: app.name.clone(),
                icon_path,
                running: Some(app),
                is_divider_before: has_pinned && first_unpinned,
                base_center_x: 0.0,
                cur_scale: cur,
                target_scale: 1.0,
                hit_rect: [0.0; 4],
            });
            first_unpinned = false;
        }

        self.items = new_items;
    }

    fn base_metrics(&self) -> (f32, f32, f32, f32, f32) {
        let icon = self.cfg.dock.icon_size as f32 * self.scale;
        let gap = 6.0 * self.scale;
        let pad = 8.0 * self.scale;
        let div_w = 10.0 * self.scale;
        let margin = 6.0 * self.scale;
        (icon, gap, pad, div_w, margin)
    }

    fn base_content_width(&self) -> f32 {
        if self.items.is_empty() {
            return 0.0;
        }
        let (icon, gap, pad, div_w, _) = self.base_metrics();
        let mut w = pad * 2.0;
        for (i, item) in self.items.iter().enumerate() {
            if i > 0 {
                w += gap;
            }
            if item.is_divider_before {
                w += div_w + gap;
            }
            w += icon;
        }
        w
    }

    fn recompute_geometry(&mut self) {
        let (mon_left, mon_top, mon_w, mon_h, scale) = primary_monitor_info();
        self.mon_left = mon_left;
        self.mon_top = mon_top;
        self.mon_w = mon_w;
        self.mon_h = mon_h;
        self.scale = scale;

        let mag = self.cfg.dock.magnify.max(1.0);
        let base_w = self.base_content_width().max(64.0 * scale);
        let win_w = (base_w * mag + 240.0 * scale).ceil() as i32;
        let win_w = win_w.min(mon_w);
        let win_h = ((self.cfg.dock.icon_size as f32 * mag + 60.0) * scale).ceil() as i32;

        self.win_w = win_w.max(1);
        self.win_h = win_h.max(1);
        self.win_x = mon_left + (mon_w - self.win_w) / 2;
        self.win_y = mon_top + mon_h - self.win_h;

        // Compute unmagnified center X for each item inside window coords
        let (icon, gap, _pad, div_w, _) = self.base_metrics();
        let mut pure_items_w = 0.0f32;
        for (i, item) in self.items.iter().enumerate() {
            if i > 0 {
                pure_items_w += gap;
            }
            if item.is_divider_before {
                pure_items_w += div_w + gap;
            }
            pure_items_w += icon;
        }

        let mut cursor = (self.win_w as f32 - pure_items_w) * 0.5;
        for (i, item) in self.items.iter_mut().enumerate() {
            if i > 0 {
                cursor += gap;
            }
            if item.is_divider_before {
                cursor += div_w + gap;
            }
            item.base_center_x = cursor + icon * 0.5;
            cursor += icon;
        }
    }

    fn update_targets(&mut self) {
        let (icon, _, _, _, _) = self.base_metrics();
        let range = icon * 3.0;
        let mag = self.cfg.dock.magnify.max(1.0);
        for item in &mut self.items {
            if !self.mouse_inside || mag <= 1.01 {
                item.target_scale = 1.0;
            } else {
                let d = (self.mouse_x - item.base_center_x).abs();
                if d < range {
                    let f = ((std::f32::consts::PI * d / range).cos() + 1.0) * 0.5;
                    item.target_scale = 1.0 + (mag - 1.0) * f;
                } else {
                    item.target_scale = 1.0;
                }
            }
        }
    }

    fn step_animation(&mut self) -> bool {
        self.update_targets();
        let mut moving = false;
        for item in &mut self.items {
            let diff = item.target_scale - item.cur_scale;
            if diff.abs() > 0.001 {
                item.cur_scale += diff * 0.25;
                moving = true;
            } else {
                item.cur_scale = item.target_scale;
            }
        }
        moving
    }

    fn render(&mut self) {
        let w = self.win_w.max(1) as u32;
        let h = self.win_h.max(1) as u32;
        let Some(mut pixmap) = Pixmap::new(w, h) else {
            return;
        };

        if self.items.is_empty() {
            self.win.present(self.win_x, self.win_y, &pixmap);
            return;
        }

        let (icon, gap, pad, div_w, margin) = self.base_metrics();
        let wh = self.win_h as f32;
        let ww = self.win_w as f32;

        // Calculate magnified total span
        let mut mag_items_w = 0.0f32;
        for (i, item) in self.items.iter().enumerate() {
            if i > 0 {
                mag_items_w += gap;
            }
            if item.is_divider_before {
                mag_items_w += div_w + gap;
            }
            mag_items_w += icon * item.cur_scale;
        }

        // Pill width follows the magnified icons; height stays fixed so magnified icons rise above it.
        let bg_w = mag_items_w + pad * 2.0;
        let bg_h = icon + pad * 2.0;
        let bg_x = (ww - bg_w) * 0.5;
        let bg_y = wh - margin - bg_h;
        let radius = 18.0 * self.scale;

        if let Some(bg_path) = rounded_rect(bg_x, bg_y, bg_w, bg_h, radius) {
            fill_path(&mut pixmap, &bg_path, self.palette.surface);
            stroke_path(&mut pixmap, &bg_path, self.palette.border, 1.0 * self.scale);
        }

        let icon_baseline_y = wh - margin - pad;
        let dot_y = wh - margin - pad * 0.45;
        let dot_r = 2.0 * self.scale;

        let mut cursor_x = bg_x + pad;
        let mut hovered_idx = None;
        let mut hovered_rect = [0.0f32; 4];

        for i in 0..self.items.len() {
            if i > 0 {
                cursor_x += gap;
            }
            if self.items[i].is_divider_before {
                let dx = cursor_x + div_w * 0.5;
                let dy0 = bg_y + pad + 4.0 * self.scale;
                let dy1 = bg_y + bg_h - pad - 4.0 * self.scale;
                if let Some(div_path) =
                    rounded_rect(dx - 0.5 * self.scale, dy0, 1.0 * self.scale, dy1 - dy0, 0.5)
                {
                    fill_path(&mut pixmap, &div_path, self.palette.border);
                }
                cursor_x += div_w + gap;
            }

            let cur_s = self.items[i].cur_scale;
            let sz = icon * cur_s;
            let ix = cursor_x;
            let iy = icon_baseline_y - sz;

            self.items[i].hit_rect = [ix, iy, sz, sz + pad];

            if self.mouse_inside && self.mouse_x >= ix && self.mouse_x <= ix + sz {
                hovered_idx = Some(i);
                hovered_rect = [ix, iy, sz, sz];
            }

            let icon_pm = icons::get_icon(&self.items[i].icon_path, &self.items[i].label);
            let sx = sz / icon_pm.width() as f32;
            let sy = sz / icon_pm.height() as f32;
            let paint = PixmapPaint {
                opacity: 1.0,
                blend_mode: tiny_skia::BlendMode::SourceOver,
                quality: FilterQuality::Bicubic,
            };
            pixmap.draw_pixmap(
                0,
                0,
                icon_pm.as_ref(),
                &paint,
                Transform::from_scale(sx, sy).post_translate(ix, iy),
                None,
            );

            if self.items[i].running.is_some() {
                let dot_cx = ix + sz * 0.5;
                if let Some(dot_path) = circle(dot_cx, dot_y, dot_r) {
                    fill_path(&mut pixmap, &dot_path, self.palette.text);
                }
            }

            cursor_x += sz;
        }

        self.hovered_idx = hovered_idx;

        if let Some(idx) = hovered_idx {
            let label = fit_ellipsis(
                &self.items[idx].label,
                12.0 * self.scale,
                FontKind::Regular,
                220.0 * self.scale,
            );
            let font_px = 12.0 * self.scale;
            let (tw, th) = measure(&label, font_px, FontKind::Regular);
            let pill_px = 10.0 * self.scale;
            let pill_py = 4.0 * self.scale;
            let pill_w = tw + pill_px * 2.0;
            let pill_h = th + pill_py * 2.0;
            let pill_x = (hovered_rect[0] + hovered_rect[2] * 0.5 - pill_w * 0.5)
                .clamp(4.0, ww - pill_w - 4.0);
            let pill_y = (hovered_rect[1] - 10.0 * self.scale - pill_h).max(2.0);

            if let Some(pill_path) = rounded_rect(pill_x, pill_y, pill_w, pill_h, 7.0 * self.scale) {
                fill_path(&mut pixmap, &pill_path, Color::from_rgba8(28, 28, 30, 232));
                stroke_path(
                    &mut pixmap,
                    &pill_path,
                    Color::from_rgba8(255, 255, 255, 36),
                    1.0 * self.scale,
                );
            }
            draw_text(
                &mut pixmap,
                &label,
                pill_x + pill_px,
                pill_y + pill_py,
                font_px,
                FontKind::Regular,
                Color::from_rgba8(255, 255, 255, 255),
            );
        }

        self.win.present(self.win_x, self.win_y, &pixmap);
    }

    fn hit_test(&self, x: f32, y: f32) -> Option<usize> {
        for (i, item) in self.items.iter().enumerate() {
            let [rx, ry, rw, rh] = item.hit_rect;
            if x >= rx && x <= rx + rw && y >= ry && y <= ry + rh {
                return Some(i);
            }
        }
        None
    }
}

unsafe extern "system" fn dock_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_MOUSEMOVE => {
            let mx = (lparam.0 as i16) as f32;
            let my = ((lparam.0 >> 16) as i16) as f32;
            let mut need_track = false;
            let mut animate = false;
            DOCK.with(|d| {
                if let Ok(mut guard) = d.try_borrow_mut() {
                    if let Some(s) = guard.as_mut() {
                        s.mouse_x = mx;
                        let _ = my;
                        s.mouse_inside = true;
                        if !s.tracking_leave {
                            s.tracking_leave = true;
                            need_track = true;
                        }
                        s.update_targets();
                        animate = true;
                    }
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
            if animate {
                frameclock::set_animating(true);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            DOCK.with(|d| {
                if let Ok(mut guard) = d.try_borrow_mut() {
                    if let Some(s) = guard.as_mut() {
                        s.mouse_inside = false;
                        s.tracking_leave = false;
                        s.hovered_idx = None;
                        s.update_targets();
                    }
                }
            });
            frameclock::set_animating(true);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let mx = (lparam.0 as i16) as f32;
            let my = ((lparam.0 >> 16) as i16) as f32;
            let fg = GetForegroundWindow();

            let action = DOCK.with(|d| {
                let Ok(guard) = d.try_borrow_mut() else {
                    return DockAction::None;
                };
                let Some(s) = guard.as_ref() else {
                    return DockAction::None;
                };
                let Some(idx) = s.hit_test(mx, my) else {
                    return DockAction::None;
                };
                let item = &s.items[idx];
                if let Some(app) = &item.running {
                    if app.windows.contains(&fg) {
                        DockAction::MinimizeAll(app.windows.clone())
                    } else if let Some(&top) = app.windows.first() {
                        DockAction::Activate(top)
                    } else {
                        DockAction::None
                    }
                } else if let Some(path) = &item.pinned_path {
                    DockAction::Launch(path.clone())
                } else {
                    DockAction::None
                }
            });

            match action {
                DockAction::Launch(path) => shell_open(&path),
                DockAction::Activate(target) => activate::activate(target),
                DockAction::MinimizeAll(wins) => {
                    for w in wins {
                        let _ = ShowWindow(w, SW_MINIMIZE);
                    }
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            let mx = (lparam.0 as i16) as f32;
            let my = ((lparam.0 >> 16) as i16) as f32;

            let action = DOCK.with(|d| {
                let Ok(guard) = d.try_borrow_mut() else {
                    return DockAction::None;
                };
                let Some(s) = guard.as_ref() else {
                    return DockAction::None;
                };
                let Some(idx) = s.hit_test(mx, my) else {
                    return DockAction::None;
                };
                DockAction::ShowContextMenu {
                    hwnd: s.win.hwnd,
                    screen_x: s.win_x + mx.round() as i32,
                    screen_y: s.win_y + my.round() as i32,
                    item: s.items[idx].clone(),
                }
            });

            if let DockAction::ShowContextMenu {
                hwnd,
                screen_x,
                screen_y,
                item,
            } = action
            {
                show_context_menu(hwnd, screen_x, screen_y, item);
            }
            LRESULT(0)
        }
        WM_APP_APPBAR => {
            let code = wparam.0 as u32;
            if code == ABN_POSCHANGED {
                update_appbar_pos();
            } else if code == ABN_FULLSCREENAPP {
                let is_fs = lparam.0 != 0;
                DOCK.with(|d| {
                    if let Ok(mut guard) = d.try_borrow_mut() {
                        if let Some(s) = guard.as_mut() {
                            s.hidden_for_fullscreen = is_fs;
                        }
                    }
                });
                let _ = ShowWindow(hwnd, if is_fs { SW_HIDE } else { SW_SHOWNA });
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn show_context_menu(hwnd: HWND, sx: i32, sy: i32, item: DockItem) {
    let Ok(hmenu) = CreatePopupMenu() else {
        return;
    };

    const BASE_WIN: usize = 100;
    const CMD_OPEN: usize = 2001;
    const CMD_TOGGLE_PIN: usize = 2002;
    const CMD_SHOW_EXPLORER: usize = 2003;
    const CMD_QUIT: usize = 2004;

    let mut win_hwnds: Vec<HWND> = Vec::new();
    if let Some(app) = &item.running {
        for (i, &w) in app.windows.iter().enumerate() {
            let mut title = tracker::window_title(w);
            if title.is_empty() {
                title = app.name.clone();
            }
            if title.chars().count() > 48 {
                title = title.chars().take(47).collect::<String>() + "…";
            }
            let wide: Vec<u16> = OsStr::new(&title).encode_wide().chain(Some(0)).collect();
            let _ = AppendMenuW(hmenu, MF_STRING, BASE_WIN + i, PCWSTR(wide.as_ptr()));
            win_hwnds.push(w);
        }
        if !win_hwnds.is_empty() {
            let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, None);
        }
        let pin_label = if item.pinned_index.is_some() {
            w!("Remove from Dock")
        } else {
            w!("Keep in Dock")
        };
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_TOGGLE_PIN, pin_label);
        if !app.exe.is_empty() {
            let _ = AppendMenuW(hmenu, MF_STRING, CMD_SHOW_EXPLORER, w!("Show in Explorer"));
        }
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_QUIT, w!("Quit"));
    } else {
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_OPEN, w!("Open"));
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_TOGGLE_PIN, w!("Remove from Dock"));
        if let Some(p) = &item.pinned_path {
            if Path::new(p).exists() {
                let _ = AppendMenuW(hmenu, MF_STRING, CMD_SHOW_EXPLORER, w!("Show in Explorer"));
            }
        }
    }

    let _ = SetForegroundWindow(hwnd);
    let cmd = TrackPopupMenuEx(
        hmenu,
        (TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RIGHTBUTTON | TPM_RETURNCMD).0,
        sx,
        sy,
        hwnd,
        None,
    );
    let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
    let _ = DestroyMenu(hmenu);

    let id = cmd.0 as usize;
    if id == 0 {
        return;
    }

    if id >= BASE_WIN && id < BASE_WIN + win_hwnds.len() {
        activate::activate(win_hwnds[id - BASE_WIN]);
        return;
    }

    match id {
        CMD_OPEN => {
            if let Some(p) = &item.pinned_path {
                shell_open(p);
            }
        }
        CMD_SHOW_EXPLORER => {
            let exe = item
                .running
                .as_ref()
                .map(|a| a.exe.clone())
                .or(item.pinned_path.clone())
                .unwrap_or_default();
            if !exe.is_empty() {
                let arg = format!("/select,\"{exe}\"");
                let arg_w: Vec<u16> = OsStr::new(&arg).encode_wide().chain(Some(0)).collect();
                ShellExecuteW(
                    None,
                    w!("open"),
                    w!("explorer.exe"),
                    PCWSTR(arg_w.as_ptr()),
                    None,
                    SW_SHOWNORMAL,
                );
            }
        }
        CMD_QUIT => {
            if let Some(app) = &item.running {
                for &w in &app.windows {
                    let _ = PostMessageW(w, windows::Win32::UI::WindowsAndMessaging::WM_CLOSE, WPARAM(0), LPARAM(0));
                }
            }
        }
        CMD_TOGGLE_PIN => {
            let save_action = DOCK.with(|d| {
                let Ok(mut guard) = d.try_borrow_mut() else {
                    return DockAction::None;
                };
                let Some(s) = guard.as_mut() else {
                    return DockAction::None;
                };
                if let Some(pin_idx) = item.pinned_index {
                    if pin_idx < s.cfg.dock.pinned.len() {
                        s.cfg.dock.pinned.remove(pin_idx);
                    }
                } else if let Some(app) = &item.running {
                    let entry = app
                        .aumid
                        .as_ref()
                        .map(|a| format!(r"shell:AppsFolder\{a}"))
                        .unwrap_or_else(|| app.exe.clone());
                    if !entry.is_empty() {
                        s.cfg.dock.pinned.push(entry);
                    }
                }
                let new_cfg = s.cfg.clone();
                s.rebuild_items();
                s.recompute_geometry();
                s.render();
                DockAction::SaveConfig(new_cfg)
            });

            if let DockAction::SaveConfig(cfg) = save_action {
                if let Err(e) = config::save(&cfg) {
                    log::warn!("Failed to save dock config: {e}");
                }
                crate::update_core_config(cfg);
                update_appbar_pos();
            }
        }
        _ => {}
    }
}

pub fn shell_open(path: &str) {
    let wide: Vec<u16> = OsStr::new(path).encode_wide().chain(Some(0)).collect();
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

fn friendly_pinned_name(path: &str) -> String {
    let low = path.to_ascii_lowercase();
    if low.ends_with("explorer.exe") {
        return "Explorer".to_string();
    }
    if low.contains("msedge") {
        return "Microsoft Edge".to_string();
    }
    if low.contains("windowsterminal") {
        return "Terminal".to_string();
    }
    if low.contains("immersivecontrolpanel") {
        return "Settings".to_string();
    }
    if let Some(aumid) = path.strip_prefix("shell:AppsFolder\\").or_else(|| path.strip_prefix("shell:appsfolder\\")) {
        return tracker::resolve_display_name(&format!("aumid:{}", aumid.to_ascii_lowercase()), Some(aumid), "");
    }
    Path::new(path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("App")
        .to_string()
}

unsafe fn resolve_shell_link(lnk_path: &str) -> Option<String> {
    let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
    let persist: IPersistFile = link.cast().ok()?;
    let wide: Vec<u16> = OsStr::new(lnk_path).encode_wide().chain(Some(0)).collect();
    persist.Load(PCWSTR(wide.as_ptr()), STGM_READ).ok()?;
    let mut target = [0u16; 1024];
    link.GetPath(&mut target, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32)
        .ok()?;
    let nul = target.iter().position(|&c| c == 0).unwrap_or(target.len());
    let s = String::from_utf16_lossy(&target[..nul]);
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}
