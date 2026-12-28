use crate::activate;
use crate::browser_profiles::{self, DockProfileResolution, ProfilePinSpec};
use crate::config::{self, Config};
use crate::frameclock;
use crate::gfx::icons;
use crate::gfx::layered::{primary_monitor_info, LayeredWindow};
use crate::gfx::shapes::{circle, draw_clear_glass_pill, fill_path, rounded_rect, stroke_path};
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
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::System::Com::{
    CoCreateInstance, IPersistFile, CLSCTX_INPROC_SERVER, STGM_READ,
};
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
    VK_ESCAPE, VK_SHIFT,
};

const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_COPYGLOBALDATA: u32 = 0x0049;
const TIMER_AUTOHIDE_POLL: usize = 51;
const TIMER_HOVER_GAP: usize = 52;
const AUTOHIDE_POLL_MS: u32 = 60;
const HOVER_GAP_POLL_MS: u32 = 30;
const AUTOHIDE_HIDE_DELAY_MS: u64 = 320;

use windows::Win32::UI::Shell::{
    DragAcceptFiles, DragFinish, DragQueryFileW, DragQueryPoint, IShellLinkW, ShellLink,
    ABE_BOTTOM, ABN_FULLSCREENAPP, ABN_POSCHANGED, HDROP, SLGP_RAWPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, ChangeWindowMessageFilterEx, CreatePopupMenu, DefWindowProcW, DestroyMenu,
    GetCursorPos, GetForegroundWindow, IsIconic, KillTimer, PostMessageW, SetForegroundWindow,
    SetTimer, SetWindowPos, ShowWindow, ShowWindowAsync, TrackPopupMenuEx, HWND_BOTTOM,
    HWND_TOPMOST, MA_NOACTIVATE, MF_CHECKED, MF_POPUP, MF_SEPARATOR, MF_STRING, MSGFLT_ALLOW,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE,
    SW_MINIMIZE, SW_SHOWNA, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RETURNCMD, TPM_RIGHTBUTTON,
    WM_CAPTURECHANGED, WM_DROPFILES, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP,
    WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_NULL, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_TIMER,
};

#[derive(Clone)]
struct DockItem {
    id: String,
    pinned_index: Option<usize>,
    pinned_path: Option<String>,
    label: String,
    icon_path: String,
    custom_icon: Option<String>,
    profile: Option<DockProfileResolution>,
    running: Option<AppGroup>,
    is_divider_before: bool,
    base_center_x: f32,
    cur_scale: f32,
    target_scale: f32,
    offset_x: f32,
    last_screen_cx: Option<f32>,
    hit_rect: [f32; 4], // x, y, w, h in pixmap coords
}

#[derive(Clone)]
struct PressState {
    item_id: String,
    start_sx: i32,
    start_sy: i32,
    grab_offset_x: f32,
    grab_offset_y: f32,
}

#[derive(Clone)]
struct DragState {
    source_id: String,
    source_pinned_idx: Option<usize>,
    source_running_key: Option<String>,
    pin_entry: String,
    label: String,
    icon_path: String,
    custom_icon: Option<String>,
    profile: Option<DockProfileResolution>,
    grab_offset_x: f32,
    grab_offset_y: f32,
    cur_sx: i32,
    cur_sy: i32,
    insert_slot: Option<usize>,
    last_insert_slot: usize,
    will_remove: bool,
    gap_factor: f32,
}

struct LayoutResult {
    bg_x: f32,
    bg_y: f32,
    bg_w: f32,
    bg_h: f32,
    divider_x: Option<f32>,
    divider_alpha: f32,
    pinned_origin_x: f32,
    pinned_divider_boundary_x: f32,
    slots: Vec<Option<[f32; 3]>>, // [x, y, sz]
}

struct DockState {
    win: LayeredWindow,
    ghost: Option<LayeredWindow>,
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
    mouse_y: f32,
    hovered_idx: Option<usize>,
    pressed: Option<PressState>,
    drag: Option<DragState>,
    needs_render: bool,
    suppress_next_rbuttonup: bool,
    lnk_cache: HashMap<String, String>,
    fullscreen_lowered: bool,
    appbar_registered: bool,
    auto_hide_progress: f32, // 0.0 = visible, 1.0 = hidden
    auto_hide_target: f32,
    auto_hide_window_hidden: bool,
    auto_hide_leave_since_ms: Option<u64>,
    context_menu_open: bool,
    mb_pressed_item_id: Option<String>,
    pixmap: Option<Pixmap>,
    last_frame: Option<std::time::Instant>,
}

thread_local! {
    static DOCK: RefCell<Option<DockState>> = const { RefCell::new(None) };
}

enum DockAction {
    None,
    Launch {
        target: String,
        new_window: bool,
    },
    Activate(HWND),
    MinimizeAll(Vec<HWND>),
    ShowContextMenu {
        hwnd: HWND,
        screen_x: i32,
        screen_y: i32,
        item: Box<DockItem>,
    },
}

#[derive(Default)]
struct CancelOutcome {
    hide_ghost: Option<HWND>,
    release_capture: bool,
    animate: bool,
}

fn finish_cancel_interaction(outcome: CancelOutcome, release_capture: bool, wake_clock: bool) {
    if let Some(gh) = outcome.hide_ghost {
        unsafe {
            let _ = ShowWindow(gh, SW_HIDE);
        }
        DOCK.with(|d| {
            if let Ok(mut guard) = d.try_borrow_mut() {
                if let Some(s) = guard.as_mut() {
                    if let Some(g) = s.ghost.as_mut() {
                        g.release_surface();
                    }
                }
            }
        });
    }
    if release_capture && outcome.release_capture {
        unsafe {
            let _ = ReleaseCapture();
        }
    }
    if wake_clock && outcome.animate {
        frameclock::set_animating(true);
    }
}

fn commit_config_change(cfg: Config, update_appbar: bool) {
    let mut disk = config::load_or_create();
    disk.dock = cfg.dock;
    if let Err(e) = config::save(&disk) {
        log::warn!("Failed to save dock config: {e}");
    }
    crate::update_core_config(disk);
    if update_appbar {
        update_appbar_pos();
    }
}

pub fn init(cfg: &Config) -> Result<(), String> {
    let win = LayeredWindow::create(
        w!("CanopyDock"),
        w!("Canopy Dock"),
        false,
        Some(dock_wndproc),
    )?;
    let ghost = match LayeredWindow::create_overlay(w!("CanopyDockGhost"), w!("Canopy Dock Ghost")) {
        Ok(g) => Some(g),
        Err(e) => {
            log::warn!("Failed to create dock drag ghost overlay: {e}");
            None
        }
    };
    let hwnd = win.hwnd;
    let (mon_left, mon_top, mon_w, mon_h, scale) = primary_monitor_info();
    let palette = theme::current_palette(&cfg.theme);

    let mut state = DockState {
        win,
        ghost,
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
        mouse_y: 0.0,
        hovered_idx: None,
        pressed: None,
        drag: None,
        needs_render: false,
        suppress_next_rbuttonup: false,
        lnk_cache: HashMap::new(),
        fullscreen_lowered: false,
        appbar_registered: false,
        auto_hide_progress: if cfg.dock.auto_hide { 1.0 } else { 0.0 },
        auto_hide_target: if cfg.dock.auto_hide { 1.0 } else { 0.0 },
        auto_hide_window_hidden: cfg.dock.auto_hide,
        auto_hide_leave_since_ms: None,
        context_menu_open: false,
        mb_pressed_item_id: None,
        pixmap: None,
        last_frame: None,
    };

    let _ = state.relayout(None);

    DOCK.with(|d| {
        *d.borrow_mut() = Some(state);
    });

    unsafe {
        DragAcceptFiles(hwnd, true);
        let _ = ChangeWindowMessageFilterEx(hwnd, WM_DROPFILES, MSGFLT_ALLOW, None);
        let _ = ChangeWindowMessageFilterEx(hwnd, WM_COPYGLOBALDATA, MSGFLT_ALLOW, None);
    }

    if cfg.dock.auto_hide {
        unsafe {
            let _ = SetTimer(hwnd, TIMER_AUTOHIDE_POLL, AUTOHIDE_POLL_MS, None);
        }
    } else {
        taskbar::register_appbar(hwnd, WM_APP_APPBAR);
        DOCK.with(|d| {
            if let Some(s) = d.borrow_mut().as_mut() {
                s.appbar_registered = true;
            }
        });
        update_appbar_pos();
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNA);
        }
    }
    Ok(())
}

pub fn destroy() {
    let info = DOCK.with(|d| {
        d.borrow()
            .as_ref()
            .map(|s| (s.win.hwnd, s.appbar_registered))
    });
    if let Some((h, was_reg)) = info {
        unsafe {
            let _ = KillTimer(h, TIMER_AUTOHIDE_POLL);
            let _ = KillTimer(h, TIMER_HOVER_GAP);
        }
        if was_reg {
            taskbar::unregister_appbar(h);
        }
    }
    DOCK.with(|d| {
        *d.borrow_mut() = None;
    });
}

pub fn reregister_appbar() {
    let info = DOCK.with(|d| {
        d.borrow()
            .as_ref()
            .map(|s| (s.win.hwnd, s.cfg.dock.auto_hide))
    });
    if let Some((h, auto_hide)) = info {
        if !auto_hide {
            taskbar::register_appbar(h, WM_APP_APPBAR);
            DOCK.with(|d| {
                if let Some(s) = d.borrow_mut().as_mut() {
                    s.appbar_registered = true;
                }
            });
            update_appbar_pos();
        }
    }
}

