use crate::activate;
use crate::config::Config;
use crate::gfx::layered::{dip, primary_monitor_info, LayeredWindow};
use crate::gfx::shapes::{
    add_circular_arc, circle, draw_ssaa_4x, fill_path, rounded_rect, stroke_path,
    stroke_path_round,
};
use crate::gfx::text::{draw_text, fit_ellipsis, measure, FontKind};
use crate::menubar;
use crate::plugins::{self, PluginItem, PluginSnapshot};
use crate::sysctrl::{
    self, BtDeviceKind, MediaAction, PowerMode, SystemSnapshot, WifiAuthKind, WifiCipherKind,
    WifiSecurity,
};
use crate::theme::{self, Palette};
use std::cell::RefCell;
use std::collections::HashMap;
use tiny_skia::{Color, PathBuilder, Pixmap};
use windows::core::w;
use windows::Win32::Foundation::{HGLOBAL, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard};
use windows::Win32::System::Memory::{GlobalLock, GlobalUnlock};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
    VK_CONTROL, VK_DELETE, VK_END, VK_ESCAPE, VK_HOME, VK_LEFT, VK_RETURN, VK_RIGHT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, IsWindowVisible, KillTimer, SetTimer, ShowWindow, SW_HIDE, WA_INACTIVE,
    WM_ACTIVATE, WM_CAPTURECHANGED, WM_CHAR, WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_TIMER,
};

const WM_MOUSELEAVE: u32 = 0x02A3;

const TIMER_FLYOUT_TICK: usize = 40;
const TIMER_FLYOUT_CARET: usize = 41;
const CF_UNICODETEXT: u32 = 13;
const WIFI_PASSWORD_MAX_CHARS: usize = 63;