pub fn update_appbar_pos() {
    let params = DOCK.with(|d| {
        let guard = d.borrow();
        let s = guard.as_ref()?;
        if s.cfg.dock.auto_hide || !s.appbar_registered {
            return None;
        }
        let (icon, _, _, pad_top, pad_bottom, _, margin) = s.base_metrics();
        let bar_h = (icon + pad_top + pad_bottom + margin).round() as i32;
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

pub fn set_fullscreen_lowered(lowered: bool) {
    let hwnd = DOCK.with(|d| {
        let Ok(mut guard) = d.try_borrow_mut() else {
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
    }
}

pub fn on_windows_changed() {
    let mut animate = false;
    DOCK.with(|d| {
        if let Ok(mut guard) = d.try_borrow_mut() {
            if let Some(s) = guard.as_mut() {
                if s.drag.is_some() {
                    return;
                }
                let prev = s.capture_screen_positions();
                animate = s.relayout(Some(prev));
            }
        }
    });
    if animate {
        frameclock::set_animating(true);
    }
}

pub fn on_theme_changed() {
    DOCK.with(|d| {
        if let Ok(mut guard) = d.try_borrow_mut() {
            if let Some(s) = guard.as_mut() {
                s.palette = theme::current_palette(&s.cfg.theme);
                s.render();
                if s.drag.is_some() {
                    s.render_ghost();
                }
            }
        }
    });
}

pub fn apply_config(cfg: &Config) {
    let mut outcome = CancelOutcome::default();
    let mut animate = false;
    let mut appbar_op: Option<(HWND, bool, bool)> = None; // (hwnd, want_auto_hide, was_registered)
    icons::clear_cache();

    DOCK.with(|d| {
        if let Ok(mut guard) = d.try_borrow_mut() {
            if let Some(s) = guard.as_mut() {
                outcome = s.cancel_drag_state();
                let was_auto = s.cfg.dock.auto_hide;
                let want_auto = cfg.dock.auto_hide;
                s.cfg = cfg.clone();
                s.palette = theme::current_palette(&cfg.theme);
                if want_auto && !was_auto {
                    s.auto_hide_target = if s.mouse_inside { 0.0 } else { 1.0 };
                    s.auto_hide_leave_since_ms = None;
                } else if !want_auto && was_auto {
                    s.auto_hide_target = 0.0;
                    s.auto_hide_progress = 0.0;
                    s.auto_hide_window_hidden = false;
                    s.auto_hide_leave_since_ms = None;
                }
                appbar_op = Some((s.win.hwnd, want_auto, s.appbar_registered));
                animate = s.relayout(None);
            }
        }
    });

    finish_cancel_interaction(outcome, true, false);
    if let Some((hwnd, want_auto, was_reg)) = appbar_op {
        if want_auto {
            if was_reg {
                taskbar::unregister_appbar(hwnd);
                DOCK.with(|d| {
                    if let Some(s) = d.borrow_mut().as_mut() {
                        s.appbar_registered = false;
                    }
                });
            }
            unsafe {
                let _ = SetTimer(hwnd, TIMER_AUTOHIDE_POLL, AUTOHIDE_POLL_MS, None);
            }
        } else {
            unsafe {
                let _ = KillTimer(hwnd, TIMER_AUTOHIDE_POLL);
                let _ = ShowWindow(hwnd, SW_SHOWNA);
            }
            if !was_reg {
                taskbar::register_appbar(hwnd, WM_APP_APPBAR);
                DOCK.with(|d| {
                    if let Some(s) = d.borrow_mut().as_mut() {
                        s.appbar_registered = true;
                    }
                });
            }
            update_appbar_pos();
        }
    }
    if animate {
        frameclock::set_animating(true);
    }
}

pub fn on_frame() -> bool {
    let mut outcome = CancelOutcome::default();
    let mut hide_hwnd: Option<HWND> = None;
    let mut kill_hover_gap: Option<HWND> = None;
    let now = std::time::Instant::now();

    let keep = DOCK.with(|d| {
        let Ok(mut guard) = d.try_borrow_mut() else {
            return false;
        };
        let Some(s) = guard.as_mut() else {
            return false;
        };
        if s.items.is_empty() {
            s.last_frame = None;
            return false;
        }
        if (s.drag.is_some() || s.pressed.is_some())
            && unsafe { GetAsyncKeyState(VK_ESCAPE.0 as i32) } < 0
        {
            outcome = s.cancel_drag_state();
        }
        if s.mouse_inside && !s.tracking_leave && s.drag.is_none() {
            let mut pt = POINT::default();
            if unsafe { GetCursorPos(&mut pt) }.is_ok() {
                let lx = (pt.x - s.win_x) as f32;
                let ly = (pt.y - s.win_y) as f32;
                if s.in_hover_envelope(lx, ly) {
                    if (lx - s.mouse_x).abs() > 0.5 || (ly - s.mouse_y).abs() > 0.5 {
                        s.mouse_x = lx;
                        s.mouse_y = ly;
                        s.needs_render = true;
                    }
                } else {
                    s.mouse_inside = false;
                    s.hovered_idx = None;
                    s.needs_render = true;
                    s.update_targets();
                    kill_hover_gap = Some(s.win.hwnd);
                }
            }
        }
        let dt = s
            .last_frame
            .map(|prev| now.duration_since(prev).as_secs_f32().clamp(0.001, 0.05))
            .unwrap_or(1.0 / 60.0);
        s.last_frame = Some(now);
        let still_animating = s.step_animation(dt);
        let drag_active = s.drag.is_some();
        if still_animating || s.needs_render || drag_active {
            s.render();
            if drag_active {
                s.render_ghost();
            }
        }
        if s.cfg.dock.auto_hide
            && s.auto_hide_progress >= 0.999
            && s.auto_hide_target >= 0.999
            && !s.auto_hide_window_hidden
        {
            s.auto_hide_window_hidden = true;
            s.pixmap = None;
            s.win.release_surface();
            hide_hwnd = Some(s.win.hwnd);
        }
        let keep = still_animating || drag_active;
        if !keep {
            s.last_frame = None;
            s.pixmap = None;
        }
        keep
    });

    if let Some(hwnd) = kill_hover_gap {
        unsafe {
            let _ = KillTimer(hwnd, TIMER_HOVER_GAP);
        }
    }
    if let Some(hwnd) = hide_hwnd {
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    }
    finish_cancel_interaction(outcome, true, false);
    keep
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

    fn matches_pinned(
        &mut self,
        pinned: &str,
        app: &AppGroup,
        profile: Option<&DockProfileResolution>,
    ) -> bool {
        let resolved = self.resolve_lnk(pinned);
        browser_profiles::matches_pinned_entry(
            pinned,
            &resolved,
            profile,
            &app.exe,
            app.aumid.as_deref(),
        )
    }

    fn capture_screen_positions(&self) -> (HashMap<String, f32>, HashMap<String, f32>) {
        let mut by_id = HashMap::new();
        let mut by_run = HashMap::new();
        for item in &self.items {
            if let Some(cx) = item.last_screen_cx {
                by_id.insert(item.id.clone(), cx);
                if let Some(app) = &item.running {
                    by_run.insert(app.key.clone(), cx);
                }
            }
        }
        (by_id, by_run)
    }

    fn apply_flip_offsets(
        &mut self,
        old_by_id: &HashMap<String, f32>,
        old_by_run: &HashMap<String, f32>,
    ) {
        let layout = self.compute_slot_layout();
        let max_off = (self.mon_w.max(640)) as f32;
        for (i, item) in self.items.iter_mut().enumerate() {
            let Some([sx, _, sz]) = layout.slots[i] else {
                continue;
            };
            let new_screen_cx = self.win_x as f32 + sx + sz * 0.5;
            let old_cx = old_by_id
                .get(&item.id)
                .copied()
                .or_else(|| item.running.as_ref().and_then(|a| old_by_run.get(&a.key).copied()));
            if let Some(old_x) = old_cx {
                let current_visual_cx = old_x;
                let delta = (current_visual_cx - new_screen_cx).clamp(-max_off, max_off);
                item.offset_x = if delta.abs() > 0.35 { delta } else { 0.0 };
            }
        }
    }

    fn cursor_in_bounds(&self) -> bool {
        (0.0..self.win_w as f32).contains(&self.mouse_x)
            && (0.0..self.win_h as f32).contains(&self.mouse_y)
    }

    fn relayout(
        &mut self,
        flip_from: Option<(HashMap<String, f32>, HashMap<String, f32>)>,
    ) -> bool {
        self.rebuild_items();
        self.recompute_geometry();
        if let Some((old_by_id, old_by_run)) = flip_from {
            self.apply_flip_offsets(&old_by_id, &old_by_run);
        }
        self.update_targets();
        self.render();
        self.has_pending_animation()
    }

    fn cancel_drag_state(&mut self) -> CancelOutcome {
        let had_interaction = self.drag.is_some() || self.pressed.is_some();
        self.pressed = None;
        if !had_interaction {
            return CancelOutcome::default();
        }
        self.mouse_inside = self.cursor_in_bounds();
        self.tracking_leave = false;
        if !self.mouse_inside {
            self.hovered_idx = None;
        }
        if let Some(drag) = self.drag.take() {
            let (mut old_by_id, mut old_by_run) = self.capture_screen_positions();
            let drop_cx = drag.cur_sx as f32 - drag.grab_offset_x;
            old_by_id.insert(drag.source_id.clone(), drop_cx);
            if let Some(rk) = &drag.source_running_key {
                old_by_run.insert(rk.clone(), drop_cx);
            }
            self.apply_flip_offsets(&old_by_id, &old_by_run);
            self.update_targets();
            self.render();
            return CancelOutcome {
                hide_ghost: self.ghost.as_ref().map(|g| g.hwnd),
                release_capture: true,
                animate: self.has_pending_animation(),
            };
        }
        self.update_targets();
        CancelOutcome {
            hide_ghost: None,
            release_capture: true,
            animate: self.has_pending_animation(),
        }
    }

    fn rebuild_items(&mut self) {
        let mut prev_by_id: HashMap<String, (f32, f32, Option<f32>)> = HashMap::new();
        let mut prev_by_run: HashMap<String, (f32, f32, Option<f32>)> = HashMap::new();
        for it in &self.items {
            let st = (it.cur_scale, it.offset_x, it.last_screen_cx);
            prev_by_id.insert(it.id.clone(), st);
            if let Some(app) = &it.running {
                prev_by_run.insert(app.key.clone(), st);
            }
        }

        let mut raw_running: Vec<(AppGroup, Option<DockProfileResolution>)> = Vec::new();
        for app in tracker::snapshot() {
            raw_running.extend(browser_profiles::resolve_running_group_profiles(&app));
        }
        let running_entries = merge_running_entries(raw_running);
        let mut matched_app_indices = vec![false; running_entries.len()];
        let mut new_items = Vec::new();
        let mut seen_pin_counts: HashMap<String, usize> = HashMap::new();

        let pinned_list = self.cfg.dock.pinned.clone();
        for (idx, pinned) in pinned_list.iter().enumerate() {
            let mut matched: Option<(AppGroup, Option<DockProfileResolution>)> = None;
            for (r_idx, (app, prof)) in running_entries.iter().enumerate() {
                if !matched_app_indices[r_idx] && self.matches_pinned(pinned, app, prof.as_ref()) {
                    matched_app_indices[r_idx] = true;
                    matched = Some((app.clone(), prof.clone()));
                    break;
                }
            }
            let low = pinned.to_ascii_lowercase();
            let count = seen_pin_counts.entry(low.clone()).or_insert(0);
            *count += 1;
            let id = if *count == 1 {
                format!("pin:{low}")
            } else {
                format!("pin:{low}#{count}")
            };

            let (matched_app, matched_prof) = match matched {
                Some((a, p)) => (Some(a), p),
                None => (None, None),
            };
            let profile = matched_prof.or_else(|| browser_profiles::resolve_pinned_profile(pinned));

            let (cur, off_x, last_cx) = prev_by_id
                .get(&id)
                .copied()
                .or_else(|| {
                    matched_app
                        .as_ref()
                        .and_then(|a| prev_by_run.get(&a.key).copied())
                })
                .unwrap_or((1.0, 0.0, None));

            let label = if let Some(prof) = profile.as_ref().filter(|p| p.show_profile_identity) {
                prof.tooltip_label.clone()
            } else if let Some(a) = &matched_app {
                a.name.clone()
            } else {
                friendly_pinned_name(pinned)
            };
            let icon_path = if let Some(prof) = &profile {
                prof.spec.exe.clone()
            } else {
                matched_app
                    .as_ref()
                    .map(|a| {
                        a.aumid
                            .as_ref()
                            .map(|u| format!(r"shell:AppsFolder\{u}"))
                            .unwrap_or_else(|| a.exe.clone())
                    })
                    .unwrap_or_else(|| pinned.clone())
            };
            let custom_icon = self
                .cfg
                .dock
                .custom_icon_for(pinned)
                .or_else(|| {
                    matched_app.as_ref().and_then(|a| {
                        if profile.as_ref().is_some_and(|p| p.show_profile_identity) {
                            return None;
                        }
                        a.aumid.as_ref().and_then(|u| {
                            self.cfg
                                .dock
                                .custom_icon_for(&format!(r"shell:AppsFolder\{u}"))
                        })
                    })
                })
                .map(str::to_string);

            new_items.push(DockItem {
                id,
                pinned_index: Some(idx),
                pinned_path: Some(pinned.clone()),
                label,
                icon_path,
                custom_icon,
                profile,
                running: matched_app,
                is_divider_before: false,
                base_center_x: 0.0,
                cur_scale: cur,
                target_scale: 1.0,
                offset_x: off_x,
                last_screen_cx: last_cx,
                hit_rect: [0.0; 4],
            });
        }

        let has_pinned = !new_items.is_empty();
        let mut first_unpinned = true;
        for (r_idx, (app, profile)) in running_entries.into_iter().enumerate() {
            if matched_app_indices[r_idx] {
                continue;
            }
            let show_prof = profile.as_ref().is_some_and(|p| p.show_profile_identity);
            let icon_path = if let Some(prof) = &profile {
                prof.spec.exe.clone()
            } else {
                app.aumid
                    .as_ref()
                    .map(|u| format!(r"shell:AppsFolder\{u}"))
                    .unwrap_or_else(|| app.exe.clone())
            };
            let custom_icon = if show_prof {
                profile
                    .as_ref()
                    .and_then(|p| self.cfg.dock.custom_icon_for(&p.spec.encode()))
                    .map(str::to_string)
            } else {
                self.cfg
                    .dock
                    .custom_icon_for(&icon_path)
                    .or_else(|| self.cfg.dock.custom_icon_for(&app.exe))
                    .map(str::to_string)
            };
            let id = if show_prof {
                format!(
                    "run:prof:{}",
                    profile.as_ref().unwrap().spec.encode().to_ascii_lowercase()
                )
            } else {
                format!("run:{}", app.key)
            };
            let label = if show_prof {
                profile.as_ref().unwrap().tooltip_label.clone()
            } else {
                app.name.clone()
            };
            let (cur, off_x, last_cx) = prev_by_id
                .get(&id)
                .copied()
                .or_else(|| prev_by_run.get(&app.key).copied())
                .unwrap_or((1.0, 0.0, None));
            new_items.push(DockItem {
                id,
                pinned_index: None,
                pinned_path: None,
                label,
                icon_path,
                custom_icon,
                profile,
                running: Some(app),
                is_divider_before: has_pinned && first_unpinned,
                base_center_x: 0.0,
                cur_scale: cur,
                target_scale: 1.0,
                offset_x: off_x,
                last_screen_cx: last_cx,
                hit_rect: [0.0; 4],
            });
            first_unpinned = false;
        }

        self.items = new_items;
    }

    fn base_metrics(&self) -> (f32, f32, f32, f32, f32, f32, f32) {
        let icon = self.cfg.dock.icon_size as f32 * self.scale;
        let gap = 15.0 * self.scale;
        let pad_x = 18.0 * self.scale;
        let pad_top = 12.0 * self.scale;
        let pad_bottom = 16.0 * self.scale;
        let div_w = 4.0 * self.scale;
        let margin = 8.0 * self.scale;
        (icon, gap, pad_x, pad_top, pad_bottom, div_w, margin)
    }

    fn base_content_width(&self) -> f32 {
        if self.items.is_empty() {
            return 0.0;
        }
        let (icon, gap, pad_x, _, _, div_w, _) = self.base_metrics();
        pad_x * 2.0 + item_run_width(&self.items, icon, gap, div_w, false)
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
        let (icon, gap, _, _, _, div_w, _) = self.base_metrics();
        let max_mag_items = (self.items.len() as f32).min(4.5);
        let mag_extra_w = max_mag_items * icon * (mag - 1.0);
        let win_w = (base_w + mag_extra_w + div_w + gap + 240.0 * scale).ceil() as i32;
        let win_w = win_w.min(mon_w);
        let win_h = ((self.cfg.dock.icon_size as f32 * mag + 80.0) * scale).ceil() as i32;

        let old_win_x = self.win_x;
        let old_win_y = self.win_y;
        self.win_w = win_w.max(1);
        self.win_h = win_h.max(1);
        self.win_x = mon_left + (mon_w - self.win_w) / 2;
        self.win_y = mon_top + mon_h - self.win_h;
        if self.mouse_inside {
            self.mouse_x += (old_win_x - self.win_x) as f32;
            self.mouse_y += (old_win_y - self.win_y) as f32;
            if !self.cursor_in_bounds() {
                self.mouse_inside = false;
                self.tracking_leave = false;
                self.hovered_idx = None;
            }
        }

        // Compute unmagnified center X for each item inside window coords
        let (icon, gap, _, _, _, div_w, _) = self.base_metrics();
        let pure_items_w = item_run_width(&self.items, icon, gap, div_w, false);
        let start_x = (self.win_w as f32 - pure_items_w) * 0.5;
        let (_, placements) = layout_item_run(&self.items, start_x, icon, gap, div_w, false);
        for (item, (x, sz)) in self.items.iter_mut().zip(placements) {
            item.base_center_x = x + sz * 0.5;
        }
    }

    fn update_targets(&mut self) {
        let (icon, _, _, _, _, _, _) = self.base_metrics();
        let range = icon * 3.0;
        let mag = self.cfg.dock.magnify.max(1.0);
        let allow_mag = self.drag.is_none()
            && self.mouse_inside
            && self.cursor_in_bounds()
            && mag > 1.01
            && self.auto_hide_progress <= 0.05;
        for item in &mut self.items {
            if !allow_mag {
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

    fn has_pending_animation(&self) -> bool {
        self.drag.is_some()
            || (self.auto_hide_progress - self.auto_hide_target).abs() > 0.001
            || self
                .items
                .iter()
                .any(|it| item_needs_animation(it.cur_scale, it.target_scale, it.offset_x))
    }

    fn in_hover_envelope(&self, lx: f32, ly: f32) -> bool {
        if self.items.is_empty() {
            return false;
        }
        let layout = self.compute_slot_layout();
        let min_y = layout
            .slots
            .iter()
            .filter_map(|s| s.map(|[_, iy, _]| iy))
            .fold(layout.bg_y, f32::min);
        lx >= layout.bg_x
            && lx <= layout.bg_x + layout.bg_w
            && ly >= min_y
            && ly <= layout.bg_y + layout.bg_h
    }

    fn step_animation(&mut self, dt: f32) -> bool {
        self.update_targets();
        let mut moving = false;
        let (ah_moving, ah_snapped) = ease_toward(
            &mut self.auto_hide_progress,
            self.auto_hide_target,
            exp_ease_rate(0.24, dt),
            0.002,
        );
        if ah_moving {
            moving = true;
        }
        if ah_snapped {
            self.needs_render = true;
        }
        for item in &mut self.items {
            let (item_moving, snapped) =
                step_item_motion(&mut item.cur_scale, item.target_scale, &mut item.offset_x, dt);
            if item_moving {
                moving = true;
            }
            if snapped {
                self.needs_render = true;
            }
        }
        if let Some(drag) = &mut self.drag {
            let target_gap = if drag.insert_slot.is_some() { 1.0 } else { 0.0 };
            let (gap_moving, gap_snapped) =
                ease_toward(&mut drag.gap_factor, target_gap, exp_ease_rate(0.28, dt), 0.002);
            moving |= gap_moving;
            self.needs_render |= gap_snapped;
        }
        moving
    }

    fn compute_slot_layout(&self) -> LayoutResult {
        let (icon, gap, pad_x, pad_top, pad_bottom, div_w, margin) = self.base_metrics();
        let wh = self.win_h as f32;
        let ww = self.win_w as f32;
        let bg_h = icon + pad_top + pad_bottom;
        let slide_y = compute_autohide_slide_y(self.auto_hide_progress, bg_h + margin + 6.0 * self.scale);
        let bg_y = wh - margin - bg_h + slide_y;
        let icon_baseline_y = wh - margin - pad_bottom + slide_y;
        let mut slots = vec![None; self.items.len()];

        if let Some(drag) = &self.drag {
            let mut rem_pinned: Vec<usize> = Vec::new();
            let mut rem_running: Vec<usize> = Vec::new();
            let mut dragged_run_pos: usize = 0;
            let dragged_is_running = drag.source_pinned_idx.is_none();

            for (i, item) in self.items.iter().enumerate() {
                if item.id == drag.source_id {
                    if dragged_is_running {
                        dragged_run_pos = rem_running.len();
                    }
                    continue;
                }
                if item.pinned_index.is_some() {
                    rem_pinned.push(i);
                } else {
                    rem_running.push(i);
                }
            }

            let gap_f = drag.gap_factor.clamp(0.0, 1.0);
            let pin_slot = drag.last_insert_slot.min(rem_pinned.len());

            let pin_widths: Vec<f32> = rem_pinned
                .iter()
                .map(|&idx| icon * self.items[idx].cur_scale)
                .collect();
            let pin_w = section_width(&pin_widths, pin_slot, icon, gap, gap_f);

            let run_widths: Vec<f32> = rem_running
                .iter()
                .map(|&idx| icon * self.items[idx].cur_scale)
                .collect();
            let run_col_f = if dragged_is_running { 1.0 - gap_f } else { 0.0 };
            let run_w = section_width(&run_widths, dragged_run_pos, icon, gap, run_col_f);

            let div_f = if rem_pinned.is_empty() && rem_running.is_empty() {
                0.0
            } else if rem_pinned.is_empty() {
                gap_f
            } else if rem_running.is_empty() {
                if dragged_is_running {
                    1.0 - gap_f
                } else {
                    0.0
                }
            } else {
                1.0
            };

            let div_total_w = if div_f > 0.001 {
                (gap + div_w + gap) * div_f
            } else {
                0.0
            };

            let mag_items_w = pin_w + div_total_w + run_w;
            let bg_w = mag_items_w + pad_x * 2.0;
            let bg_x = (ww - bg_w) * 0.5;

            let mut cursor_x = bg_x + pad_x;
            let pin_positions = section_positions(cursor_x, &pin_widths, pin_slot, icon, gap, gap_f);
            for (&item_idx, &(sx, sz)) in rem_pinned.iter().zip(pin_positions.iter()) {
                slots[item_idx] = Some([sx, icon_baseline_y - sz, sz]);
            }
            cursor_x += pin_w;

            let divider_x = if div_f > 0.001 {
                let dx = cursor_x + (gap + div_w * 0.5) * div_f;
                cursor_x += div_total_w;
                Some(dx)
            } else {
                None
            };

            let run_positions =
                section_positions(cursor_x, &run_widths, dragged_run_pos, icon, gap, run_col_f);
            for (&item_idx, &(sx, sz)) in rem_running.iter().zip(run_positions.iter()) {
                slots[item_idx] = Some([sx, icon_baseline_y - sz, sz]);
            }

            // Jitter-free pinned origin & boundary computed as if the pinned gap is fully open
            let full_pin_w =
                (rem_pinned.len() + 1) as f32 * icon + rem_pinned.len() as f32 * gap;
            let full_run_w = rem_running.len() as f32 * icon
                + rem_running.len().saturating_sub(1) as f32 * gap;
            let full_div_w = if !rem_running.is_empty() {
                gap + div_w + gap
            } else {
                0.0
            };
            let full_bg_w = full_pin_w + full_div_w + full_run_w + pad_x * 2.0;
            let pinned_origin_x = (ww - full_bg_w) * 0.5 + pad_x;
            let pinned_divider_boundary_x = pinned_origin_x
                + full_pin_w
                + if !rem_running.is_empty() {
                    gap + div_w * 0.5
                } else {
                    0.0
                };

            return LayoutResult {
                bg_x,
                bg_y,
                bg_w,
                bg_h,
                divider_x,
                divider_alpha: div_f,
                pinned_origin_x,
                pinned_divider_boundary_x,
                slots,
            };
        }

        // Normal (non-dragging) layout
        let mag_items_w = item_run_width(&self.items, icon, gap, div_w, true);
        let bg_w = mag_items_w + pad_x * 2.0;
        let bg_x = (ww - bg_w) * 0.5;
        let pinned_origin_x = bg_x + pad_x;
        let (divider_x, placements) =
            layout_item_run(&self.items, pinned_origin_x, icon, gap, div_w, true);
        let mut pinned_end_x = pinned_origin_x;

        for (i, (x, sz)) in placements.into_iter().enumerate() {
            slots[i] = Some([x, icon_baseline_y - sz, sz]);
            if self.items[i].pinned_index.is_some() {
                pinned_end_x = x + sz;
            }
        }

        let pinned_divider_boundary_x = divider_x.unwrap_or(pinned_end_x);

        LayoutResult {
            bg_x,
            bg_y,
            bg_w,
            bg_h,
            divider_x,
            divider_alpha: if divider_x.is_some() { 1.0 } else { 0.0 },
            pinned_origin_x,
            pinned_divider_boundary_x,
            slots,
        }
    }

    fn render(&mut self) {
        let w = self.win_w.max(1) as u32;
        let h = self.win_h.max(1) as u32;
        let mut pixmap = match self.pixmap.take() {
            Some(mut pm) if pm.width() == w && pm.height() == h => {
                pm.data_mut().fill(0);
                pm
            }
            _ => match Pixmap::new(w, h) {
                Some(pm) => pm,
                None => return,
            },
        };

        if self.items.is_empty() {
            self.win.present(self.win_x, self.win_y, &pixmap);
            self.pixmap = Some(pixmap);
            self.needs_render = false;
            return;
        }

        let (icon, _, _, pad_top, pad_bottom, _, _) = self.base_metrics();
        let base_px = icon.round().max(1.0) as u32;
        let ww = self.win_w as f32;
        let layout = self.compute_slot_layout();
        let radius = (layout.bg_h * 0.31).clamp(20.0 * self.scale, 28.0 * self.scale);
        draw_clear_glass_pill(
            &mut pixmap,
            layout.bg_x,
            layout.bg_y,
            layout.bg_w,
            layout.bg_h,
            radius,
            self.scale,
        );

        if let Some(dx) = layout.divider_x {
            let da = layout.divider_alpha.clamp(0.0, 1.0);
            if da > 0.01 {
                let dy0 = layout.bg_y + pad_top + 6.0 * self.scale;
                let dy1 = layout.bg_y + pad_top + icon - 6.0 * self.scale;
                let div_col = Color::from_rgba8(255, 255, 255, (115.0 * da).round() as u8);
                if let Some(div_path) = rounded_rect(
                    dx - 0.5 * self.scale,
                    dy0,
                    1.0 * self.scale,
                    dy1 - dy0,
                    0.5,
                ) {
                    fill_path(&mut pixmap, &div_path, div_col);
                }
            }
        }

        let dot_y = layout.bg_y + layout.bg_h - pad_bottom * 0.5;
        let dot_r = 2.2 * self.scale;
        let mut hovered_idx = None;
        let mut hovered_rect = [0.0f32; 4];

        for i in 0..self.items.len() {
            let Some([slot_x, iy, sz]) = layout.slots[i] else {
                self.items[i].hit_rect = [0.0; 4];
                continue;
            };

            let ix = slot_x + self.items[i].offset_x;
            self.items[i].hit_rect = [ix, iy, sz, sz + pad_bottom];
            self.items[i].last_screen_cx = Some(self.win_x as f32 + ix + sz * 0.5);

            if self.drag.is_none()
                && self.mouse_inside
                && self.mouse_x >= ix
                && self.mouse_x <= ix + sz
                && self.mouse_y >= iy
                && self.mouse_y <= layout.bg_y + layout.bg_h
            {
                hovered_idx = Some(i);
                hovered_rect = [ix, iy, sz, sz];
            }

            let (scale_key, full_pm) = resolve_icon_for_dock(
                &self.cfg,
                &self.items[i].icon_path,
                &self.items[i].label,
                self.items[i].custom_icon.as_deref(),
                self.items[i].profile.as_ref(),
                self.items[i].running.as_ref().map(|a| a.exe.as_str()),
            );
            let icon_pm = if (self.items[i].cur_scale - 1.0).abs() < 0.002 {
                icons::get_scaled_icon_rc(&scale_key, &full_pm, base_px)
            } else {
                full_pm
            };
            let sx = sz / icon_pm.width() as f32;
            let sy = sz / icon_pm.height() as f32;
            let paint = PixmapPaint {
                opacity: 1.0,
                blend_mode: tiny_skia::BlendMode::SourceOver,
                quality: FilterQuality::Bilinear,
            };
            pixmap.draw_pixmap(
                0,
                0,
                (*icon_pm).as_ref(),
                &paint,
                Transform::from_scale(sx, sy).post_translate(ix, iy),
                None,
            );

            if let Some(app) = &self.items[i].running {
                let count = running_dot_count(app.windows.len());
                let spacing = 6.5 * self.scale;
                let base_cx = ix + sz * 0.5;
                for d in 0..count {
                    let offset = (d as f32 - (count - 1) as f32 * 0.5) * spacing;
                    if let Some(dot_path) = circle(base_cx + offset, dot_y, dot_r) {
                        fill_path(&mut pixmap, &dot_path, Color::from_rgba8(255, 255, 255, 238));
                        stroke_path(
                            &mut pixmap,
                            &dot_path,
                            Color::from_rgba8(0, 0, 0, 80),
                            0.75 * self.scale,
                        );
                    }
                }
            }
        }

        self.hovered_idx = hovered_idx;

        if self.drag.is_none() && self.auto_hide_progress <= 0.05 {
            if let Some(idx) = hovered_idx {
                let rim = if self.palette.is_dark {
                    Color::from_rgba8(255, 255, 255, 36)
                } else {
                    Color::from_rgba8(0, 0, 0, 28)
                };
                draw_pill_label(
                    &mut pixmap,
                    &self.items[idx].label,
                    hovered_rect[0] + hovered_rect[2] * 0.5,
                    hovered_rect[1] - 10.0 * self.scale,
                    ww,
                    self.scale,
                    self.palette.pill_bg,
                    self.palette.pill_text,
                    rim,
                );
            }
        }

        self.win.present(self.win_x, self.win_y, &pixmap);
        self.pixmap = Some(pixmap);
        self.needs_render = false;
    }

    fn render_ghost(&mut self) {
        let Some(drag) = self.drag.as_ref() else {
            return;
        };
        let Some(ghost) = self.ghost.as_mut() else {
            return;
        };

        let scale = self.scale;
        let icon = self.cfg.dock.icon_size as f32 * scale;
        let g_icon = icon * 1.12;
        let gw = (g_icon + 28.0 * scale).max(136.0 * scale).ceil() as i32;
        let gh = (g_icon + 58.0 * scale).ceil() as i32;
        let Some(mut pixmap) = Pixmap::new(gw.max(1) as u32, gh.max(1) as u32) else {
            return;
        };

        let icon_x = (gw as f32 - g_icon) * 0.5;
        let icon_y = gh as f32 - g_icon - 14.0 * scale;

        if let Some(shadow_path) = rounded_rect(
            icon_x + 2.0 * scale,
            icon_y + 5.0 * scale,
            g_icon - 4.0 * scale,
            g_icon - 2.0 * scale,
            (g_icon * 0.22).max(8.0 * scale),
        ) {
            fill_path(&mut pixmap, &shadow_path, Color::from_rgba8(0, 0, 0, 75));
        }

        let (_, icon_pm) = resolve_icon_for_dock(
            &self.cfg,
            &drag.icon_path,
            &drag.label,
            drag.custom_icon.as_deref(),
            drag.profile.as_ref(),
            None,
        );
        let sx = g_icon / icon_pm.width() as f32;
        let sy = g_icon / icon_pm.height() as f32;
        let paint = PixmapPaint {
            opacity: if drag.will_remove { 0.80 } else { 0.96 },
            blend_mode: tiny_skia::BlendMode::SourceOver,
            quality: FilterQuality::Bilinear,
        };
        pixmap.draw_pixmap(
            0,
            0,
            (*icon_pm).as_ref(),
            &paint,
            Transform::from_scale(sx, sy).post_translate(icon_x, icon_y),
            None,
        );

        let badge = if drag.will_remove {
            Some(("Remove", Color::from_rgba8(255, 69, 58, 190)))
        } else if drag.source_pinned_idx.is_none() && drag.insert_slot.is_some() {
            let rim = if self.palette.is_dark {
                Color::from_rgba8(255, 255, 255, 50)
            } else {
                Color::from_rgba8(0, 0, 0, 32)
            };
            Some(("Pin to Dock", rim))
        } else {
            None
        };
        if let Some((text, rim)) = badge {
            draw_pill_label(
                &mut pixmap,
                text,
                gw as f32 * 0.5,
                icon_y - 8.0 * scale,
                gw as f32,
                scale,
                self.palette.pill_bg,
                self.palette.pill_text,
                rim,
            );
        }

        let icon_cx_screen = drag.cur_sx as f32 - drag.grab_offset_x;
        let icon_cy_screen = drag.cur_sy as f32 - drag.grab_offset_y;
        let gx = (icon_cx_screen - gw as f32 * 0.5).round() as i32;
        let gy = (icon_cy_screen - (icon_y + g_icon * 0.5)).round() as i32;
        ghost.present(gx, gy, &pixmap);
    }

    fn hit_test(&self, x: f32, y: f32) -> Option<usize> {
        for (i, item) in self.items.iter().enumerate() {
            let [rx, ry, rw, rh] = item.hit_rect;
            if rw > 0.0 && rh > 0.0 && x >= rx && x <= rx + rw && y >= ry && y <= ry + rh {
                return Some(i);
            }
        }
        None
    }
}

#[derive(Debug, PartialEq, Eq)]
enum RunningClickDecision {
    MinimizeAll,
    ActivateIndex(usize),
    NewWindow,
    None,
}

fn running_dot_count(window_count: usize) -> usize {
    window_count.clamp(1, 3)
}

fn decide_running_app_click(states: &[(usize, bool, bool)]) -> RunningClickDecision {
    if states.is_empty() {
        return RunningClickDecision::None;
    }
    // Only act as "already foreground" when a window is foreground AND not minimized.
    // When the sole open window is minimized, Windows can keep GetForegroundWindow()
    // pointing at that iconic HWND; clicking the dock icon must restore it.
    if let Some(fg_idx) = states.iter().position(|&(_, fg, min)| fg && !min) {
        if states.len() == 1 {
            return RunningClickDecision::MinimizeAll;
        }
        // Cycle in stable hwnd_id order so Z-order updates after activate() visit every window.
        let mut order: Vec<usize> = (0..states.len()).collect();
        order.sort_by_key(|&i| states[i].0);
        let pos = order.iter().position(|&i| i == fg_idx).unwrap_or(0);
        return RunningClickDecision::ActivateIndex(order[(pos + 1) % order.len()]);
    }
    if let Some(idx) = states.iter().position(|&(_, _, min)| !min) {
        RunningClickDecision::ActivateIndex(idx)
    } else {
        RunningClickDecision::ActivateIndex(0)
    }
}

fn decide_running_click_with_shift(
    shift_held: bool,
    states: &[(usize, bool, bool)],
) -> RunningClickDecision {
    if shift_held && !states.is_empty() {
        RunningClickDecision::NewWindow
    } else {
        decide_running_app_click(states)
    }
}

fn compute_autohide_slide_y(progress: f32, slide_distance: f32) -> f32 {
    let p = progress.clamp(0.0, 1.0);
    p * slide_distance.max(0.0)
}

#[allow(clippy::too_many_arguments)]
fn evaluate_autohide(
    auto_hide: bool,
    fullscreen_lowered: bool,
    at_bottom_edge: bool,
    in_keep_zone: bool,
    interacting: bool,
    cur_target: f32,
    now_ms: u64,
    leave_since: Option<u64>,
) -> (f32, Option<u64>) {
    if !auto_hide {
        return (0.0, None);
    }
    if interacting {
        return (0.0, None);
    }
    if fullscreen_lowered && cur_target >= 0.5 && !at_bottom_edge {
        return (1.0, None);
    }
    if at_bottom_edge || (cur_target < 0.5 && in_keep_zone) {
        return (0.0, None);
    }
    if cur_target >= 0.5 {
        return (1.0, None);
    }
    match leave_since {
        None => (0.0, Some(now_ms)),
        Some(since) if now_ms.saturating_sub(since) >= AUTOHIDE_HIDE_DELAY_MS => (1.0, None),
        Some(since) => (0.0, Some(since)),
    }
}

fn is_pinnable_drop_path(path: &str) -> bool {
    let low = path.trim().to_ascii_lowercase();
    low.ends_with(".exe") || low.ends_with(".lnk")
}

#[derive(Debug, PartialEq, Eq)]
enum ExternalDropPlan {
    PinApps(Vec<String>),
    OpenFiles(Vec<String>),
    Ignore,
}

fn classify_external_drop(paths: &[String], over_item: bool) -> ExternalDropPlan {
    let clean: Vec<String> = paths
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if clean.is_empty() {
        return ExternalDropPlan::Ignore;
    }
    if clean.iter().all(|p| is_pinnable_drop_path(p)) {
        ExternalDropPlan::PinApps(clean)
    } else if over_item {
        ExternalDropPlan::OpenFiles(clean)
    } else {
        ExternalDropPlan::Ignore
    }
}

fn insert_dropped_pins(pinned: &mut Vec<String>, paths: &[String], slot: usize) -> bool {
    let mut dst = slot.min(pinned.len());
    let mut changed = false;
    for path in paths {
        if path.is_empty() || pinned.iter().any(|p| p.eq_ignore_ascii_case(path)) {
            continue;
        }
        pinned.insert(dst.min(pinned.len()), path.clone());
        dst += 1;
        changed = true;
    }
    changed
}

fn merge_running_entries(
    entries: Vec<(AppGroup, Option<DockProfileResolution>)>,
) -> Vec<(AppGroup, Option<DockProfileResolution>)> {
    let mut merged: Vec<(AppGroup, Option<DockProfileResolution>)> = Vec::new();
    for (incoming_app, incoming_prof) in entries {
        if let Some(ref prof) = incoming_prof {
            if let Some((existing_app, _)) = merged.iter_mut().find(|(_, existing_prof)| {
                existing_prof
                    .as_ref()
                    .is_some_and(|ep| ep.spec.matches(&prof.spec))
            }) {
                for hwnd in incoming_app.windows {
                    if !existing_app.windows.contains(&hwnd) {
                        existing_app.windows.push(hwnd);
                    }
                }
                continue;
            }
        }
        merged.push((incoming_app, incoming_prof));
    }
    merged
}

fn resolve_icon_for_dock(
    cfg: &Config,
    icon_path: &str,
    label: &str,
    custom_icon: Option<&str>,
    profile: Option<&DockProfileResolution>,
    running_exe: Option<&str>,
) -> (String, std::rc::Rc<Pixmap>) {
    if let Some(custom) = custom_icon {
        return (
            format!("custom:{custom}"),
            icons::get_custom_icon_rc(custom, icon_path, label),
        );
    }
    if let Some(prof) = profile.filter(|p| p.show_profile_identity) {
        let base_custom = cfg.dock.custom_icon_for(&prof.spec.exe);
        let key = format!(
            "prof:{}:{}:{}:{}",
            prof.spec.encode(),
            prof.badge.display_name,
            prof.badge.avatar_mtime,
            base_custom.unwrap_or("")
        );
        return (
            key,
            browser_profiles::get_badged_icon_rc(
                &prof.spec.exe,
                &prof.browser_name,
                base_custom,
                &prof.badge,
            ),
        );
    }
    let fallback_exe = running_exe
        .or_else(|| profile.map(|p| p.spec.exe.as_str()))
        .unwrap_or("");
    let key = format!("{icon_path}|{fallback_exe}");
    (
        key,
        icons::get_icon_with_fallback_rc(icon_path, fallback_exe, label),
    )
}

fn launch_dock_target(target: &str, new_window: bool) {
    if let Some(spec) = ProfilePinSpec::parse(target) {
        browser_profiles::launch_profile(&spec, new_window);
    } else {
        crate::launcher::open(target);
    }
}

fn item_launch_target(item: &DockItem) -> Option<String> {
    if let Some(prof) = &item.profile {
        if prof.show_profile_identity {
            return Some(prof.spec.encode());
        }
        if item.pinned_path.is_none() && !prof.spec.exe.is_empty() {
            return Some(prof.spec.exe.clone());
        }
    }
    if let Some(p) = &item.pinned_path {
        if !p.is_empty() {
            return Some(p.clone());
        }
    }
    if let Some(app) = &item.running {
        if let Some(aumid) = &app.aumid {
            if !aumid.is_empty() {
                return Some(format!(r"shell:AppsFolder\{aumid}"));
            }
        }
        if !app.exe.is_empty() {
            return Some(app.exe.clone());
        }
    }
    None
}

fn item_file_open_target(item: &DockItem) -> Option<String> {
    if let Some(app) = &item.running {
        if !app.exe.is_empty()
            && !app
                .exe
                .to_ascii_lowercase()
                .ends_with("applicationframehost.exe")
        {
            return Some(app.exe.clone());
        }
    }
    if let Some(p) = &item.pinned_path {
        if !p.is_empty() {
            return Some(p.clone());
        }
    }
    item_launch_target(item)
}

fn item_needs_animation(cur_scale: f32, target_scale: f32, offset_x: f32) -> bool {
    cur_scale != target_scale || offset_x != 0.0
}

fn ease_toward(val: &mut f32, target: f32, rate: f32, eps: f32) -> (bool, bool) {
    let diff = target - *val;
    if diff.abs() > eps {
        *val += diff * rate;
        (true, false)
    } else if *val != target {
        *val = target;
        (false, true)
    } else {
        (false, false)
    }
}

fn exp_ease_rate(rate_at_60hz: f32, dt: f32) -> f32 {
    let frames = (dt * 60.0).clamp(0.05, 3.0);
    1.0 - (1.0 - rate_at_60hz).powf(frames)
}

fn step_item_motion(
    cur_scale: &mut f32,
    target_scale: f32,
    offset_x: &mut f32,
    dt: f32,
) -> (bool, bool) {
    let (m_scale, s_scale) = ease_toward(cur_scale, target_scale, exp_ease_rate(0.25, dt), 0.001);
    let (m_off, s_off) = ease_toward(offset_x, 0.0, exp_ease_rate(0.28, dt), 0.35);
    (m_scale || m_off, s_scale || s_off)
}

#[allow(clippy::too_many_arguments)]
fn draw_pill_label(
    pixmap: &mut Pixmap,
    raw_text: &str,
    center_x: f32,
    bottom_y: f32,
    max_width: f32,
    scale: f32,
    bg_color: Color,
    text_color: Color,
    rim_color: Color,
) {
    let font_px = 12.0 * scale;
    let label = fit_ellipsis(raw_text, font_px, FontKind::Medium, 220.0 * scale);
    let (tw, th) = measure(&label, font_px, FontKind::Medium);
    let pill_px = 10.0 * scale;
    let pill_py = 4.0 * scale;
    let pill_w = tw + pill_px * 2.0;
    let pill_h = th + pill_py * 2.0;
    let max_x = (max_width - pill_w - 4.0).max(4.0);
    let pill_x = (center_x - pill_w * 0.5).clamp(4.0, max_x);
    let pill_y = (bottom_y - pill_h).max(2.0);

    if let Some(pill_path) = rounded_rect(pill_x, pill_y, pill_w, pill_h, 7.0 * scale) {
        fill_path(pixmap, &pill_path, bg_color);
        stroke_path(pixmap, &pill_path, rim_color, 1.0 * scale);
    }
    draw_text(
        pixmap,
        &label,
        pill_x + pill_px,
        pill_y + pill_py,
        font_px,
        FontKind::Medium,
        text_color,
    );
}

fn item_run_width(items: &[DockItem], icon: f32, gap: f32, div_w: f32, use_scale: bool) -> f32 {
    let mut w = 0.0f32;
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            w += gap;
        }
        if item.is_divider_before {
            w += div_w + gap;
        }
        w += if use_scale { icon * item.cur_scale } else { icon };
    }
    w
}

fn layout_item_run(
    items: &[DockItem],
    start_x: f32,
    icon: f32,
    gap: f32,
    div_w: f32,
    use_scale: bool,
) -> (Option<f32>, Vec<(f32, f32)>) {
    let mut out = Vec::with_capacity(items.len());
    let mut cursor = start_x;
    let mut divider_x = None;
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            cursor += gap;
        }
        if item.is_divider_before {
            divider_x = Some(cursor + div_w * 0.5);
            cursor += div_w + gap;
        }
        let sz = if use_scale { icon * item.cur_scale } else { icon };
        out.push((cursor, sz));
        cursor += sz;
    }
    (divider_x, out)
}

fn section_width(widths: &[f32], slot: usize, gap_item_w: f32, gap: f32, f: f32) -> f32 {
    let n = widths.len();
    if n == 0 {
        return gap_item_w * f;
    }
    let items_sum: f32 = widths.iter().sum();
    let _ = slot;
    items_sum + (n - 1) as f32 * gap + (gap_item_w + gap) * f
}

fn section_positions(
    start_x: f32,
    widths: &[f32],
    slot: usize,
    gap_item_w: f32,
    gap: f32,
    f: f32,
) -> Vec<(f32, f32)> {
    let n = widths.len();
    let mut out = Vec::with_capacity(n);
    if n == 0 {
        return out;
    }
    let slot = slot.min(n);
    let mut x = start_x;
    if slot == 0 {
        x += (gap_item_w + gap) * f;
    }
    for (i, &w) in widths.iter().enumerate() {
        if i > 0 {
            if i == slot {
                x += gap + (gap_item_w + gap) * f;
            } else {
                x += gap;
            }
        }
        out.push((x, w));
        x += w;
    }
    out
}

fn compute_drag_slot(
    dragged_local_cx: f32,
    pinned_origin_x: f32,
    icon: f32,
    gap: f32,
    rem_pinned_count: usize,
) -> usize {
    if rem_pinned_count == 0 {
        return 0;
    }
    let step = (icon + gap).max(1.0);
    let slot0_cx = pinned_origin_x + icon * 0.5;
    ((dragged_local_cx - slot0_cx) / step)
        .round()
        .clamp(0.0, rem_pinned_count as f32) as usize
}

fn update_will_remove(prev: bool, cur_sy: i32, pill_top_sy: i32, scale: f32) -> bool {
    let enter_y = pill_top_sy - (88.0 * scale).round() as i32;
    let exit_y = pill_top_sy - (64.0 * scale).round() as i32;
    if cur_sy < enter_y {
        true
    } else if cur_sy > exit_y {
        false
    } else {
        prev
    }
}

fn resolve_current_pinned_idx(
    pinned: &[String],
    expected_idx: Option<usize>,
    pinned_path: Option<&str>,
) -> Option<usize> {
    if let Some(idx) = expected_idx {
        if let Some(found) = pinned.get(idx) {
            if pinned_path.is_none_or(|p| found.eq_ignore_ascii_case(p)) {
                return Some(idx);
            }
        }
    }
    let target = pinned_path?;
    pinned.iter().position(|p| p.eq_ignore_ascii_case(target))
}

fn apply_drop_to_pinned(
    pinned: &mut Vec<String>,
    source_pinned_idx: Option<usize>,
    pin_entry: &str,
    insert_slot: Option<usize>,
    will_remove: bool,
) -> bool {
    if source_pinned_idx.is_some() {
        let Some(src_idx) = resolve_current_pinned_idx(pinned, source_pinned_idx, Some(pin_entry))
        else {
            return false;
        };
        if will_remove {
            pinned.remove(src_idx);
            return true;
        }
        let Some(slot) = insert_slot else {
            return false;
        };
        let entry = pinned.remove(src_idx);
        let dst = slot.min(pinned.len());
        pinned.insert(dst, entry);
        dst != src_idx
    } else {
        let Some(slot) = insert_slot else {
            return false;
        };
        if pin_entry.is_empty() {
            return false;
        }
        if let Some(existing) = pinned.iter().position(|p| p.eq_ignore_ascii_case(pin_entry)) {
            let entry = pinned.remove(existing);
            let dst = slot.min(pinned.len());
            pinned.insert(dst, entry);
            dst != existing
        } else {
            let dst = slot.min(pinned.len());
            pinned.insert(dst, pin_entry.to_string());
            true
        }
    }
}

fn item_pin_entry(item: &DockItem) -> Option<String> {
    if let Some(p) = &item.pinned_path {
        if !p.is_empty() {
            return Some(p.clone());
        }
    }
    if let Some(prof) = &item.profile {
        if prof.show_profile_identity {
            return Some(prof.spec.encode());
        }
        if !prof.spec.exe.is_empty() {
            return Some(prof.spec.exe.clone());
        }
    }
    if let Some(app) = &item.running {
        let entry = app
            .aumid
            .as_ref()
            .map(|a| format!(r"shell:AppsFolder\{a}"))
            .unwrap_or_else(|| app.exe.clone());
        if !entry.is_empty() {
            return Some(entry);
        }
    }
    None
}

unsafe extern "system" fn dock_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_LBUTTONDOWN => {
            let mx = (lparam.0 as i16) as f32;
            let my = ((lparam.0 >> 16) as i16) as f32;
            let should_capture = DOCK.with(|d| {
                let Ok(mut guard) = d.try_borrow_mut() else {
                    return false;
                };
                let Some(s) = guard.as_mut() else {
                    return false;
                };
                let Some(idx) = s.hit_test(mx, my) else {
                    return false;
                };
                let [rx, ry, rw, _] = s.items[idx].hit_rect;
                let icon_cx = rx + rw * 0.5;
                let icon_cy = ry + rw * 0.5;
                s.pressed = Some(PressState {
                    item_id: s.items[idx].id.clone(),
                    start_sx: s.win_x + mx.round() as i32,
                    start_sy: s.win_y + my.round() as i32,
                    grab_offset_x: mx - icon_cx,
                    grab_offset_y: my - icon_cy,
                });
                true
            });
            if should_capture {
                SetCapture(hwnd);
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let mx = (lparam.0 as i16) as f32;
            let my = ((lparam.0 >> 16) as i16) as f32;
            let mut need_track = false;
            let mut kill_hover_gap = false;
            let mut animate = false;
            let mut show_ghost: Option<HWND> = None;

            DOCK.with(|d| {
                if let Ok(mut guard) = d.try_borrow_mut() {
                    if let Some(s) = guard.as_mut() {
                        if s.drag.is_none()
                            && s.pressed.is_none()
                            && s.mouse_inside
                            && s.tracking_leave
                            && (mx - s.mouse_x).abs() < 0.01
                            && (my - s.mouse_y).abs() < 0.01
                        {
                            return;
                        }
                        s.mouse_x = mx;
                        s.mouse_y = my;
                        s.needs_render = true;

                        let sx = s.win_x + mx.round() as i32;
                        let sy = s.win_y + my.round() as i32;

                        if s.drag.is_none() {
                            if let Some(press) = s.pressed.clone() {
                                let dx = (sx - press.start_sx) as f32;
                                let dy = (sy - press.start_sy) as f32;
                                if (dx * dx + dy * dy).sqrt() >= 7.0 * s.scale {
                                    if let Some(item) =
                                        s.items.iter().find(|it| it.id == press.item_id).cloned()
                                    {
                                        if let Some(pin_entry) = item_pin_entry(&item) {
                                            let initial_slot = item.pinned_index.unwrap_or(0);
                                            let initial_gap =
                                                if item.pinned_index.is_some() { 1.0 } else { 0.0 };
                                            s.drag = Some(DragState {
                                                source_id: item.id.clone(),
                                                source_pinned_idx: item.pinned_index,
                                                source_running_key: item
                                                    .running
                                                    .as_ref()
                                                    .map(|a| a.key.clone()),
                                                pin_entry,
                                                label: item.label.clone(),
                                                icon_path: item.icon_path.clone(),
                                                custom_icon: item.custom_icon.clone(),
                                                profile: item.profile.clone(),
                                                grab_offset_x: press.grab_offset_x,
                                                grab_offset_y: press.grab_offset_y,
                                                cur_sx: sx,
                                                cur_sy: sy,
                                                insert_slot: item.pinned_index,
                                                last_insert_slot: initial_slot,
                                                will_remove: false,
                                                gap_factor: initial_gap,
                                            });
                                            s.hovered_idx = None;
                                            s.update_targets();
                                            show_ghost = s.ghost.as_ref().map(|g| g.hwnd);
                                        }
                                    }
                                }
                            }
                        }

                        if s.drag.is_some() {
                            let layout = s.compute_slot_layout();
                            let (icon, gap, _, _, _, _, _) = s.base_metrics();
                            let pill_top_sy = s.win_y + layout.bg_y.round() as i32;

                            let (
                                source_id,
                                source_pinned_idx,
                                grab_offset_x,
                                prev_will_remove,
                                prev_slot,
                                prev_last_slot,
                            ) = {
                                let drag = s.drag.as_ref().unwrap();
                                (
                                    drag.source_id.clone(),
                                    drag.source_pinned_idx,
                                    drag.grab_offset_x,
                                    drag.will_remove,
                                    drag.insert_slot,
                                    drag.last_insert_slot,
                                )
                            };

                            let rem_pinned_count = s
                                .items
                                .iter()
                                .filter(|it| it.pinned_index.is_some() && it.id != source_id)
                                .count();

                            let dragged_local_cx = (sx as f32 - grab_offset_x) - s.win_x as f32;
                            let (new_will_remove, new_insert_slot, new_last_slot) =
                                if source_pinned_idx.is_some() {
                                    let wr =
                                        update_will_remove(prev_will_remove, sy, pill_top_sy, s.scale);
                                    if wr {
                                        (true, None, prev_last_slot)
                                    } else {
                                        let slot = compute_drag_slot(
                                            dragged_local_cx,
                                            layout.pinned_origin_x,
                                            icon,
                                            gap,
                                            rem_pinned_count,
                                        );
                                        (false, Some(slot), slot)
                                    }
                                } else {
                                    let enter_y = pill_top_sy - (88.0 * s.scale).round() as i32;
                                    let in_pinned_x = rem_pinned_count == 0
                                        || dragged_local_cx
                                            <= layout.pinned_divider_boundary_x + icon * 0.25;
                                    if sy >= enter_y && in_pinned_x {
                                        let slot = compute_drag_slot(
                                            dragged_local_cx,
                                            layout.pinned_origin_x,
                                            icon,
                                            gap,
                                            rem_pinned_count,
                                        );
                                        (false, Some(slot), slot)
                                    } else {
                                        (false, None, prev_last_slot)
                                    }
                                };

                            let slot_changed = new_insert_slot != prev_slot;
                            let old_pos = if slot_changed {
                                Some(s.capture_screen_positions())
                            } else {
                                None
                            };

                            if let Some(drag) = s.drag.as_mut() {
                                drag.cur_sx = sx;
                                drag.cur_sy = sy;
                                drag.will_remove = new_will_remove;
                                drag.insert_slot = new_insert_slot;
                                drag.last_insert_slot = new_last_slot;
                            }

                            if let Some((old_by_id, old_by_run)) = old_pos {
                                s.apply_flip_offsets(&old_by_id, &old_by_run);
                            }

                            if show_ghost.is_some() {
                                s.render();
                            }
                            s.render_ghost();
                            animate = true;
                        } else {
                            s.mouse_inside = true;
                            if !s.tracking_leave {
                                s.tracking_leave = true;
                                need_track = true;
                                kill_hover_gap = true;
                            }
                            s.update_targets();
                            animate = true;
                        }
                    }
                }
            });

            if kill_hover_gap {
                let _ = KillTimer(hwnd, TIMER_HOVER_GAP);
            }
            if let Some(gh) = show_ghost {
                let _ = SetWindowPos(
                    gh,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
                );
            }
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
            let mut pt = POINT::default();
            let got_pos = GetCursorPos(&mut pt).is_ok();
            let mut start_hover_gap = false;
            let mut kill_hover_gap = false;

            DOCK.with(|d| {
                if let Ok(mut guard) = d.try_borrow_mut() {
                    if let Some(s) = guard.as_mut() {
                        let lx = (pt.x - s.win_x) as f32;
                        let ly = (pt.y - s.win_y) as f32;
                        let stay_in_gap = got_pos
                            && !s.context_menu_open
                            && s.drag.is_none()
                            && !s.auto_hide_window_hidden
                            && s.auto_hide_progress <= 0.05
                            && s.in_hover_envelope(lx, ly);
                        if stay_in_gap {
                            s.mouse_inside = true;
                            s.tracking_leave = false;
                            s.mouse_x = lx;
                            s.mouse_y = ly;
                            s.needs_render = true;
                            s.update_targets();
                            start_hover_gap = true;
                        } else {
                            s.mouse_inside = false;
                            s.tracking_leave = false;
                            s.hovered_idx = None;
                            s.needs_render = true;
                            s.update_targets();
                            kill_hover_gap = true;
                        }
                    }
                }
            });

            if start_hover_gap {
                let _ = SetTimer(hwnd, TIMER_HOVER_GAP, HOVER_GAP_POLL_MS, None);
            } else if kill_hover_gap {
                let _ = KillTimer(hwnd, TIMER_HOVER_GAP);
            }
            frameclock::set_animating(true);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let mx = (lparam.0 as i16) as f32;
            let my = ((lparam.0 >> 16) as i16) as f32;
            let fg = GetForegroundWindow();
            let shift_held = (GetAsyncKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;

            let mut hide_ghost: Option<HWND> = None;
            let mut release_cap = false;
            let mut save_cfg: Option<Config> = None;
            let mut animate = false;

            let action = DOCK.with(|d| {
                let Ok(mut guard) = d.try_borrow_mut() else {
                    return DockAction::None;
                };
                let Some(s) = guard.as_mut() else {
                    return DockAction::None;
                };

                if let Some(drag) = s.drag.take() {
                    s.pressed = None;
                    s.mouse_x = mx;
                    s.mouse_y = my;
                    s.mouse_inside = s.cursor_in_bounds();
                    s.tracking_leave = false;
                    if !s.mouse_inside {
                        s.hovered_idx = None;
                    }
                    release_cap = true;
                    hide_ghost = s.ghost.as_ref().map(|g| g.hwnd);

                    let (mut old_by_id, mut old_by_run) = s.capture_screen_positions();
                    let drop_cx = drag.cur_sx as f32 - drag.grab_offset_x;
                    old_by_id.insert(drag.source_id.clone(), drop_cx);
                    if drag.source_pinned_idx.is_none() {
                        let low = drag.pin_entry.to_ascii_lowercase();
                        old_by_id.insert(format!("pin:{low}"), drop_cx);
                    }
                    if let Some(rk) = &drag.source_running_key {
                        old_by_run.insert(rk.clone(), drop_cx);
                    }

                    let changed = apply_drop_to_pinned(
                        &mut s.cfg.dock.pinned,
                        drag.source_pinned_idx,
                        &drag.pin_entry,
                        drag.insert_slot,
                        drag.will_remove,
                    );
                    if changed {
                        save_cfg = Some(s.cfg.clone());
                    }
                    animate = s.relayout(Some((old_by_id, old_by_run)));
                    return DockAction::None;
                }

                let Some(press) = s.pressed.take() else {
                    return DockAction::None;
                };
                s.mouse_x = mx;
                s.mouse_y = my;
                s.mouse_inside = s.cursor_in_bounds();
                s.tracking_leave = false;
                if !s.mouse_inside {
                    s.hovered_idx = None;
                    s.update_targets();
                    s.render();
                    animate = s.has_pending_animation();
                }
                release_cap = true;

                let Some(idx) = s.hit_test(mx, my) else {
                    return DockAction::None;
                };
                let item = &s.items[idx];
                if item.id != press.item_id {
                    return DockAction::None;
                }
                if let Some(app) = &item.running {
                    let states: Vec<(usize, bool, bool)> = app
                        .windows
                        .iter()
                        .map(|&w| (w.0 as usize, w == fg, IsIconic(w).as_bool()))
                        .collect();
                    match decide_running_click_with_shift(shift_held, &states) {
                        RunningClickDecision::NewWindow => item_launch_target(item)
                            .map(|target| DockAction::Launch {
                                target,
                                new_window: true,
                            })
                            .unwrap_or(DockAction::None),
                        RunningClickDecision::MinimizeAll => {
                            let to_minimize: Vec<HWND> = app
                                .windows
                                .iter()
                                .zip(states.iter())
                                .filter_map(|(&w, &(_, _, min))| (!min).then_some(w))
                                .collect();
                            DockAction::MinimizeAll(to_minimize)
                        }
                        RunningClickDecision::ActivateIndex(i) => {
                            DockAction::Activate(app.windows[i])
                        }
                        RunningClickDecision::None => DockAction::None,
                    }
                } else if let Some(path) = &item.pinned_path {
                    DockAction::Launch {
                        target: path.clone(),
                        new_window: false,
                    }
                } else {
                    DockAction::None
                }
            });

            if let Some(gh) = hide_ghost {
                let _ = ShowWindow(gh, SW_HIDE);
                DOCK.with(|d| {
                    if let Ok(mut guard) = d.try_borrow_mut() {
                        if let Some(s) = guard.as_mut() {
                            if let Some(g) = s.ghost.as_mut() {
                                g.release_surface();
                            }
                        }
                    }
                });
            }
            if release_cap {
                let _ = ReleaseCapture();
            }
            if animate {
                frameclock::set_animating(true);
            }
            if let Some(cfg) = save_cfg {
                commit_config_change(cfg, true);
            }

            match action {
                DockAction::Launch { target, new_window } => launch_dock_target(&target, new_window),
                DockAction::Activate(target) => activate::activate(target),
                DockAction::MinimizeAll(wins) => {
                    for w in wins {
                        let _ = ShowWindowAsync(w, SW_MINIMIZE);
                    }
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_RBUTTONDOWN => {
            let outcome = DOCK.with(|d| {
                let Ok(mut guard) = d.try_borrow_mut() else {
                    return CancelOutcome::default();
                };
                let Some(s) = guard.as_mut() else {
                    return CancelOutcome::default();
                };
                if s.drag.is_some() || s.pressed.is_some() {
                    s.suppress_next_rbuttonup = true;
                    return s.cancel_drag_state();
                }
                CancelOutcome::default()
            });
            finish_cancel_interaction(outcome, true, true);
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            let mx = (lparam.0 as i16) as f32;
            let my = ((lparam.0 >> 16) as i16) as f32;

            let action = DOCK.with(|d| {
                let Ok(mut guard) = d.try_borrow_mut() else {
                    return DockAction::None;
                };
                let Some(s) = guard.as_mut() else {
                    return DockAction::None;
                };
                if s.suppress_next_rbuttonup {
                    s.suppress_next_rbuttonup = false;
                    return DockAction::None;
                }
                let Some(idx) = s.hit_test(mx, my) else {
                    return DockAction::None;
                };
                DockAction::ShowContextMenu {
                    hwnd: s.win.hwnd,
                    screen_x: s.win_x + mx.round() as i32,
                    screen_y: s.win_y + my.round() as i32,
                    item: Box::new(s.items[idx].clone()),
                }
            });

            if let DockAction::ShowContextMenu {
                hwnd,
                screen_x,
                screen_y,
                item,
            } = action
            {
                show_context_menu(hwnd, screen_x, screen_y, *item);
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            let outcome = DOCK.with(|d| {
                let Ok(mut guard) = d.try_borrow_mut() else {
                    return CancelOutcome::default();
                };
                let Some(s) = guard.as_mut() else {
                    return CancelOutcome::default();
                };
                s.cancel_drag_state()
            });
            finish_cancel_interaction(outcome, false, true);
            LRESULT(0)
        }
        WM_MBUTTONDOWN => {
            let mx = (lparam.0 as i16) as f32;
            let my = ((lparam.0 >> 16) as i16) as f32;
            DOCK.with(|d| {
                if let Ok(mut guard) = d.try_borrow_mut() {
                    if let Some(s) = guard.as_mut() {
                        s.mb_pressed_item_id =
                            s.hit_test(mx, my).map(|idx| s.items[idx].id.clone());
                    }
                }
            });
            LRESULT(0)
        }
        WM_MBUTTONUP => {
            let mx = (lparam.0 as i16) as f32;
            let my = ((lparam.0 >> 16) as i16) as f32;
            let launch = DOCK.with(|d| {
                let Ok(mut guard) = d.try_borrow_mut() else {
                    return None;
                };
                let s = guard.as_mut()?;
                let prev_id = s.mb_pressed_item_id.take()?;
                let idx = s.hit_test(mx, my)?;
                let item = &s.items[idx];
                if item.id != prev_id {
                    return None;
                }
                item_launch_target(item)
            });
            if let Some(target) = launch {
                launch_dock_target(&target, true);
            }
            LRESULT(0)
        }
        WM_DROPFILES => {
            let hdrop = HDROP(wparam.0 as *mut core::ffi::c_void);
            let mut drop_pt = POINT::default();
            let _ = DragQueryPoint(hdrop, &mut drop_pt);
            let count = DragQueryFileW(hdrop, u32::MAX, None);
            let mut paths = Vec::with_capacity(count as usize);
            for i in 0..count {
                let len = DragQueryFileW(hdrop, i, None);
                if len == 0 {
                    continue;
                }
                let mut buf = vec![0u16; len as usize + 1];
                let copied = DragQueryFileW(hdrop, i, Some(&mut buf));
                if copied > 0 {
                    paths.push(String::from_utf16_lossy(&buf[..copied as usize]));
                }
            }
            DragFinish(hdrop);

            let mx = drop_pt.x as f32;
            let my = drop_pt.y as f32;
            let mut save_cfg: Option<Config> = None;
            let mut open_cmd: Option<(String, Vec<String>, Option<ProfilePinSpec>)> = None;
            let mut animate = false;

            DOCK.with(|d| {
                if let Ok(mut guard) = d.try_borrow_mut() {
                    if let Some(s) = guard.as_mut() {
                        let hit_idx = s.hit_test(mx, my);
                        match classify_external_drop(&paths, hit_idx.is_some()) {
                            ExternalDropPlan::PinApps(apps) => {
                                let layout = s.compute_slot_layout();
                                let (icon, gap, _, _, _, _, _) = s.base_metrics();
                                let pinned_count =
                                    s.items.iter().filter(|it| it.pinned_index.is_some()).count();
                                let slot = if pinned_count == 0
                                    || mx <= layout.pinned_divider_boundary_x + icon * 0.25
                                {
                                    compute_drag_slot(
                                        mx,
                                        layout.pinned_origin_x,
                                        icon,
                                        gap,
                                        pinned_count,
                                    )
                                } else {
                                    s.cfg.dock.pinned.len()
                                };
                                let prev = s.capture_screen_positions();
                                if insert_dropped_pins(&mut s.cfg.dock.pinned, &apps, slot) {
                                    save_cfg = Some(s.cfg.clone());
                                    animate = s.relayout(Some(prev));
                                }
                            }
                            ExternalDropPlan::OpenFiles(files) => {
                                if let Some(idx) = hit_idx {
                                    let prof_spec = s.items[idx]
                                        .profile
                                        .as_ref()
                                        .filter(|p| p.show_profile_identity)
                                        .map(|p| p.spec.clone());
                                    if let Some(spec) = prof_spec {
                                        open_cmd = Some((spec.exe.clone(), files, Some(spec)));
                                    } else if let Some(target) = item_file_open_target(&s.items[idx])
                                    {
                                        open_cmd = Some((target, files, None));
                                    }
                                }
                            }
                            ExternalDropPlan::Ignore => {}
                        }
                    }
                }
            });

            if animate {
                frameclock::set_animating(true);
            }
            if let Some(cfg) = save_cfg {
                commit_config_change(cfg, true);
            }
            if let Some((target, files, prof_spec)) = open_cmd {
                if let Some(spec) = prof_spec {
                    browser_profiles::launch_profile_with_files(&spec, &files);
                } else {
                    crate::launcher::open_with_files(&target, &files);
                }
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_AUTOHIDE_POLL {
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                let now_ms = GetTickCount64();
                let mut show_hwnd: Option<HWND> = None;
                let mut animate = false;

                DOCK.with(|d| {
                    if let Ok(mut guard) = d.try_borrow_mut() {
                        if let Some(s) = guard.as_mut() {
                            if !s.cfg.dock.auto_hide {
                                return;
                            }
                            let trigger_px = (3.0 * s.scale).round().max(2.0) as i32;
                            let at_bottom_edge = pt.x >= s.mon_left
                                && pt.x < s.mon_left + s.mon_w
                                && pt.y >= s.mon_top + s.mon_h - trigger_px
                                && pt.y <= s.mon_top + s.mon_h + 2;
                            let pad = (20.0 * s.scale).round() as i32;
                            let (icon, _, _, pad_top, pad_bottom, _, margin) = s.base_metrics();
                            let bar_h = (icon + pad_top + pad_bottom + margin).round() as i32;
                            let in_keep_zone = s.mouse_inside
                                || (pt.x >= s.win_x - pad
                                    && pt.x <= s.win_x + s.win_w + pad
                                    && pt.y >= s.mon_top + s.mon_h - bar_h - pad
                                    && pt.y <= s.mon_top + s.mon_h + 2);
                            let interacting =
                                s.drag.is_some() || s.pressed.is_some() || s.context_menu_open;
                            let (next_target, next_leave) = evaluate_autohide(
                                s.cfg.dock.auto_hide,
                                s.fullscreen_lowered,
                                at_bottom_edge,
                                in_keep_zone,
                                interacting,
                                s.auto_hide_target,
                                now_ms,
                                s.auto_hide_leave_since_ms,
                            );
                            s.auto_hide_leave_since_ms = next_leave;
                            if (next_target - s.auto_hide_target).abs() > 0.001 {
                                s.auto_hide_target = next_target;
                                if next_target < 0.5 && s.auto_hide_window_hidden {
                                    s.auto_hide_window_hidden = false;
                                    show_hwnd = Some(s.win.hwnd);
                                    s.needs_render = true;
                                }
                                animate = true;
                            } else if (s.auto_hide_progress - s.auto_hide_target).abs() > 0.002 {
                                animate = true;
                            }
                        }
                    }
                });

                if let Some(h) = show_hwnd {
                    let _ = ShowWindow(h, SW_SHOWNA);
                }
                if animate {
                    frameclock::set_animating(true);
                }
            } else if wparam.0 == TIMER_HOVER_GAP {
                let mut pt = POINT::default();
                let got_pos = GetCursorPos(&mut pt).is_ok();
                let mut kill_hover_gap = false;
                let mut animate = false;

                DOCK.with(|d| {
                    if let Ok(mut guard) = d.try_borrow_mut() {
                        if let Some(s) = guard.as_mut() {
                            if !s.mouse_inside || s.tracking_leave || s.drag.is_some() {
                                kill_hover_gap = true;
                                return;
                            }
                            let lx = (pt.x - s.win_x) as f32;
                            let ly = (pt.y - s.win_y) as f32;
                            if got_pos && s.in_hover_envelope(lx, ly) {
                                if (lx - s.mouse_x).abs() > 0.5 || (ly - s.mouse_y).abs() > 0.5 {
                                    s.mouse_x = lx;
                                    s.mouse_y = ly;
                                    s.needs_render = true;
                                    s.update_targets();
                                    animate = true;
                                }
                            } else {
                                s.mouse_inside = false;
                                s.hovered_idx = None;
                                s.needs_render = true;
                                s.update_targets();
                                kill_hover_gap = true;
                                animate = true;
                            }
                        }
                    }
                });

                if kill_hover_gap {
                    let _ = KillTimer(hwnd, TIMER_HOVER_GAP);
                }
                if animate {
                    frameclock::set_animating(true);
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
                set_fullscreen_lowered(is_fs);
                tracker::schedule_fullscreen_sync(150);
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
    const CMD_MOVE_LEFT: usize = 2005;
    const CMD_MOVE_RIGHT: usize = 2006;
    const CMD_NEW_WINDOW: usize = 2007;
    const BASE_PROFILE: usize = 3000;

    let pinned_len = DOCK.with(|d| {
        d.borrow()
            .as_ref()
            .map(|s| s.cfg.dock.pinned.len())
            .unwrap_or(0)
    });

    let browser_exe_hint = item
        .profile
        .as_ref()
        .map(|p| p.spec.exe.clone())
        .or_else(|| {
            item.running
                .as_ref()
                .map(|a| a.exe.clone())
                .filter(|e| !e.is_empty())
        })
        .or_else(|| {
            item.pinned_path.as_deref().and_then(|p| {
                if let Some(spec) = ProfilePinSpec::parse(p) {
                    return Some(spec.exe);
                }
                if p.to_ascii_lowercase().ends_with(".lnk") {
                    return resolve_shell_link(p);
                }
                Some(p.to_string())
            })
        })
        .unwrap_or_default();
    let detected_profiles = if !browser_exe_hint.is_empty() {
        browser_profiles::list_profiles_for_exe(&browser_exe_hint)
    } else {
        Vec::new()
    };

    let mut win_hwnds: Vec<HWND> = Vec::new();
    let launch_target = item_launch_target(&item);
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
        if launch_target.is_some() {
            let _ = AppendMenuW(hmenu, MF_STRING, CMD_NEW_WINDOW, w!("New Window"));
        }
        let pin_label = if item.pinned_index.is_some() {
            w!("Remove from Dock")
        } else {
            w!("Keep in Dock")
        };
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_TOGGLE_PIN, pin_label);
    } else {
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_OPEN, w!("Open"));
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_TOGGLE_PIN, w!("Remove from Dock"));
    }

    if detected_profiles.len() > 1 {
        if let Ok(sub_profiles) = CreatePopupMenu() {
            for (i, dp) in detected_profiles.iter().enumerate() {
                let is_current = item
                    .profile
                    .as_ref()
                    .is_some_and(|p| p.spec.matches(&dp.spec));
                let flags = if is_current {
                    MF_STRING | MF_CHECKED
                } else {
                    MF_STRING
                };
                let wide: Vec<u16> = OsStr::new(&dp.profile_name)
                    .encode_wide()
                    .chain(Some(0))
                    .collect();
                let _ = AppendMenuW(sub_profiles, flags, BASE_PROFILE + i, PCWSTR(wide.as_ptr()));
            }
            if AppendMenuW(hmenu, MF_POPUP, sub_profiles.0 as usize, w!("Profiles")).is_err() {
                let _ = DestroyMenu(sub_profiles);
            }
        }
    }

    if let Some(idx) = item.pinned_index {
        if idx > 0 {
            let _ = AppendMenuW(hmenu, MF_STRING, CMD_MOVE_LEFT, w!("Move Left"));
        }
        if idx + 1 < pinned_len {
            let _ = AppendMenuW(hmenu, MF_STRING, CMD_MOVE_RIGHT, w!("Move Right"));
        }
    }

    let explorer_target = item
        .running
        .as_ref()
        .map(|a| a.exe.clone())
        .filter(|e| !e.is_empty())
        .or_else(|| {
            item.pinned_path.as_deref().and_then(|p| {
                if let Some(spec) = ProfilePinSpec::parse(p) {
                    return Path::new(&spec.exe).exists().then_some(spec.exe);
                }
                Path::new(p).exists().then(|| p.to_string())
            })
        });
    if explorer_target.is_some() {
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_SHOW_EXPLORER, w!("Show in Explorer"));
    }
    if item.running.is_some() {
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_QUIT, w!("Quit"));
    }

    DOCK.with(|d| {
        if let Ok(mut g) = d.try_borrow_mut() {
            if let Some(s) = g.as_mut() {
                s.context_menu_open = true;
            }
        }
    });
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
    DOCK.with(|d| {
        if let Ok(mut g) = d.try_borrow_mut() {
            if let Some(s) = g.as_mut() {
                s.context_menu_open = false;
            }
        }
    });

    let id = cmd.0 as usize;
    if id == 0 {
        return;
    }

    if id >= BASE_WIN && id < BASE_WIN + win_hwnds.len() {
        activate::activate(win_hwnds[id - BASE_WIN]);
        return;
    }

    if id >= BASE_PROFILE && id < BASE_PROFILE + detected_profiles.len() {
        let chosen = &detected_profiles[id - BASE_PROFILE];
        let existing_hwnd = DOCK.with(|d| {
            let guard = d.borrow();
            let s = guard.as_ref()?;
            for it in &s.items {
                if it
                    .profile
                    .as_ref()
                    .is_some_and(|p| p.spec.matches(&chosen.spec))
                {
                    if let Some(app) = &it.running {
                        if let Some(&w) = app
                            .windows
                            .iter()
                            .find(|&&w| !IsIconic(w).as_bool())
                            .or_else(|| app.windows.first())
                        {
                            return Some(w);
                        }
                    }
                }
            }
            None
        });
        if let Some(target_hwnd) = existing_hwnd {
            activate::activate(target_hwnd);
        } else {
            browser_profiles::launch_profile(&chosen.spec, false);
        }
        return;
    }

    match id {
        CMD_OPEN => {
            if let Some(p) = &item.pinned_path {
                launch_dock_target(p, false);
            }
        }
        CMD_NEW_WINDOW => {
            if let Some(target) = launch_target {
                launch_dock_target(&target, true);
            }
        }
        CMD_SHOW_EXPLORER => {
            if let Some(exe) = explorer_target {
                crate::launcher::reveal_in_explorer(&exe);
            }
        }
        CMD_QUIT => {
            if let Some(app) = &item.running {
                for &w in &app.windows {
                    let _ = PostMessageW(
                        w,
                        windows::Win32::UI::WindowsAndMessaging::WM_CLOSE,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
        }
        CMD_TOGGLE_PIN => {
            let (save_cfg, animate) = DOCK.with(|d| {
                let Ok(mut guard) = d.try_borrow_mut() else {
                    return (None, false);
                };
                let Some(s) = guard.as_mut() else {
                    return (None, false);
                };
                let prev = s.capture_screen_positions();
                let mut changed = false;
                if item.pinned_index.is_some() {
                    if let Some(pin_idx) = resolve_current_pinned_idx(
                        &s.cfg.dock.pinned,
                        item.pinned_index,
                        item.pinned_path.as_deref(),
                    ) {
                        s.cfg.dock.pinned.remove(pin_idx);
                        changed = true;
                    }
                } else if let Some(entry) = item_pin_entry(&item) {
                    if !s
                        .cfg
                        .dock
                        .pinned
                        .iter()
                        .any(|p| p.eq_ignore_ascii_case(&entry))
                    {
                        s.cfg.dock.pinned.push(entry);
                        changed = true;
                    }
                }
                if !changed {
                    return (None, false);
                }
                let new_cfg = s.cfg.clone();
                let animate = s.relayout(Some(prev));
                (Some(new_cfg), animate)
            });

            if animate {
                frameclock::set_animating(true);
            }
            if let Some(cfg) = save_cfg {
                commit_config_change(cfg, true);
            }
        }
        CMD_MOVE_LEFT | CMD_MOVE_RIGHT => {
            let dir: isize = if id == CMD_MOVE_LEFT { -1 } else { 1 };
            let (save_cfg, animate) = DOCK.with(|d| {
                let Ok(mut guard) = d.try_borrow_mut() else {
                    return (None, false);
                };
                let Some(s) = guard.as_mut() else {
                    return (None, false);
                };
                let Some(idx) = resolve_current_pinned_idx(
                    &s.cfg.dock.pinned,
                    item.pinned_index,
                    item.pinned_path.as_deref(),
                ) else {
                    return (None, false);
                };
                let next = idx as isize + dir;
                if next < 0 || next as usize >= s.cfg.dock.pinned.len() {
                    return (None, false);
                }
                let prev = s.capture_screen_positions();
                s.cfg.dock.pinned.swap(idx, next as usize);
                let new_cfg = s.cfg.clone();
                let animate = s.relayout(Some(prev));
                (Some(new_cfg), animate)
            });

            if animate {
                frameclock::set_animating(true);
            }
            if let Some(cfg) = save_cfg {
                commit_config_change(cfg, false);
            }
        }
        _ => {}
    }
}

fn friendly_pinned_name(path: &str) -> String {
    if let Some(lbl) = browser_profiles::pinned_profile_label(path) {
        return lbl;
    }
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
    if let Some(aumid) = path
        .strip_prefix("shell:AppsFolder\\")
        .or_else(|| path.strip_prefix("shell:appsfolder\\"))
    {
        return tracker::resolve_display_name(
            &format!("aumid:{}", aumid.to_ascii_lowercase()),
            Some(aumid),
            "",
        );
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drag_slot_boundaries_and_empty() {
        assert_eq!(compute_drag_slot(100.0, 50.0, 48.0, 12.0, 0), 0);

        // slot0_cx = 100 + 24 = 124; step = 60
        assert_eq!(compute_drag_slot(50.0, 100.0, 48.0, 12.0, 3), 0);
        assert_eq!(compute_drag_slot(124.0, 100.0, 48.0, 12.0, 3), 0);
        assert_eq!(compute_drag_slot(153.0, 100.0, 48.0, 12.0, 3), 0);
        assert_eq!(compute_drag_slot(155.0, 100.0, 48.0, 12.0, 3), 1);
        assert_eq!(compute_drag_slot(244.0, 100.0, 48.0, 12.0, 3), 2);
        assert_eq!(compute_drag_slot(400.0, 100.0, 48.0, 12.0, 3), 3);
    }

    #[test]
    fn will_remove_hysteresis() {
        let pill_top = 1000;
        // Enter remove only above pill_top - 88
        assert!(!update_will_remove(false, 912, pill_top, 1.0));
        assert!(update_will_remove(false, 911, pill_top, 1.0));

        // Stay inside hysteresis band (-88..-64)
        assert!(update_will_remove(true, 920, pill_top, 1.0));
        assert!(update_will_remove(true, 936, pill_top, 1.0));
        assert!(!update_will_remove(false, 920, pill_top, 1.0));

        // Exit remove below pill_top - 64
        assert!(!update_will_remove(true, 937, pill_top, 1.0));
    }

    #[test]
    fn apply_drop_reorders_pins_and_removes() {
        let mut pinned = vec!["a".into(), "b".into(), "c".into(), "d".into()];

        // No-op drop in same slot
        assert!(!apply_drop_to_pinned(&mut pinned, Some(1), "b", Some(1), false));
        assert_eq!(pinned, vec!["a", "b", "c", "d"]);

        // Move forward 0 -> 2
        assert!(apply_drop_to_pinned(&mut pinned, Some(0), "a", Some(2), false));
        assert_eq!(pinned, vec!["b", "c", "a", "d"]);

        // Move backward 3 -> 1
        assert!(apply_drop_to_pinned(&mut pinned, Some(3), "d", Some(1), false));
        assert_eq!(pinned, vec!["b", "d", "c", "a"]);

        // Remove via drag-up
        assert!(apply_drop_to_pinned(&mut pinned, Some(1), "d", None, true));
        assert_eq!(pinned, vec!["b", "c", "a"]);

        // Drag running app outside pinned zone -> no-op
        assert!(!apply_drop_to_pinned(&mut pinned, None, "x", None, false));
        assert_eq!(pinned, vec!["b", "c", "a"]);

        // Drag running app to slot 0, middle, end
        assert!(apply_drop_to_pinned(&mut pinned, None, "x", Some(0), false));
        assert_eq!(pinned, vec!["x", "b", "c", "a"]);
        assert!(apply_drop_to_pinned(&mut pinned, None, "y", Some(2), false));
        assert_eq!(pinned, vec!["x", "b", "y", "c", "a"]);
        assert!(apply_drop_to_pinned(&mut pinned, None, "z", Some(99), false));
        assert_eq!(pinned, vec!["x", "b", "y", "c", "a", "z"]);

        // Dragging already-pinned entry from running path moves rather than duplicates
        assert!(apply_drop_to_pinned(&mut pinned, None, "X", Some(3), false));
        assert_eq!(pinned, vec!["b", "y", "c", "x", "a", "z"]);
    }

    #[test]
    fn resolve_pinned_idx_handles_shifted_indices() {
        let pinned = vec!["a".to_string(), "b".to_string(), "c".to_string()];
        assert_eq!(resolve_current_pinned_idx(&pinned, Some(1), Some("B")), Some(1));
        assert_eq!(resolve_current_pinned_idx(&pinned, Some(0), Some("c")), Some(2));
        assert_eq!(resolve_current_pinned_idx(&pinned, Some(0), Some("missing")), None);
    }

    #[test]
    fn item_motion_decays_and_signals_final_settle_paint() {
        let mut cur_scale = 1.0;
        let mut offset_x = 41.0;
        assert!(item_needs_animation(cur_scale, 1.0, offset_x));

        let mut prev_offset = offset_x;
        let mut saw_final_snap = false;
        let dt = 1.0 / 60.0;
        for _ in 0..64 {
            let (moving, snapped) = step_item_motion(&mut cur_scale, 1.0, &mut offset_x, dt);
            assert!(offset_x >= 0.0 && offset_x <= prev_offset);
            prev_offset = offset_x;
            if !moving {
                assert!(snapped);
                assert_eq!(offset_x, 0.0);
                saw_final_snap = true;
                break;
            }
        }
        assert!(saw_final_snap);
        assert!(!item_needs_animation(cur_scale, 1.0, offset_x));
        assert_eq!(step_item_motion(&mut cur_scale, 1.0, &mut offset_x, dt), (false, false));

        let mut scale = 1.0;
        let mut zero_off = 0.0;
        let target = 1.5;
        assert!(item_needs_animation(scale, target, zero_off));

        let mut prev_scale = scale;
        let mut scale_snapped = false;
        for _ in 0..64 {
            let (moving, snapped) = step_item_motion(&mut scale, target, &mut zero_off, dt);
            assert!(scale >= prev_scale && scale <= target);
            prev_scale = scale;
            if !moving {
                assert!(snapped);
                assert_eq!(scale, target);
                scale_snapped = true;
                break;
            }
        }
        assert!(scale_snapped);
        assert!(!item_needs_animation(scale, target, zero_off));
        assert_eq!(step_item_motion(&mut scale, target, &mut zero_off, dt), (false, false));
    }

    #[test]
    fn exp_ease_rate_is_framerate_consistent() {
        let r60 = exp_ease_rate(0.25, 1.0 / 60.0);
        assert!((r60 - 0.25).abs() < 1e-5);

        let r120 = exp_ease_rate(0.25, 1.0 / 120.0);
        let mut a = 0.0f32;
        ease_toward(&mut a, 1.0, r60, 0.0);

        let mut b = 0.0f32;
        ease_toward(&mut b, 1.0, r120, 0.0);
        ease_toward(&mut b, 1.0, r120, 0.0);
        assert!((a - b).abs() < 1e-5);
    }

    #[test]
    fn running_app_click_restores_minimized_foreground_window() {
        // Single active non-minimized foreground window -> minimize
        assert_eq!(
            decide_running_app_click(&[(100, true, false)]),
            RunningClickDecision::MinimizeAll
        );

        // Single minimized window still reported as foreground -> restore (bug case)
        assert_eq!(
            decide_running_app_click(&[(100, true, true)]),
            RunningClickDecision::ActivateIndex(0)
        );

        // Single minimized non-foreground window -> restore
        assert_eq!(
            decide_running_app_click(&[(100, false, true)]),
            RunningClickDecision::ActivateIndex(0)
        );

        // Multi-window app with all windows minimized and one still foreground -> restore first
        assert_eq!(
            decide_running_app_click(&[(100, true, true), (200, false, true)]),
            RunningClickDecision::ActivateIndex(0)
        );

        // Multi-window app not foreground where first is minimized and second is visible -> activate visible
        assert_eq!(
            decide_running_app_click(&[(100, false, true), (200, false, false)]),
            RunningClickDecision::ActivateIndex(1)
        );

        // Empty windows list -> None
        assert_eq!(decide_running_app_click(&[]), RunningClickDecision::None);
    }

    #[test]
    fn running_app_click_cycles_multiple_windows_in_stable_order() {
        // 2 windows with one foreground cycles to the other instead of minimizing all
        assert_eq!(
            decide_running_app_click(&[(100, true, false), (200, false, false)]),
            RunningClickDecision::ActivateIndex(1)
        );
        assert_eq!(
            decide_running_app_click(&[(200, true, false), (100, false, false)]),
            RunningClickDecision::ActivateIndex(1)
        );

        // 3 windows cycle 100 -> 200 -> 300 -> 100 even as Z-order puts active HWND at index 0
        let step1 = decide_running_app_click(&[
            (100, true, false),
            (300, false, false),
            (200, false, false),
        ]);
        assert_eq!(step1, RunningClickDecision::ActivateIndex(2)); // hwnd 200

        let step2 = decide_running_app_click(&[
            (200, true, false),
            (100, false, false),
            (300, false, false),
        ]);
        assert_eq!(step2, RunningClickDecision::ActivateIndex(2)); // hwnd 300

        let step3 = decide_running_app_click(&[
            (300, true, false),
            (200, false, false),
            (100, false, false),
        ]);
        assert_eq!(step3, RunningClickDecision::ActivateIndex(2)); // hwnd 100
    }

    #[test]
    fn running_dot_count_clamps_between_one_and_three() {
        assert_eq!(running_dot_count(0), 1);
        assert_eq!(running_dot_count(1), 1);
        assert_eq!(running_dot_count(2), 2);
        assert_eq!(running_dot_count(3), 3);
        assert_eq!(running_dot_count(5), 3);
    }

    #[test]
    fn running_click_with_shift_opens_new_window() {
        assert_eq!(
            decide_running_click_with_shift(true, &[(100, true, false)]),
            RunningClickDecision::NewWindow
        );
        assert_eq!(
            decide_running_click_with_shift(true, &[(100, false, true)]),
            RunningClickDecision::NewWindow
        );
        assert_eq!(
            decide_running_click_with_shift(true, &[]),
            RunningClickDecision::None
        );
        assert_eq!(
            decide_running_click_with_shift(false, &[(100, true, false)]),
            RunningClickDecision::MinimizeAll
        );
    }

    #[test]
    fn autohide_evaluation_and_slide_offset() {
        // Disabled auto-hide always stays visible
        assert_eq!(
            evaluate_autohide(false, false, false, false, false, 1.0, 1000, None),
            (0.0, None)
        );
        // Bottom edge reveals immediately
        assert_eq!(
            evaluate_autohide(true, false, true, false, false, 1.0, 1000, None),
            (0.0, None)
        );
        // Leaving starts grace timer before hiding
        assert_eq!(
            evaluate_autohide(true, false, false, false, false, 0.0, 1000, None),
            (0.0, Some(1000))
        );
        assert_eq!(
            evaluate_autohide(true, false, false, false, false, 0.0, 1200, Some(1000)),
            (0.0, Some(1000))
        );
        assert_eq!(
            evaluate_autohide(
                true,
                false,
                false,
                false,
                false,
                0.0,
                1000 + AUTOHIDE_HIDE_DELAY_MS,
                Some(1000)
            ),
            (1.0, None)
        );
        // Interacting (menu/drag) keeps dock visible
        assert_eq!(
            evaluate_autohide(true, false, false, false, true, 0.0, 5000, Some(1000)),
            (0.0, None)
        );
        // Fullscreen while hidden stays hidden until bottom edge is hit
        assert_eq!(
            evaluate_autohide(true, true, false, true, false, 1.0, 5000, None),
            (1.0, None)
        );

        assert_eq!(compute_autohide_slide_y(-0.2, 80.0), 0.0);
        assert_eq!(compute_autohide_slide_y(0.5, 80.0), 40.0);
        assert_eq!(compute_autohide_slide_y(1.5, 80.0), 80.0);
    }

    #[test]
    fn external_drop_classification_and_pin_insertion() {
        assert!(is_pinnable_drop_path(r"C:\Apps\Tool.EXE"));
        assert!(is_pinnable_drop_path(r"C:\Users\me\App.lnk"));
        assert!(!is_pinnable_drop_path(r"C:\Users\me\notes.txt"));

        assert_eq!(classify_external_drop(&[], true), ExternalDropPlan::Ignore);
        assert_eq!(
            classify_external_drop(&[r"C:\a.exe".into(), r"C:\b.lnk".into()], false),
            ExternalDropPlan::PinApps(vec![r"C:\a.exe".into(), r"C:\b.lnk".into()])
        );
        assert_eq!(
            classify_external_drop(&[r"C:\doc.txt".into()], true),
            ExternalDropPlan::OpenFiles(vec![r"C:\doc.txt".into()])
        );
        assert_eq!(
            classify_external_drop(&[r"C:\doc.txt".into()], false),
            ExternalDropPlan::Ignore
        );

        let mut pinned = vec!["a.exe".into(), "c.exe".into()];
        assert!(insert_dropped_pins(
            &mut pinned,
            &["b.exe".into(), "A.EXE".into(), "d.lnk".into()],
            1
        ));
        assert_eq!(pinned, vec!["a.exe", "b.exe", "d.lnk", "c.exe"]);
        assert!(!insert_dropped_pins(&mut pinned, &["b.exe".into()], 0));
    }

    #[test]
    fn merge_running_entries_collapses_same_profile_and_dedupes_hwnds() {
        let exe = r"C:\Program Files\Google\Chrome\Application\chrome.exe";
        let make_app = |key: &str, raw_hwnds: &[isize]| AppGroup {
            key: key.into(),
            aumid: Some(key.into()),
            exe: exe.into(),
            name: "Google Chrome".into(),
            windows: raw_hwnds
                .iter()
                .map(|&h| HWND(h as *mut core::ffi::c_void))
                .collect(),
            relaunch_command: None,
            relaunch_display_name: None,
            relaunch_icon: None,
        };
        let make_prof = |profile_id: &str| DockProfileResolution {
            spec: ProfilePinSpec {
                engine: browser_profiles::BrowserEngine::Chromium,
                exe: exe.into(),
                profile_id: profile_id.into(),
                user_data_dir: None,
                kind: browser_profiles::ProfileKind::Regular,
            },
            browser_name: "Google Chrome".into(),
            profile_name: profile_id.into(),
            show_profile_identity: true,
            badge: browser_profiles::ProfileBadgeSpec {
                kind: browser_profiles::ProfileKind::Regular,
                display_name: profile_id.into(),
                avatar_path: None,
                avatar_mtime: 0,
                color_rgba: [10, 132, 255, 255],
            },
            tooltip_label: format!("Google Chrome — {profile_id}"),
        };

        let merged = merge_running_entries(vec![
            (make_app("aumid:chrome.default", &[1, 2]), Some(make_prof("Default"))),
            (make_app("exe:chrome.exe", &[2, 3]), Some(make_prof("Default"))),
            (make_app("aumid:chrome.profile1", &[4]), Some(make_prof("Profile 1"))),
            (make_app("aumid:chrome.picker", &[5]), None),
        ]);
        assert_eq!(merged.len(), 3);
        let default_raw: Vec<isize> = merged[0].0.windows.iter().map(|h| h.0 as isize).collect();
        assert_eq!(default_raw, vec![1, 2, 3]);
        assert_eq!(merged[1].0.windows.len(), 1);
        assert_eq!(merged[2].0.windows.len(), 1);
    }
}