const CC_WIDTH_DIP: f32 = 324.0;
const CC_PAD_DIP: f32 = 12.0;
const CC_GAP_DIP: f32 = 10.0;
const CC_TILE_H_DIP: f32 = 52.0;
const CC_SLIDER_CARD_H_DIP: f32 = 62.0;
const CC_FOOTER_H_DIP: f32 = 38.0;
const CC_HEIGHT_DIP: f32 =
    CC_PAD_DIP + CC_TILE_H_DIP * 2.0 + CC_GAP_DIP * 4.0 + CC_SLIDER_CARD_H_DIP * 2.0 + CC_FOOTER_H_DIP;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlyoutKind {
    ControlCenter,
    Wifi,
    Bluetooth,
    Volume,
    Battery,
    Calendar,
    Plugin(usize),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DragTarget {
    Brightness,
    Volume,
}

#[derive(Clone)]
enum HitAction {
    BackToControlCenter,
    OpenSubFlyout(FlyoutKind),
    ToggleWifiRadio,
    ToggleBtRadio,
    ToggleDarkMode,
    CyclePowerMode,
    SetPowerMode(PowerMode),
    ToggleMute,
    BrightnessSlider,
    VolumeSlider,
    Media(MediaAction),
    RefreshWifi,
    RefreshBt,
    ConnectWifi(String),
    PromptWifiPassword {
        ssid: String,
        auth: WifiAuthKind,
        cipher: WifiCipherKind,
    },
    ToggleWifiPasswordMask,
    CancelWifiPassword,
    SubmitWifiPassword,
    WifiPasswordField,
    DisconnectWifi,
    SetAudioDevice(String),
    ToggleBtDevice {
        address: u64,
        name: String,
        connected: bool,
    },
    PrevMonth,
    NextMonth,
    ResetMonth,
    SelectPluginTab {
        plugin_id: String,
        tab_idx: usize,
    },
    PluginAction {
        plugin_id: String,
        open_url: Option<String>,
        action_id: Option<String>,
    },
    OpenUri(&'static str),
}

struct HitItem {
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    hover_radius: f32,
    hover_highlight: bool,
    action: HitAction,
}

struct TextInputState {
    text: String,
    cursor: usize, // char index in 0..=text.chars().count()
}

impl TextInputState {
    fn new() -> Self {
        Self {
            text: String::new(),
            cursor: 0,
        }
    }

    fn char_count(&self) -> usize {
        self.text.chars().count()
    }

    fn byte_index(&self, char_idx: usize) -> usize {
        self.text
            .char_indices()
            .nth(char_idx)
            .map(|(i, _)| i)
            .unwrap_or(self.text.len())
    }

    fn insert_char(&mut self, ch: char) {
        if ch.is_control() || self.char_count() >= WIFI_PASSWORD_MAX_CHARS {
            return;
        }
        let idx = self.byte_index(self.cursor);
        self.text.insert(idx, ch);
        self.cursor += 1;
    }

    fn insert_str(&mut self, s: &str) {
        for ch in s.chars() {
            if !ch.is_control() {
                if self.char_count() >= WIFI_PASSWORD_MAX_CHARS {
                    break;
                }
                self.insert_char(ch);
            }
        }
    }

    fn backspace(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let start = self.byte_index(self.cursor - 1);
        let end = self.byte_index(self.cursor);
        self.text.drain(start..end);
        self.cursor -= 1;
    }

    fn delete(&mut self) {
        if self.cursor >= self.char_count() {
            return;
        }
        let start = self.byte_index(self.cursor);
        let end = self.byte_index(self.cursor + 1);
        self.text.drain(start..end);
    }

    fn delete_prev_word(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let chars: Vec<char> = self.text.chars().collect();
        let mut new_cur = self.cursor;
        while new_cur > 0 && chars[new_cur - 1].is_whitespace() {
            new_cur -= 1;
        }
        while new_cur > 0 && !chars[new_cur - 1].is_whitespace() {
            new_cur -= 1;
        }
        let start = self.byte_index(new_cur);
        let end = self.byte_index(self.cursor);
        self.text.drain(start..end);
        self.cursor = new_cur;
    }

    fn move_left(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
    }

    fn move_right(&mut self) {
        self.cursor = (self.cursor + 1).min(self.char_count());
    }

    fn move_home(&mut self) {
        self.cursor = 0;
    }

    fn move_end(&mut self) {
        self.cursor = self.char_count();
    }

    fn display_text(&self, masked: bool) -> String {
        if masked {
            "•".repeat(self.char_count())
        } else {
            self.text.clone()
        }
    }

    fn prefix_before_cursor(&self, masked: bool) -> String {
        if masked {
            "•".repeat(self.cursor)
        } else {
            self.text.chars().take(self.cursor).collect()
        }
    }
}

struct WifiPasswordPrompt {
    ssid: String,
    auth: WifiAuthKind,
    cipher: WifiCipherKind,
    input: TextInputState,
    show_password: bool,
    caret_on: bool,
    local_error: Option<String>,
}

struct FlyoutState {
    win: LayeredWindow,
    #[allow(dead_code)]
    core_hwnd: HWND,
    cfg: Config,
    palette: Palette,
    scale: f32,
    mon_left: i32,
    mon_top: i32,
    mon_w: i32,
    mon_h: i32,
    visible_kind: Option<FlyoutKind>,
    from_cc: bool,
    anchor_cx: i32,
    bar_bottom_y: i32,
    win_x: i32,
    win_y: i32,
    win_w: i32,
    win_h: i32,
    scroll_offset: usize,
    cal_year: i32,
    cal_month: u32,
    hits: Vec<HitItem>,
    hovered_idx: Option<usize>,
    tracking_leave: bool,
    dragging: Option<DragTarget>,
    brightness_track: Option<(f32, f32)>,
    volume_track: Option<(f32, f32)>,
    wifi_prompt: Option<WifiPasswordPrompt>,
    bt_refresh_ticks: u32,
    plugin_tabs: HashMap<String, usize>,
}

thread_local! {
    static FLYOUT: RefCell<Option<FlyoutState>> = const { RefCell::new(None) };
}

pub fn init(cfg: &Config, core_hwnd: HWND) -> Result<(), String> {
    let win = LayeredWindow::create(
        w!("CanopyFlyout"),
        w!("Canopy Flyout"),
        true,
        Some(flyout_wndproc),
    )?;
    let (mon_left, mon_top, mon_w, mon_h, scale) = primary_monitor_info();
    let st = unsafe { GetLocalTime() };
    FLYOUT.with(|f| {
        *f.borrow_mut() = Some(FlyoutState {
            win,
            core_hwnd,
            cfg: cfg.clone(),
            palette: theme::current_palette(&cfg.theme),
            scale,
            mon_left,
            mon_top,
            mon_w,
            mon_h,
            visible_kind: None,
            from_cc: false,
            anchor_cx: mon_left + mon_w - dip(100.0, scale),
            bar_bottom_y: mon_top + dip(cfg.menu_bar.height.max(20) as f32, scale),
            win_x: 0,
            win_y: 0,
            win_w: 1,
            win_h: 1,
            scroll_offset: 0,
            cal_year: st.wYear as i32,
            cal_month: st.wMonth as u32,
            hits: Vec::new(),
            hovered_idx: None,
            tracking_leave: false,
            dragging: None,
            brightness_track: None,
            volume_track: None,
            wifi_prompt: None,
            bt_refresh_ticks: 0,
            plugin_tabs: HashMap::new(),
        });
    });
    Ok(())
}

pub fn destroy() {
    let hwnd = FLYOUT.with(|f| f.borrow_mut().take().map(|s| s.win.hwnd));
    if let Some(h) = hwnd {
        unsafe {
            let _ = KillTimer(h, TIMER_FLYOUT_TICK);
            let _ = KillTimer(h, TIMER_FLYOUT_CARET);
        }
    }
}

#[allow(dead_code)]
pub fn active_kind() -> Option<FlyoutKind> {
    FLYOUT.with(|f| f.borrow().as_ref().and_then(|s| s.visible_kind))
}

pub fn toggle(kind: FlyoutKind, anchor_cx: i32, bar_bottom_y: i32) {
    let cur = FLYOUT.with(|f| {
        let g = f.borrow();
        g.as_ref().map(|s| (s.win.hwnd, s.visible_kind))
    });
    let Some((hwnd, vis_kind)) = cur else {
        return;
    };
    if vis_kind == Some(kind) && unsafe { IsWindowVisible(hwnd).as_bool() } {
        hide();
        return;
    }
    open_kind(kind, anchor_cx, bar_bottom_y, false, false);
}

pub fn show_demo(kind: FlyoutKind) {
    let (mon_left, mon_top, mon_w, _, scale) = primary_monitor_info();
    let bar_h = FLYOUT.with(|f| {
        f.borrow()
            .as_ref()
            .map(|s| dip(s.cfg.menu_bar.height.max(20) as f32, scale))
            .unwrap_or_else(|| dip(26.0, scale))
    });
    let anchor_cx = mon_left + mon_w - dip(160.0, scale);
    open_kind(kind, anchor_cx, mon_top + bar_h, false, true);
}

fn open_kind(
    kind: FlyoutKind,
    anchor_cx: i32,
    bar_bottom_y: i32,
    from_cc: bool,
    demo_no_activate: bool,
) {
    match kind {
        FlyoutKind::ControlCenter => {
            sysctrl::request_refresh_all();
        }
        FlyoutKind::Volume => {
            sysctrl::request_audio_refresh();
            sysctrl::request_refresh_all();
        }
        FlyoutKind::Battery => {
            sysctrl::request_battery_refresh();
            sysctrl::request_bt_refresh();
        }
        FlyoutKind::Wifi => sysctrl::request_wifi_refresh(true),
        FlyoutKind::Bluetooth => sysctrl::request_bt_refresh(),
        FlyoutKind::Calendar => {}
        FlyoutKind::Plugin(idx) => {
            if idx >= plugins::snapshot().len() {
                return;
            }
        }
    }

    let st_now = unsafe { GetLocalTime() };
    let hwnd_opt = FLYOUT.with(|f| {
        let Ok(mut guard) = f.try_borrow_mut() else {
            return None;
        };
        let s = guard.as_mut()?;
        let (mon_left, mon_top, mon_w, mon_h, scale) = primary_monitor_info();
        s.mon_left = mon_left;
        s.mon_top = mon_top;
        s.mon_w = mon_w;
        s.mon_h = mon_h;
        s.scale = scale;
        s.palette = theme::current_palette(&s.cfg.theme);
        s.visible_kind = Some(kind);
        s.from_cc = from_cc;
        s.anchor_cx = anchor_cx;
        s.bar_bottom_y = bar_bottom_y;
        s.scroll_offset = 0;
        s.hovered_idx = None;
        s.dragging = None;
        s.wifi_prompt = None;
        s.bt_refresh_ticks = 0;
        if kind == FlyoutKind::Calendar {
            s.cal_year = st_now.wYear as i32;
            s.cal_month = st_now.wMonth as u32;
        }
        s.render();
        Some(s.win.hwnd)
    });

    if let Some(hwnd) = hwnd_opt {
        menubar::set_active_flyout(Some(kind));
        activate::show(hwnd, !demo_no_activate);
        unsafe {
            let _ = KillTimer(hwnd, TIMER_FLYOUT_CARET);
            let _ = SetTimer(hwnd, TIMER_FLYOUT_TICK, 1000, None);
        }
    }
}

pub fn hide() {
    let info = FLYOUT.with(|f| {
        let Ok(mut guard) = f.try_borrow_mut() else {
            return None;
        };
        let s = guard.as_mut()?;
        let was_visible = s.visible_kind.is_some();
        s.visible_kind = None;
        s.from_cc = false;
        s.hovered_idx = None;
        s.dragging = None;
        s.wifi_prompt = None;
        s.win.release_surface();
        Some((s.win.hwnd, was_visible))
    });
    if let Some((hwnd, was_visible)) = info {
        unsafe {
            let _ = KillTimer(hwnd, TIMER_FLYOUT_TICK);
            let _ = KillTimer(hwnd, TIMER_FLYOUT_CARET);
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
        if was_visible {
            menubar::set_active_flyout(None);
            crate::trim_working_set();
        }
    }
}

pub fn on_sysctrl_updated() {
    FLYOUT.with(|f| {
        if let Ok(mut guard) = f.try_borrow_mut() {
            if let Some(s) = guard.as_mut() {
                if s.visible_kind.is_some() {
                    s.render();
                }
            }
        }
    });
}

pub fn refresh_plugins() {
    let should_hide = FLYOUT.with(|f| {
        let Ok(mut guard) = f.try_borrow_mut() else {
            return false;
        };
        let Some(s) = guard.as_mut() else {
            return false;
        };
        if let Some(FlyoutKind::Plugin(idx)) = s.visible_kind {
            let snaps = plugins::snapshot();
            if idx >= snaps.len() {
                return true;
            }
            s.render();
        }
        false
    });
    if should_hide {
        hide();
    }
}

pub fn on_theme_changed(cfg: &Config) {
    FLYOUT.with(|f| {
        if let Ok(mut guard) = f.try_borrow_mut() {
            if let Some(s) = guard.as_mut() {
                s.cfg = cfg.clone();
                s.palette = theme::current_palette(&cfg.theme);
                if s.visible_kind.is_some() {
                    s.render();
                }
            }
        }
    });
}

impl FlyoutState {
    fn card_bg(&self) -> Color {
        if self.palette.is_dark {
            Color::from_rgba8(22, 22, 26, 244)
        } else {
            Color::from_rgba8(248, 248, 252, 248)
        }
    }

    fn card_border(&self) -> Color {
        if self.palette.is_dark {
            Color::from_rgba8(255, 255, 255, 36)
        } else {
            Color::from_rgba8(0, 0, 0, 28)
        }
    }

    fn subcard_bg(&self) -> Color {
        if self.palette.is_dark {
            Color::from_rgba8(38, 38, 44, 242)
        } else {
            Color::from_rgba8(255, 255, 255, 235)
        }
    }

    fn subcard_hover(&self) -> Color {
        if self.palette.is_dark {
            Color::from_rgba8(52, 52, 60, 248)
        } else {
            Color::from_rgba8(232, 232, 240, 248)
        }
    }

    fn inactive_badge_bg(&self) -> Color {
        if self.palette.is_dark {
            Color::from_rgba8(58, 58, 66, 255)
        } else {
            Color::from_rgba8(226, 226, 234, 255)
        }
    }

    fn track_bg(&self) -> Color {
        if self.palette.is_dark {
            Color::from_rgba8(56, 56, 64, 255)
        } else {
            Color::from_rgba8(218, 218, 228, 255)
        }
    }

    fn render(&mut self) {
        let Some(kind) = self.visible_kind else {
            return;
        };
        let snap = sysctrl::snapshot();
        let plugin_snap: Option<PluginSnapshot> = match kind {
            FlyoutKind::Plugin(idx) => plugins::snapshot().into_iter().nth(idx),
            _ => None,
        };
        if matches!(kind, FlyoutKind::Plugin(_)) && plugin_snap.is_none() {
            return;
        }
        let s = self.scale;

        let max_h_dip = {
            let avail_h_px = (self.mon_top + self.mon_h - (self.bar_bottom_y + dip(6.0, s)) - dip(10.0, s))
                .max(dip(180.0, s));
            (avail_h_px as f32 / s).clamp(180.0, 640.0)
        };

        let width_dip = match kind {
            FlyoutKind::ControlCenter => CC_WIDTH_DIP,
            FlyoutKind::Wifi | FlyoutKind::Bluetooth | FlyoutKind::Volume | FlyoutKind::Calendar => {
                296.0
            }
            FlyoutKind::Battery => 308.0,
            FlyoutKind::Plugin(_) => plugin_snap
                .as_ref()
                .and_then(|p| p.payload.as_ref())
                .and_then(|pl| pl.popover.as_ref())
                .and_then(|pop| pop.width)
                .unwrap_or(320.0)
                .clamp(220.0, 440.0),
        };
        let height_dip = match kind {
            FlyoutKind::ControlCenter => CC_HEIGHT_DIP,
            FlyoutKind::Wifi => {
                // Drop prompt automatically if Wi-Fi was turned off or already connected to that SSID.
                if let Some(ref prompt) = self.wifi_prompt {
                    if !snap.wifi_on || snap.wifi_ssid.as_deref() == Some(prompt.ssid.as_str()) {
                        self.wifi_prompt = None;
                    }
                }
                let (prompt_visible, prompt_has_err) = if let Some(ref p) = self.wifi_prompt {
                    let net_visible = snap
                        .wifi_networks
                        .iter()
                        .any(|n| !n.connected && n.ssid == p.ssid);
                    let has_err = p.local_error.is_some()
                        || snap
                            .wifi_error
                            .as_ref()
                            .is_some_and(|(s, _)| s == &p.ssid);
                    (net_visible, has_err)
                } else {
                    (false, false)
                };
                compute_wifi_flyout_height_dip(&snap, prompt_visible, prompt_has_err)
            }
            FlyoutKind::Bluetooth => {
                let rows = snap.bt_devices.len().min(7).max(1) as f32;
                if snap.bt_on {
                    108.0 + rows * 36.0
                } else {
                    144.0
                }
            }
            FlyoutKind::Volume => compute_volume_flyout_height_dip(snap.audio_devices.len()),
            FlyoutKind::Battery => compute_battery_layout(&snap).total_height_dip,
            FlyoutKind::Calendar => 324.0,
            FlyoutKind::Plugin(_) => {
                let plugin = plugin_snap.as_ref().unwrap();
                let active_tab = self
                    .plugin_tabs
                    .get(&plugin.id)
                    .copied()
                    .unwrap_or(0);
                compute_plugin_flyout_height_dip(plugin, active_tab, max_h_dip)
            }
        };

        let w = dip(width_dip, s).max(1);
        let h = dip(height_dip, s).max(1);
        let Some(mut pm) = Pixmap::new(w as u32, h as u32) else {
            return;
        };

        self.win_w = w;
        self.win_h = h;
        let pad_edge = dip(8.0, s);
        let max_x = (self.mon_left + self.mon_w - pad_edge - w).max(self.mon_left + pad_edge);
        self.win_x = (self.anchor_cx - w / 2).clamp(self.mon_left + pad_edge, max_x);
        self.win_y = self.bar_bottom_y + dip(6.0, s);

        let wf = w as f32;
        let hf = h as f32;
        let card_r = 16.0 * s;

        if let Some(bg) = rounded_rect(0.5, 0.5, wf - 1.0, hf - 1.0, card_r) {
            fill_path(&mut pm, &bg, self.card_bg());
            stroke_path(&mut pm, &bg, self.card_border(), 1.0);
        }

        self.hits.clear();
        self.brightness_track = None;
        self.volume_track = None;

        match kind {
            FlyoutKind::ControlCenter => self.render_control_center(&mut pm, wf, hf, &snap),
            FlyoutKind::Wifi => self.render_wifi(&mut pm, wf, hf, &snap),
            FlyoutKind::Bluetooth => self.render_bluetooth(&mut pm, wf, hf, &snap),
            FlyoutKind::Volume => self.render_volume(&mut pm, wf, hf, &snap),
            FlyoutKind::Battery => self.render_battery(&mut pm, wf, hf, &snap),
            FlyoutKind::Calendar => self.render_calendar(&mut pm, wf, hf),
            FlyoutKind::Plugin(_) => {
                if let Some(ref plugin) = plugin_snap {
                    self.render_plugin(&mut pm, wf, hf, plugin);
                }
            }
        }

        // Draw subtle hover highlights for interactive targets that opted in
        for (idx, item) in self.hits.iter().enumerate() {
            if self.hovered_idx == Some(idx) && item.hover_highlight {
                if let Some(hr) = rounded_rect(
                    item.x0,
                    item.y0,
                    item.x1 - item.x0,
                    item.y1 - item.y0,
                    item.hover_radius,
                ) {
                    let c = if self.palette.is_dark {
                        Color::from_rgba8(255, 255, 255, 22)
                    } else {
                        Color::from_rgba8(0, 0, 0, 16)
                    };
                    fill_path(&mut pm, &hr, c);
                }
            }
        }

        self.win.present(self.win_x, self.win_y, &pm);
    }

    fn push_hit(
        &mut self,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        hover_radius: f32,
        hover_highlight: bool,
        action: HitAction,
    ) {
        self.hits.push(HitItem {
            x0,
            y0,
            x1,
            y1,
            hover_radius,
            hover_highlight,
            action,
        });
    }

    fn draw_subcard(&self, pm: &mut Pixmap, x: f32, y: f32, w: f32, h: f32) {
        let s = self.scale;
        let border = if self.palette.is_dark {
            Color::from_rgba8(255, 255, 255, 20)
        } else {
            Color::from_rgba8(0, 0, 0, 18)
        };
        if let Some(p) = rounded_rect(x, y, w, h, 12.0 * s) {
            fill_path(pm, &p, self.subcard_bg());
            stroke_path(pm, &p, border, 0.85);
        }
    }

    fn draw_slider(
        &self,
        pm: &mut Pixmap,
        x: f32,
        cy: f32,
        w: f32,
        frac: f32,
        enabled: bool,
    ) {
        let s = self.scale;
        let th = 20.0 * s;
        let ty = cy - th * 0.5;
        let r = th * 0.5;
        let track_border = if self.palette.is_dark {
            Color::from_rgba8(255, 255, 255, 22)
        } else {
            Color::from_rgba8(0, 0, 0, 18)
        };
        if let Some(track) = rounded_rect(x, ty, w, th, r) {
            fill_path(pm, &track, self.track_bg());
            stroke_path(pm, &track, track_border, 0.75);
        }
        let f = frac.clamp(0.0, 1.0);
        if enabled {
            let kx = if f > 0.005 {
                let fill_w = (w * f).max(th).min(w);
                if let Some(fill) = rounded_rect(x, ty, fill_w, th, r) {
                    fill_path(pm, &fill, self.palette.accent);
                }
                (x + fill_w - r).clamp(x + r, x + w - r)
            } else {
                x + r
            };
            if let Some(knob) = circle(kx, cy, r - 2.0 * s) {
                fill_path(pm, &knob, Color::from_rgba8(255, 255, 255, 254));
                stroke_path(pm, &knob, Color::from_rgba8(0, 0, 0, 48), 0.9 * s);
            }
        }
    }

    fn draw_toggle_switch(&self, pm: &mut Pixmap, x: f32, cy: f32, on: bool) {
        let s = self.scale;
        let w = 36.0 * s;
        let h = 20.0 * s;
        let y = cy - h * 0.5;
        let bg = if on {
            self.palette.accent
        } else {
            self.inactive_badge_bg()
        };
        if let Some(pill) = rounded_rect(x, y, w, h, h * 0.5) {
            fill_path(pm, &pill, bg);
        }
        let kx = if on { x + w - h * 0.5 } else { x + h * 0.5 };
        if let Some(knob) = circle(kx, cy, h * 0.38) {
            fill_path(pm, &knob, Color::from_rgba8(255, 255, 255, 255));
            stroke_path(pm, &knob, Color::from_rgba8(0, 0, 0, 26), 0.65 * s);
        }
    }

    fn draw_footer_link(&mut self, pm: &mut Pixmap, wf: f32, hf: f32, label: &str, uri: &'static str) {
        let s = self.scale;
        let fy = hf - 34.0 * s;
        if let Some(line) = rounded_rect(12.0 * s, fy, wf - 24.0 * s, 1.0, 0.0) {
            fill_path(pm, &line, self.palette.border);
        }
        let font = 12.0 * s;
        let (_, lh) = measure(label, font, FontKind::Regular);
        draw_text(
            pm,
            label,
            14.0 * s,
            fy + (34.0 * s - lh) * 0.5,
            font,
            FontKind::Regular,
            self.palette.text,
        );
        self.push_hit(
            6.0 * s,
            fy + 2.0 * s,
            wf - 6.0 * s,
            hf - 4.0 * s,
            8.0 * s,
            true,
            HitAction::OpenUri(uri),
        );
    }

    fn render_control_center(
        &mut self,
        pm: &mut Pixmap,
        wf: f32,
        hf: f32,
        snap: &SystemSnapshot,
    ) {
        let s = self.scale;
        let pad = CC_PAD_DIP * s;
        let gap = CC_GAP_DIP * s;
        let iw = wf - pad * 2.0;
        let col_w = (iw - gap) * 0.5;
        let x1 = pad;
        let x2 = pad + col_w + gap;
        let tile_h = CC_TILE_H_DIP * s;
        let y0 = pad;

        // Left column: Wi-Fi + Bluetooth split pills
        let wifi_sub = if !snap.wifi_available {
            "Unavailable"
        } else if !snap.wifi_on {
            "Off"
        } else if let Some(ref ssid) = snap.wifi_ssid {
            ssid.as_str()
        } else if snap.wifi_connecting_ssid.is_some() {
            "Connecting…"
        } else {
            "Not Connected"
        };
        self.draw_cc_split_tile(
            pm,
            x1,
            y0,
            col_w,
            tile_h,
            snap.wifi_on,
            "Wi-Fi",
            wifi_sub,
            CcIcon::Wifi,
            HitAction::ToggleWifiRadio,
            HitAction::OpenSubFlyout(FlyoutKind::Wifi),
        );

        let bt_connected = snap.bt_devices.iter().find(|d| d.connected);
        let bt_sub = if !snap.bt_available {
            "Unavailable"
        } else if !snap.bt_on {
            "Off"
        } else if let Some(dev) = bt_connected {
            dev.name.as_str()
        } else {
            "On"
        };
        self.draw_cc_split_tile(
            pm,
            x1,
            y0 + tile_h + gap,
            col_w,
            tile_h,
            snap.bt_on,
            "Bluetooth",
            bt_sub,
            CcIcon::Bluetooth,
            HitAction::ToggleBtRadio,
            HitAction::OpenSubFlyout(FlyoutKind::Bluetooth),
        );

        // Right column: Dark Mode + Power Mode tiles
        self.draw_cc_action_tile(
            pm,
            x2,
            y0,
            col_w,
            tile_h,
            if snap.dark_mode {
                Some(self.palette.accent)
            } else {
                None
            },
            "Dark Mode",
            if snap.dark_mode { "On" } else { "Off" },
            CcIcon::DarkMode,
            HitAction::ToggleDarkMode,
        );
        let power_color = match snap.power_mode {
            PowerMode::Efficiency => Some(Color::from_rgba8(48, 209, 88, 255)),
            PowerMode::Balanced => None,
            PowerMode::Performance => Some(Color::from_rgba8(255, 159, 10, 255)),
        };
        self.draw_cc_action_tile(
            pm,
            x2,
            y0 + tile_h + gap,
            col_w,
            tile_h,
            power_color,
            "Power",
            snap.power_mode.label(),
            CcIcon::Power,
            HitAction::CyclePowerMode,
        );

        // Shared slider card geometry
        let card_h = CC_SLIDER_CARD_H_DIP * s;
        let icon_cx = x1 + 21.0 * s;
        let tx0 = x1 + 38.0 * s;
        let tw = iw - 50.0 * s;

        // Display Brightness card
        let dy = y0 + tile_h * 2.0 + gap * 2.0;
        self.draw_subcard(pm, x1, dy, iw, card_h);
        draw_text(
            pm,
            "Display",
            x1 + 12.0 * s,
            dy + 9.0 * s,
            12.0 * s,
            FontKind::Bold,
            self.palette.text,
        );
        let bright_lbl = if snap.brightness_available {
            format!("{}%", snap.brightness)
        } else {
            "Unavailable".to_string()
        };
        let (blw, _) = measure(&bright_lbl, 11.0 * s, FontKind::Regular);
        draw_text(
            pm,
            &bright_lbl,
            x1 + iw - 12.0 * s - blw,
            dy + 9.5 * s,
            11.0 * s,
            FontKind::Regular,
            self.palette.text_dim,
        );
        let b_cy = dy + 42.0 * s;
        draw_sun_icon(
            pm,
            icon_cx,
            b_cy,
            s,
            if snap.brightness_available {
                self.palette.text
            } else {
                self.palette.text_dim
            },
        );
        self.draw_slider(
            pm,
            tx0,
            b_cy,
            tw,
            snap.brightness as f32 / 100.0,
            snap.brightness_available,
        );
        if snap.brightness_available {
            self.brightness_track = Some((tx0, tx0 + tw));
            self.push_hit(
                tx0 - 4.0 * s,
                dy + 29.0 * s,
                tx0 + tw + 4.0 * s,
                dy + 55.0 * s,
                10.0 * s,
                false,
                HitAction::BrightnessSlider,
            );
        }

        // Sound card
        let sy = dy + card_h + gap;
        self.draw_subcard(pm, x1, sy, iw, card_h);
        let (sound_w, _) = measure("Sound", 12.0 * s, FontKind::Bold);
        draw_text(
            pm,
            "Sound",
            x1 + 12.0 * s,
            sy + 9.0 * s,
            12.0 * s,
            FontKind::Bold,
            self.palette.text,
        );
        let vol_lbl = if snap.muted {
            "Muted".to_string()
        } else {
            format!("{}%", (snap.volume * 100.0).round() as u8)
        };
        let (vlw, _) = measure(&vol_lbl, 11.0 * s, FontKind::Regular);
        let vol_color = if snap.muted {
            Color::from_rgba8(255, 90, 82, 255)
        } else {
            self.palette.text_dim
        };
        draw_text(
            pm,
            &vol_lbl,
            x1 + iw - 12.0 * s - vlw,
            sy + 9.5 * s,
            11.0 * s,
            FontKind::Regular,
            vol_color,
        );
        let pill_x = x1 + 12.0 * s + sound_w + 8.0 * s;
        let pill_max_w = (x1 + iw - 12.0 * s - vlw - 8.0 * s - pill_x).max(48.0 * s);
        let dev_fitted = fit_ellipsis(
            &snap.audio_device,
            10.5 * s,
            FontKind::Regular,
            (pill_max_w - 20.0 * s).max(28.0 * s),
        );
        let (dw, dh) = measure(&dev_fitted, 10.5 * s, FontKind::Regular);
        let pill_w = (dw + 20.0 * s).min(pill_max_w);
        let pill_h = 20.0 * s;
        let pill_y = sy + 6.5 * s;
        let pill_fill = if self.palette.is_dark {
            Color::from_rgba8(255, 255, 255, 14)
        } else {
            Color::from_rgba8(0, 0, 0, 10)
        };
        if let Some(pp) = rounded_rect(pill_x, pill_y, pill_w, pill_h, 10.0 * s) {
            fill_path(pm, &pp, pill_fill);
        }
        draw_text(
            pm,
            &dev_fitted,
            pill_x + 7.0 * s,
            pill_y + (pill_h - dh) * 0.5,
            10.5 * s,
            FontKind::Regular,
            self.palette.text_dim,
        );
        draw_chevron(
            pm,
            pill_x + pill_w - 7.5 * s,
            pill_y + pill_h * 0.5,
            s * 0.7,
            false,
            self.palette.text_dim,
        );
        self.push_hit(
            pill_x,
            pill_y,
            pill_x + pill_w,
            pill_y + pill_h,
            10.0 * s,
            true,
            HitAction::OpenSubFlyout(FlyoutKind::Volume),
        );
        let v_cy = sy + 42.0 * s;
        draw_speaker_icon(
            pm,
            icon_cx - 8.5 * s,
            v_cy,
            s,
            snap.muted,
            snap.volume,
            self.palette.text,
        );
        self.push_hit(
            x1 + 8.0 * s,
            sy + 29.0 * s,
            x1 + 34.0 * s,
            sy + 55.0 * s,
            8.0 * s,
            true,
            HitAction::ToggleMute,
        );
        self.draw_slider(
            pm,
            tx0,
            v_cy,
            tw,
            if snap.muted { 0.0 } else { snap.volume },
            true,
        );
        self.volume_track = Some((tx0, tx0 + tw));
        self.push_hit(
            tx0 - 4.0 * s,
            sy + 29.0 * s,
            tx0 + tw + 4.0 * s,
            sy + 55.0 * s,
            10.0 * s,
            false,
            HitAction::VolumeSlider,
        );

        // Footer bar
        let footer_h = CC_FOOTER_H_DIP * s;
        let fy = hf - footer_h;
        let fcy = fy + footer_h * 0.5;
        let divider_col = if self.palette.is_dark {
            Color::from_rgba8(255, 255, 255, 18)
        } else {
            Color::from_rgba8(0, 0, 0, 16)
        };
        if let Some(line) = rounded_rect(pad, fy, iw, 1.0, 0.0) {
            fill_path(pm, &line, divider_col);
        }

        // Right footer utility buttons: Task Manager + Settings
        let btn_sz = 26.0 * s;
        let btn_y = fcy - btn_sz * 0.5;
        let util_bg = if self.palette.is_dark {
            Color::from_rgba8(255, 255, 255, 12)
        } else {
            Color::from_rgba8(0, 0, 0, 10)
        };
        let gear_x = wf - pad - btn_sz;
        if let Some(bp) = rounded_rect(gear_x, btn_y, btn_sz, btn_sz, 8.0 * s) {
            fill_path(pm, &bp, util_bg);
        }
        draw_gear_icon(pm, gear_x + 13.0 * s, fcy, s, self.palette.text_dim);
        self.push_hit(
            gear_x,
            btn_y,
            gear_x + btn_sz,
            btn_y + btn_sz,
            8.0 * s,
            true,
            HitAction::OpenUri("ms-settings:"),
        );

        let tm_x = gear_x - 32.0 * s;
        if let Some(bp) = rounded_rect(tm_x, btn_y, btn_sz, btn_sz, 8.0 * s) {
            fill_path(pm, &bp, util_bg);
        }
        draw_taskmgr_icon(pm, tm_x + 13.0 * s, fcy, s, self.palette.text_dim);
        self.push_hit(
            tm_x,
            btn_y,
            tm_x + btn_sz,
            btn_y + btn_sz,
            8.0 * s,
            true,
            HitAction::OpenUri("taskmgr.exe"),
        );

        // Left footer battery pill
        if snap.battery_present {
            let b_str = if snap.battery_charging {
                format!("{}% · Charging", snap.battery_pct)
            } else if let Some(secs) = snap.battery_remaining_secs {
                let mins = secs / 60;
                format!("{}% · {}h {:02}m", snap.battery_pct, mins / 60, mins % 60)
            } else {
                format!("{}%", snap.battery_pct)
            };
            let max_bat_text_w = (tm_x - x1 - 48.0 * s).max(40.0 * s);
            let b_fit = fit_ellipsis(&b_str, 11.5 * s, FontKind::Regular, max_bat_text_w);
            let (bw, bh) = measure(&b_fit, 11.5 * s, FontKind::Regular);
            draw_mini_battery_ssaa(
                pm,
                x1 + 6.0 * s,
                fcy,
                s,
                snap.battery_pct,
                snap.battery_charging,
                self.palette.text,
            );
            draw_text(
                pm,
                &b_fit,
                x1 + 33.0 * s,
                fcy - bh * 0.5,
                11.5 * s,
                FontKind::Regular,
                self.palette.text_dim,
            );
            draw_chevron(
                pm,
                x1 + 33.0 * s + bw + 8.0 * s,
                fcy,
                s * 0.72,
                false,
                self.palette.text_dim,
            );
            self.push_hit(
                x1,
                fy + 6.0 * s,
                x1 + 33.0 * s + bw + 16.0 * s,
                hf - 6.0 * s,
                8.0 * s,
                true,
                HitAction::OpenSubFlyout(FlyoutKind::Battery),
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_cc_split_tile(
        &mut self,
        pm: &mut Pixmap,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        active: bool,
        title: &str,
        sub: &str,
        icon: CcIcon,
        toggle_action: HitAction,
        sub_action: HitAction,
    ) {
        let s = self.scale;
        self.draw_subcard(pm, x, y, w, h);

        let r = 15.0 * s;
        let cx = x + 23.0 * s;
        let cy = y + h * 0.5;
        let badge_bg = if active {
            self.palette.accent
        } else {
            self.inactive_badge_bg()
        };
        let icon_color = if active {
            Color::from_rgba8(255, 255, 255, 255)
        } else {
            self.palette.text
        };
        if let Some(c) = circle(cx, cy, r) {
            fill_path(pm, &c, badge_bg);
        }
        draw_cc_icon(pm, cx, cy, s, icon, icon_color);
        self.push_hit(
            x + 4.0 * s,
            y + 4.0 * s,
            x + 40.0 * s,
            y + h - 4.0 * s,
            10.0 * s,
            true,
            toggle_action,
        );

        let tx = x + 44.0 * s;
        let max_tw = (w - 64.0 * s).max(30.0 * s);
        let sub_fit = fit_ellipsis(sub, 10.5 * s, FontKind::Regular, max_tw);
        let (_, title_h) = measure(title, 12.0 * s, FontKind::Bold);
        let (_, sub_h) = measure(&sub_fit, 10.5 * s, FontKind::Regular);
        let stack_gap = 2.0 * s;
        let ty = y + (h - (title_h + stack_gap + sub_h)) * 0.5;
        draw_text(pm, title, tx, ty, 12.0 * s, FontKind::Bold, self.palette.text);
        draw_text(
            pm,
            &sub_fit,
            tx,
            ty + title_h + stack_gap,
            10.5 * s,
            FontKind::Regular,
            self.palette.text_dim,
        );
        draw_chevron(pm, x + w - 12.0 * s, cy, s * 0.85, false, self.palette.text_dim);
        self.push_hit(
            x + 41.0 * s,
            y + 3.0 * s,
            x + w - 3.0 * s,
            y + h - 3.0 * s,
            9.0 * s,
            true,
            sub_action,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_cc_action_tile(
        &mut self,
        pm: &mut Pixmap,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        active_color: Option<Color>,
        title: &str,
        sub: &str,
        icon: CcIcon,
        action: HitAction,
    ) {
        let s = self.scale;
        self.draw_subcard(pm, x, y, w, h);

        let r = 15.0 * s;
        let cx = x + 23.0 * s;
        let cy = y + h * 0.5;
        let badge_bg = active_color.unwrap_or_else(|| self.inactive_badge_bg());
        let icon_color = if active_color.is_some() {
            Color::from_rgba8(255, 255, 255, 255)
        } else {
            self.palette.text
        };
        if let Some(c) = circle(cx, cy, r) {
            fill_path(pm, &c, badge_bg);
        }
        draw_cc_icon(pm, cx, cy, s, icon, icon_color);

        let tx = x + 44.0 * s;
        let max_tw = (w - 52.0 * s).max(30.0 * s);
        let sub_fit = fit_ellipsis(sub, 10.5 * s, FontKind::Regular, max_tw);
        let (_, title_h) = measure(title, 12.0 * s, FontKind::Bold);
        let (_, sub_h) = measure(&sub_fit, 10.5 * s, FontKind::Regular);
        let stack_gap = 2.0 * s;
        let ty = y + (h - (title_h + stack_gap + sub_h)) * 0.5;
        draw_text(pm, title, tx, ty, 12.0 * s, FontKind::Bold, self.palette.text);
        draw_text(
            pm,
            &sub_fit,
            tx,
            ty + title_h + stack_gap,
            10.5 * s,
            FontKind::Regular,
            self.palette.text_dim,
        );
        self.push_hit(x, y, x + w, y + h, 12.0 * s, true, action);
    }

    fn render_wifi(&mut self, pm: &mut Pixmap, wf: f32, hf: f32, snap: &SystemSnapshot) {
        let s = self.scale;
        let pad = 12.0 * s;
        let mut y = pad;

        // Header
        let mut hx = pad;
        if self.from_cc {
            draw_chevron(pm, hx + 8.0 * s, y + 12.0 * s, s, true, self.palette.text);
            self.push_hit(
                hx,
                y,
                hx + 22.0 * s,
                y + 24.0 * s,
                6.0 * s,
                true,
                HitAction::BackToControlCenter,
            );
            hx += 24.0 * s;
        }
        draw_text(pm, "Wi-Fi", hx, y + 2.0 * s, 14.0 * s, FontKind::Bold, self.palette.text);

        let sw_x = wf - pad - 36.0 * s;
        self.draw_toggle_switch(pm, sw_x, y + 12.0 * s, snap.wifi_on);
        self.push_hit(
            sw_x - 2.0 * s,
            y,
            sw_x + 38.0 * s,
            y + 24.0 * s,
            10.0 * s,
            false,
            HitAction::ToggleWifiRadio,
        );

        let ref_x = sw_x - 28.0 * s;
        draw_refresh_icon(pm, ref_x + 11.0 * s, y + 12.0 * s, s, self.palette.text_dim);
        self.push_hit(
            ref_x,
            y,
            ref_x + 22.0 * s,
            y + 24.0 * s,
            6.0 * s,
            true,
            HitAction::RefreshWifi,
        );

        y += 32.0 * s;
        if let Some(line) = rounded_rect(pad, y, wf - pad * 2.0, 1.0, 0.0) {
            fill_path(pm, &line, self.palette.border);
        }
        y += 8.0 * s;

        if !snap.wifi_available {
            draw_text(
                pm,
                "No Wi-Fi adapter detected",
                pad,
                y + 12.0 * s,
                12.0 * s,
                FontKind::Regular,
                self.palette.text_dim,
            );
        } else if !snap.wifi_on {
            draw_text(
                pm,
                "Wi-Fi is turned off",
                pad,
                y + 12.0 * s,
                12.0 * s,
                FontKind::Regular,
                self.palette.text_dim,
            );
        } else {
            if let Some(ref cur_ssid) = snap.wifi_ssid {
                draw_text(
                    pm,
                    "Connected",
                    pad,
                    y,
                    11.0 * s,
                    FontKind::Regular,
                    self.palette.text_dim,
                );
                y += 18.0 * s;
                self.draw_subcard(pm, pad, y, wf - pad * 2.0, 34.0 * s);
                if let Some(c) = circle(pad + 18.0 * s, y + 17.0 * s, 11.0 * s) {
                    fill_path(pm, &c, self.palette.accent);
                }
                draw_cc_icon(
                    pm,
                    pad + 18.0 * s,
                    y + 17.0 * s,
                    s * 0.85,
                    CcIcon::Wifi,
                    Color::from_rgba8(255, 255, 255, 255),
                );
                let disc_lbl = "Disconnect";
                let (dw, dh) = measure(disc_lbl, 10.5 * s, FontKind::Regular);
                let btn_w = dw + 12.0 * s;
                let max_ssid = wf - pad * 2.0 - 46.0 * s - btn_w - 8.0 * s;
                let ssid_fit = fit_ellipsis(cur_ssid, 12.0 * s, FontKind::Bold, max_ssid);
                draw_text(
                    pm,
                    &ssid_fit,
                    pad + 36.0 * s,
                    y + 9.0 * s,
                    12.0 * s,
                    FontKind::Bold,
                    self.palette.text,
                );
                let bx = wf - pad - btn_w - 6.0 * s;
                if let Some(bp) = rounded_rect(bx, y + 6.0 * s, btn_w, 22.0 * s, 6.0 * s) {
                    fill_path(pm, &bp, self.subcard_hover());
                }
                draw_text(
                    pm,
                    disc_lbl,
                    bx + 6.0 * s,
                    y + (34.0 * s - dh) * 0.5,
                    10.5 * s,
                    FontKind::Regular,
                    self.palette.text,
                );
                self.push_hit(
                    bx,
                    y + 5.0 * s,
                    bx + btn_w,
                    y + 29.0 * s,
                    6.0 * s,
                    true,
                    HitAction::DisconnectWifi,
                );
                y += 40.0 * s;
            }

            let avail_hdr = if snap.wifi_scanning {
                "Available Networks (Scanning…)"
            } else {
                "Available Networks"
            };
            draw_text(
                pm,
                avail_hdr,
                pad,
                y,
                11.0 * s,
                FontKind::Regular,
                self.palette.text_dim,
            );
            y += 18.0 * s;

            let others: Vec<_> = snap
                .wifi_networks
                .iter()
                .filter(|n| !n.connected)
                .cloned()
                .collect();
            if others.is_empty() {
                draw_text(
                    pm,
                    "No other networks found",
                    pad,
                    y + 6.0 * s,
                    12.0 * s,
                    FontKind::Regular,
                    self.palette.text_dim,
                );
            } else {
                let max_off = others.len().saturating_sub(7);
                if self.scroll_offset > max_off {
                    self.scroll_offset = max_off;
                }
                // Keep the prompted network visible across periodic scans.
                if let Some(ref prompt) = self.wifi_prompt {
                    if let Some(pos) = others.iter().position(|n| n.ssid == prompt.ssid) {
                        if pos < self.scroll_offset {
                            self.scroll_offset = pos;
                        } else if pos >= self.scroll_offset + 7 {
                            self.scroll_offset = (pos - 6).min(max_off);
                        }
                    }
                }
                let prompt_snapshot = self.wifi_prompt.as_ref().map(|p| {
                    let err = p.local_error.clone().or_else(|| {
                        snap.wifi_error
                            .as_ref()
                            .filter(|(ssid, _)| ssid == &p.ssid)
                            .map(|(_, msg)| msg.clone())
                    });
                    (
                        p.ssid.clone(),
                        p.show_password,
                        p.caret_on,
                        p.input.display_text(!p.show_password),
                        p.input.prefix_before_cursor(!p.show_password),
                        p.input.text.is_empty(),
                        err,
                    )
                });
                for net in others.iter().skip(self.scroll_offset).take(7) {
                    let row_h = 34.0 * s;
                    draw_signal_bars(pm, pad + 6.0 * s, y + row_h * 0.5, s, net.signal, self.palette.text);
                    let is_connecting =
                        snap.wifi_connecting_ssid.as_deref() == Some(net.ssid.as_str());
                    let is_prompted = prompt_snapshot
                        .as_ref()
                        .is_some_and(|(ps, ..)| ps == &net.ssid);
                    let badge = if is_connecting {
                        "Connecting…"
                    } else if net.has_profile {
                        "Saved"
                    } else if net.secured {
                        match net.security {
                            WifiSecurity::Enterprise => "Enterprise",
                            _ => "Secured",
                        }
                    } else {
                        "Open"
                    };
                    let (bw, _) = measure(badge, 10.5 * s, FontKind::Regular);
                    let max_name = wf - pad * 2.0 - 34.0 * s - bw - 12.0 * s;
                    let name_fit = fit_ellipsis(
                        &net.ssid,
                        12.0 * s,
                        if is_prompted {
                            FontKind::Bold
                        } else {
                            FontKind::Regular
                        },
                        max_name,
                    );
                    draw_text(
                        pm,
                        &name_fit,
                        pad + 28.0 * s,
                        y + 9.0 * s,
                        12.0 * s,
                        if is_prompted {
                            FontKind::Bold
                        } else {
                            FontKind::Regular
                        },
                        self.palette.text,
                    );
                    draw_text(
                        pm,
                        badge,
                        wf - pad - bw - 4.0 * s,
                        y + 10.0 * s,
                        10.5 * s,
                        FontKind::Regular,
                        if is_connecting {
                            self.palette.accent
                        } else {
                            self.palette.text_dim
                        },
                    );
                    let act = if net.has_profile || !net.secured {
                        HitAction::ConnectWifi(net.ssid.clone())
                    } else if let WifiSecurity::Personal { auth, cipher } = net.security {
                        HitAction::PromptWifiPassword {
                            ssid: net.ssid.clone(),
                            auth,
                            cipher,
                        }
                    } else {
                        HitAction::OpenUri("ms-settings:network-wifi")
                    };
                    self.push_hit(pad, y, wf - pad, y + row_h, 7.0 * s, true, act);
                    y += row_h;

                    if is_prompted {
                        if let Some((_, show_pw, caret_on, display, prefix, is_empty, err_opt)) =
                            &prompt_snapshot
                        {
                            let has_err = err_opt.is_some();
                            let card_h = (if has_err { 104.0 } else { 86.0 }) * s;
                            let card_w = wf - pad * 2.0;
                            let cx = pad;
                            let cy = y + 2.0 * s;
                            self.draw_subcard(pm, cx, cy, card_w, card_h - 4.0 * s);

                            let in_pad = 8.0 * s;
                            let toggle_w = 46.0 * s;
                            let field_h = 28.0 * s;
                            let field_x = cx + in_pad;
                            let field_y = cy + in_pad;
                            let field_w = card_w - in_pad * 2.0 - toggle_w - 6.0 * s;

                            if let Some(fp) = rounded_rect(field_x, field_y, field_w, field_h, 7.0 * s) {
                                fill_path(pm, &fp, self.card_bg());
                                stroke_path(pm, &fp, self.palette.accent, 1.2 * s);
                            }
                            self.push_hit(
                                field_x,
                                field_y,
                                field_x + field_w,
                                field_y + field_h,
                                7.0 * s,
                                false,
                                HitAction::WifiPasswordField,
                            );

                            let font_px = 11.5 * s;
                            let text_pad_x = 8.0 * s;
                            let max_text_w = (field_w - text_pad_x * 2.0).max(20.0 * s);
                            let (_, lh) = measure("Ag", font_px, FontKind::Regular);
                            let text_y = field_y + (field_h - lh) * 0.5;

                            if *is_empty {
                                draw_text(
                                    pm,
                                    "Enter password",
                                    field_x + text_pad_x,
                                    text_y,
                                    font_px,
                                    FontKind::Regular,
                                    self.palette.text_dim,
                                );
                                if *caret_on && !is_connecting {
                                    if let Some(cp) = rounded_rect(
                                        field_x + text_pad_x,
                                        field_y + 6.0 * s,
                                        1.4 * s,
                                        field_h - 12.0 * s,
                                        0.7 * s,
                                    ) {
                                        fill_path(pm, &cp, self.palette.accent);
                                    }
                                }
                            } else {
                                let (prefix_w, _) = measure(prefix, font_px, FontKind::Regular);
                                // Scroll visible slice from the left so the caret always stays inside the box.
                                let scroll_left = (prefix_w - max_text_w + 3.0 * s).max(0.0);
                                let mut start_char = 0usize;
                                let mut skipped_w = 0.0f32;
                                if scroll_left > 0.0 {
                                    for ch in display.chars() {
                                        let (cw, _) =
                                            measure(&ch.to_string(), font_px, FontKind::Regular);
                                        skipped_w += cw;
                                        start_char += 1;
                                        if skipped_w >= scroll_left {
                                            break;
                                        }
                                    }
                                }
                                let mut visible = String::new();
                                let mut vis_w = 0.0f32;
                                for ch in display.chars().skip(start_char) {
                                    let (cw, _) =
                                        measure(&ch.to_string(), font_px, FontKind::Regular);
                                    if vis_w + cw > max_text_w && !visible.is_empty() {
                                        break;
                                    }
                                    visible.push(ch);
                                    vis_w += cw;
                                }
                                draw_text(
                                    pm,
                                    &visible,
                                    field_x + text_pad_x,
                                    text_y,
                                    font_px,
                                    FontKind::Regular,
                                    self.palette.text,
                                );
                                if *caret_on && !is_connecting {
                                    let caret_x = (field_x + text_pad_x + (prefix_w - skipped_w))
                                        .clamp(
                                            field_x + text_pad_x,
                                            field_x + field_w - text_pad_x,
                                        );
                                    if let Some(cp) = rounded_rect(
                                        caret_x,
                                        field_y + 6.0 * s,
                                        1.4 * s,
                                        field_h - 12.0 * s,
                                        0.7 * s,
                                    ) {
                                        fill_path(pm, &cp, self.palette.accent);
                                    }
                                }
                            }

                            // Show / Hide pill toggle
                            let tx = field_x + field_w + 6.0 * s;
                            let t_lbl = if *show_pw { "Hide" } else { "Show" };
                            if let Some(tp) = rounded_rect(tx, field_y, toggle_w, field_h, 7.0 * s)
                            {
                                fill_path(pm, &tp, self.inactive_badge_bg());
                            }
                            let (tlw, tlh) = measure(t_lbl, 10.5 * s, FontKind::Medium);
                            draw_text(
                                pm,
                                t_lbl,
                                tx + (toggle_w - tlw) * 0.5,
                                field_y + (field_h - tlh) * 0.5,
                                10.5 * s,
                                FontKind::Medium,
                                self.palette.text,
                            );
                            self.push_hit(
                                tx,
                                field_y,
                                tx + toggle_w,
                                field_y + field_h,
                                7.0 * s,
                                true,
                                HitAction::ToggleWifiPasswordMask,
                            );

                            let mut btn_row_y = field_y + field_h + 8.0 * s;
                            if let Some(err) = err_opt {
                                let err_col = if self.palette.is_dark {
                                    Color::from_rgba8(245, 92, 82, 255)
                                } else {
                                    Color::from_rgba8(210, 44, 36, 255)
                                };
                                let err_fit =
                                    fit_ellipsis(err, 10.0 * s, FontKind::Regular, card_w - in_pad * 2.0);
                                draw_text(
                                    pm,
                                    &err_fit,
                                    field_x,
                                    btn_row_y - 2.0 * s,
                                    10.0 * s,
                                    FontKind::Regular,
                                    err_col,
                                );
                                btn_row_y += 18.0 * s;
                            }

                            // Action buttons: Cancel & Connect
                            let btn_h = 26.0 * s;
                            let conn_lbl = if is_connecting {
                                "Connecting…"
                            } else {
                                "Connect"
                            };
                            let (cw, ch) = measure(conn_lbl, 11.0 * s, FontKind::Bold);
                            let conn_w = (cw + 22.0 * s).max(74.0 * s);
                            let conn_x = cx + card_w - in_pad - conn_w;
                            if let Some(cp) = rounded_rect(conn_x, btn_row_y, conn_w, btn_h, 7.0 * s)
                            {
                                fill_path(pm, &cp, self.palette.accent);
                            }
                            draw_text(
                                pm,
                                conn_lbl,
                                conn_x + (conn_w - cw) * 0.5,
                                btn_row_y + (btn_h - ch) * 0.5,
                                11.0 * s,
                                FontKind::Bold,
                                Color::from_rgba8(255, 255, 255, 255),
                            );
                            if !is_connecting {
                                self.push_hit(
                                    conn_x,
                                    btn_row_y,
                                    conn_x + conn_w,
                                    btn_row_y + btn_h,
                                    7.0 * s,
                                    true,
                                    HitAction::SubmitWifiPassword,
                                );
                            }

                            let canc_lbl = "Cancel";
                            let (caw, cah) = measure(canc_lbl, 11.0 * s, FontKind::Regular);
                            let canc_w = (caw + 18.0 * s).max(58.0 * s);
                            let canc_x = conn_x - 6.0 * s - canc_w;
                            if let Some(cap) = rounded_rect(canc_x, btn_row_y, canc_w, btn_h, 7.0 * s)
                            {
                                fill_path(pm, &cap, self.inactive_badge_bg());
                            }
                            draw_text(
                                pm,
                                canc_lbl,
                                canc_x + (canc_w - caw) * 0.5,
                                btn_row_y + (btn_h - cah) * 0.5,
                                11.0 * s,
                                FontKind::Regular,
                                self.palette.text,
                            );
                            self.push_hit(
                                canc_x,
                                btn_row_y,
                                canc_x + canc_w,
                                btn_row_y + btn_h,
                                7.0 * s,
                                true,
                                HitAction::CancelWifiPassword,
                            );

                            y += card_h;
                        }
                    }
                }
            }
        }

        self.draw_footer_link(pm, wf, hf, "Wi-Fi Settings…", "ms-settings:network-wifi");
    }

    fn render_bluetooth(&mut self, pm: &mut Pixmap, wf: f32, hf: f32, snap: &SystemSnapshot) {
        let s = self.scale;
        let pad = 12.0 * s;
        let mut y = pad;

        let mut hx = pad;
        if self.from_cc {
            draw_chevron(pm, hx + 8.0 * s, y + 12.0 * s, s, true, self.palette.text);
            self.push_hit(
                hx,
                y,
                hx + 22.0 * s,
                y + 24.0 * s,
                6.0 * s,
                true,
                HitAction::BackToControlCenter,
            );
            hx += 24.0 * s;
        }
        draw_text(pm, "Bluetooth", hx, y + 2.0 * s, 14.0 * s, FontKind::Bold, self.palette.text);

        let sw_x = wf - pad - 36.0 * s;
        self.draw_toggle_switch(pm, sw_x, y + 12.0 * s, snap.bt_on);
        self.push_hit(
            sw_x - 2.0 * s,
            y,
            sw_x + 38.0 * s,
            y + 24.0 * s,
            10.0 * s,
            false,
            HitAction::ToggleBtRadio,
        );

        let ref_x = sw_x - 28.0 * s;
        draw_refresh_icon(pm, ref_x + 11.0 * s, y + 12.0 * s, s, self.palette.text_dim);
        self.push_hit(
            ref_x,
            y,
            ref_x + 22.0 * s,
            y + 24.0 * s,
            6.0 * s,
            true,
            HitAction::RefreshBt,
        );

        y += 32.0 * s;
        if let Some(line) = rounded_rect(pad, y, wf - pad * 2.0, 1.0, 0.0) {
            fill_path(pm, &line, self.palette.border);
        }
        y += 10.0 * s;

        if !snap.bt_available {
            draw_text(
                pm,
                "No Bluetooth radio detected",
                pad,
                y + 8.0 * s,
                12.0 * s,
                FontKind::Regular,
                self.palette.text_dim,
            );
        } else if !snap.bt_on {
            draw_text(
                pm,
                "Bluetooth is turned off",
                pad,
                y + 8.0 * s,
                12.0 * s,
                FontKind::Regular,
                self.palette.text_dim,
            );
        } else if snap.bt_devices.is_empty() {
            draw_text(
                pm,
                "No paired devices",
                pad,
                y + 8.0 * s,
                12.0 * s,
                FontKind::Regular,
                self.palette.text_dim,
            );
        } else {
            draw_text(
                pm,
                "Devices",
                pad,
                y,
                11.0 * s,
                FontKind::Regular,
                self.palette.text_dim,
            );
            y += 18.0 * s;
            let max_off = snap.bt_devices.len().saturating_sub(7);
            if self.scroll_offset > max_off {
                self.scroll_offset = max_off;
            }
            for dev in snap.bt_devices.iter().skip(self.scroll_offset).take(7) {
                let row_h = 36.0 * s;
                let badge_bg = if dev.connected {
                    self.palette.accent
                } else {
                    self.inactive_badge_bg()
                };
                let icon_col = if dev.connected {
                    Color::from_rgba8(255, 255, 255, 255)
                } else {
                    self.palette.text
                };
                if let Some(c) = circle(pad + 14.0 * s, y + row_h * 0.5, 11.0 * s) {
                    fill_path(pm, &c, badge_bg);
                }
                draw_cc_icon(
                    pm,
                    pad + 14.0 * s,
                    y + row_h * 0.5,
                    s * 0.85,
                    CcIcon::Bluetooth,
                    icon_col,
                );
                let is_busy = snap.bt_busy_addr == Some(dev.address);
                let status = if is_busy {
                    if snap.bt_busy_connecting {
                        "Connecting…".to_string()
                    } else {
                        "Disconnecting…".to_string()
                    }
                } else if dev.connected {
                    if let Some(pct) = dev.battery_pct {
                        format!("Connected · {pct}%")
                    } else {
                        "Connected".to_string()
                    }
                } else {
                    "Paired".to_string()
                };
                let (sw, _) = measure(&status, 10.5 * s, FontKind::Regular);
                let name_fit = fit_ellipsis(
                    &dev.name,
                    12.0 * s,
                    if dev.connected { FontKind::Bold } else { FontKind::Regular },
                    wf - pad * 2.0 - 38.0 * s - sw - 8.0 * s,
                );
                draw_text(
                    pm,
                    &name_fit,
                    pad + 32.0 * s,
                    y + 10.0 * s,
                    12.0 * s,
                    if dev.connected { FontKind::Bold } else { FontKind::Regular },
                    self.palette.text,
                );
                draw_text(
                    pm,
                    &status,
                    wf - pad - sw - 4.0 * s,
                    y + 11.0 * s,
                    10.5 * s,
                    FontKind::Regular,
                    if is_busy {
                        self.palette.accent
                    } else if dev.connected {
                        Color::from_rgba8(52, 199, 89, 255)
                    } else {
                        self.palette.text_dim
                    },
                );
                self.push_hit(
                    pad,
                    y,
                    wf - pad,
                    y + row_h,
                    7.0 * s,
                    true,
                    HitAction::ToggleBtDevice {
                        address: dev.address,
                        name: dev.name.clone(),
                        connected: dev.connected,
                    },
                );
                y += row_h;
            }
        }

        self.draw_footer_link(pm, wf, hf, "Bluetooth Settings…", "ms-settings:bluetooth");
    }

    fn render_volume(&mut self, pm: &mut Pixmap, wf: f32, hf: f32, snap: &SystemSnapshot) {
        let s = self.scale;
        let pad = 12.0 * s;
        let iw = wf - pad * 2.0;
        let mut y = pad;

        let mut hx = pad;
        if self.from_cc {
            draw_chevron(pm, hx + 8.0 * s, y + 12.0 * s, s, true, self.palette.text);
            self.push_hit(
                hx,
                y,
                hx + 22.0 * s,
                y + 24.0 * s,
                6.0 * s,
                true,
                HitAction::BackToControlCenter,
            );
            hx += 24.0 * s;
        }
        draw_text(pm, "Sound", hx, y + 2.0 * s, 14.0 * s, FontKind::Bold, self.palette.text);
        let pct_str = if snap.muted {
            "Muted".to_string()
        } else {
            format!("{}%", (snap.volume * 100.0).round() as u8)
        };
        let (pw, ph) = measure(&pct_str, 11.5 * s, FontKind::Bold);
        let pill_w = pw + 14.0 * s;
        let px = wf - pad - pill_w;
        if let Some(pill) = rounded_rect(px, y, pill_w, 22.0 * s, 11.0 * s) {
            fill_path(
                pm,
                &pill,
                if snap.muted {
                    Color::from_rgba8(255, 69, 58, 210)
                } else {
                    self.subcard_bg()
                },
            );
        }
        draw_text(
            pm,
            &pct_str,
            px + 7.0 * s,
            y + (22.0 * s - ph) * 0.5,
            11.5 * s,
            FontKind::Bold,
            if snap.muted {
                Color::from_rgba8(255, 255, 255, 255)
            } else {
                self.palette.text
            },
        );
        self.push_hit(px, y, px + pill_w, y + 22.0 * s, 11.0 * s, true, HitAction::ToggleMute);

        y += 32.0 * s;
        self.draw_subcard(pm, pad, y, iw, 52.0 * s);
        draw_speaker_icon(
            pm,
            pad + 12.0 * s,
            y + 26.0 * s,
            s,
            snap.muted,
            snap.volume,
            self.palette.text,
        );
        self.push_hit(
            pad + 6.0 * s,
            y + 12.0 * s,
            pad + 32.0 * s,
            y + 40.0 * s,
            6.0 * s,
            true,
            HitAction::ToggleMute,
        );
        let tx0 = pad + 38.0 * s;
        let tw = iw - 50.0 * s;
        self.draw_slider(pm, tx0, y + 26.0 * s, tw, if snap.muted { 0.0 } else { snap.volume }, true);
        self.volume_track = Some((tx0, tx0 + tw));
        self.push_hit(
            tx0 - 4.0 * s,
            y + 12.0 * s,
            tx0 + tw + 4.0 * s,
            y + 40.0 * s,
            8.0 * s,
            false,
            HitAction::VolumeSlider,
        );

        y += 62.0 * s;
        draw_text(
            pm,
            "Output",
            pad,
            y,
            11.0 * s,
            FontKind::Regular,
            self.palette.text_dim,
        );
        y += 18.0 * s;

        if snap.audio_devices.is_empty() {
            let row_h = 32.0 * s;
            if let Some(c) = circle(pad + 14.0 * s, y + row_h * 0.5, 10.5 * s) {
                fill_path(pm, &c, self.palette.accent);
            }
            draw_speaker_icon(
                pm,
                pad + 7.5 * s,
                y + row_h * 0.5,
                s * 0.72,
                false,
                0.8,
                Color::from_rgba8(255, 255, 255, 255),
            );
            let dev_fit = fit_ellipsis(&snap.audio_device, 12.0 * s, FontKind::Bold, iw - 40.0 * s);
            draw_text(
                pm,
                &dev_fit,
                pad + 32.0 * s,
                y + 8.0 * s,
                12.0 * s,
                FontKind::Bold,
                self.palette.text,
            );
            y += row_h;
        } else {
            let max_off = snap.audio_devices.len().saturating_sub(5);
            if self.scroll_offset > max_off {
                self.scroll_offset = max_off;
            }
            for dev in snap.audio_devices.iter().skip(self.scroll_offset).take(5) {
                let row_h = 32.0 * s;
                let badge_bg = if dev.is_default {
                    self.palette.accent
                } else {
                    self.inactive_badge_bg()
                };
                let icon_col = if dev.is_default {
                    Color::from_rgba8(255, 255, 255, 255)
                } else {
                    self.palette.text
                };
                if let Some(c) = circle(pad + 14.0 * s, y + row_h * 0.5, 10.5 * s) {
                    fill_path(pm, &c, badge_bg);
                }
                draw_speaker_icon(
                    pm,
                    pad + 7.5 * s,
                    y + row_h * 0.5,
                    s * 0.72,
                    false,
                    0.8,
                    icon_col,
                );
                let check_reserve = if dev.is_default { 22.0 * s } else { 6.0 * s };
                let dev_fit = fit_ellipsis(
                    &dev.name,
                    11.5 * s,
                    if dev.is_default {
                        FontKind::Bold
                    } else {
                        FontKind::Regular
                    },
                    iw - 36.0 * s - check_reserve,
                );
                let (_, dh) = measure(&dev_fit, 11.5 * s, FontKind::Regular);
                draw_text(
                    pm,
                    &dev_fit,
                    pad + 32.0 * s,
                    y + (row_h - dh) * 0.5,
                    11.5 * s,
                    if dev.is_default {
                        FontKind::Bold
                    } else {
                        FontKind::Regular
                    },
                    self.palette.text,
                );
                if dev.is_default {
                    draw_check_icon(pm, wf - pad - 12.0 * s, y + row_h * 0.5, s, self.palette.accent);
                }
                self.push_hit(
                    pad,
                    y,
                    wf - pad,
                    y + row_h,
                    7.0 * s,
                    true,
                    HitAction::SetAudioDevice(dev.id.clone()),
                );
                y += row_h;
            }
        }

        y += 8.0 * s;
        self.draw_subcard(pm, pad, y, iw, 44.0 * s);
        let btn_sz = 22.0 * s;
        let btn_gap = 6.0 * s;
        let by = y + 22.0 * s;
        let media_lbl = if snap.media_available && !snap.media_title.is_empty() {
            fit_ellipsis(&snap.media_title, 11.0 * s, FontKind::Regular, iw - 108.0 * s)
        } else {
            "Media Controls".to_string()
        };
        let (_, mlh) = measure(&media_lbl, 11.0 * s, FontKind::Regular);
        draw_text(
            pm,
            &media_lbl,
            pad + 12.0 * s,
            by - mlh * 0.5,
            11.0 * s,
            FontKind::Regular,
            self.palette.text_dim,
        );
        let bx0 = wf - pad - 10.0 * s - (btn_sz * 3.0 + btn_gap * 2.0);
        for (idx, act) in [
            MediaAction::Prev,
            MediaAction::PlayPause,
            MediaAction::Next,
        ]
        .iter()
        .enumerate()
        {
            let bx = bx0 + idx as f32 * (btn_sz + btn_gap);
            let bcx = bx + btn_sz * 0.5;
            if let Some(c) = circle(bcx, by, btn_sz * 0.5) {
                fill_path(pm, &c, self.inactive_badge_bg());
            }
            draw_media_glyph(pm, bcx, by, s * 0.9, *act, snap.media_playing, self.palette.text);
            self.push_hit(
                bx,
                by - btn_sz * 0.5,
                bx + btn_sz,
                by + btn_sz * 0.5,
                btn_sz * 0.5,
                true,
                HitAction::Media(*act),
            );
        }

        self.draw_footer_link(pm, wf, hf, "Sound Settings…", "ms-settings:sound");
    }

    fn render_battery(&mut self, pm: &mut Pixmap, wf: f32, hf: f32, snap: &SystemSnapshot) {
        let s = self.scale;
        let pad = 12.0 * s;
        let iw = wf - pad * 2.0;
        let mut y = pad;
        let layout = compute_battery_layout(snap);
        let det = &snap.battery_details;

        draw_text(pm, "Battery", pad, y + 2.0 * s, 14.0 * s, FontKind::Bold, self.palette.text);
        if snap.battery_present {
            let pct_str = format!("{}%", snap.battery_pct);
            let (pw, _) = measure(&pct_str, 18.0 * s, FontKind::Bold);
            draw_text(
                pm,
                &pct_str,
                wf - pad - pw,
                y - 1.0 * s,
                18.0 * s,
                FontKind::Bold,
                self.palette.text,
            );
            draw_mini_battery(
                pm,
                wf - pad - pw - 26.0 * s,
                y + 11.0 * s,
                s,
                snap.battery_pct,
                snap.battery_charging,
                self.palette.text,
            );
            let sub = if snap.battery_charging {
                if det.available && det.power_online && !det.charging {
                    if snap.battery_pct >= 99 {
                        "Power Source: AC · Charged".to_string()
                    } else {
                        "Power Source: AC · Not Charging".to_string()
                    }
                } else {
                    "Power Source: AC · Charging".to_string()
                }
            } else if let Some(secs) = snap.battery_remaining_secs {
                let mins = secs / 60;
                format!("On Battery · {}h {:02}m remaining", mins / 60, mins % 60)
            } else {
                "Power Source: Battery".to_string()
            };
            draw_text(
                pm,
                &sub,
                pad,
                y + 26.0 * s,
                11.5 * s,
                FontKind::Regular,
                self.palette.text_dim,
            );
        } else {
            draw_text(
                pm,
                "AC Power (No battery)",
                pad,
                y + 26.0 * s,
                11.5 * s,
                FontKind::Regular,
                self.palette.text_dim,
            );
        }

        y += 52.0 * s;

        if layout.has_details {
            let card_h = layout.capacity_card_h * s;
            self.draw_subcard(pm, pad, y, iw, card_h);
            let inner_pad = 10.0 * s;
            let lx = pad + inner_pad;
            let rx = wf - pad - inner_pad;
            let bw = iw - inner_pad * 2.0;
            let mut cy = y + 8.0 * s;

            let cur_str = det
                .current_capacity_mwh
                .map(|v| format_capacity(v, det.capacity_relative))
                .unwrap_or_else(|| "—".to_string());
            self.draw_kv_row(pm, lx, rx, cy, "Current Charge", &cur_str, TelemetryTone::Default);
            cy += 18.0 * s;

            let full_str = det
                .full_charge_capacity_mwh
                .map(|v| format_capacity(v, det.capacity_relative))
                .unwrap_or_else(|| "—".to_string());
            self.draw_kv_row(pm, lx, rx, cy, "Full Charge Capacity", &full_str, TelemetryTone::Default);
            cy += 19.0 * s;

            let charge_pct = det.charge_pct_precise.unwrap_or(snap.battery_pct as f32);
            let charge_fill = if charge_pct > 20.0 {
                Color::from_rgba8(38, 166, 74, 255)
            } else if charge_pct > 10.0 {
                Color::from_rgba8(228, 138, 0, 255)
            } else {
                Color::from_rgba8(220, 52, 44, 255)
            };
            self.draw_battery_bar(pm, lx, cy, bw, 17.0 * s, charge_pct, charge_fill);
            cy += 17.0 * s;

            if layout.has_design_bar {
                cy += 10.0 * s;
                let design_val = det.design_capacity_mwh.unwrap_or(0);
                let design_str = format_capacity(design_val, det.capacity_relative);
                self.draw_kv_row(pm, lx, rx, cy, "Design Capacity", &design_str, TelemetryTone::Default);
                cy += 19.0 * s;

                let health_pct = det.health_pct.unwrap_or(100.0);
                let health_fill = if health_pct >= 80.0 {
                    Color::from_rgba8(38, 166, 74, 255)
                } else if health_pct >= 60.0 {
                    Color::from_rgba8(228, 138, 0, 255)
                } else {
                    Color::from_rgba8(220, 52, 44, 255)
                };
                self.draw_battery_bar(pm, lx, cy, bw, 17.0 * s, health_pct, health_fill);
            }

            y += card_h + 8.0 * s;

            if !layout.telemetry_rows.is_empty() {
                let tcard_h = layout.telemetry_card_h * s;
                self.draw_subcard(pm, pad, y, iw, tcard_h);
                let mut ty = y + 8.0 * s;
                for (label, value, tone) in &layout.telemetry_rows {
                    self.draw_kv_row(pm, lx, rx, ty, label, value, *tone);
                    ty += 20.0 * s;
                }
                y += tcard_h + 8.0 * s;
            }
        }

        let connected_bt: Vec<_> = snap
            .bt_devices
            .iter()
            .filter(|d| d.connected)
            .take(5)
            .collect();
        if !connected_bt.is_empty() {
            if let Some(line) = rounded_rect(pad, y, iw, 1.0, 0.0) {
                fill_path(pm, &line, self.palette.border);
            }
            y += 8.0 * s;

            for dev in connected_bt {
                let row_h = 30.0 * s;
                draw_bt_kind_icon(
                    pm,
                    pad + 10.0 * s,
                    y + row_h * 0.5,
                    s,
                    dev.kind,
                    self.palette.text_dim,
                );

                let right_w = if let Some(bpct) = dev.battery_pct {
                    let pct_str = format!("{bpct}%");
                    let (pw, ph) = measure(&pct_str, 11.5 * s, FontKind::Medium);
                    draw_mini_battery_ssaa(
                        pm,
                        wf - pad - 24.0 * s,
                        y + row_h * 0.5,
                        s,
                        bpct,
                        false,
                        self.palette.text_dim,
                    );
                    draw_text(
                        pm,
                        &pct_str,
                        wf - pad - 28.0 * s - pw,
                        y + (row_h - ph) * 0.5,
                        11.5 * s,
                        FontKind::Medium,
                        self.palette.text_dim,
                    );
                    pw + 34.0 * s
                } else {
                    let lbl = "Connected";
                    let (cw, ch) = measure(lbl, 11.0 * s, FontKind::Regular);
                    if let Some(dot) =
                        circle(wf - pad - cw - 11.0 * s, y + row_h * 0.5, 3.0 * s)
                    {
                        fill_path(pm, &dot, Color::from_rgba8(52, 199, 89, 255));
                    }
                    draw_text(
                        pm,
                        lbl,
                        wf - pad - cw - 4.0 * s,
                        y + (row_h - ch) * 0.5,
                        11.0 * s,
                        FontKind::Regular,
                        self.palette.text_dim,
                    );
                    cw + 20.0 * s
                };

                let max_name_w = (iw - 28.0 * s - right_w - 6.0 * s).max(60.0 * s);
                let name_fit = fit_ellipsis(&dev.name, 12.0 * s, FontKind::Medium, max_name_w);
                let (_, nh) = measure(&name_fit, 12.0 * s, FontKind::Medium);
                draw_text(
                    pm,
                    &name_fit,
                    pad + 26.0 * s,
                    y + (row_h - nh) * 0.5,
                    12.0 * s,
                    FontKind::Medium,
                    self.palette.text,
                );

                self.push_hit(
                    pad,
                    y,
                    wf - pad,
                    y + row_h,
                    7.0 * s,
                    true,
                    HitAction::OpenUri("ms-settings:bluetooth"),
                );
                y += row_h;
            }

            y += 6.0 * s;
            if let Some(line) = rounded_rect(pad, y, iw, 1.0, 0.0) {
                fill_path(pm, &line, self.palette.border);
            }
            y += 8.0 * s;
        } else if !layout.has_details {
            y += 4.0 * s;
        }

        draw_text(
            pm,
            "Power Mode",
            pad,
            y,
            11.5 * s,
            FontKind::Bold,
            self.palette.text_dim,
        );
        y += 20.0 * s;

        self.draw_subcard(pm, pad, y, iw, 34.0 * s);
        let seg_w = iw / 3.0;
        for (i, mode) in [
            PowerMode::Efficiency,
            PowerMode::Balanced,
            PowerMode::Performance,
        ]
        .iter()
        .enumerate()
        {
            let sx = pad + i as f32 * seg_w;
            let active = snap.power_mode == *mode;
            if active {
                if let Some(sp) = rounded_rect(sx + 3.0 * s, y + 3.0 * s, seg_w - 6.0 * s, 28.0 * s, 7.0 * s) {
                    fill_path(pm, &sp, self.palette.accent);
                }
            }
            let lbl = mode.label();
            let (lw, lh) = measure(lbl, 11.0 * s, if active { FontKind::Bold } else { FontKind::Regular });
            draw_text(
                pm,
                lbl,
                sx + (seg_w - lw) * 0.5,
                y + (34.0 * s - lh) * 0.5,
                11.0 * s,
                if active { FontKind::Bold } else { FontKind::Regular },
                if active {
                    Color::from_rgba8(255, 255, 255, 255)
                } else {
                    self.palette.text
                },
            );
            self.push_hit(
                sx + 2.0 * s,
                y + 2.0 * s,
                sx + seg_w - 2.0 * s,
                y + 32.0 * s,
                7.0 * s,
                !active,
                HitAction::SetPowerMode(*mode),
            );
        }

        self.draw_footer_link(pm, wf, hf, "Battery Settings…", "ms-settings:batterysaver");
    }

    fn draw_kv_row(
        &self,
        pm: &mut Pixmap,
        lx: f32,
        rx: f32,
        y: f32,
        label: &str,
        value: &str,
        tone: TelemetryTone,
    ) {
        let s = self.scale;
        let font = 11.5 * s;
        draw_text(pm, label, lx, y, font, FontKind::Regular, self.palette.text_dim);
        let val_color = match tone {
            TelemetryTone::Default => self.palette.text,
            TelemetryTone::Dim => self.palette.text_dim,
            TelemetryTone::Good => {
                if self.palette.is_dark {
                    Color::from_rgba8(48, 209, 88, 255)
                } else {
                    Color::from_rgba8(34, 152, 66, 255)
                }
            }
            TelemetryTone::Warn => {
                if self.palette.is_dark {
                    Color::from_rgba8(255, 179, 64, 255)
                } else {
                    Color::from_rgba8(210, 126, 0, 255)
                }
            }
            TelemetryTone::Bad => {
                if self.palette.is_dark {
                    Color::from_rgba8(255, 69, 58, 255)
                } else {
                    Color::from_rgba8(218, 52, 44, 255)
                }
            }
        };
        let (vw, _) = measure(value, font, FontKind::Bold);
        draw_text(pm, value, rx - vw, y, font, FontKind::Bold, val_color);
    }

    fn draw_battery_bar(
        &self,
        pm: &mut Pixmap,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        pct: f32,
        fill_color: Color,
    ) {
        let s = self.scale;
        let r = 5.0 * s;
        let track_color = if self.palette.is_dark {
            Color::from_rgba8(68, 68, 76, 255)
        } else {
            Color::from_rgba8(134, 138, 148, 255)
        };
        if let Some(track) = rounded_rect(x, y, w, h, r) {
            fill_path(pm, &track, track_color);
        }
        let frac = (pct / 100.0).clamp(0.0, 1.0);
        let fill_w = w * frac;
        if fill_w >= 1.5 * s {
            let r_fill = (fill_w * 0.5).min(r);
            if let Some(fill) = rounded_rect(x, y, fill_w, h, r_fill) {
                fill_path(pm, &fill, fill_color);
            }
        }
        let pct_text = format!("{pct:.1}%");
        let font = 10.5 * s;
        let (tw, th) = measure(&pct_text, font, FontKind::Bold);
        draw_text(
            pm,
            &pct_text,
            x + (w - tw) * 0.5,
            y + (h - th) * 0.5,
            font,
            FontKind::Bold,
            Color::from_rgba8(255, 255, 255, 255),
        );
    }

    fn render_calendar(&mut self, pm: &mut Pixmap, wf: f32, hf: f32) {
        let s = self.scale;
        let pad = 14.0 * s;
        let st = unsafe { GetLocalTime() };

        let time_str = format!("{:02}:{:02}", st.wHour, st.wMinute);
        draw_text(pm, &time_str, pad, pad - 2.0 * s, 24.0 * s, FontKind::Bold, self.palette.text);

        let dow_names = [
            "Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday",
        ];
        let mon_names = [
            "January", "February", "March", "April", "May", "June", "July", "August",
            "September", "October", "November", "December",
        ];
        let dow = (st.wDayOfWeek as usize).min(6);
        let mon_idx = (st.wMonth as usize).saturating_sub(1).min(11);
        let date_sub = format!("{}, {} {} {}", dow_names[dow], st.wDay, mon_names[mon_idx], st.wYear);
        draw_text(
            pm,
            &date_sub,
            pad,
            pad + 28.0 * s,
            12.0 * s,
            FontKind::Regular,
            self.palette.text_dim,
        );

        let mut y = pad + 54.0 * s;
        if let Some(line) = rounded_rect(pad, y, wf - pad * 2.0, 1.0, 0.0) {
            fill_path(pm, &line, self.palette.border);
        }
        y += 10.0 * s;

        // Month navigation
        let cur_mon_name = mon_names[(self.cal_month as usize).saturating_sub(1).min(11)];
        let hdr_lbl = format!("{} {}", cur_mon_name, self.cal_year);
        let (hw, hh) = measure(&hdr_lbl, 13.0 * s, FontKind::Bold);
        draw_text(
            pm,
            &hdr_lbl,
            pad + 2.0 * s,
            y + (22.0 * s - hh) * 0.5,
            13.0 * s,
            FontKind::Bold,
            self.palette.text,
        );
        self.push_hit(
            pad,
            y,
            pad + hw + 8.0 * s,
            y + 22.0 * s,
            6.0 * s,
            true,
            HitAction::ResetMonth,
        );

        let prev_x = wf - pad - 48.0 * s;
        let next_x = wf - pad - 22.0 * s;
        draw_chevron(pm, prev_x + 11.0 * s, y + 11.0 * s, s, true, self.palette.text);
        self.push_hit(prev_x, y, prev_x + 22.0 * s, y + 22.0 * s, 6.0 * s, true, HitAction::PrevMonth);
        draw_chevron(pm, next_x + 11.0 * s, y + 11.0 * s, s, false, self.palette.text);
        self.push_hit(next_x, y, next_x + 22.0 * s, y + 22.0 * s, 6.0 * s, true, HitAction::NextMonth);

        y += 28.0 * s;
        let iw = wf - pad * 2.0;
        let col_w = iw / 7.0;
        let row_h = 26.0 * s;

        for (i, d) in ["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"].iter().enumerate() {
            let (dw, _) = measure(d, 10.5 * s, FontKind::Bold);
            draw_text(
                pm,
                d,
                pad + i as f32 * col_w + (col_w - dw) * 0.5,
                y,
                10.5 * s,
                FontKind::Bold,
                self.palette.text_dim,
            );
        }
        y += 18.0 * s;

        let first_wd = weekday_mon0(self.cal_year, self.cal_month, 1) as i32;
        let cur_days = days_in_month(self.cal_year, self.cal_month) as i32;
        let (prev_y, prev_m) = if self.cal_month == 1 {
            (self.cal_year - 1, 12)
        } else {
            (self.cal_year, self.cal_month - 1)
        };
        let prev_days = days_in_month(prev_y, prev_m) as i32;

        for cell in 0..42 {
            let row = cell / 7;
            let col = cell % 7;
            let cx = pad + col as f32 * col_w + col_w * 0.5;
            let cy = y + row as f32 * row_h + row_h * 0.5;

            let day_offset = cell - first_wd;
            let (day_num, is_cur_month) = if day_offset < 0 {
                (prev_days + day_offset + 1, false)
            } else if day_offset >= cur_days {
                (day_offset - cur_days + 1, false)
            } else {
                (day_offset + 1, true)
            };

            let is_today = is_cur_month
                && self.cal_year == st.wYear as i32
                && self.cal_month == st.wMonth as u32
                && day_num == st.wDay as i32;

            if is_today {
                if let Some(c) = circle(cx, cy, 11.5 * s) {
                    fill_path(pm, &c, self.palette.accent);
                }
            }

            let num_str = day_num.to_string();
            let kind = if is_today { FontKind::Bold } else { FontKind::Regular };
            let (nw, nh) = measure(&num_str, 11.5 * s, kind);
            let color = if is_today {
                Color::from_rgba8(255, 255, 255, 255)
            } else if is_cur_month {
                self.palette.text
            } else {
                let mut dim = self.palette.text_dim;
                dim.set_alpha(0.42);
                dim
            };
            draw_text(
                pm,
                &num_str,
                cx - nw * 0.5,
                cy - nh * 0.5,
                11.5 * s,
                kind,
                color,
            );
        }

        self.draw_footer_link(pm, wf, hf, "Date & Time Settings…", "ms-settings:dateandtime");
    }

    fn plugin_progress_color(&self, value: f32) -> Color {
        if value >= 0.90 {
            if self.palette.is_dark {
                Color::from_rgba8(255, 69, 58, 255)
            } else {
                Color::from_rgba8(220, 53, 69, 255)
            }
        } else if value >= 0.75 {
            if self.palette.is_dark {
                Color::from_rgba8(255, 159, 10, 255)
            } else {
                Color::from_rgba8(217, 119, 6, 255)
            }
        } else {
            self.palette.accent
        }
    }

    fn render_plugin(&mut self, pm: &mut Pixmap, wf: f32, hf: f32, plugin: &PluginSnapshot) {
        let s = self.scale;
        let pad = 12.0 * s;
        let iw = wf - pad * 2.0;
        let mut y = pad;

        let popover = plugin.payload.as_ref().and_then(|pl| pl.popover.as_ref());
        let has_tabs = popover.is_some_and(|p| !p.tabs.is_empty());

        // Missing payload / loading / error state
        if plugin.payload.is_none() {
            let title = fit_ellipsis(&plugin.name, 13.5 * s, FontKind::Bold, iw);
            draw_text(pm, &title, pad, y, 13.5 * s, FontKind::Bold, self.palette.text);
            y += 24.0 * s;
            if let Some(line) = rounded_rect(pad, y, iw, 1.0, 0.0) {
                fill_path(pm, &line, self.palette.border);
            }
            y += 10.0 * s;

            if let Some(ref err) = plugin.last_error {
                let err_color = if self.palette.is_dark {
                    Color::from_rgba8(255, 105, 97, 255)
                } else {
                    Color::from_rgba8(204, 41, 41, 255)
                };
                let fitted = fit_ellipsis(err, 11.5 * s, FontKind::Regular, iw);
                draw_text(pm, &fitted, pad, y, 11.5 * s, FontKind::Regular, err_color);
            } else {
                draw_text(
                    pm,
                    "Loading…",
                    pad,
                    y,
                    12.0 * s,
                    FontKind::Regular,
                    self.palette.text_dim,
                );
            }
            y += 24.0 * s;

            if let Some(line) = rounded_rect(pad, y, iw, 1.0, 0.0) {
                fill_path(pm, &line, self.palette.border);
            }
            y += 6.0 * s;

            let act_h = 28.0 * s;
            let ic_sz = 14.0 * s;
            plugins::draw_plugin_icon(
                pm,
                "refresh",
                &plugin.dir,
                true,
                pad + 8.0 * s,
                y + (act_h - ic_sz) * 0.5,
                ic_sz,
                self.palette.text_dim,
                None,
            );
            let (_, lh) = measure("Refresh", 12.0 * s, FontKind::Medium);
            draw_text(
                pm,
                "Refresh",
                pad + 8.0 * s + ic_sz + 8.0 * s,
                y + (act_h - lh) * 0.5,
                12.0 * s,
                FontKind::Medium,
                self.palette.text,
            );
            self.push_hit(
                pad,
                y,
                pad + iw,
                y + act_h,
                7.0 * s,
                true,
                HitAction::PluginAction {
                    plugin_id: plugin.id.clone(),
                    open_url: None,
                    action_id: Some("refresh".to_string()),
                },
            );
            return;
        }

        // Tabbed header bar
        let mut active_tab_idx = 0usize;
        if let Some(pop) = popover {
            if has_tabs {
                let n = pop.tabs.len();
                active_tab_idx = self
                    .plugin_tabs
                    .get(&plugin.id)
                    .copied()
                    .unwrap_or(0)
                    .min(n - 1);

                let bar_h = 30.0 * s;
                let bar_r = 8.5 * s;
                if let Some(bar_bg) = rounded_rect(pad, y, iw, bar_h, bar_r) {
                    fill_path(pm, &bar_bg, self.subcard_bg());
                    stroke_path(pm, &bar_bg, self.palette.border, 0.8);
                }

                let inner_pad = 2.5 * s;
                let tab_w = (iw - inner_pad * 2.0) / n as f32;
                let tab_h = bar_h - inner_pad * 2.0;
                let tab_y = y + inner_pad;

                for (ti, tab) in pop.tabs.iter().enumerate() {
                    let tx = pad + inner_pad + ti as f32 * tab_w;
                    let is_active = ti == active_tab_idx;

                    if is_active {
                        if let Some(pill) = rounded_rect(tx, tab_y, tab_w, tab_h, 6.5 * s) {
                            let fill = if self.palette.is_dark {
                                Color::from_rgba8(68, 68, 78, 255)
                            } else {
                                Color::from_rgba8(255, 255, 255, 255)
                            };
                            fill_path(pm, &pill, fill);
                            if !self.palette.is_dark {
                                stroke_path(pm, &pill, Color::from_rgba8(0, 0, 0, 18), 0.7);
                            }
                        }
                    }

                    let font = if is_active {
                        FontKind::Bold
                    } else {
                        FontKind::Medium
                    };
                    let fg = if is_active {
                        self.palette.text
                    } else {
                        self.palette.text_dim
                    };
                    let icon_sz = 12.5 * s;
                    let has_icon = tab
                        .icon
                        .as_deref()
                        .is_some_and(|ic| !ic.trim().is_empty());
                    let max_lbl_w = (tab_w - 10.0 * s - if has_icon { icon_sz + 4.0 * s } else { 0.0 })
                        .max(18.0 * s);
                    let lbl = fit_ellipsis(&tab.label, 11.5 * s, font, max_lbl_w);
                    let (lw, lh) = measure(&lbl, 11.5 * s, font);
                    let content_w = lw + if has_icon { icon_sz + 4.0 * s } else { 0.0 };
                    let mut cx = tx + (tab_w - content_w) * 0.5;
                    let cy_adj = if tab.badge_progress.is_some() {
                        -1.5 * s
                    } else {
                        0.0
                    };
                    if let Some(ref ic) = tab.icon {
                        if !ic.trim().is_empty() {
                            plugins::draw_plugin_icon(
                                pm,
                                ic,
                                &plugin.dir,
                                true,
                                cx,
                                tab_y + (tab_h - icon_sz) * 0.5 + cy_adj,
                                icon_sz,
                                fg,
                                None,
                            );
                            cx += icon_sz + 4.0 * s;
                        }
                    }
                    draw_text(
                        pm,
                        &lbl,
                        cx,
                        tab_y + (tab_h - lh) * 0.5 + cy_adj,
                        11.5 * s,
                        font,
                        fg,
                    );

                    if let Some(bp) = tab.badge_progress {
                        let clamped = bp.clamp(0.0, 1.0);
                        let bx = tx + 8.0 * s;
                        let bw = (tab_w - 16.0 * s).max(8.0 * s);
                        let bh = 2.2 * s;
                        let by = tab_y + tab_h - bh - 2.0 * s;
                        if let Some(tr) = rounded_rect(bx, by, bw, bh, bh * 0.5) {
                            let tr_col = if self.palette.is_dark {
                                Color::from_rgba8(255, 255, 255, 26)
                            } else {
                                Color::from_rgba8(0, 0, 0, 20)
                            };
                            fill_path(pm, &tr, tr_col);
                        }
                        if clamped > 0.0 {
                            let fw = (bw * clamped).max(bh);
                            if let Some(fl) = rounded_rect(bx, by, fw.min(bw), bh, bh * 0.5) {
                                fill_path(pm, &fl, self.plugin_progress_color(clamped));
                            }
                        }
                    }

                    self.push_hit(
                        tx,
                        tab_y,
                        tx + tab_w,
                        tab_y + tab_h,
                        6.5 * s,
                        !is_active,
                        HitAction::SelectPluginTab {
                            plugin_id: plugin.id.clone(),
                            tab_idx: ti,
                        },
                    );
                }

                y += bar_h + 10.0 * s;
            }
        }

        // Optional non-fatal refresh error banner when displaying cached payload
        if let Some(ref err) = plugin.last_error {
            let err_h = 20.0 * s;
            let err_bg = if self.palette.is_dark {
                Color::from_rgba8(255, 69, 58, 36)
            } else {
                Color::from_rgba8(220, 53, 69, 24)
            };
            let err_fg = if self.palette.is_dark {
                Color::from_rgba8(255, 130, 122, 255)
            } else {
                Color::from_rgba8(180, 32, 32, 255)
            };
            if let Some(box_p) = rounded_rect(pad, y, iw, err_h, 6.0 * s) {
                fill_path(pm, &box_p, err_bg);
            }
            let fitted = fit_ellipsis(err, 10.5 * s, FontKind::Regular, iw - 12.0 * s);
            let (_, eh) = measure(&fitted, 10.5 * s, FontKind::Regular);
            draw_text(
                pm,
                &fitted,
                pad + 6.0 * s,
                y + (err_h - eh) * 0.5,
                10.5 * s,
                FontKind::Regular,
                err_fg,
            );
            y += err_h + 8.0 * s;
        }

        let items: &[PluginItem] = match popover {
            Some(pop) if has_tabs => &pop.tabs[active_tab_idx].items,
            Some(pop) => &pop.items,
            None => &[],
        };

        if items.is_empty() {
            if !has_tabs {
                let title = fit_ellipsis(&plugin.name, 13.5 * s, FontKind::Bold, iw);
                draw_text(pm, &title, pad, y, 13.5 * s, FontKind::Bold, self.palette.text);
                y += 24.0 * s;
            }
            draw_text(
                pm,
                "No items",
                pad,
                y,
                12.0 * s,
                FontKind::Regular,
                self.palette.text_dim,
            );
            y += 24.0 * s;
            let act_h = 28.0 * s;
            let ic_sz = 14.0 * s;
            plugins::draw_plugin_icon(
                pm,
                "refresh",
                &plugin.dir,
                true,
                pad + 8.0 * s,
                y + (act_h - ic_sz) * 0.5,
                ic_sz,
                self.palette.text_dim,
                None,
            );
            let (_, lh) = measure("Refresh", 12.0 * s, FontKind::Medium);
            draw_text(
                pm,
                "Refresh",
                pad + 8.0 * s + ic_sz + 8.0 * s,
                y + (act_h - lh) * 0.5,
                12.0 * s,
                FontKind::Medium,
                self.palette.text,
            );
            self.push_hit(
                pad,
                y,
                pad + iw,
                y + act_h,
                7.0 * s,
                true,
                HitAction::PluginAction {
                    plugin_id: plugin.id.clone(),
                    open_url: None,
                    action_id: Some("refresh".to_string()),
                },
            );
            return;
        }

        // Scrollable item list clamped cleanly to available popover height
        let body_bottom = hf - pad;
        let avail_items_dip = ((body_bottom - y) / s).max(20.0);
        let max_off = max_plugin_scroll_offset(items, avail_items_dip);
        if self.scroll_offset > max_off {
            self.scroll_offset = max_off;
        }
        let start_idx = self.scroll_offset.min(items.len());
        let needs_scroll = max_off > 0;
        let content_w = if needs_scroll { iw - 7.0 * s } else { iw };

        let mut drawn_count = 0usize;
        for item in &items[start_idx..] {
            let item_h = plugin_item_height_dip(item) * s;
            if drawn_count > 0 && y + item_h > body_bottom + 1.0 * s {
                break;
            }
            drawn_count += 1;

            match item {
                PluginItem::Header {
                    title,
                    subtitle,
                    right,
                } => {
                    let right_w = if right.is_empty() {
                        0.0
                    } else {
                        measure(right, 11.0 * s, FontKind::Medium).0 + 8.0 * s
                    };
                    let title_max = (content_w - right_w).max(40.0 * s);
                    let t_fit = fit_ellipsis(title, 13.0 * s, FontKind::Bold, title_max);
                    draw_text(
                        pm,
                        &t_fit,
                        pad,
                        y + 2.0 * s,
                        13.0 * s,
                        FontKind::Bold,
                        self.palette.text,
                    );
                    if !right.is_empty() {
                        let (rw, _) = measure(right, 11.0 * s, FontKind::Medium);
                        draw_text(
                            pm,
                            right,
                            pad + content_w - rw,
                            y + 3.5 * s,
                            11.0 * s,
                            FontKind::Medium,
                            self.palette.text_dim,
                        );
                    }
                    if !subtitle.is_empty() {
                        let s_fit = fit_ellipsis(subtitle, 10.5 * s, FontKind::Regular, content_w);
                        draw_text(
                            pm,
                            &s_fit,
                            pad,
                            y + 20.0 * s,
                            10.5 * s,
                            FontKind::Regular,
                            self.palette.text_dim,
                        );
                    }
                }
                PluginItem::Divider => {
                    let ly = y + item_h * 0.5;
                    if let Some(line) = rounded_rect(pad, ly, content_w, 1.0, 0.0) {
                        fill_path(pm, &line, self.palette.border);
                    }
                }
                PluginItem::Progress {
                    label,
                    value,
                    left_text,
                    right_text,
                    footnote,
                } => {
                    let card_h = item_h - 6.0 * s;
                    self.draw_subcard(pm, pad, y, content_w, card_h);
                    let inner_x = pad + 10.0 * s;
                    let inner_w = (content_w - 20.0 * s).max(20.0 * s);
                    let mut py = y + 8.0 * s;

                    let l_fit = fit_ellipsis(label, 11.5 * s, FontKind::Medium, inner_w);
                    draw_text(pm, &l_fit, inner_x, py, 11.5 * s, FontKind::Medium, self.palette.text);
                    py += 17.0 * s;

                    let track_h = 6.5 * s;
                    let track_r = track_h * 0.5;
                    if let Some(track) = rounded_rect(inner_x, py, inner_w, track_h, track_r) {
                        fill_path(pm, &track, self.track_bg());
                    }
                    let v = value.clamp(0.0, 1.0);
                    if v > 0.0 {
                        let fill_w = (inner_w * v).max(track_h * 0.85).min(inner_w);
                        if let Some(fill) = rounded_rect(inner_x, py, fill_w, track_h, track_r) {
                            fill_path(pm, &fill, self.plugin_progress_color(v));
                        }
                    }
                    py += track_h + 4.5 * s;

                    if !left_text.is_empty() || !right_text.is_empty() {
                        let rw = if right_text.is_empty() {
                            0.0
                        } else {
                            measure(right_text, 10.5 * s, FontKind::Regular).0
                        };
                        if !left_text.is_empty() {
                            let lmax = (inner_w - if rw > 0.0 { rw + 8.0 * s } else { 0.0 })
                                .max(20.0 * s);
                            let lf = fit_ellipsis(left_text, 10.5 * s, FontKind::Regular, lmax);
                            draw_text(
                                pm,
                                &lf,
                                inner_x,
                                py,
                                10.5 * s,
                                FontKind::Regular,
                                self.palette.text_dim,
                            );
                        }
                        if !right_text.is_empty() {
                            draw_text(
                                pm,
                                right_text,
                                inner_x + inner_w - rw,
                                py,
                                10.5 * s,
                                FontKind::Regular,
                                self.palette.text_dim,
                            );
                        }
                        py += 15.0 * s;
                    }

                    if let Some(ref note) = footnote {
                        if !note.is_empty() {
                            let mut note_col = self.palette.text_dim;
                            note_col.set_alpha(0.75);
                            let nf = fit_ellipsis(note, 10.0 * s, FontKind::Regular, inner_w);
                            draw_text(pm, &nf, inner_x, py, 10.0 * s, FontKind::Regular, note_col);
                        }
                    }
                }
                PluginItem::Row {
                    icon,
                    label,
                    right_text,
                } => {
                    let row_h = 24.0 * s;
                    let mut lx = pad + 4.0 * s;
                    let ic_sz = 14.0 * s;
                    if let Some(ref ic) = icon {
                        if !ic.trim().is_empty() {
                            plugins::draw_plugin_icon(
                                pm,
                                ic,
                                &plugin.dir,
                                true,
                                lx,
                                y + (row_h - ic_sz) * 0.5,
                                ic_sz,
                                self.palette.text_dim,
                                None,
                            );
                            lx += ic_sz + 8.0 * s;
                        }
                    }
                    let rw = if right_text.is_empty() {
                        0.0
                    } else {
                        measure(right_text, 11.5 * s, FontKind::Regular).0 + 8.0 * s
                    };
                    let lmax = (pad + content_w - 4.0 * s - lx - rw).max(20.0 * s);
                    let lf = fit_ellipsis(label, 12.0 * s, FontKind::Regular, lmax);
                    let (_, lh) = measure(&lf, 12.0 * s, FontKind::Regular);
                    draw_text(
                        pm,
                        &lf,
                        lx,
                        y + (row_h - lh) * 0.5,
                        12.0 * s,
                        FontKind::Regular,
                        self.palette.text,
                    );
                    if !right_text.is_empty() {
                        let (raw_rw, rh) = measure(right_text, 11.5 * s, FontKind::Regular);
                        draw_text(
                            pm,
                            right_text,
                            pad + content_w - 4.0 * s - raw_rw,
                            y + (row_h - rh) * 0.5,
                            11.5 * s,
                            FontKind::Regular,
                            self.palette.text_dim,
                        );
                    }
                }
                PluginItem::Action {
                    icon,
                    label,
                    open_url,
                    action_id,
                } => {
                    let act_h = 28.0 * s;
                    let mut lx = pad + 8.0 * s;
                    let ic_sz = 14.0 * s;
                    if let Some(ref ic) = icon {
                        if !ic.trim().is_empty() {
                            plugins::draw_plugin_icon(
                                pm,
                                ic,
                                &plugin.dir,
                                true,
                                lx,
                                y + (act_h - ic_sz) * 0.5,
                                ic_sz,
                                self.palette.text_dim,
                                None,
                            );
                            lx += ic_sz + 8.0 * s;
                        }
                    }
                    let right_res = if open_url.is_some() { 16.0 * s } else { 8.0 * s };
                    let lmax = (pad + content_w - lx - right_res).max(20.0 * s);
                    let lf = fit_ellipsis(label, 12.0 * s, FontKind::Medium, lmax);
                    let (_, lh) = measure(&lf, 12.0 * s, FontKind::Medium);
                    draw_text(
                        pm,
                        &lf,
                        lx,
                        y + (act_h - lh) * 0.5,
                        12.0 * s,
                        FontKind::Medium,
                        self.palette.text,
                    );
                    if open_url.is_some() {
                        draw_chevron(
                            pm,
                            pad + content_w - 10.0 * s,
                            y + act_h * 0.5,
                            s * 0.85,
                            false,
                            self.palette.text_dim,
                        );
                    }
                    self.push_hit(
                        pad,
                        y,
                        pad + content_w,
                        y + act_h,
                        7.0 * s,
                        true,
                        HitAction::PluginAction {
                            plugin_id: plugin.id.clone(),
                            open_url: open_url.clone(),
                            action_id: action_id.clone(),
                        },
                    );
                }
            }

            y += item_h;
        }

        // Subtle scrollbar indicator when items overflow
        if needs_scroll && drawn_count > 0 {
            let track_x = wf - pad + 1.0 * s;
            let track_y = if has_tabs { pad + 40.0 * s } else { pad }
                + if plugin.last_error.is_some() {
                    28.0 * s
                } else {
                    0.0
                };
            let track_h = (body_bottom - track_y).max(24.0 * s);
            let frac_vis = (drawn_count as f32 / items.len() as f32).clamp(0.15, 1.0);
            let thumb_h = (track_h * frac_vis).max(16.0 * s);
            let pos_frac = self.scroll_offset as f32 / max_off.max(1) as f32;
            let thumb_y = track_y + (track_h - thumb_h) * pos_frac;
            if let Some(thumb) = rounded_rect(track_x, thumb_y, 3.0 * s, thumb_h, 1.5 * s) {
                let col = if self.palette.is_dark {
                    Color::from_rgba8(255, 255, 255, 68)
                } else {
                    Color::from_rgba8(0, 0, 0, 56)
                };
                fill_path(pm, &thumb, col);
            }
        }
    }
}

fn plugin_item_height_dip(item: &PluginItem) -> f32 {
    match item {
        PluginItem::Header { subtitle, .. } => {
            if subtitle.is_empty() {
                26.0
            } else {
                38.0
            }
        }
        PluginItem::Divider => 11.0,
        PluginItem::Progress {
            left_text,
            right_text,
            footnote,
            ..
        } => {
            let mut h = 8.0 + 17.0 + 11.0 + 8.0; // pad + label + bar + bottom pad
            if !left_text.is_empty() || !right_text.is_empty() {
                h += 15.0;
            }
            if footnote.as_deref().is_some_and(|s| !s.is_empty()) {
                h += 14.0;
            }
            h + 6.0 // trailing gap
        }
        PluginItem::Row { .. } => 26.0,
        PluginItem::Action { .. } => 30.0,
    }
}

fn compute_plugin_flyout_height_dip(
    plugin: &PluginSnapshot,
    active_tab_idx: usize,
    max_h_dip: f32,
) -> f32 {
    let pad: f32 = 12.0;
    if plugin.payload.is_none() {
        // Header (24) + divider (10) + status (24) + divider (6) + Refresh action (28)
        return (pad * 2.0 + 92.0).min(max_h_dip);
    }

    let popover = plugin.payload.as_ref().and_then(|pl| pl.popover.as_ref());
    let has_tabs = popover.is_some_and(|p| !p.tabs.is_empty());
    let mut h = pad * 2.0;
    if has_tabs {
        h += 40.0; // tab bar (30) + gap (10)
    }
    if plugin.last_error.is_some() {
        h += 28.0; // error banner (20) + gap (8)
    }

    let items: &[PluginItem] = match popover {
        Some(pop) if has_tabs => {
            let idx = active_tab_idx.min(pop.tabs.len() - 1);
            &pop.tabs[idx].items
        }
        Some(pop) => &pop.items,
        None => &[],
    };

    if items.is_empty() {
        if !has_tabs {
            h += 24.0;
        }
        h += 24.0 + 28.0;
    } else {
        for item in items {
            h += plugin_item_height_dip(item);
        }
    }

    h.clamp(80.0, max_h_dip)
}

fn max_plugin_scroll_offset(items: &[PluginItem], avail_h_dip: f32) -> usize {
    if items.is_empty() {
        return 0;
    }
    let total: f32 = items.iter().map(plugin_item_height_dip).sum();
    if total <= avail_h_dip + 1.0 {
        return 0;
    }
    let mut acc = 0.0;
    let mut start = items.len();
    for (idx, item) in items.iter().enumerate().rev() {
        let ih = plugin_item_height_dip(item);
        if acc + ih <= avail_h_dip + 1.0 || start == items.len() {
            acc += ih;
            start = idx;
        } else {
            break;
        }
    }
    start
}

fn visible_wifi_rows(snap: &SystemSnapshot) -> usize {
    snap.wifi_networks.iter().filter(|n| !n.connected).count()
}

fn compute_wifi_flyout_height_dip(
    snap: &SystemSnapshot,
    prompt_visible: bool,
    prompt_has_error: bool,
) -> f32 {
    if !snap.wifi_on {
        return 148.0;
    }
    let rows = visible_wifi_rows(snap).min(7).max(1) as f32;
    let conn_extra = if snap.wifi_ssid.is_some() { 58.0 } else { 0.0 };
    let prompt_extra = if prompt_visible {
        if prompt_has_error { 104.0 } else { 86.0 }
    } else {
        0.0
    };
    118.0 + conn_extra + rows * 34.0 + prompt_extra
}

fn compute_volume_flyout_height_dip(device_count: usize) -> f32 {
    let visible_devs = device_count.clamp(1, 5) as f32;
    // Header (44) + slider card (62) + "Output" label (18) + device rows + gap (8) + media card (44) + footer (34)
    210.0 + visible_devs * 32.0
}

fn read_clipboard_text() -> Option<String> {
    unsafe {
        if OpenClipboard(None).is_err() {
            return None;
        }
        let res = (|| -> Option<String> {
            let handle = GetClipboardData(CF_UNICODETEXT).ok()?;
            let hglobal = HGLOBAL(handle.0);
            let ptr = GlobalLock(hglobal) as *const u16;
            if ptr.is_null() {
                return None;
            }
            let mut len = 0usize;
            while *ptr.add(len) != 0 && len < 1024 {
                len += 1;
            }
            let s = String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len));
            let _ = GlobalUnlock(hglobal);
            Some(s)
        })();
        let _ = CloseClipboard();
        res
    }
}

fn draw_check_icon(pm: &mut Pixmap, cx: f32, cy: f32, s: f32, color: Color) {
    let mut pb = PathBuilder::new();
    pb.move_to(cx - 4.2 * s, cy + 0.2 * s);
    pb.line_to(cx - 1.2 * s, cy + 3.4 * s);
    pb.line_to(cx + 4.4 * s, cy - 3.2 * s);
    if let Some(p) = pb.finish() {
        stroke_path_round(pm, &p, color, 1.8 * s);
    }
}

/// Smoothly adapts predominantly monochrome tray icons to remain legible on light or dark flyout surfaces.
#[cfg(test)]
fn adapt_icon_for_bg(src: &Pixmap, is_dark_bg: bool) -> Option<Pixmap> {
    let mut total_w = 0.0_f32;
    let mut neutral_w = 0.0_f32;
    let mut bright_neutral_w = 0.0_f32;
    let mut dark_neutral_w = 0.0_f32;

    for px in src.data().chunks_exact(4) {
        let a = px[3];
        if a < 24 {
            continue;
        }
        let af = a as f32 / 255.0;
        let r = (px[0] as f32 / af).min(255.0);
        let g = (px[1] as f32 / af).min(255.0);
        let b = (px[2] as f32 / af).min(255.0);
        let max_c = r.max(g).max(b);
        let min_c = r.min(g).min(b);
        let lum = (r + g + b) / 3.0;

        total_w += af;
        if max_c - min_c <= 36.0 {
            neutral_w += af;
            if lum >= 185.0 {
                bright_neutral_w += af;
            } else if lum <= 75.0 {
                dark_neutral_w += af;
            }
        }
    }

    if total_w <= 0.0 || (neutral_w / total_w) < 0.65 {
        return None;
    }

    if !is_dark_bg {
        if (bright_neutral_w / total_w) < 0.55 {
            return None;
        }
    } else if (dark_neutral_w / total_w) < 0.55 {
        return None;
    }

    let mut out = src.clone();
    for px in out.data_mut().chunks_exact_mut(4) {
        let a = px[3];
        if a == 0 {
            continue;
        }
        let af = a as f32 / 255.0;
        let r = (px[0] as f32 / af).min(255.0);
        let g = (px[1] as f32 / af).min(255.0);
        let b = (px[2] as f32 / af).min(255.0);
        let max_c = r.max(g).max(b);
        let min_c = r.min(g).min(b);
        if max_c - min_c <= 44.0 {
            let lum = (r + g + b) / 3.0;
            let new_l = if !is_dark_bg {
                (36.0 + (255.0 - lum) * (184.0 / 255.0)).clamp(36.0, 220.0)
            } else {
                (236.0 - lum * (180.0 / 255.0)).clamp(56.0, 236.0)
            };
            let pm_val = (new_l * af).round().min(a as f32) as u8;
            px[0] = pm_val;
            px[1] = pm_val;
            px[2] = pm_val;
        }
    }
    Some(out)
}

fn is_leap_year(y: i32) -> bool {
    (y % 4 == 0 && y % 100 != 0) || (y % 400 == 0)
}

fn days_in_month(y: i32, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(y) {
                29
            } else {
                28
            }
        }
        _ => 30,
    }
}

/// Returns 0 = Monday .. 6 = Sunday using Sakamoto's algorithm.
fn weekday_mon0(y: i32, m: u32, d: u32) -> u32 {
    const T: [i32; 12] = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let mut y_adj = y;
    if m < 3 {
        y_adj -= 1;
    }
    let sun0 = (y_adj + y_adj / 4 - y_adj / 100 + y_adj / 400 + T[(m - 1) as usize] + d as i32)
        .rem_euclid(7) as u32;
    (sun0 + 6) % 7
}

// ============================================================================
// Vector Icon Helpers
// ============================================================================

#[derive(Clone, Copy)]
enum CcIcon {
    Wifi,
    Bluetooth,
    DarkMode,
    Power,
}

fn draw_cc_icon(pm: &mut Pixmap, cx: f32, cy: f32, s: f32, icon: CcIcon, color: Color) {
    match icon {
        CcIcon::Wifi => {
            let by = cy + 4.5 * s;
            if let Some(dot) = circle(cx, by, 1.4 * s) {
                fill_path(pm, &dot, color);
            }
            for rad in [4.2 * s, 7.6 * s] {
                let mut pb = PathBuilder::new();
                pb.move_to(cx - rad * 0.72, by - rad * 0.65);
                pb.quad_to(cx, by - rad * 1.15, cx + rad * 0.72, by - rad * 0.65);
                if let Some(arc) = pb.finish() {
                    stroke_path_round(pm, &arc, color, 1.45 * s);
                }
            }
        }
        CcIcon::Bluetooth => {
            let mut pb = PathBuilder::new();
            pb.move_to(cx - 2.6 * s, cy - 3.2 * s);
            pb.line_to(cx + 2.8 * s, cy + 2.6 * s);
            pb.line_to(cx, cy + 5.8 * s);
            pb.line_to(cx, cy - 5.8 * s);
            pb.line_to(cx + 2.8 * s, cy - 2.6 * s);
            pb.line_to(cx - 2.6 * s, cy + 3.2 * s);
            if let Some(p) = pb.finish() {
                stroke_path_round(pm, &p, color, 1.35 * s);
            }
        }
        CcIcon::DarkMode => {
            let mut pb = PathBuilder::new();
            pb.move_to(cx + 1.5 * s, cy - 5.5 * s);
            pb.cubic_to(cx - 3.8 * s, cy - 5.0 * s, cx - 5.5 * s, cy + 0.5 * s, cx - 2.0 * s, cy + 4.5 * s);
            pb.cubic_to(cx + 1.0 * s, cy + 7.0 * s, cx + 5.0 * s, cy + 4.5 * s, cx + 5.5 * s, cy + 1.8 * s);
            pb.cubic_to(cx + 1.8 * s, cy + 3.5 * s, cx - 1.8 * s, cy + 0.5 * s, cx + 1.5 * s, cy - 5.5 * s);
            pb.close();
            if let Some(p) = pb.finish() {
                fill_path(pm, &p, color);
            }
        }
        CcIcon::Power => {
            let mut pb = PathBuilder::new();
            pb.move_to(cx + 1.2 * s, cy - 6.0 * s);
            pb.line_to(cx - 3.2 * s, cy + 0.5 * s);
            pb.line_to(cx + 0.3 * s, cy + 0.5 * s);
            pb.line_to(cx - 1.2 * s, cy + 6.0 * s);
            pb.line_to(cx + 3.2 * s, cy - 0.5 * s);
            pb.line_to(cx - 0.3 * s, cy - 0.5 * s);
            pb.close();
            if let Some(p) = pb.finish() {
                fill_path(pm, &p, color);
            }
        }
    }
}

fn draw_sun_icon(pm: &mut Pixmap, cx: f32, cy: f32, s: f32, color: Color) {
    if let Some(c) = circle(cx, cy, 3.0 * s) {
        stroke_path_round(pm, &c, color, 1.25 * s);
    }
    for i in 0..8 {
        let ang = (i as f32) * std::f32::consts::FRAC_PI_4;
        let (sin_a, cos_a) = ang.sin_cos();
        let mut pb = PathBuilder::new();
        pb.move_to(cx + cos_a * 4.6 * s, cy + sin_a * 4.6 * s);
        pb.line_to(cx + cos_a * 6.5 * s, cy + sin_a * 6.5 * s);
        if let Some(ray) = pb.finish() {
            stroke_path_round(pm, &ray, color, 1.2 * s);
        }
    }
}

fn draw_speaker_icon(
    pm: &mut Pixmap,
    x: f32,
    cy: f32,
    s: f32,
    muted: bool,
    vol: f32,
    color: Color,
) {
    let mut pb = PathBuilder::new();
    pb.move_to(x + 1.0 * s, cy - 2.5 * s);
    pb.line_to(x + 4.2 * s, cy - 2.5 * s);
    pb.line_to(x + 8.0 * s, cy - 5.5 * s);
    pb.line_to(x + 8.0 * s, cy + 5.5 * s);
    pb.line_to(x + 4.2 * s, cy + 2.5 * s);
    pb.line_to(x + 1.0 * s, cy + 2.5 * s);
    pb.close();
    if let Some(body) = pb.finish() {
        fill_path(pm, &body, color);
    }
    if muted {
        let mut pb2 = PathBuilder::new();
        pb2.move_to(x + 10.5 * s, cy - 2.8 * s);
        pb2.line_to(x + 15.0 * s, cy + 2.8 * s);
        pb2.move_to(x + 15.0 * s, cy - 2.8 * s);
        pb2.line_to(x + 10.5 * s, cy + 2.8 * s);
        if let Some(xs) = pb2.finish() {
            stroke_path_round(pm, &xs, Color::from_rgba8(255, 69, 58, 255), 1.4 * s);
        }
    } else {
        if vol > 0.05 {
            let mut pb2 = PathBuilder::new();
            pb2.move_to(x + 10.5 * s, cy - 2.8 * s);
            pb2.quad_to(x + 12.8 * s, cy, x + 10.5 * s, cy + 2.8 * s);
            if let Some(w1) = pb2.finish() {
                stroke_path_round(pm, &w1, color, 1.3 * s);
            }
        }
        if vol > 0.45 {
            let mut pb3 = PathBuilder::new();
            pb3.move_to(x + 12.8 * s, cy - 4.6 * s);
            pb3.quad_to(x + 16.0 * s, cy, x + 12.8 * s, cy + 4.6 * s);
            if let Some(w2) = pb3.finish() {
                stroke_path_round(pm, &w2, color, 1.3 * s);
            }
        }
    }
}

fn draw_media_glyph(
    pm: &mut Pixmap,
    cx: f32,
    cy: f32,
    s: f32,
    act: MediaAction,
    playing: bool,
    color: Color,
) {
    match act {
        MediaAction::PlayPause => {
            if playing {
                if let Some(l) = rounded_rect(cx - 3.5 * s, cy - 4.2 * s, 2.4 * s, 8.4 * s, 0.7 * s) {
                    fill_path(pm, &l, color);
                }
                if let Some(r) = rounded_rect(cx + 1.1 * s, cy - 4.2 * s, 2.4 * s, 8.4 * s, 0.7 * s) {
                    fill_path(pm, &r, color);
                }
            } else {
                let mut pb = PathBuilder::new();
                pb.move_to(cx - 2.8 * s, cy - 4.5 * s);
                pb.line_to(cx + 4.4 * s, cy);
                pb.line_to(cx - 2.8 * s, cy + 4.5 * s);
                pb.close();
                if let Some(p) = pb.finish() {
                    fill_path(pm, &p, color);
                }
            }
        }
        MediaAction::Prev => {
            if let Some(bar) = rounded_rect(cx - 4.5 * s, cy - 3.8 * s, 1.6 * s, 7.6 * s, 0.5 * s) {
                fill_path(pm, &bar, color);
            }
            let mut pb = PathBuilder::new();
            pb.move_to(cx + 3.8 * s, cy - 3.8 * s);
            pb.line_to(cx - 2.0 * s, cy);
            pb.line_to(cx + 3.8 * s, cy + 3.8 * s);
            pb.close();
            if let Some(p) = pb.finish() {
                fill_path(pm, &p, color);
            }
        }
        MediaAction::Next => {
            if let Some(bar) = rounded_rect(cx + 2.9 * s, cy - 3.8 * s, 1.6 * s, 7.6 * s, 0.5 * s) {
                fill_path(pm, &bar, color);
            }
            let mut pb = PathBuilder::new();
            pb.move_to(cx - 3.8 * s, cy - 3.8 * s);
            pb.line_to(cx + 2.0 * s, cy);
            pb.line_to(cx - 3.8 * s, cy + 3.8 * s);
            pb.close();
            if let Some(p) = pb.finish() {
                fill_path(pm, &p, color);
            }
        }
    }
}

fn draw_chevron(pm: &mut Pixmap, cx: f32, cy: f32, s: f32, left: bool, color: Color) {
    let dir = if left { -1.0 } else { 1.0 };
    let mut pb = PathBuilder::new();
    pb.move_to(cx - 2.0 * s * dir, cy - 4.2 * s);
    pb.line_to(cx + 2.2 * s * dir, cy);
    pb.line_to(cx - 2.0 * s * dir, cy + 4.2 * s);
    if let Some(p) = pb.finish() {
        stroke_path_round(pm, &p, color, 1.45 * s);
    }
}

fn draw_refresh_icon(pm: &mut Pixmap, cx: f32, cy: f32, s: f32, color: Color) {
    let box_sz = (16.0 * s).round().max(1.0) as u32;
    let dst_x = (cx - 8.0 * s).round() as i32;
    let dst_y = (cy - 8.0 * s).round() as i32;
    let k = 4.0 * s;
    draw_ssaa_4x(pm, dst_x, dst_y, box_sz, box_sz, |hi| {
        let icx = 8.0 * k;
        let icy = 8.0 * k;
        let r = 4.8 * k;
        let mut pb = PathBuilder::new();
        add_circular_arc(&mut pb, icx, icy, r, -45.0, 240.0);
        if let Some(arc) = pb.finish() {
            stroke_path_round(hi, &arc, color, 1.45 * k);
        }

        let tip_ang = (-45.0_f32).to_radians();
        let tip_x = icx + tip_ang.cos() * r;
        let tip_y = icy + tip_ang.sin() * r;
        let a1 = (-45.0_f32 - 155.0).to_radians();
        let a2 = (-45.0_f32 - 95.0).to_radians();
        let arm = 2.8 * k;
        let mut arr = PathBuilder::new();
        arr.move_to(tip_x + a1.cos() * arm, tip_y + a1.sin() * arm);
        arr.line_to(tip_x, tip_y);
        arr.line_to(tip_x + a2.cos() * arm, tip_y + a2.sin() * arm);
        if let Some(p) = arr.finish() {
            stroke_path_round(hi, &p, color, 1.45 * k);
        }
    });
}

fn draw_taskmgr_icon(pm: &mut Pixmap, cx: f32, cy: f32, s: f32, color: Color) {
    let box_sz = (16.0 * s).round().max(1.0) as u32;
    let dst_x = (cx - 8.0 * s).round() as i32;
    let dst_y = (cy - 8.0 * s).round() as i32;
    let k = 4.0 * s;
    draw_ssaa_4x(pm, dst_x, dst_y, box_sz, box_sz, |hi| {
        if let Some(frame) = rounded_rect(1.6 * k, 2.4 * k, 12.8 * k, 11.2 * k, 2.4 * k) {
            stroke_path_round(hi, &frame, color, 1.25 * k);
        }
        let mut pb = PathBuilder::new();
        pb.move_to(3.4 * k, 8.2 * k);
        pb.line_to(5.8 * k, 8.2 * k);
        pb.line_to(7.0 * k, 5.2 * k);
        pb.line_to(8.8 * k, 10.8 * k);
        pb.line_to(10.0 * k, 8.2 * k);
        pb.line_to(12.6 * k, 8.2 * k);
        if let Some(pulse) = pb.finish() {
            stroke_path_round(hi, &pulse, color, 1.25 * k);
        }
    });
}

fn draw_gear_icon(pm: &mut Pixmap, cx: f32, cy: f32, s: f32, color: Color) {
    let box_sz = (16.0 * s).round().max(1.0) as u32;
    let dst_x = (cx - 8.0 * s).round() as i32;
    let dst_y = (cy - 8.0 * s).round() as i32;
    let k = 4.0 * s;
    draw_ssaa_4x(pm, dst_x, dst_y, box_sz, box_sz, |hi| {
        let icx = 8.0 * k;
        let icy = 8.0 * k;
        if let Some(c) = circle(icx, icy, 3.1 * k) {
            stroke_path_round(hi, &c, color, 1.35 * k);
        }
        for i in 0..8 {
            let ang = (i as f32) * std::f32::consts::FRAC_PI_4;
            let (sin_a, cos_a) = ang.sin_cos();
            let mut pb = PathBuilder::new();
            pb.move_to(icx + cos_a * 4.2 * k, icy + sin_a * 4.2 * k);
            pb.line_to(icx + cos_a * 6.2 * k, icy + sin_a * 6.2 * k);
            if let Some(tooth) = pb.finish() {
                stroke_path_round(hi, &tooth, color, 1.45 * k);
            }
        }
    });
}

fn draw_signal_bars(pm: &mut Pixmap, x: f32, cy: f32, s: f32, signal: u8, color: Color) {
    let bars = if signal >= 75 {
        4
    } else if signal >= 50 {
        3
    } else if signal >= 25 {
        2
    } else {
        1
    };
    let mut dim = color;
    dim.set_alpha(0.28);
    for i in 0..4 {
        let bh = (3.5 + i as f32 * 2.2) * s;
        let bx = x + i as f32 * 3.5 * s;
        let by = cy + 5.5 * s - bh;
        if let Some(r) = rounded_rect(bx, by, 2.3 * s, bh, 0.8 * s) {
            fill_path(pm, &r, if i < bars { color } else { dim });
        }
    }
}

fn draw_mini_battery(
    pm: &mut Pixmap,
    x: f32,
    cy: f32,
    s: f32,
    pct: u8,
    charging: bool,
    color: Color,
) {
    let bw = 18.0 * s;
    let bh = 10.0 * s;
    let by = cy - bh * 0.5;
    if let Some(out) = rounded_rect(x, by, bw, bh, 2.3 * s) {
        stroke_path(pm, &out, color, 1.1 * s);
    }
    if let Some(nub) = rounded_rect(x + bw + 1.0 * s, by + 3.0 * s, 1.6 * s, 4.0 * s, 0.7 * s) {
        fill_path(pm, &nub, color);
    }
    let frac = (pct as f32 / 100.0).clamp(0.08, 1.0);
    let fill_col = if charging {
        Color::from_rgba8(52, 199, 89, 255)
    } else if pct <= 20 {
        Color::from_rgba8(255, 69, 58, 255)
    } else {
        color
    };
    if let Some(f) = rounded_rect(x + 2.0 * s, by + 2.0 * s, (bw - 4.0 * s) * frac, bh - 4.0 * s, 1.0 * s) {
        fill_path(pm, &f, fill_col);
    }
}

fn draw_mini_battery_ssaa(
    pm: &mut Pixmap,
    x: f32,
    cy: f32,
    s: f32,
    pct: u8,
    charging: bool,
    color: Color,
) {
    let w = (22.0 * s).round().max(1.0) as u32;
    let h = (12.0 * s).round().max(1.0) as u32;
    let dst_x = x.round() as i32;
    let dst_y = (cy - 6.0 * s).round() as i32;
    let k = 4.0 * s;
    draw_ssaa_4x(pm, dst_x, dst_y, w, h, |hi| {
        let ox = 0.6 * k;
        let bw = 18.2 * k;
        let bh = 9.6 * k;
        let by = (12.0 * k - bh) * 0.5;
        if let Some(out) = rounded_rect(ox, by, bw, bh, 2.4 * k) {
            stroke_path_round(hi, &out, color, 1.15 * k);
        }
        if let Some(nub) = rounded_rect(ox + bw + 0.9 * k, by + 2.9 * k, 1.5 * k, 3.8 * k, 0.7 * k) {
            fill_path(hi, &nub, color);
        }
        let frac = (pct as f32 / 100.0).clamp(0.08, 1.0);
        let fill_col = if charging {
            Color::from_rgba8(52, 199, 89, 255)
        } else if pct <= 20 {
            Color::from_rgba8(255, 69, 58, 255)
        } else {
            color
        };
        if let Some(f) = rounded_rect(
            ox + 2.0 * k,
            by + 2.0 * k,
            (bw - 4.0 * k) * frac,
            bh - 4.0 * k,
            1.1 * k,
        ) {
            fill_path(hi, &f, fill_col);
        }
    });
}

fn draw_bt_kind_icon(
    pm: &mut Pixmap,
    cx: f32,
    cy: f32,
    s: f32,
    kind: BtDeviceKind,
    color: Color,
) {
    let box_sz = (16.0 * s).round().max(1.0) as u32;
    let dst_x = (cx - 8.0 * s).round() as i32;
    let dst_y = (cy - 8.0 * s).round() as i32;
    let k = 4.0 * s;
    draw_ssaa_4x(pm, dst_x, dst_y, box_sz, box_sz, |hi| match kind {
        BtDeviceKind::Speaker => {
            if let Some(body) = rounded_rect(4.0 * k, 2.0 * k, 8.0 * k, 12.0 * k, 2.0 * k) {
                stroke_path_round(hi, &body, color, 1.2 * k);
            }
            if let Some(top_dot) = circle(8.0 * k, 5.2 * k, 1.0 * k) {
                fill_path(hi, &top_dot, color);
            }
            if let Some(woofer) = circle(8.0 * k, 10.2 * k, 2.2 * k) {
                stroke_path_round(hi, &woofer, color, 1.1 * k);
            }
        }
        BtDeviceKind::Earbuds => {
            for side in [-1.0_f32, 1.0_f32] {
                let bx = 8.0 * k + side * 3.1 * k;
                if let Some(head) = circle(bx, 5.6 * k, 2.0 * k) {
                    stroke_path_round(hi, &head, color, 1.15 * k);
                }
                let mut pb = PathBuilder::new();
                pb.move_to(bx - side * 0.5 * k, 7.6 * k);
                pb.line_to(bx - side * 0.5 * k, 13.0 * k);
                if let Some(stem) = pb.finish() {
                    stroke_path_round(hi, &stem, color, 1.2 * k);
                }
            }
        }
        BtDeviceKind::Mouse => {
            if let Some(body) = rounded_rect(4.2 * k, 2.0 * k, 7.6 * k, 12.0 * k, 3.8 * k) {
                stroke_path_round(hi, &body, color, 1.2 * k);
            }
            let mut pb = PathBuilder::new();
            pb.move_to(8.0 * k, 4.2 * k);
            pb.line_to(8.0 * k, 6.8 * k);
            if let Some(wheel) = pb.finish() {
                stroke_path_round(hi, &wheel, color, 1.2 * k);
            }
        }
        BtDeviceKind::Keyboard => {
            if let Some(body) = rounded_rect(1.8 * k, 4.2 * k, 12.4 * k, 7.6 * k, 1.8 * k) {
                stroke_path_round(hi, &body, color, 1.2 * k);
            }
            for kx in [4.2, 6.8, 9.4, 11.8] {
                if let Some(d) = circle(kx * k, 6.8 * k, 0.7 * k) {
                    fill_path(hi, &d, color);
                }
            }
            let mut pb = PathBuilder::new();
            pb.move_to(4.8 * k, 9.5 * k);
            pb.line_to(11.2 * k, 9.5 * k);
            if let Some(space) = pb.finish() {
                stroke_path_round(hi, &space, color, 1.1 * k);
            }
        }
        BtDeviceKind::Phone => {
            if let Some(body) = rounded_rect(4.2 * k, 1.8 * k, 7.6 * k, 12.4 * k, 1.8 * k) {
                stroke_path_round(hi, &body, color, 1.2 * k);
            }
            let mut pb = PathBuilder::new();
            pb.move_to(6.6 * k, 11.8 * k);
            pb.line_to(9.4 * k, 11.8 * k);
            if let Some(bar) = pb.finish() {
                stroke_path_round(hi, &bar, color, 1.1 * k);
            }
        }
        BtDeviceKind::Generic => {
            let mut pb = PathBuilder::new();
            pb.move_to(5.2 * k, 5.2 * k);
            pb.line_to(10.8 * k, 10.4 * k);
            pb.line_to(8.0 * k, 13.2 * k);
            pb.line_to(8.0 * k, 2.8 * k);
            pb.line_to(10.8 * k, 5.6 * k);
            pb.line_to(5.2 * k, 10.8 * k);
            if let Some(p) = pb.finish() {
                stroke_path_round(hi, &p, color, 1.2 * k);
            }
        }
    });
}

fn apply_drag_at(mx: f32) {
    enum DragApply {
        Brightness(u8),
        Volume(f32),
    }
    let op = FLYOUT.with(|f| {
        let Ok(guard) = f.try_borrow() else {
            return None;
        };
        let s = guard.as_ref()?;
        match s.dragging? {
            DragTarget::Brightness => {
                let (x0, x1) = s.brightness_track?;
                let frac = ((mx - x0) / (x1 - x0).max(1.0)).clamp(0.0, 1.0);
                Some(DragApply::Brightness((frac * 100.0).round() as u8))
            }
            DragTarget::Volume => {
                let (x0, x1) = s.volume_track?;
                let frac = ((mx - x0) / (x1 - x0).max(1.0)).clamp(0.0, 1.0);
                Some(DragApply::Volume(frac))
            }
        }
    });

    if let Some(apply) = op {
        match apply {
            DragApply::Brightness(pct) => sysctrl::set_brightness(pct),
            DragApply::Volume(lvl) => {
                sysctrl::set_volume(lvl);
                menubar::on_sysctrl_updated();
            }
        }
        on_sysctrl_updated();
    }
}

fn dispatch_action(action: HitAction) {
    match action {
        HitAction::BackToControlCenter => {
            let anchor = FLYOUT.with(|f| {
                f.borrow()
                    .as_ref()
                    .map(|s| (s.anchor_cx, s.bar_bottom_y))
            });
            if let Some((cx, by)) = anchor {
                open_kind(FlyoutKind::ControlCenter, cx, by, false, false);
            }
        }
        HitAction::OpenSubFlyout(kind) => {
            let anchor = FLYOUT.with(|f| {
                f.borrow()
                    .as_ref()
                    .map(|s| (s.anchor_cx, s.bar_bottom_y))
            });
            if let Some((cx, by)) = anchor {
                open_kind(kind, cx, by, true, false);
            }
        }
        HitAction::ToggleWifiRadio => {
            let on = sysctrl::snapshot().wifi_on;
            sysctrl::set_wifi_radio(!on);
            on_sysctrl_updated();
            menubar::on_sysctrl_updated();
        }
        HitAction::ToggleBtRadio => {
            let on = sysctrl::snapshot().bt_on;
            sysctrl::set_bt_radio(!on);
            on_sysctrl_updated();
            menubar::on_sysctrl_updated();
        }
        HitAction::ToggleDarkMode => {
            let _ = sysctrl::toggle_dark_mode();
            on_sysctrl_updated();
        }
        HitAction::CyclePowerMode => {
            let _ = sysctrl::cycle_power_mode();
            on_sysctrl_updated();
        }
        HitAction::SetPowerMode(mode) => {
            sysctrl::set_power_mode(mode);
            on_sysctrl_updated();
        }
        HitAction::ToggleMute => {
            sysctrl::toggle_mute();
            on_sysctrl_updated();
            menubar::on_sysctrl_updated();
        }
        HitAction::BrightnessSlider | HitAction::VolumeSlider => {}
        HitAction::Media(act) => {
            sysctrl::media_action(act);
        }
        HitAction::RefreshWifi => {
            sysctrl::request_wifi_refresh(true);
            on_sysctrl_updated();
        }
        HitAction::RefreshBt => {
            sysctrl::request_bt_refresh();
        }
        HitAction::ConnectWifi(ssid) => {
            sysctrl::connect_wifi(ssid);
            on_sysctrl_updated();
        }
        HitAction::PromptWifiPassword { ssid, auth, cipher } => {
            sysctrl::clear_wifi_error();
            let hwnd_opt = FLYOUT.with(|f| {
                let Ok(mut g) = f.try_borrow_mut() else {
                    return None;
                };
                let s = g.as_mut()?;
                if s.wifi_prompt.as_ref().is_some_and(|p| p.ssid == ssid) {
                    s.wifi_prompt = None;
                    s.render();
                    return Some((s.win.hwnd, false));
                }
                s.wifi_prompt = Some(WifiPasswordPrompt {
                    ssid,
                    auth,
                    cipher,
                    input: TextInputState::new(),
                    show_password: false,
                    caret_on: true,
                    local_error: None,
                });
                s.render();
                Some((s.win.hwnd, true))
            });
            if let Some((hwnd, start_caret)) = hwnd_opt {
                unsafe {
                    if start_caret {
                        let _ = SetTimer(hwnd, TIMER_FLYOUT_CARET, 530, None);
                    } else {
                        let _ = KillTimer(hwnd, TIMER_FLYOUT_CARET);
                    }
                }
            }
        }
        HitAction::ToggleWifiPasswordMask => {
            FLYOUT.with(|f| {
                if let Ok(mut g) = f.try_borrow_mut() {
                    if let Some(s) = g.as_mut() {
                        if let Some(p) = s.wifi_prompt.as_mut() {
                            p.show_password = !p.show_password;
                            p.caret_on = true;
                        }
                        s.render();
                    }
                }
            });
        }
        HitAction::CancelWifiPassword => {
            cancel_wifi_prompt();
        }
        HitAction::SubmitWifiPassword => {
            submit_wifi_password();
        }
        HitAction::WifiPasswordField => {
            FLYOUT.with(|f| {
                if let Ok(mut g) = f.try_borrow_mut() {
                    if let Some(s) = g.as_mut() {
                        if let Some(p) = s.wifi_prompt.as_mut() {
                            p.caret_on = true;
                        }
                        s.render();
                    }
                }
            });
        }
        HitAction::DisconnectWifi => {
            sysctrl::disconnect_wifi();
            on_sysctrl_updated();
        }
        HitAction::SetAudioDevice(id) => {
            sysctrl::set_default_audio_device(&id);
            on_sysctrl_updated();
            menubar::on_sysctrl_updated();
        }
        HitAction::ToggleBtDevice {
            address,
            name,
            connected,
        } => {
            let snap = sysctrl::snapshot();
            if snap.bt_busy_addr != Some(address) {
                sysctrl::toggle_bt_device(address, name, connected);
                on_sysctrl_updated();
            }
        }
        HitAction::PrevMonth => {
            FLYOUT.with(|f| {
                if let Ok(mut g) = f.try_borrow_mut() {
                    if let Some(s) = g.as_mut() {
                        if s.cal_month <= 1 {
                            s.cal_month = 12;
                            s.cal_year -= 1;
                        } else {
                            s.cal_month -= 1;
                        }
                        s.render();
                    }
                }
            });
        }
        HitAction::NextMonth => {
            FLYOUT.with(|f| {
                if let Ok(mut g) = f.try_borrow_mut() {
                    if let Some(s) = g.as_mut() {
                        if s.cal_month >= 12 {
                            s.cal_month = 1;
                            s.cal_year += 1;
                        } else {
                            s.cal_month += 1;
                        }
                        s.render();
                    }
                }
            });
        }
        HitAction::ResetMonth => {
            let st = unsafe { GetLocalTime() };
            FLYOUT.with(|f| {
                if let Ok(mut g) = f.try_borrow_mut() {
                    if let Some(s) = g.as_mut() {
                        s.cal_year = st.wYear as i32;
                        s.cal_month = st.wMonth as u32;
                        s.render();
                    }
                }
            });
        }
        HitAction::SelectPluginTab { plugin_id, tab_idx } => {
            FLYOUT.with(|f| {
                if let Ok(mut g) = f.try_borrow_mut() {
                    if let Some(s) = g.as_mut() {
                        s.plugin_tabs.insert(plugin_id, tab_idx);
                        s.scroll_offset = 0;
                        s.hovered_idx = None;
                        s.render();
                    }
                }
            });
        }
        HitAction::PluginAction {
            plugin_id,
            open_url,
            action_id,
        } => {
            if let Some(url) = open_url {
                plugins::open_plugin_url(&url);
                hide();
            } else if let Some(aid) = action_id {
                if aid == "refresh" {
                    plugins::trigger_refresh(&plugin_id);
                } else {
                    plugins::trigger_action(&plugin_id, &aid);
                }
            }
        }
        HitAction::OpenUri(uri) => {
            hide();
            crate::launcher::open(uri);
        }
    }
}

fn cancel_wifi_prompt() {
    sysctrl::clear_wifi_error();
    let hwnd_opt = FLYOUT.with(|f| {
        let Ok(mut g) = f.try_borrow_mut() else {
            return None;
        };
        let s = g.as_mut()?;
        s.wifi_prompt = None;
        s.render();
        Some(s.win.hwnd)
    });
    if let Some(hwnd) = hwnd_opt {
        unsafe {
            let _ = KillTimer(hwnd, TIMER_FLYOUT_CARET);
        }
    }
}

fn submit_wifi_password() {
    let payload = FLYOUT.with(|f| {
        let Ok(mut g) = f.try_borrow_mut() else {
            return None;
        };
        let s = g.as_mut()?;
        let p = s.wifi_prompt.as_mut()?;
        if let Err(msg) = sysctrl::validate_wifi_passphrase(&p.input.text) {
            p.local_error = Some(msg.to_string());
            p.caret_on = true;
            s.render();
            return None;
        }
        p.local_error = None;
        Some((p.ssid.clone(), p.input.text.clone(), p.auth, p.cipher))
    });
    if let Some((ssid, password, auth, cipher)) = payload {
        sysctrl::connect_wifi_with_password(ssid, password, auth, cipher);
        on_sysctrl_updated();
    }
}

unsafe extern "system" fn flyout_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ACTIVATE => {
            let state = (wparam.0 & 0xFFFF) as u32;
            if state == WA_INACTIVE && !crate::is_demo_mode() {
                hide();
            }
            LRESULT(0)
        }
        WM_CHAR => {
            let has_prompt = FLYOUT.with(|f| {
                f.borrow()
                    .as_ref()
                    .is_some_and(|s| s.visible_kind == Some(FlyoutKind::Wifi) && s.wifi_prompt.is_some())
            });
            if !has_prompt {
                return DefWindowProcW(hwnd, msg, wparam, lparam);
            }
            if let Some(ch) = char::from_u32(wparam.0 as u32) {
                FLYOUT.with(|f| {
                    if let Ok(mut g) = f.try_borrow_mut() {
                        if let Some(s) = g.as_mut() {
                            if let Some(p) = s.wifi_prompt.as_mut() {
                                if ch == '\x08' {
                                    p.input.backspace();
                                    p.local_error = None;
                                    p.caret_on = true;
                                } else if ch == '\x7f' {
                                    p.input.delete_prev_word();
                                    p.local_error = None;
                                    p.caret_on = true;
                                } else if !ch.is_control() {
                                    p.input.insert_char(ch);
                                    p.local_error = None;
                                    p.caret_on = true;
                                }
                                s.render();
                            }
                        }
                    }
                });
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u16;
            let ctrl = (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
            let has_prompt = FLYOUT.with(|f| {
                f.borrow()
                    .as_ref()
                    .is_some_and(|s| s.visible_kind == Some(FlyoutKind::Wifi) && s.wifi_prompt.is_some())
            });
            if has_prompt {
                if vk == VK_ESCAPE.0 {
                    cancel_wifi_prompt();
                    return LRESULT(0);
                } else if vk == VK_RETURN.0 {
                    submit_wifi_password();
                    return LRESULT(0);
                } else if vk == VK_LEFT.0 || vk == VK_RIGHT.0 || vk == VK_HOME.0 || vk == VK_END.0 || vk == VK_DELETE.0 {
                    FLYOUT.with(|f| {
                        if let Ok(mut g) = f.try_borrow_mut() {
                            if let Some(s) = g.as_mut() {
                                if let Some(p) = s.wifi_prompt.as_mut() {
                                    if vk == VK_LEFT.0 {
                                        p.input.move_left();
                                    } else if vk == VK_RIGHT.0 {
                                        p.input.move_right();
                                    } else if vk == VK_HOME.0 {
                                        p.input.move_home();
                                    } else if vk == VK_END.0 {
                                        p.input.move_end();
                                    } else if vk == VK_DELETE.0 {
                                        p.input.delete();
                                        p.local_error = None;
                                    }
                                    p.caret_on = true;
                                    s.render();
                                }
                            }
                        }
                    });
                    return LRESULT(0);
                } else if ctrl && vk == b'V' as u16 {
                    if let Some(pasted) = read_clipboard_text() {
                        FLYOUT.with(|f| {
                            if let Ok(mut g) = f.try_borrow_mut() {
                                if let Some(s) = g.as_mut() {
                                    if let Some(p) = s.wifi_prompt.as_mut() {
                                        p.input.insert_str(&pasted);
                                        p.local_error = None;
                                        p.caret_on = true;
                                        s.render();
                                    }
                                }
                            }
                        });
                    }
                    return LRESULT(0);
                }
            }
            if vk == VK_ESCAPE.0 {
                hide();
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_FLYOUT_CARET {
                FLYOUT.with(|f| {
                    if let Ok(mut g) = f.try_borrow_mut() {
                        if let Some(s) = g.as_mut() {
                            if let Some(p) = s.wifi_prompt.as_mut() {
                                p.caret_on = !p.caret_on;
                                s.render();
                            }
                        }
                    }
                });
            } else if wparam.0 == TIMER_FLYOUT_TICK {
                let (kind, bt_should_refresh) = FLYOUT.with(|f| {
                    let Ok(mut g) = f.try_borrow_mut() else {
                        return (None, false);
                    };
                    let Some(s) = g.as_mut() else {
                        return (None, false);
                    };
                    let should = if s.visible_kind == Some(FlyoutKind::Bluetooth) {
                        s.bt_refresh_ticks = s.bt_refresh_ticks.wrapping_add(1);
                        let busy = sysctrl::snapshot().bt_busy_addr.is_some();
                        busy || s.bt_refresh_ticks % 3 == 0
                    } else {
                        false
                    };
                    (s.visible_kind, should)
                });
                match kind {
                    Some(FlyoutKind::ControlCenter) => sysctrl::request_refresh_all(),
                    Some(FlyoutKind::Wifi) => sysctrl::request_wifi_refresh(false),
                    Some(FlyoutKind::Bluetooth) => {
                        if bt_should_refresh {
                            sysctrl::request_bt_refresh();
                        } else {
                            on_sysctrl_updated();
                        }
                    }
                    Some(FlyoutKind::Volume) => {
                        sysctrl::request_audio_refresh();
                        on_sysctrl_updated();
                    }
                    Some(FlyoutKind::Battery) => sysctrl::request_battery_refresh(),
                    Some(FlyoutKind::Calendar) => on_sysctrl_updated(),
                    Some(FlyoutKind::Plugin(_)) => {}
                    None => {}
                }
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let mx = (lparam.0 as i16) as f32;
            let my = ((lparam.0 >> 16) as i16) as f32;
            let is_dragging = FLYOUT.with(|f| f.borrow().as_ref().and_then(|s| s.dragging).is_some());
            if is_dragging {
                apply_drag_at(mx);
                return LRESULT(0);
            }
            let need_track = FLYOUT.with(|f| {
                let Ok(mut g) = f.try_borrow_mut() else {
                    return false;
                };
                let Some(s) = g.as_mut() else {
                    return false;
                };
                let next_hover = s
                    .hits
                    .iter()
                    .rposition(|h| mx >= h.x0 && mx <= h.x1 && my >= h.y0 && my <= h.y1);
                if next_hover != s.hovered_idx {
                    s.hovered_idx = next_hover;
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
            FLYOUT.with(|f| {
                if let Ok(mut g) = f.try_borrow_mut() {
                    if let Some(s) = g.as_mut() {
                        s.tracking_leave = false;
                        if s.hovered_idx.take().is_some() {
                            s.render();
                        }
                    }
                }
            });
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let mx = (lparam.0 as i16) as f32;
            let my = ((lparam.0 >> 16) as i16) as f32;
            let drag = FLYOUT.with(|f| {
                let Ok(mut g) = f.try_borrow_mut() else {
                    return None;
                };
                let s = g.as_mut()?;
                let hit = s
                    .hits
                    .iter()
                    .rev()
                    .find(|h| mx >= h.x0 && mx <= h.x1 && my >= h.y0 && my <= h.y1)?;
                let tgt = match hit.action {
                    HitAction::BrightnessSlider => Some(DragTarget::Brightness),
                    HitAction::VolumeSlider => Some(DragTarget::Volume),
                    _ => None,
                }?;
                s.dragging = Some(tgt);
                Some(tgt)
            });
            if drag.is_some() {
                let _ = SetCapture(hwnd);
                apply_drag_at(mx);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let mx = (lparam.0 as i16) as f32;
            let my = ((lparam.0 >> 16) as i16) as f32;
            let was_dragging = FLYOUT.with(|f| {
                let Ok(mut g) = f.try_borrow_mut() else {
                    return false;
                };
                let Some(s) = g.as_mut() else {
                    return false;
                };
                if s.dragging.take().is_some() {
                    true
                } else {
                    false
                }
            });
            if was_dragging {
                let _ = ReleaseCapture();
                apply_drag_at(mx);
                return LRESULT(0);
            }

            let act = FLYOUT.with(|f| {
                let Ok(g) = f.try_borrow() else {
                    return None;
                };
                let s = g.as_ref()?;
                s.hits
                    .iter()
                    .rev()
                    .find(|h| mx >= h.x0 && mx <= h.x1 && my >= h.y0 && my <= h.y1)
                    .map(|h| h.action.clone())
            });
            if let Some(action) = act {
                dispatch_action(action);
            }
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            let mx = (lparam.0 as i16) as f32;
            let my = ((lparam.0 >> 16) as i16) as f32;
            let act = FLYOUT.with(|f| {
                let Ok(g) = f.try_borrow() else {
                    return None;
                };
                let s = g.as_ref()?;
                s.hits
                    .iter()
                    .rev()
                    .find(|h| mx >= h.x0 && mx <= h.x1 && my >= h.y0 && my <= h.y1)
                    .map(|h| h.action.clone())
            });
            if let Some(action) = act {
                dispatch_action(action);
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            FLYOUT.with(|f| {
                if let Ok(mut g) = f.try_borrow_mut() {
                    if let Some(s) = g.as_mut() {
                        s.dragging = None;
                    }
                }
            });
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) as i16) as i32;
            FLYOUT.with(|f| {
                if let Ok(mut g) = f.try_borrow_mut() {
                    if let Some(s) = g.as_mut() {
                        if matches!(
                            s.visible_kind,
                            Some(
                                FlyoutKind::Wifi
                                    | FlyoutKind::Bluetooth
                                    | FlyoutKind::Volume
                                    | FlyoutKind::Plugin(_)
                            )
                        ) {
                            if delta < 0 {
                                s.scroll_offset = s.scroll_offset.saturating_add(1);
                            } else if delta > 0 {
                                s.scroll_offset = s.scroll_offset.saturating_sub(1);
                            }
                            s.render();
                        }
                    }
                }
            });
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TelemetryTone {
    Default,
    Dim,
    Good,
    Warn,
    Bad,
}

struct BatteryLayout {
    has_details: bool,
    has_design_bar: bool,
    capacity_card_h: f32,
    telemetry_rows: Vec<(&'static str, String, TelemetryTone)>,
    telemetry_card_h: f32,
    total_height_dip: f32,
}

fn format_grouped_u32(val: u32) -> String {
    let digits = val.to_string();
    let len = digits.len();
    let mut out = String::with_capacity(len + len / 3);
    for (idx, ch) in digits.chars().enumerate() {
        if idx > 0 && (len - idx) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn format_capacity(val: u32, relative: bool) -> String {
    let grouped = format_grouped_u32(val);
    if relative {
        grouped
    } else {
        format!("{grouped} mWh")
    }
}

fn format_watts(rate_mw: i32) -> String {
    let watts = rate_mw.unsigned_abs() as f32 / 1000.0;
    if watts < 0.05 {
        "0.0 W".to_string()
    } else {
        format!("{watts:.1} W")
    }
}

fn battery_telemetry_rows(snap: &SystemSnapshot) -> Vec<(&'static str, String, TelemetryTone)> {
    let det = &snap.battery_details;
    if !snap.battery_present || !det.available {
        return Vec::new();
    }

    let mut rows = Vec::with_capacity(6);
    if let Some((y, m, d)) = det.manufacture_date {
        rows.push((
            "Manufacture Date",
            format!("{y:04}-{m:02}-{d:02}"),
            TelemetryTone::Default,
        ));
    }

    let cycle_val = det
        .cycle_count
        .map(format_grouped_u32)
        .unwrap_or_else(|| "N/A".to_string());
    let cycle_tone = if det.cycle_count.is_some() {
        TelemetryTone::Default
    } else {
        TelemetryTone::Dim
    };
    rows.push(("Cycle Count", cycle_val, cycle_tone));

    let status_str = det.status_label();
    let status_tone = match status_str {
        "Good" => TelemetryTone::Good,
        "Fair" => TelemetryTone::Warn,
        _ => TelemetryTone::Bad,
    };
    rows.push(("Battery Status", status_str.to_string(), status_tone));

    if let Some(temp_c) = det.temperature_c {
        rows.push((
            "Battery Temperature",
            format!("{temp_c:.1} °C"),
            TelemetryTone::Default,
        ));
    }

    if det.charging || det.rate_mw.map_or(false, |r| r > 0) {
        let rate_str = det
            .rate_mw
            .map(format_watts)
            .unwrap_or_else(|| "—".to_string());
        rows.push(("Charging with", rate_str, TelemetryTone::Default));
    } else if det.discharging || det.rate_mw.map_or(false, |r| r < 0) {
        let rate_str = det
            .rate_mw
            .map(format_watts)
            .unwrap_or_else(|| "—".to_string());
        rows.push(("Discharging with", rate_str, TelemetryTone::Default));
    } else {
        let rate_str = det
            .rate_mw
            .map(format_watts)
            .unwrap_or_else(|| "0.0 W".to_string());
        rows.push(("Power Rate", rate_str, TelemetryTone::Dim));
    }

    let adapter_online = det.power_online || snap.battery_charging;
    rows.push((
        "Power Adapter",
        if adapter_online {
            "Connected".to_string()
        } else {
            "Not connected".to_string()
        },
        if adapter_online {
            TelemetryTone::Good
        } else {
            TelemetryTone::Dim
        },
    ));

    rows
}

fn compute_battery_layout(snap: &SystemSnapshot) -> BatteryLayout {
    let det = &snap.battery_details;
    let has_details = snap.battery_present && det.available;
    let has_design_bar = has_details && det.design_capacity_mwh.is_some() && det.health_pct.is_some();
    let capacity_card_h = if !has_details {
        0.0
    } else if has_design_bar {
        116.0
    } else {
        70.0
    };
    let telemetry_rows = battery_telemetry_rows(snap);
    let telemetry_card_h = if telemetry_rows.is_empty() {
        0.0
    } else {
        14.0 + telemetry_rows.len() as f32 * 20.0
    };

    let bt_count = snap.bt_devices.iter().filter(|d| d.connected).count().min(5);
    let mut total = 12.0 + 52.0;
    if has_details {
        total += capacity_card_h + 8.0;
        if !telemetry_rows.is_empty() {
            total += telemetry_card_h + 8.0;
        }
    }
    if bt_count > 0 {
        total += 22.0 + (bt_count as f32) * 30.0;
    } else if !has_details {
        total += 4.0;
    }
    total += 20.0 + 34.0 + 14.0 + 34.0;

    BatteryLayout {
        has_details,
        has_design_bar,
        capacity_card_h,
        telemetry_rows,
        telemetry_card_h,
        total_height_dip: total,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_solid_pixmap(w: u32, h: u32, r: u8, g: u8, b: u8, a: u8) -> Pixmap {
        let mut pm = Pixmap::new(w, h).unwrap();
        let af = a as f32 / 255.0;
        let pr = (r as f32 * af).round().min(a as f32) as u8;
        let pg = (g as f32 * af).round().min(a as f32) as u8;
        let pb = (b as f32 * af).round().min(a as f32) as u8;
        for px in pm.data_mut().chunks_exact_mut(4) {
            px[0] = pr;
            px[1] = pg;
            px[2] = pb;
            px[3] = a;
        }
        pm
    }

    #[test]
    fn adapt_white_monochrome_for_light_bg_is_smooth_and_monotonic() {
        let mut pm = make_solid_pixmap(8, 1, 255, 255, 255, 255);
        // Set a descending neutral ramp across the last 3 pixels (200, 140, 80)
        for (i, lum) in [200u8, 140, 80].iter().enumerate() {
            let o = (5 + i) * 4;
            pm.data_mut()[o] = *lum;
            pm.data_mut()[o + 1] = *lum;
            pm.data_mut()[o + 2] = *lum;
            pm.data_mut()[o + 3] = 255;
        }
        let adapted = adapt_icon_for_bg(&pm, false).expect("should adapt white mono");
        let d = adapted.data();
        // Pure white -> dark charcoal (~36), darker input -> smoothly brighter output (no cliff at 150)
        assert_eq!(d[0], 36);
        let l200 = d[5 * 4];
        let l140 = d[6 * 4];
        let l80 = d[7 * 4];
        assert!(d[0] < l200 && l200 < l140 && l140 < l80);
        // Dark bg leaves white monochrome alone
        assert!(adapt_icon_for_bg(&pm, true).is_none());
    }

    #[test]
    fn adapt_black_monochrome_for_dark_bg() {
        let pm = make_solid_pixmap(4, 4, 10, 10, 10, 255);
        let adapted = adapt_icon_for_bg(&pm, true).expect("should adapt dark mono");
        assert!(adapted.data()[0] >= 220);
        assert!(adapt_icon_for_bg(&pm, false).is_none());
    }

    #[test]
    fn adapt_leaves_colored_icons_and_preserves_accents() {
        let colored = make_solid_pixmap(4, 4, 20, 120, 255, 255);
        assert!(adapt_icon_for_bg(&colored, false).is_none());
        assert!(adapt_icon_for_bg(&colored, true).is_none());

        // White monochrome with a green checkmark accent (25% green)
        let mut with_accent = make_solid_pixmap(4, 4, 255, 255, 255, 255);
        for i in 0..4 {
            let o = i * 4;
            with_accent.data_mut()[o] = 30;
            with_accent.data_mut()[o + 1] = 200;
            with_accent.data_mut()[o + 2] = 60;
            with_accent.data_mut()[o + 3] = 255;
        }
        let adapted = adapt_icon_for_bg(&with_accent, false).expect("should adapt neutral pixels");
        // Green accent untouched
        assert_eq!(&adapted.data()[0..4], &[30, 200, 60, 255]);
        // White body remapped to dark charcoal
        assert_eq!(adapted.data()[4 * 4], 36);
    }

    #[test]
    fn battery_formatting_helpers() {
        assert_eq!(format_capacity(51110, false), "51,110 mWh");
        assert_eq!(format_capacity(85, true), "85");
        assert_eq!(format_watts(0), "0.0 W");
        assert_eq!(format_watts(40), "0.0 W");
        assert_eq!(format_watts(-14_250), "14.2 W");
        assert_eq!(format_watts(45_600), "45.6 W");
    }

    #[test]
    fn battery_telemetry_rows_empty_without_battery_or_details() {
        let mut snap = SystemSnapshot::default();
        assert!(battery_telemetry_rows(&snap).is_empty());
        snap.battery_present = true;
        assert!(battery_telemetry_rows(&snap).is_empty());
    }

    #[test]
    fn battery_telemetry_rows_populates_all_fields() {
        let mut snap = SystemSnapshot::default();
        snap.battery_present = true;
        snap.battery_details = sysctrl::BatteryDetails {
            available: true,
            current_capacity_mwh: Some(35_960),
            full_charge_capacity_mwh: Some(51_110),
            design_capacity_mwh: Some(60_750),
            health_pct: Some(84.13),
            charge_pct_precise: Some(70.36),
            cycle_count: Some(133),
            manufacture_date: Some((2021, 9, 20)),
            temperature_c: Some(22.7),
            rate_mw: Some(-12_500),
            discharging: true,
            ..Default::default()
        };
        let rows = battery_telemetry_rows(&snap);
        assert_eq!(rows.len(), 6);
        assert_eq!(rows[0], ("Manufacture Date", "2021-09-20".to_string(), TelemetryTone::Default));
        assert_eq!(rows[1], ("Cycle Count", "133".to_string(), TelemetryTone::Default));
        assert_eq!(rows[2], ("Battery Status", "Good".to_string(), TelemetryTone::Good));
        assert_eq!(rows[3], ("Battery Temperature", "22.7 °C".to_string(), TelemetryTone::Default));
        assert_eq!(rows[4], ("Discharging with", "12.5 W".to_string(), TelemetryTone::Default));
        assert_eq!(rows[5], ("Power Adapter", "Not connected".to_string(), TelemetryTone::Dim));
    }

    #[test]
    fn battery_layout_heights_scale_consistently() {
        let base = SystemSnapshot::default();
        let l_base = compute_battery_layout(&base);
        assert!(!l_base.has_details);
        assert_eq!(l_base.total_height_dip, 170.0);

        let mut with_det = base.clone();
        with_det.battery_present = true;
        with_det.battery_details = sysctrl::BatteryDetails {
            available: true,
            current_capacity_mwh: Some(40_000),
            full_charge_capacity_mwh: Some(50_000),
            design_capacity_mwh: Some(60_000),
            health_pct: Some(83.3),
            charge_pct_precise: Some(80.0),
            ..Default::default()
        };
        let l_det = compute_battery_layout(&with_det);
        assert!(l_det.has_details);
        assert!(l_det.has_design_bar);
        assert_eq!(l_det.capacity_card_h, 116.0);
        // 4 rows: Cycle Count, Battery Status, Power Rate, Power Adapter
        assert_eq!(l_det.telemetry_rows.len(), 4);
        assert!(l_det.total_height_dip > l_base.total_height_dip);
    }

    #[test]
    fn text_input_state_editing_masking_and_limits() {
        let mut inp = TextInputState::new();
        inp.insert_str("hi\nworld");
        assert_eq!(inp.text, "hiworld");
        assert_eq!(inp.cursor, 7);

        inp.move_left();
        inp.move_left();
        inp.insert_char('!');
        assert_eq!(inp.text, "hiwor!ld");
        assert_eq!(inp.display_text(true), "••••••••");
        assert_eq!(inp.prefix_before_cursor(false), "hiwor!");
        assert_eq!(inp.prefix_before_cursor(true), "••••••");

        inp.backspace();
        assert_eq!(inp.text, "hiworld");
        inp.delete();
        assert_eq!(inp.text, "hiword");

        inp.move_home();
        inp.delete();
        assert_eq!(inp.text, "iword");

        inp.move_end();
        inp.insert_str(" ok");
        inp.delete_prev_word();
        assert_eq!(inp.text, "iword ");

        let mut capped = TextInputState::new();
        capped.insert_str(&"x".repeat(80));
        assert_eq!(capped.char_count(), WIFI_PASSWORD_MAX_CHARS);
        assert_eq!(capped.cursor, WIFI_PASSWORD_MAX_CHARS);
    }

    #[test]
    fn flyout_height_helpers_scale_with_prompt_and_devices() {
        let mut snap = SystemSnapshot::default();
        snap.wifi_on = false;
        assert_eq!(compute_wifi_flyout_height_dip(&snap, false, false), 148.0);

        snap.wifi_on = true;
        let base_h = compute_wifi_flyout_height_dip(&snap, false, false);
        let prompt_h = compute_wifi_flyout_height_dip(&snap, true, false);
        let err_h = compute_wifi_flyout_height_dip(&snap, true, true);
        assert!(prompt_h > base_h);
        assert!(err_h > prompt_h);

        assert_eq!(compute_volume_flyout_height_dip(0), 210.0 + 32.0);
        assert_eq!(compute_volume_flyout_height_dip(3), 210.0 + 96.0);
        assert_eq!(compute_volume_flyout_height_dip(9), 210.0 + 160.0);
    }

    #[test]
    fn control_center_layout_constants_are_symmetric_and_compact() {
        assert_eq!(CC_HEIGHT_DIP, 318.0);
        let iw = CC_WIDTH_DIP - CC_PAD_DIP * 2.0;
        let col_w = (iw - CC_GAP_DIP) * 0.5;
        assert_eq!(col_w, 145.0);
    }
}
