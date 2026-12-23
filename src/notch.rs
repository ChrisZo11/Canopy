use crate::config::{self, Config, NotchIdleStyle};
use crate::frameclock;
use crate::gfx::icons::get_exe_icon_opt;
use crate::gfx::layered::{primary_monitor_info, LayeredWindow};
use crate::gfx::shapes::{circle, fill_path, notch_shape, rounded_rect, stroke_path, stroke_path_round};
use crate::gfx::text::{draw_text, fit_ellipsis, measure, FontKind};
use crate::launcher_ui;
use crate::msg::WM_APP_RELOAD_CONFIG;
use crate::notch_lyrics::{self, LyricsStatus};
use crate::notch_tools::{self, MicState, VitalsSnapshot};
use crate::plugins::{self, PluginItem, PluginSnapshot};
use crate::sysctrl::{self, MediaAction, MediaArtwork, PowerMode, SystemSnapshot};
use crate::theme::{self, Palette};
use std::cell::RefCell;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tiny_skia::{
    Color, FilterQuality, PathBuilder, Pixmap, PixmapPaint, RadialGradient, Transform,
};
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
    VK_LBUTTON,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, GetCursorPos, GetForegroundWindow, KillTimer, PostMessageW, SetTimer,
    SetWindowPos, ShowWindow, HWND_BOTTOM, HWND_TOPMOST, MA_NOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOOWNERZORDER, SWP_NOSIZE, SW_HIDE, SW_SHOWNA, WM_CAPTURECHANGED, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_RBUTTONUP, WM_TIMER,
};

const WM_MOUSELEAVE: u32 = 0x02A3;

const TIMER_HOVER_EXPAND: usize = 70;
const TIMER_HOVER_LEAVE: usize = 71;
const TIMER_CLICK_OUTSIDE: usize = 72;
const TIMER_HUD_TIMEOUT: usize = 73;
const TIMER_TOAST_TIMEOUT: usize = 74;
const TIMER_VITALS_1S: usize = 75;
const TIMER_CALL_POLL: usize = 76;

const HOVER_EXPAND_MS: u32 = 120;
const HOVER_LEAVE_MS: u32 = 280;
const CLICK_OUTSIDE_MS: u32 = 80;
const HUD_TIMEOUT_MS: u32 = 2000;
const TOAST_TIMEOUT_MS: u32 = 2600;
const VITALS_TICK_MS: u32 = 1000;
const CALL_POLL_IDLE_MS: u32 = 2500;
const CALL_POLL_ACTIVE_MS: u32 = 1000;
const VIZ_STEP_INTERVAL: Duration = Duration::from_millis(33);

const EXPANDED_DECK_W_DIP: f32 = 536.0;
const EXPANDED_DECK_H_DIP: f32 = 192.0;
const EXPANDED_DECK_DRAWER_H_DIP: f32 = 114.0;
const SIDE_BTN_D_DIP: f32 = 34.0;
const SIDE_BTN_GAP_DIP: f32 = 12.0;
const EXPANDED_SIDE_PAD_X_DIP: f32 = 56.0;

const HUD_W_DIP: f32 = 236.0;
const HUD_H_DIP: f32 = 36.0;
const TOAST_MIN_W_DIP: f32 = 260.0;
const TOAST_MAX_W_DIP: f32 = 440.0;
const TOAST_H_DIP: f32 = 34.0;
const AUTOHIDE_STRIP_H_DIP: f32 = 3.0;

const SHADOW_PAD_X_DIP: f32 = 22.0;
const SHADOW_PAD_B_DIP: f32 = 26.0;
const COMPACT_PAD_DIP: f32 = 2.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HudKind {
    Volume { muted: bool },
    Brightness { pct: u8 },
    Battery { pct: u8, charging: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UtilityTab {
    Vitals,
    Plugins,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BottomDrawer {
    None,
    Lyrics,
    UpNext,
    Audio,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DragTarget {
    Seek,
    AudioVolume,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NotchHit {
    // Left bento card (Media)
    MediaShuffle,
    Prev,
    PlayPause,
    Next,
    MediaAudio,
    SeekBar,
    DrawerLyrics,
    DrawerUpNext,

    // Bottom drawer
    UpNextSession(usize),
    AudioMute,
    AudioVolSlider,
    AudioSourceAuto,
    AudioSource(usize),
    AudioPreferredPlayer,
    AudioIncludeOthers,

    // Right bento card header
    UtilTabVitals,
    UtilTabPlugins,
    DeckSettings,

    // Right bento card: Vitals
    VitalsPowerMode,

    // Right bento card: Plugins
    PluginPrev,
    PluginNext,
    PluginRefresh,
    PluginAction(usize),
    PluginsOpenSettings,

    // Floating side buttons
    SideWallpaper,
    SideSnip,
    SideMic,
    SideMute,
}

enum DeferredAction {
    PickWallpaperFolder,
}

#[derive(Debug, Clone, Copy)]
struct HitRect {
    kind: NotchHit,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
}

impl HitRect {
    #[inline]
    fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x0 && x <= self.x1 && y >= self.y0 && y <= self.y1
    }
}

#[derive(Debug, Clone, Copy)]
struct CardRect {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

#[derive(Debug, Clone, Copy)]
struct IslandColors {
    is_dark: bool,
    body_fill: Color,
    outer_border: Color,
    inner_rim: Option<Color>,
    card_fill: Color,
    card_border: Color,
    pill_fill: Color,
    pill_hover: Color,
    pill_active: Color,
    text: Color,
    text_dim: Color,
    track_bg: Color,
    divider: Color,
    accent: Color,
    shadow_scale: f32,
}

impl IslandColors {
    fn from_palette(palette: &Palette, accent: Color, alpha: f32) -> Self {
        let a = alpha.clamp(0.0, 1.0);

        if palette.is_dark {
            // Dark Obsidian palette
            Self {
                is_dark: true,
                body_fill: Color::from_rgba8(9, 10, 14, (244.0 * a).round() as u8),
                outer_border: Color::from_rgba8(255, 255, 255, (28.0 * a).round() as u8),
                inner_rim: None,
                card_fill: Color::from_rgba8(17, 19, 25, (220.0 * a).round() as u8),
                card_border: Color::from_rgba8(255, 255, 255, (18.0 * a).round() as u8),
                pill_fill: Color::from_rgba8(255, 255, 255, (14.0 * a).round() as u8),
                pill_hover: Color::from_rgba8(255, 255, 255, (26.0 * a).round() as u8),
                pill_active: Color::from_rgba8(255, 255, 255, (38.0 * a).round() as u8),
                text: Color::from_rgba8(255, 255, 255, (245.0 * a).round() as u8),
                text_dim: Color::from_rgba8(182, 186, 198, (215.0 * a).round() as u8),
                track_bg: Color::from_rgba8(255, 255, 255, (36.0 * a).round() as u8),
                divider: Color::from_rgba8(255, 255, 255, (18.0 * a).round() as u8),
                accent: with_alpha(accent, (245.0 * a).round() as u8),
                shadow_scale: 1.0,
            }
        } else {
            Self {
                is_dark: false,
                body_fill: Color::from_rgba8(244, 246, 250, (232.0 * a).round() as u8),
                outer_border: Color::from_rgba8(0, 0, 0, (26.0 * a).round() as u8),
                inner_rim: Some(Color::from_rgba8(255, 255, 255, (165.0 * a).round() as u8)),
                card_fill: Color::from_rgba8(255, 255, 255, (145.0 * a).round() as u8),
                card_border: Color::from_rgba8(0, 0, 0, (22.0 * a).round() as u8),
                pill_fill: Color::from_rgba8(0, 0, 0, (12.0 * a).round() as u8),
                pill_hover: Color::from_rgba8(0, 0, 0, (20.0 * a).round() as u8),
                pill_active: Color::from_rgba8(0, 0, 0, (28.0 * a).round() as u8),
                text: Color::from_rgba8(20, 22, 28, (245.0 * a).round() as u8),
                text_dim: Color::from_rgba8(88, 92, 104, (225.0 * a).round() as u8),
                track_bg: Color::from_rgba8(0, 0, 0, (26.0 * a).round() as u8),
                divider: Color::from_rgba8(0, 0, 0, (20.0 * a).round() as u8),
                accent: with_alpha(accent, (245.0 * a).round() as u8),
                shadow_scale: 0.6,
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Spring {
    val: f32,
    vel: f32,
}

impl Spring {
    fn new(val: f32) -> Self {
        Self { val, vel: 0.0 }
    }

    fn snap(&mut self, val: f32) {
        self.val = val;
        self.vel = 0.0;
    }

    /// Critically-damped analytical spring step. Clamps `dt` to `0.0..=0.05`.
    fn step(&mut self, target: f32, omega: f32, dt: f32) -> bool {
        const POS_EPS: f32 = 0.05;
        const VEL_EPS: f32 = 0.25;
        if dt <= 0.0 || !dt.is_finite() {
            return (self.val - target).abs() > POS_EPS || self.vel.abs() > VEL_EPS;
        }
        let dt = dt.min(0.05);
        let omega = omega.max(0.1);
        let x = self.val - target;
        let e = (-omega * dt).exp();
        let tmp = (self.vel + omega * x) * dt;
        self.val = target + (x + tmp) * e;
        self.vel = (self.vel - omega * tmp) * e;
        if !self.val.is_finite() || !self.vel.is_finite() {
            self.snap(target);
            return false;
        }
        if (self.val - target).abs() <= POS_EPS && self.vel.abs() <= VEL_EPS {
            self.snap(target);
            false
        } else {
            true
        }
    }

    /// Critically-damped step suited for normalized `0.0..=1.0` springs.
    fn step_unit(&mut self, target: f32, omega: f32, dt: f32) -> bool {
        const POS_EPS: f32 = 0.004;
        const VEL_EPS: f32 = 0.02;
        if dt <= 0.0 || !dt.is_finite() {
            return (self.val - target).abs() > POS_EPS || self.vel.abs() > VEL_EPS;
        }
        let dt = dt.min(0.05);
        let omega = omega.max(0.1);
        let x = self.val - target;
        let e = (-omega * dt).exp();
        let tmp = (self.vel + omega * x) * dt;
        self.val = target + (x + tmp) * e;
        self.vel = (self.vel - omega * tmp) * e;
        if !self.val.is_finite() || !self.vel.is_finite() {
            self.snap(target);
            return false;
        }
        if (self.val - target).abs() <= POS_EPS && self.vel.abs() <= VEL_EPS {
            self.snap(target);
            false
        } else {
            true
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct SplitDeckLayout {
    left_card: CardRect,
    right_card: CardRect,

    // Left card: Media
    art_x: f32,
    art_y: f32,
    art_size: f32,
    meta_x: f32,
    meta_w: f32,
    title_y: f32,
    artist_y: f32,
    viz_x: f32,
    viz_y: f32,
    elapsed_x: f32,
    rem_right_x: f32,
    progress_y: f32,
    seek_bar: HitRect,
    shuffle_btn: HitRect,
    prev_btn: HitRect,
    play_btn: HitRect,
    next_btn: HitRect,
    audio_btn: HitRect,
    drawer_pills_y: f32,
    drawer_pills_h: f32,

    // Right card: Utility header & body
    tab_vitals: HitRect,
    tab_plugins: HitRect,
    settings_btn: HitRect,
    util_cap: CardRect,
    util_body: CardRect,

    // Optional bottom drawer
    drawer_div_y: f32,
    drawer_card: CardRect,
}

fn compute_split_deck_layout(
    nx: f32,
    ny: f32,
    nw: f32,
    nh: f32,
    ear: f32,
    scale: f32,
) -> SplitDeckLayout {
    let s = scale.max(1.0);
    let inner_x = nx + ear + 12.0 * s;
    let inner_r = nx + nw - ear - 12.0 * s;
    let inner_w = (inner_r - inner_x).max(320.0 * s);

    let card_y = ny + 12.0 * s;
    let card_h = 168.0 * s;
    let col_gap = 10.0 * s;
    let avail_w = inner_w - col_gap;
    let right_w = (avail_w * 0.518).round();
    let left_w = avail_w - right_w;

    let left_card = CardRect {
        x: inner_x,
        y: card_y,
        w: left_w,
        h: card_h,
    };
    let right_card = CardRect {
        x: inner_x + left_w + col_gap,
        y: card_y,
        w: right_w,
        h: card_h,
    };

    // Left card: Media controls
    let lpad = 12.0 * s;
    let lx0 = left_card.x + lpad;
    let lx1 = left_card.x + left_card.w - lpad;

    let art_size = 48.0 * s;
    let art_x = lx0;
    let art_y = card_y + 12.0 * s;

    let viz_w = 18.0 * s;
    let viz_x = lx1 - viz_w;
    let viz_y = art_y + 16.0 * s;

    let meta_x = art_x + art_size + 10.0 * s;
    let meta_w = (viz_x - meta_x - 6.0 * s).max(40.0 * s);
    let title_y = art_y + 7.0 * s;
    let artist_y = art_y + 26.0 * s;

    let time_col_w = 32.0 * s;
    let elapsed_x = lx0;
    let rem_right_x = lx1;
    let bar_x0 = elapsed_x + time_col_w + 4.0 * s;
    let bar_x1 = (rem_right_x - time_col_w - 4.0 * s).max(bar_x0 + 24.0 * s);
    let progress_y = card_y + 72.0 * s;
    let seek_bar = HitRect {
        kind: NotchHit::SeekBar,
        x0: bar_x0,
        y0: progress_y - 7.0 * s,
        x1: bar_x1,
        y1: progress_y + 7.0 * s,
    };

    let cx = left_card.x + left_card.w * 0.5;
    let btn_cy = card_y + 104.0 * s;
    let side_half = 12.0 * s;
    let play_half = 15.0 * s;
    let inner_gap = 38.0 * s;
    let outer_gap = 74.0 * s;

    let shuffle_btn = HitRect {
        kind: NotchHit::MediaShuffle,
        x0: cx - outer_gap - side_half,
        y0: btn_cy - side_half,
        x1: cx - outer_gap + side_half,
        y1: btn_cy + side_half,
    };
    let prev_btn = HitRect {
        kind: NotchHit::Prev,
        x0: cx - inner_gap - side_half,
        y0: btn_cy - side_half,
        x1: cx - inner_gap + side_half,
        y1: btn_cy + side_half,
    };
    let play_btn = HitRect {
        kind: NotchHit::PlayPause,
        x0: cx - play_half,
        y0: btn_cy - play_half,
        x1: cx + play_half,
        y1: btn_cy + play_half,
    };
    let next_btn = HitRect {
        kind: NotchHit::Next,
        x0: cx + inner_gap - side_half,
        y0: btn_cy - side_half,
        x1: cx + inner_gap + side_half,
        y1: btn_cy + side_half,
    };
    let audio_btn = HitRect {
        kind: NotchHit::MediaAudio,
        x0: cx + outer_gap - side_half,
        y0: btn_cy - side_half,
        x1: cx + outer_gap + side_half,
        y1: btn_cy + side_half,
    };

    let drawer_pills_y = card_y + 136.0 * s;
    let drawer_pills_h = 22.0 * s;

    // Right card: Utility header & body
    let rpad = 10.0 * s;
    let rx0 = right_card.x + rpad;
    let rw = (right_card.w - 2.0 * rpad).max(120.0 * s);
    let hdr_y = card_y + 10.0 * s;
    let hdr_h = 24.0 * s;

    let set_sz = hdr_h;
    let settings_btn = HitRect {
        kind: NotchHit::DeckSettings,
        x0: rx0 + rw - set_sz,
        y0: hdr_y,
        x1: rx0 + rw,
        y1: hdr_y + set_sz,
    };

    let cap_w = (rw - set_sz - 6.0 * s).max(90.0 * s);
    let util_cap = CardRect {
        x: rx0,
        y: hdr_y,
        w: cap_w,
        h: hdr_h,
    };
    let seg_pad = 2.0 * s;
    let seg_w = (cap_w - seg_pad * 2.0) / 2.0;
    let tab_vitals = HitRect {
        kind: NotchHit::UtilTabVitals,
        x0: rx0 + seg_pad,
        y0: hdr_y + seg_pad,
        x1: rx0 + seg_pad + seg_w,
        y1: hdr_y + hdr_h - seg_pad,
    };
    let tab_plugins = HitRect {
        kind: NotchHit::UtilTabPlugins,
        x0: tab_vitals.x1,
        y0: hdr_y + seg_pad,
        x1: rx0 + cap_w - seg_pad,
        y1: hdr_y + hdr_h - seg_pad,
    };

    let util_body = CardRect {
        x: rx0,
        y: card_y + 40.0 * s,
        w: rw,
        h: 118.0 * s,
    };

    let drawer_div_y = card_y + card_h + 10.0 * s;
    let drawer_card = CardRect {
        x: inner_x,
        y: drawer_div_y + 6.0 * s,
        w: inner_w,
        h: (ny + nh - drawer_div_y - 18.0 * s).max(20.0 * s),
    };

    SplitDeckLayout {
        left_card,
        right_card,
        art_x,
        art_y,
        art_size,
        meta_x,
        meta_w,
        title_y,
        artist_y,
        viz_x,
        viz_y,
        elapsed_x,
        rem_right_x,
        progress_y,
        seek_bar,
        shuffle_btn,
        prev_btn,
        play_btn,
        next_btn,
        audio_btn,
        drawer_pills_y,
        drawer_pills_h,
        tab_vitals,
        tab_plugins,
        settings_btn,
        util_cap,
        util_body,
        drawer_div_y,
        drawer_card,
    }
}

struct DemoMedia {
    active: bool,
    pinned: bool,
    title: &'static str,
    artist: &'static str,
    album: &'static str,
    source: &'static str,
    playing: bool,
    shuffle: bool,
    position_secs: f64,
    duration_secs: f64,
    art: MediaArtwork,
}

impl DemoMedia {
    fn new() -> Self {
        Self {
            active: false,
            pinned: false,
            title: "Midnight Reverie",
            artist: "Glass Horizon",
            album: "Clear Skies",
            source: "Spotify",
            playing: true,
            shuffle: false,
            position_secs: 11.0,
            duration_secs: 220.0,
            art: generate_demo_artwork(),
        }
    }
}

struct CachedArt {
    gen: u64,
    size_px: u32,
    radius_px: i32,
    pixmap: Pixmap,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct BgCacheKey {
    win_w: u32,
    win_h: u32,
    notch_x_q: i32,
    notch_y_q: i32,
    cur_w_q: i32,
    cur_h_q: i32,
    ear_q: i32,
    br_q: i32,
    shadow_a_u8: u8,
    opacity_u8: u8,
    expand_t_u8: u8,
    is_dark: bool,
    has_media: bool,
    accent_rgba: [u8; 4],
    show_split_cards: bool,
    show_drawer_card: bool,
}

struct CachedBg {
    key: BgCacheKey,
    data: Vec<u8>,
}

struct ToastState {
    active: bool,
    title: String,
    source_exe: String,
    deadline_ms: u64,
}

impl ToastState {
    fn none() -> Self {
        Self {
            active: false,
            title: String::new(),
            source_exe: String::new(),
            deadline_ms: 0,
        }
    }
}

struct NotchState {
    win: LayeredWindow,
    core_hwnd: HWND,
    cfg: Config,
    palette: Palette,
    scale: f32,
    mon_left: i32,
    mon_top: i32,
    mon_w: i32,
    mon_h: i32,

    snap: SystemSnapshot,
    demo: DemoMedia,

    // Mode & drawer state
    expanded: bool,
    utility_tab: UtilityTab,
    bottom_drawer: BottomDrawer,
    hud_active: bool,
    hud_kind: HudKind,
    hud_deadline_ms: u64,
    toast: ToastState,
    fullscreen_lowered: bool,
    visible: bool,
    hovered_strip: bool,
    tracking_leave: bool,
    hovered_hit: Option<NotchHit>,
    hits: Vec<HitRect>,
    notch_rect_local: [f32; 4],
    win_x: i32,
    win_y: i32,
    win_w: i32,
    win_h: i32,
    prev_fg_hwnd: isize,
    last_lbutton_down: bool,
    dragging: Option<(DragTarget, HitRect)>,

    // Cached utility data (refreshed on open/tab-switch/change, zero polling when idle)
    mic_cache: MicState,
    vitals_cache: VitalsSnapshot,
    cpu_hist: [f32; 24],
    ram_hist: [f32; 24],
    vitals_hist_len: usize,
    vitals_tick_count: u32,
    plugins_cache: Vec<PluginSnapshot>,
    selected_plugin_idx: usize,
    last_lyrics_track_key: String,

    // Active timers
    timer_expand: bool,
    timer_leave: bool,
    timer_outside: bool,
    timer_hud: bool,
    timer_toast: bool,
    timer_vitals: bool,
    active_call: Option<notch_tools::ActiveCall>,
    call_miss_count: u8,
    timer_call_ms: u32,

    // Springs
    cur_w: Spring,
    cur_h: Spring,
    cur_ear: Spring,
    cur_bottom_r: Spring,
    cur_expand_t: Spring,
    cur_hud_t: Spring,
    cur_toast_t: Spring,
    cur_shadow_a: Spring,
    cur_opacity: Spring,
    cur_hud_val: Spring,

    // Visualizer & timing
    viz_bars: [f32; 5],
    viz_phase: f32,
    last_frame: Option<Instant>,
    last_viz_step: Option<Instant>,
    last_audio_peak: (f32, [f32; 2]),
    needs_render: bool,

    // Reusable render buffer & static backdrop cache
    pixmap: Option<Pixmap>,
    bg_cache: Option<CachedBg>,

    // State transition detection (skip initial snapshot)
    seen_initial_snapshot: bool,
    last_battery_present: bool,
    last_battery_charging: bool,
    last_battery_low_notified: bool,
    last_brightness: u8,
    last_media_playing: bool,

    // Cached rounded album art
    art_compact: Option<CachedArt>,
    art_expanded: Option<CachedArt>,
}

thread_local! {
    static NOTCH: RefCell<Option<NotchState>> = const { RefCell::new(None) };
}

// ============================================================================
// Pure helpers
// ============================================================================

/// Returns the horizontal center width (in physical pixels) that the Menu Bar should
/// reserve so left/right items never collide with the Dynamic Notch.
pub fn reserved_center_width_px(cfg: &Config, scale: f32) -> f32 {
    if !cfg.notch.enabled || cfg.notch.idle_style == NotchIdleStyle::AutoHide {
        return 0.0;
    }
    let min_w = if cfg.notch.show_media { 236 } else { 188 };
    let w = cfg.notch.width.clamp(130, 320).max(min_w) as f32;
    (w + 24.0) * scale
}

fn parse_hex_color(s: &str) -> Option<[u8; 3]> {
    let trimmed = s.trim();
    if trimmed.len() != 7 || !trimmed.starts_with('#') {
        return None;
    }
    let r = u8::from_str_radix(&trimmed[1..3], 16).ok()?;
    let g = u8::from_str_radix(&trimmed[3..5], 16).ok()?;
    let b = u8::from_str_radix(&trimmed[5..7], 16).ok()?;
    Some([r, g, b])
}

fn format_duration_mmss(secs: f64) -> String {
    if !secs.is_finite() || secs <= 0.0 {
        return "0:00".to_string();
    }
    let total = secs.floor() as u64;
    if total >= 3600 {
        let h = total / 3600;
        let m = (total % 3600) / 60;
        let s = total % 60;
        format!("{h}:{m:02}:{s:02}")
    } else {
        let m = total / 60;
        let s = total % 60;
        format!("{m}:{s:02}")
    }
}

fn format_remaining_mmss(position_secs: f64, duration_secs: f64) -> String {
    if !duration_secs.is_finite() || duration_secs <= 0.0 {
        return "--:--".to_string();
    }
    let pos = if position_secs.is_finite() {
        position_secs.max(0.0).min(duration_secs)
    } else {
        0.0
    };
    let rem = (duration_secs - pos).max(0.0);
    format!("-{}", format_duration_mmss(rem))
}

fn compute_toast_width_dip(text_w_dip: f32, has_icon: bool) -> f32 {
    let icon_pad = if has_icon { 26.0 } else { 0.0 };
    (text_w_dip + 34.0 + icon_pad).clamp(TOAST_MIN_W_DIP, TOAST_MAX_W_DIP)
}

fn compact_height_dip(cfg: &Config) -> f32 {
    if cfg.notch.height == 0 {
        cfg.menu_bar.height.max(26) as f32
    } else {
        cfg.notch.height.clamp(24, 48) as f32
    }
}

fn compact_width_dip(cfg: &Config) -> f32 {
    cfg.notch.width.clamp(130, 320) as f32
}

fn window_pad_dip(expand_t: f32, expanded: bool, show_shadow: bool) -> (f32, f32) {
    if expanded || expand_t >= 0.01 || show_shadow {
        (SHADOW_PAD_X_DIP, SHADOW_PAD_B_DIP)
    } else {
        (COMPACT_PAD_DIP, COMPACT_PAD_DIP)
    }
}

#[allow(clippy::too_many_arguments)]
fn stable_window_size_dip(
    expanded: bool,
    expand_t: f32,
    cur_w_dip: f32,
    cur_h_dip: f32,
    drawer_open: bool,
    target_w_dip: f32,
    target_h_dip: f32,
    hud_or_toast_active: bool,
    hud_or_toast_animating: bool,
    prev_win_px: (i32, i32),
    scale: f32,
    is_pill: bool,
) -> (i32, i32) {
    let pill_offset = if is_pill { 4.0 } else { 0.0 };
    if expanded || expand_t > 0.004 {
        let env_w_dip = EXPANDED_DECK_W_DIP.max(cur_w_dip).max(target_w_dip);
        let drawer_active = drawer_open || cur_h_dip > (EXPANDED_DECK_H_DIP + 1.0);
        let env_h_dip = EXPANDED_DECK_H_DIP
            + if drawer_active {
                EXPANDED_DECK_DRAWER_H_DIP
            } else {
                0.0
            };
        let w = ((env_w_dip + 2.0 * EXPANDED_SIDE_PAD_X_DIP) * scale).ceil().max(1.0) as i32;
        let h = ((env_h_dip + pill_offset + SHADOW_PAD_B_DIP) * scale)
            .ceil()
            .max(1.0) as i32;
        return (w, h);
    }
    if !hud_or_toast_active && hud_or_toast_animating && prev_win_px.0 > 1 && prev_win_px.1 > 1 {
        return prev_win_px;
    }
    let show_shadow = hud_or_toast_active || hud_or_toast_animating;
    let (pad_x_dip, pad_b_dip) = window_pad_dip(expand_t, expanded, show_shadow);
    let max_w = cur_w_dip.max(target_w_dip);
    let max_h = cur_h_dip.max(target_h_dip);
    let w = ((max_w + 2.0 * pad_x_dip) * scale).ceil().max(1.0) as i32;
    let h = ((max_h + pill_offset + pad_b_dip) * scale).ceil().max(1.0) as i32;
    (w, h)
}

fn blend_rgba(base: Color, tint: Color, factor: f32) -> Color {
    let t = factor.clamp(0.0, 1.0);
    let inv = 1.0 - t;
    let r = ((base.red() * inv + tint.red() * t) * 255.0).round().clamp(0.0, 255.0) as u8;
    let g = ((base.green() * inv + tint.green() * t) * 255.0).round().clamp(0.0, 255.0) as u8;
    let b = ((base.blue() * inv + tint.blue() * t) * 255.0).round().clamp(0.0, 255.0) as u8;
    let a = (base.alpha() * 255.0).round().clamp(0.0, 255.0) as u8;
    Color::from_rgba8(r, g, b, a)
}

fn color_to_rgba8(c: Color) -> [u8; 4] {
    [
        (c.red() * 255.0).round().clamp(0.0, 255.0) as u8,
        (c.green() * 255.0).round().clamp(0.0, 255.0) as u8,
        (c.blue() * 255.0).round().clamp(0.0, 255.0) as u8,
        (c.alpha() * 255.0).round().clamp(0.0, 255.0) as u8,
    ]
}

fn tune_accent_for_surface(rgb: [u8; 3], is_dark: bool) -> Color {
    let lum = 0.2126 * rgb[0] as f32 + 0.7152 * rgb[1] as f32 + 0.0722 * rgb[2] as f32;
    if is_dark && lum < 95.0 {
        let lift = ((95.0 - lum) / 255.0).clamp(0.15, 0.55);
        let r = (rgb[0] as f32 + (255.0 - rgb[0] as f32) * lift)
            .round()
            .clamp(0.0, 255.0) as u8;
        let g = (rgb[1] as f32 + (255.0 - rgb[1] as f32) * lift)
            .round()
            .clamp(0.0, 255.0) as u8;
        let b = (rgb[2] as f32 + (255.0 - rgb[2] as f32) * lift)
            .round()
            .clamp(0.0, 255.0) as u8;
        Color::from_rgba8(r, g, b, 255)
    } else if !is_dark && lum > 155.0 {
        let factor = (145.0 / lum).clamp(0.45, 0.85);
        let r = (rgb[0] as f32 * factor).round().clamp(0.0, 255.0) as u8;
        let g = (rgb[1] as f32 * factor).round().clamp(0.0, 255.0) as u8;
        let b = (rgb[2] as f32 * factor).round().clamp(0.0, 255.0) as u8;
        Color::from_rgba8(r, g, b, 255)
    } else {
        Color::from_rgba8(rgb[0], rgb[1], rgb[2], 255)
    }
}

fn with_alpha(c: Color, alpha: u8) -> Color {
    Color::from_rgba8(
        (c.red() * 255.0).round().clamp(0.0, 255.0) as u8,
        (c.green() * 255.0).round().clamp(0.0, 255.0) as u8,
        (c.blue() * 255.0).round().clamp(0.0, 255.0) as u8,
        alpha,
    )
}

fn ios_green() -> Color {
    Color::from_rgba8(48, 209, 88, 255)
}

fn generate_demo_artwork() -> MediaArtwork {
    let size = 128u32;
    let mut rgba = vec![0u8; (size * size * 4) as usize];
    for y in 0..size {
        for x in 0..size {
            let u = x as f32 / (size - 1) as f32;
            let v = y as f32 / (size - 1) as f32;
            let glow = ((u - 0.72).powi(2) + (v - 0.28).powi(2)).sqrt();
            let orb = (1.0 - (glow / 0.65)).clamp(0.0, 1.0).powi(2);
            let wave = ((u * 5.0 + v * 2.5).sin() * 0.5 + 0.5) * 0.14;

            let r = (36.0 + u * 96.0 + v * 52.0 + orb * 135.0 + wave * 40.0).clamp(0.0, 255.0) as u8;
            let g = (38.0 + (1.0 - v) * 86.0 + orb * 72.0 + wave * 35.0).clamp(0.0, 255.0) as u8;
            let b = (92.0 + (1.0 - u) * 90.0 + v * 28.0 + wave * 45.0).clamp(0.0, 255.0) as u8;
            let i = ((y * size + x) * 4) as usize;
            rgba[i] = r;
            rgba[i + 1] = g;
            rgba[i + 2] = b;
            rgba[i + 3] = 255;
        }
    }
    MediaArtwork {
        width: size,
        height: size,
        rgba: Arc::new(rgba),
        accent_rgb: [10, 132, 255],
        gen: u64::MAX - 1,
    }
}

fn build_rounded_art_pixmap(art: &MediaArtwork, size_px: u32, radius: f32) -> Option<Pixmap> {
    if size_px == 0 || art.width == 0 || art.height == 0 {
        return None;
    }
    let expected = (art.width as usize)
        .checked_mul(art.height as usize)?
        .checked_mul(4)?;
    if art.rgba.len() < expected {
        return None;
    }
    let mut src = Pixmap::new(art.width, art.height)?;
    src.data_mut().copy_from_slice(&art.rgba[..expected]);

    let mut scaled = Pixmap::new(size_px, size_px)?;
    let sx = size_px as f32 / art.width as f32;
    let sy = size_px as f32 / art.height as f32;
    let cover = sx.max(sy);
    let draw_w = art.width as f32 * cover;
    let draw_h = art.height as f32 * cover;
    let tx = (size_px as f32 - draw_w) * 0.5;
    let ty = (size_px as f32 - draw_h) * 0.5;
    let paint = PixmapPaint {
        quality: FilterQuality::Bilinear,
        ..Default::default()
    };
    scaled.draw_pixmap(
        0,
        0,
        src.as_ref(),
        &paint,
        Transform::from_scale(cover, cover).post_translate(tx, ty),
        None,
    );

    let mask_path = rounded_rect(0.0, 0.0, size_px as f32, size_px as f32, radius)?;
    let mut mask = Pixmap::new(size_px, size_px)?;
    fill_path(&mut mask, &mask_path, Color::from_rgba8(255, 255, 255, 255));

    let sdata = scaled.data_mut();
    let mdata = mask.data();
    for i in (0..sdata.len()).step_by(4) {
        let ma = mdata[i + 3] as u32;
        if ma == 255 {
            continue;
        }
        if ma == 0 {
            sdata[i] = 0;
            sdata[i + 1] = 0;
            sdata[i + 2] = 0;
            sdata[i + 3] = 0;
        } else {
            sdata[i] = ((sdata[i] as u32 * ma + 127) / 255) as u8;
            sdata[i + 1] = ((sdata[i + 1] as u32 * ma + 127) / 255) as u8;
            sdata[i + 2] = ((sdata[i + 2] as u32 * ma + 127) / 255) as u8;
            sdata[i + 3] = ((sdata[i + 3] as u32 * ma + 127) / 255) as u8;
        }
    }
    Some(scaled)
}

// ============================================================================
// Public API
// ============================================================================

pub fn init(cfg: &Config, core_hwnd: HWND) -> Result<(), String> {
    let win = LayeredWindow::create(
        w!("CanopyNotch"),
        w!("Canopy Notch"),
        false,
        Some(notch_wndproc),
    )?;

    let (mon_left, mon_top, mon_w, mon_h, scale) = primary_monitor_info();
    let palette = theme::current_palette(&cfg.theme);
    let snap = sysctrl::snapshot();

    let initial_w = compact_width_dip(cfg) * scale;
    let initial_h = if cfg.notch.idle_style == NotchIdleStyle::AutoHide {
        AUTOHIDE_STRIP_H_DIP * scale
    } else {
        compact_height_dip(cfg) * scale
    };
    let initial_ear = match cfg.notch.idle_style {
        NotchIdleStyle::Notch => 9.0 * scale,
        NotchIdleStyle::Pill | NotchIdleStyle::AutoHide => 0.0,
    };
    let initial_br = match cfg.notch.idle_style {
        NotchIdleStyle::Notch => 10.0 * scale,
        NotchIdleStyle::Pill => (compact_height_dip(cfg) * 0.5) * scale,
        NotchIdleStyle::AutoHide => 0.0,
    };
    let initial_op = if cfg.notch.idle_style == NotchIdleStyle::AutoHide {
        0.0
    } else {
        1.0
    };

    let mut st = NotchState {
        win,
        core_hwnd,
        cfg: cfg.clone(),
        palette,
        scale,
        mon_left,
        mon_top,
        mon_w,
        mon_h,
        snap: snap.clone(),
        demo: DemoMedia::new(),
        expanded: false,
        utility_tab: UtilityTab::Vitals,
        bottom_drawer: BottomDrawer::None,
        hud_active: false,
        hud_kind: HudKind::Volume { muted: snap.muted },
        hud_deadline_ms: 0,
        toast: ToastState::none(),
        fullscreen_lowered: false,
        visible: false,
        hovered_strip: false,
        tracking_leave: false,
        hovered_hit: None,
        hits: Vec::new(),
        notch_rect_local: [0.0; 4],
        win_x: 0,
        win_y: mon_top,
        win_w: 1,
        win_h: 1,
        prev_fg_hwnd: 0,
        last_lbutton_down: false,
        dragging: None,
        mic_cache: notch_tools::cached_mic_state(),
        vitals_cache: notch_tools::sample_vitals(),
        cpu_hist: [0.0; 24],
        ram_hist: [0.0; 24],
        vitals_hist_len: 0,
        vitals_tick_count: 0,
        plugins_cache: Vec::new(),
        selected_plugin_idx: 0,
        last_lyrics_track_key: String::new(),
        timer_expand: false,
        timer_leave: false,
        timer_outside: false,
        timer_hud: false,
        timer_toast: false,
        timer_vitals: false,
        active_call: None,
        call_miss_count: 0,
        timer_call_ms: 0,
        cur_w: Spring::new(initial_w),
        cur_h: Spring::new(initial_h),
        cur_ear: Spring::new(initial_ear),
        cur_bottom_r: Spring::new(initial_br),
        cur_expand_t: Spring::new(0.0),
        cur_hud_t: Spring::new(0.0),
        cur_toast_t: Spring::new(0.0),
        cur_shadow_a: Spring::new(0.0),
        cur_opacity: Spring::new(initial_op),
        cur_hud_val: Spring::new(snap.volume.clamp(0.0, 1.0)),
        viz_bars: [0.18; 5],
        viz_phase: 0.0,
        last_frame: None,
        last_viz_step: None,
        last_audio_peak: (0.0, [0.0, 0.0]),
        needs_render: false,
        pixmap: None,
        bg_cache: None,
        seen_initial_snapshot: false,
        last_battery_present: snap.battery_present,
        last_battery_charging: snap.battery_charging,
        last_battery_low_notified: snap.battery_present && !snap.battery_charging && snap.battery_pct <= 20,
        last_brightness: snap.brightness,
        last_media_playing: snap.media_playing,
        art_compact: None,
        art_expanded: None,
    };

    let initial_vit = st.vitals_cache;
    st.push_vitals_history(initial_vit);

    if st.cfg.notch.enabled {
        st.sync_targets_snap();
        st.sync_call_timer();
        st.render(false);
        st.show_no_activate();
        st.ensure_above_menubar_inner();
        if st.should_animate_continuously() {
            frameclock::set_animating(true);
        }
    } else {
        st.hide();
    }

    NOTCH.with(|c| {
        *c.borrow_mut() = Some(st);
    });
    Ok(())
}

pub fn destroy() {
    NOTCH.with(|c| {
        if let Some(mut st) = c.borrow_mut().take() {
            st.kill_all_timers();
        }
    });
}

pub fn apply_config(cfg: &Config, core_hwnd: HWND) {
    let mut should_anim = false;
    NOTCH.with(|c| {
        let Ok(mut guard) = c.try_borrow_mut() else {
            return;
        };
        let Some(st) = guard.as_mut() else {
            return;
        };
        st.core_hwnd = core_hwnd;
        let was_enabled = st.cfg.notch.enabled;
        st.cfg = cfg.clone();
        st.palette = theme::current_palette(&cfg.theme);
        st.bg_cache = None;

        if !st.cfg.notch.enabled {
            st.collapse_immediate();
            st.hud_active = false;
            st.toast.active = false;
            st.demo.active = false;
            st.demo.pinned = false;
            st.kill_all_timers();
            st.hide();
            return;
        }

        if !st.cfg.notch.show_hud && st.hud_active {
            st.hud_active = false;
            st.kill_timer_hud();
        }
        if !st.cfg.notch.show_lyrics && st.bottom_drawer == BottomDrawer::Lyrics {
            st.bottom_drawer = BottomDrawer::None;
        }
        if !st.cfg.notch.expand_on_hover && st.timer_expand {
            st.kill_timer_expand();
        }

        if !st.fullscreen_lowered {
            if !was_enabled || !st.visible {
                st.sync_targets_snap();
                st.show_no_activate();
            }
            st.sync_vitals_timer();
            st.sync_call_timer();
            st.render(false);
            st.ensure_above_menubar_inner();
            should_anim = st.is_moving_or_active();
            if should_anim {
                st.last_frame = None;
            }
        }
    });
    if should_anim {
        frameclock::set_animating(true);
    }
}

pub fn on_frame() -> bool {
    NOTCH.with(|c| {
        let Ok(mut guard) = c.try_borrow_mut() else {
            return false;
        };
        let Some(st) = guard.as_mut() else {
            return false;
        };
        st.step_frame()
    })
}

pub fn on_async_update() {
    NOTCH.with(|c| {
        let Ok(mut guard) = c.try_borrow_mut() else {
            return;
        };
        let Some(st) = guard.as_mut() else {
            return;
        };
        if !st.cfg.notch.enabled || st.fullscreen_lowered {
            return;
        }
        if st.expanded && st.bottom_drawer == BottomDrawer::Lyrics {
            st.render(false);
        }
    });
}

pub fn on_plugins_updated() {
    let mut should_anim = false;
    NOTCH.with(|c| {
        let Ok(mut guard) = c.try_borrow_mut() else {
            return;
        };
        let Some(st) = guard.as_mut() else {
            return;
        };
        if !st.cfg.notch.enabled
            || st.fullscreen_lowered
            || !st.expanded
            || st.utility_tab != UtilityTab::Plugins
        {
            return;
        }
        st.plugins_cache = plugins::snapshot();
        if st.selected_plugin_idx >= st.plugins_cache.len() {
            st.selected_plugin_idx = 0;
        }
        st.needs_render = true;
        should_anim = true;
    });
    if should_anim {
        frameclock::set_animating(true);
    }
}

pub fn on_sysctrl_updated() {
    let mut should_anim = false;
    NOTCH.with(|c| {
        let Ok(mut guard) = c.try_borrow_mut() else {
            return;
        };
        let Some(st) = guard.as_mut() else {
            return;
        };
        let snap = sysctrl::snapshot();
        let had_initial = st.seen_initial_snapshot;
        let prev_playing = st.last_media_playing;
        let prev_bat_present = st.last_battery_present;
        let prev_bat_chg = st.last_battery_charging;
        let prev_bright = st.last_brightness;

        st.snap = snap.clone();
        st.seen_initial_snapshot = true;
        st.last_battery_present = snap.battery_present;
        st.last_battery_charging = snap.battery_charging;
        st.last_brightness = snap.brightness;
        st.last_media_playing = snap.media_playing;

        if snap.battery_charging {
            st.last_battery_low_notified = false;
        }

        if snap.media_available && st.demo.active {
            st.demo.active = false;
            st.demo.pinned = false;
        }

        if had_initial && st.cfg.notch.enabled && st.cfg.notch.show_hud && !st.fullscreen_lowered {
            if snap.battery_present && prev_bat_present && snap.battery_charging != prev_bat_chg {
                st.start_hud(
                    HudKind::Battery {
                        pct: snap.battery_pct,
                        charging: snap.battery_charging,
                    },
                    snap.battery_pct as f32 / 100.0,
                );
            } else if snap.battery_present
                && !snap.battery_charging
                && snap.battery_pct <= 20
                && !st.last_battery_low_notified
            {
                st.last_battery_low_notified = true;
                st.start_hud(
                    HudKind::Battery {
                        pct: snap.battery_pct,
                        charging: false,
                    },
                    snap.battery_pct as f32 / 100.0,
                );
            } else if snap.brightness_available
                && (snap.brightness as i32 - prev_bright as i32).abs() > 1
            {
                st.start_hud(
                    HudKind::Brightness {
                        pct: snap.brightness,
                    },
                    snap.brightness as f32 / 100.0,
                );
            }
        }

        st.ensure_art_caches();
        if st.expanded && st.bottom_drawer == BottomDrawer::Lyrics {
            st.maybe_request_lyrics();
        }

        if st.cfg.notch.enabled && !st.fullscreen_lowered {
            if snap.media_playing != prev_playing || st.expanded || st.hud_active || st.toast.active {
                st.needs_render = true;
                should_anim = true;
            } else {
                st.render(false);
                should_anim = st.is_moving_or_active();
            }
        }
    });
    if should_anim {
        frameclock::set_animating(true);
    }
}

pub fn on_theme_changed() {
    NOTCH.with(|c| {
        let Ok(mut guard) = c.try_borrow_mut() else {
            return;
        };
        let Some(st) = guard.as_mut() else {
            return;
        };
        st.palette = theme::current_palette(&st.cfg.theme);
        st.bg_cache = None;
        if st.cfg.notch.enabled && !st.fullscreen_lowered {
            st.render(false);
        }
    });
}

pub fn on_display_changed() {
    let mut should_anim = false;
    NOTCH.with(|c| {
        let Ok(mut guard) = c.try_borrow_mut() else {
            return;
        };
        let Some(st) = guard.as_mut() else {
            return;
        };
        let (ml, mt, mw, mh, scale) = primary_monitor_info();
        st.mon_left = ml;
        st.mon_top = mt;
        st.mon_w = mw;
        st.mon_h = mh;
        st.scale = scale;
        st.art_compact = None;
        st.art_expanded = None;
        st.bg_cache = None;
        if st.cfg.notch.enabled && !st.fullscreen_lowered {
            st.sync_targets_snap();
            st.render(false);
            st.ensure_above_menubar_inner();
            should_anim = st.is_moving_or_active();
        }
    });
    if should_anim {
        frameclock::set_animating(true);
    }
}

pub fn set_fullscreen_lowered(lowered: bool) {
    let mut should_anim = false;
    NOTCH.with(|c| {
        let Ok(mut guard) = c.try_borrow_mut() else {
            return;
        };
        let Some(st) = guard.as_mut() else {
            return;
        };
        if st.fullscreen_lowered == lowered {
            return;
        }
        st.fullscreen_lowered = lowered;
        if lowered {
            st.collapse_immediate();
            st.hud_active = false;
            st.toast.active = false;
            st.kill_all_timers();
            st.hide();
            unsafe {
                let _ = SetWindowPos(
                    st.win.hwnd,
                    HWND_BOTTOM,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
                );
            }
        } else if st.cfg.notch.enabled {
            st.sync_targets_snap();
            st.sync_vitals_timer();
            st.sync_call_timer();
            st.render(false);
            st.show_no_activate();
            st.ensure_above_menubar_inner();
            st.last_frame = None;
            should_anim = st.should_animate_continuously();
        }
    });
    if should_anim {
        frameclock::set_animating(true);
    }
}

pub fn ensure_above_menubar() {
    NOTCH.with(|c| {
        let Ok(guard) = c.try_borrow() else {
            return;
        };
        if let Some(st) = guard.as_ref() {
            if st.cfg.notch.enabled && !st.fullscreen_lowered && st.visible {
                st.ensure_above_menubar_inner();
            }
        }
    });
}

pub fn contains_screen_point(sx: i32, sy: i32) -> bool {
    NOTCH.with(|c| {
        let Ok(guard) = c.try_borrow() else {
            return false;
        };
        let Some(st) = guard.as_ref() else {
            return false;
        };
        if !st.cfg.notch.enabled || st.fullscreen_lowered || !st.visible {
            return false;
        }
        st.point_in_interactive_local((sx - st.win_x) as f32, (sy - st.win_y) as f32)
    })
}

pub fn trigger_hud_volume(volume: f32, muted: bool) {
    let mut should_anim = false;
    NOTCH.with(|c| {
        let Ok(mut guard) = c.try_borrow_mut() else {
            return;
        };
        let Some(st) = guard.as_mut() else {
            return;
        };
        st.snap.volume = volume.clamp(0.0, 1.0);
        st.snap.muted = muted;
        if !st.cfg.notch.enabled || !st.cfg.notch.show_hud || st.fullscreen_lowered {
            return;
        }
        let target = if muted { 0.0 } else { st.snap.volume };
        should_anim = st.start_hud(HudKind::Volume { muted }, target);
    });
    if should_anim {
        frameclock::set_animating(true);
    }
}

#[allow(dead_code)]
pub fn trigger_hud_brightness(pct: u8) {
    let mut should_anim = false;
    NOTCH.with(|c| {
        let Ok(mut guard) = c.try_borrow_mut() else {
            return;
        };
        let Some(st) = guard.as_mut() else {
            return;
        };
        let pct = pct.min(100);
        st.snap.brightness = pct;
        if !st.cfg.notch.enabled || !st.cfg.notch.show_hud || st.fullscreen_lowered {
            return;
        }
        should_anim = st.start_hud(HudKind::Brightness { pct }, pct as f32 / 100.0);
    });
    if should_anim {
        frameclock::set_animating(true);
    }
}

#[allow(dead_code)]
pub fn trigger_hud_battery(pct: u8, charging: bool) {
    let mut should_anim = false;
    NOTCH.with(|c| {
        let Ok(mut guard) = c.try_borrow_mut() else {
            return;
        };
        let Some(st) = guard.as_mut() else {
            return;
        };
        let pct = pct.min(100);
        st.snap.battery_present = true;
        st.snap.battery_pct = pct;
        st.snap.battery_charging = charging;
        if !st.cfg.notch.enabled || !st.cfg.notch.show_hud || st.fullscreen_lowered {
            return;
        }
        should_anim = st.start_hud(HudKind::Battery { pct, charging }, pct as f32 / 100.0);
    });
    if should_anim {
        frameclock::set_animating(true);
    }
}

pub fn show_demo() {
    let mut should_anim = false;
    NOTCH.with(|c| {
        let Ok(mut guard) = c.try_borrow_mut() else {
            return;
        };
        let Some(st) = guard.as_mut() else {
            return;
        };
        if !st.cfg.notch.enabled {
            return;
        }
        st.fullscreen_lowered = false;
        if !st.snap.media_available {
            st.demo.active = true;
            st.demo.playing = true;
            st.demo.pinned = true;
            st.ensure_art_caches();
        } else {
            st.demo.pinned = true;
        }
        st.utility_tab = UtilityTab::Vitals;
        st.bottom_drawer = BottomDrawer::None;
        st.hud_active = false;
        st.kill_timer_hud();
        st.toast.active = false;
        st.kill_timer_toast();
        st.show_no_activate();
        st.expand_now();
        should_anim = true;
    });
    if should_anim {
        frameclock::set_animating(true);
    }
}

// ============================================================================
// NotchState methods
// ============================================================================

impl NotchState {
    fn has_media(&self) -> bool {
        self.snap.media_available || self.demo.active
    }

    fn is_media_playing(&self) -> bool {
        if self.snap.media_available {
            self.snap.media_playing
        } else if self.demo.active {
            self.demo.playing
        } else {
            false
        }
    }

    fn show_compact_media(&self) -> bool {
        self.cfg.notch.show_media && self.has_media() && self.is_media_playing()
    }

    fn show_compact_status_dots(&self) -> bool {
        self.active_call.is_some() || notch_tools::cached_mic_state().muted
    }

    fn push_vitals_history(&mut self, snap: VitalsSnapshot) {
        if !snap.valid {
            return;
        }
        let cpu = snap.cpu_pct.clamp(0.0, 100.0);
        let ram = snap.ram_pct.clamp(0.0, 100.0);
        if self.vitals_hist_len < 24 {
            self.cpu_hist[self.vitals_hist_len] = cpu;
            self.ram_hist[self.vitals_hist_len] = ram;
            self.vitals_hist_len += 1;
        } else {
            self.cpu_hist.rotate_left(1);
            self.ram_hist.rotate_left(1);
            self.cpu_hist[23] = cpu;
            self.ram_hist[23] = ram;
        }
    }

    fn call_elapsed_text(&self) -> Option<String> {
        let call = self.active_call.as_ref()?;
        let elapsed_secs = (unsafe { GetTickCount64() }.saturating_sub(call.started_ms)) as f64 / 1000.0;
        Some(format_duration_mmss(elapsed_secs))
    }

    fn current_art(&self) -> Option<&MediaArtwork> {
        if self.snap.media_available {
            self.snap.media_art.as_ref()
        } else if self.demo.active {
            Some(&self.demo.art)
        } else {
            None
        }
    }

    fn resolved_accent(&self) -> Color {
        let is_dark = self.palette.is_dark;
        if let Some(rgb) = parse_hex_color(&self.cfg.notch.accent_color) {
            return tune_accent_for_surface(rgb, is_dark);
        }
        let p = self.palette.accent;
        let rgb = [
            (p.red() * 255.0).round().clamp(0.0, 255.0) as u8,
            (p.green() * 255.0).round().clamp(0.0, 255.0) as u8,
            (p.blue() * 255.0).round().clamp(0.0, 255.0) as u8,
        ];
        tune_accent_for_surface(rgb, is_dark)
    }

    fn current_media_meta(&self) -> (&str, &str, &str, bool) {
        if self.snap.media_available {
            (
                if self.snap.media_title.is_empty() {
                    "Untitled Track"
                } else {
                    self.snap.media_title.as_str()
                },
                self.snap.media_artist.as_str(),
                self.snap.media_source.as_str(),
                self.snap.media_playing,
            )
        } else if self.demo.active {
            (
                self.demo.title,
                self.demo.artist,
                self.demo.source,
                self.demo.playing,
            )
        } else {
            ("Nothing Playing", "Play media to control here", "", false)
        }
    }

    fn current_media_position(&self) -> (f64, f64) {
        if self.snap.media_available {
            let dur = self.snap.media_duration_secs.max(0.0);
            let mut pos = self.snap.media_position_secs.max(0.0);
            if self.snap.media_playing && self.snap.media_timeline_updated_ms > 0 {
                let now = unsafe { GetTickCount64() };
                let elapsed = now.saturating_sub(self.snap.media_timeline_updated_ms) as f64 / 1000.0;
                pos += elapsed;
            }
            if dur > 0.0 {
                pos = pos.min(dur);
            }
            (pos, dur)
        } else if self.demo.active {
            (self.demo.position_secs, self.demo.duration_secs)
        } else {
            (0.0, 0.0)
        }
    }

    fn maybe_request_lyrics(&mut self) {
        if !self.cfg.notch.show_lyrics {
            return;
        }
        let (title, artist, dur) = if self.snap.media_available {
            (
                self.snap.media_title.as_str(),
                self.snap.media_artist.as_str(),
                self.snap.media_duration_secs,
            )
        } else if self.demo.active {
            (self.demo.title, self.demo.artist, self.demo.duration_secs)
        } else {
            return;
        };
        if title.trim().is_empty() {
            return;
        }
        let key = format!("{}|{}", title.trim(), artist.trim());
        if key != self.last_lyrics_track_key {
            self.last_lyrics_track_key = key;
            notch_lyrics::request_for_track(title, artist, dur);
        }
    }

    fn current_toast_width_dip(&self) -> f32 {
        if !self.toast.active {
            return TOAST_MIN_W_DIP;
        }
        let px = 11.5 * self.scale;
        let (tw, _) = measure(&self.toast.title, px, FontKind::Bold);
        compute_toast_width_dip(tw / self.scale.max(1.0), !self.toast.source_exe.is_empty())
    }

    fn target_geometry(&self) -> (f32, f32, f32, f32, f32, f32, f32, f32, f32) {
        // Returns (w, h, ear, bottom_r, expand_t, hud_t, toast_t, shadow_a, opacity)
        let s = self.scale;
        if self.expanded {
            let mut h_dip = EXPANDED_DECK_H_DIP;
            if self.bottom_drawer != BottomDrawer::None {
                h_dip += EXPANDED_DECK_DRAWER_H_DIP;
            }
            let (ear, br) = match self.cfg.notch.idle_style {
                NotchIdleStyle::Pill => (0.0, 20.0 * s),
                NotchIdleStyle::Notch | NotchIdleStyle::AutoHide => (12.0 * s, 22.0 * s),
            };
            (EXPANDED_DECK_W_DIP * s, h_dip * s, ear, br, 1.0, 0.0, 0.0, 1.0, 1.0)
        } else if self.toast.active {
            let w_dip = self.current_toast_width_dip();
            let ear = match self.cfg.notch.idle_style {
                NotchIdleStyle::Notch | NotchIdleStyle::AutoHide => 10.0 * s,
                NotchIdleStyle::Pill => 0.0,
            };
            let br = match self.cfg.notch.idle_style {
                NotchIdleStyle::Pill => (TOAST_H_DIP * 0.5) * s,
                NotchIdleStyle::Notch | NotchIdleStyle::AutoHide => 14.0 * s,
            };
            (w_dip * s, TOAST_H_DIP * s, ear, br, 0.0, 0.0, 1.0, 0.28, 1.0)
        } else if self.hud_active && self.cfg.notch.show_hud {
            let ear = match self.cfg.notch.idle_style {
                NotchIdleStyle::Notch | NotchIdleStyle::AutoHide => 10.0 * s,
                NotchIdleStyle::Pill => 0.0,
            };
            let br = match self.cfg.notch.idle_style {
                NotchIdleStyle::Pill => (HUD_H_DIP * 0.5) * s,
                NotchIdleStyle::Notch | NotchIdleStyle::AutoHide => 14.0 * s,
            };
            (HUD_W_DIP * s, HUD_H_DIP * s, ear, br, 0.0, 1.0, 0.0, 0.28, 1.0)
        } else if self.active_call.is_some() {
            let w = compact_width_dip(&self.cfg).max(248.0) * s;
            let h = compact_height_dip(&self.cfg) * s;
            let ear = match self.cfg.notch.idle_style {
                NotchIdleStyle::Notch | NotchIdleStyle::AutoHide => 9.0 * s,
                NotchIdleStyle::Pill => 0.0,
            };
            let br = match self.cfg.notch.idle_style {
                NotchIdleStyle::Pill => (compact_height_dip(&self.cfg) * 0.5) * s,
                NotchIdleStyle::Notch | NotchIdleStyle::AutoHide => 10.0 * s,
            };
            (w, h, ear, br, 0.0, 0.0, 0.0, 0.0, 1.0)
        } else if self.show_compact_media() {
            let min_w = if self.show_compact_status_dots() {
                268.0
            } else {
                244.0
            };
            let w = compact_width_dip(&self.cfg).max(min_w) * s;
            let h = compact_height_dip(&self.cfg) * s;
            let ear = match self.cfg.notch.idle_style {
                NotchIdleStyle::Notch | NotchIdleStyle::AutoHide => 9.0 * s,
                NotchIdleStyle::Pill => 0.0,
            };
            let br = match self.cfg.notch.idle_style {
                NotchIdleStyle::Pill => (compact_height_dip(&self.cfg) * 0.5) * s,
                NotchIdleStyle::Notch | NotchIdleStyle::AutoHide => 10.0 * s,
            };
            (w, h, ear, br, 0.0, 0.0, 0.0, 0.0, 1.0)
        } else if self.cfg.notch.idle_style == NotchIdleStyle::AutoHide
            && !self.hovered_strip
            && !self.show_compact_status_dots()
        {
            (
                compact_width_dip(&self.cfg) * s,
                AUTOHIDE_STRIP_H_DIP * s,
                0.0,
                0.0,
                0.0,
                0.0,
                0.0,
                0.0,
                0.0,
            )
        } else {
            let w = compact_width_dip(&self.cfg) * s;
            let h = compact_height_dip(&self.cfg) * s;
            let ear = match self.cfg.notch.idle_style {
                NotchIdleStyle::Notch | NotchIdleStyle::AutoHide => 9.0 * s,
                NotchIdleStyle::Pill => 0.0,
            };
            let br = match self.cfg.notch.idle_style {
                NotchIdleStyle::Pill => (compact_height_dip(&self.cfg) * 0.5) * s,
                NotchIdleStyle::Notch | NotchIdleStyle::AutoHide => 10.0 * s,
            };
            (w, h, ear, br, 0.0, 0.0, 0.0, 0.0, 1.0)
        }
    }

    fn sync_targets_snap(&mut self) {
        let (tw, th, tear, tbr, tex, thud, ttoast, tsh, top) = self.target_geometry();
        self.cur_w.snap(tw);
        self.cur_h.snap(th);
        self.cur_ear.snap(tear);
        self.cur_bottom_r.snap(tbr);
        self.cur_expand_t.snap(tex);
        self.cur_hud_t.snap(thud);
        self.cur_toast_t.snap(ttoast);
        self.cur_shadow_a.snap(tsh);
        self.cur_opacity.snap(top);
    }

    fn should_animate_continuously(&self) -> bool {
        if !self.cfg.notch.enabled || self.fullscreen_lowered || !self.visible {
            return false;
        }
        if self.hud_active || self.toast.active {
            return true;
        }
        if self.expanded && self.has_media() && self.is_media_playing() {
            return true;
        }
        if !self.expanded && self.cfg.notch.show_media && self.has_media() && self.is_media_playing() {
            if self.cfg.notch.idle_style != NotchIdleStyle::AutoHide
                || self.hovered_strip
                || self.cur_opacity.val > 0.02
            {
                return true;
            }
        }
        false
    }

    fn is_moving_or_active(&self) -> bool {
        if !self.cfg.notch.enabled || self.fullscreen_lowered || !self.visible {
            return false;
        }
        if self.should_animate_continuously() {
            return true;
        }
        let (tw, th, tear, tbr, tex, thud, ttoast, tsh, top) = self.target_geometry();
        (self.cur_w.val - tw).abs() > 0.05
            || self.cur_w.vel.abs() > 0.25
            || (self.cur_h.val - th).abs() > 0.05
            || self.cur_h.vel.abs() > 0.25
            || (self.cur_ear.val - tear).abs() > 0.05
            || (self.cur_bottom_r.val - tbr).abs() > 0.05
            || (self.cur_expand_t.val - tex).abs() > 0.004
            || (self.cur_hud_t.val - thud).abs() > 0.004
            || (self.cur_toast_t.val - ttoast).abs() > 0.004
            || (self.cur_shadow_a.val - tsh).abs() > 0.004
            || (self.cur_opacity.val - top).abs() > 0.004
    }

    fn start_hud(&mut self, kind: HudKind, target_val: f32) -> bool {
        if self.expanded {
            self.hud_kind = kind;
            self.cur_hud_val.snap(target_val.clamp(0.0, 1.0));
            return false;
        }
        let was_active = self.hud_active;
        self.hud_kind = kind;
        self.hud_active = true;
        self.hud_deadline_ms = unsafe { GetTickCount64() } + HUD_TIMEOUT_MS as u64;
        if !was_active {
            self.cur_hud_val.snap(target_val.clamp(0.0, 1.0));
        }
        self.set_timer_hud();
        if !self.visible {
            self.show_no_activate();
        }
        self.ensure_above_menubar_inner();
        if !self.is_moving_or_active() {
            self.last_frame = None;
        }
        true
    }

    #[allow(dead_code)]
    fn start_toast(&mut self, title: String, source_exe: String) -> bool {
        if !self.cfg.notch.enabled || self.fullscreen_lowered {
            return false;
        }
        self.toast.active = true;
        self.toast.title = title;
        self.toast.source_exe = source_exe;
        self.toast.deadline_ms = unsafe { GetTickCount64() } + TOAST_TIMEOUT_MS as u64;
        self.hud_active = false;
        self.kill_timer_hud();
        self.set_timer_toast();
        if !self.visible {
            self.show_no_activate();
        }
        self.ensure_above_menubar_inner();
        self.needs_render = true;
        frameclock::set_animating(true);
        true
    }

    fn expand_now(&mut self) {
        self.kill_timer_expand();
        self.kill_timer_leave();
        self.hud_active = false;
        self.kill_timer_hud();
        self.toast.active = false;
        self.kill_timer_toast();
        self.expanded = true;
        self.prev_fg_hwnd = unsafe { GetForegroundWindow().0 as isize };
        self.last_lbutton_down = unsafe { (GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16 & 0x8000) != 0 };
        self.set_timer_outside();
        if !self.visible {
            self.show_no_activate();
        }
        self.ensure_above_menubar_inner();
        match self.utility_tab {
            UtilityTab::Vitals => {
                let vit = notch_tools::sample_vitals();
                self.vitals_cache = vit;
                self.push_vitals_history(vit);
                self.vitals_tick_count = 0;
                sysctrl::request_battery_refresh();
            }
            UtilityTab::Plugins => {
                self.plugins_cache = plugins::snapshot();
                if self.selected_plugin_idx >= self.plugins_cache.len() {
                    self.selected_plugin_idx = 0;
                }
            }
        }
        self.sync_vitals_timer();
        sysctrl::request_media_refresh();
        if self.bottom_drawer == BottomDrawer::Lyrics {
            self.maybe_request_lyrics();
        }
        self.needs_render = true;
        frameclock::set_animating(true);
    }

    fn collapse_animated(&mut self) {
        if !self.expanded {
            return;
        }
        self.end_drag();
        self.expanded = false;
        self.demo.pinned = false;
        self.hovered_hit = None;
        self.kill_timer_expand();
        self.kill_timer_leave();
        self.kill_timer_outside();
        self.kill_timer_vitals();
        self.needs_render = true;
        frameclock::set_animating(true);
    }

    fn collapse_immediate(&mut self) {
        self.end_drag();
        self.expanded = false;
        self.hovered_strip = false;
        self.hovered_hit = None;
        self.tracking_leave = false;
        self.kill_timer_expand();
        self.kill_timer_leave();
        self.kill_timer_outside();
        self.kill_timer_vitals();
        self.sync_targets_snap();
    }

    fn end_drag(&mut self) {
        if self.dragging.take().is_some() {
            unsafe {
                let _ = ReleaseCapture();
            }
        }
    }

    fn show_no_activate(&mut self) {
        unsafe {
            let _ = ShowWindow(self.win.hwnd, SW_SHOWNA);
        }
        self.visible = true;
    }

    fn hide(&mut self) {
        unsafe {
            let _ = ShowWindow(self.win.hwnd, SW_HIDE);
        }
        self.visible = false;
        self.pixmap = None;
        self.bg_cache = None;
        self.win.release_surface();
    }

    fn ensure_above_menubar_inner(&self) {
        unsafe {
            let _ = SetWindowPos(
                self.win.hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
            );
        }
    }

    fn set_timer_expand(&mut self) {
        if !self.timer_expand {
            unsafe {
                let _ = SetTimer(self.win.hwnd, TIMER_HOVER_EXPAND, HOVER_EXPAND_MS, None);
            }
            self.timer_expand = true;
        }
    }

    fn kill_timer_expand(&mut self) {
        if self.timer_expand {
            unsafe {
                let _ = KillTimer(self.win.hwnd, TIMER_HOVER_EXPAND);
            }
            self.timer_expand = false;
        }
    }

    fn set_timer_leave(&mut self) {
        if !self.timer_leave {
            unsafe {
                let _ = SetTimer(self.win.hwnd, TIMER_HOVER_LEAVE, HOVER_LEAVE_MS, None);
            }
            self.timer_leave = true;
        }
    }

    fn kill_timer_leave(&mut self) {
        if self.timer_leave {
            unsafe {
                let _ = KillTimer(self.win.hwnd, TIMER_HOVER_LEAVE);
            }
            self.timer_leave = false;
        }
    }

    fn set_timer_outside(&mut self) {
        if !self.timer_outside {
            unsafe {
                let _ = SetTimer(self.win.hwnd, TIMER_CLICK_OUTSIDE, CLICK_OUTSIDE_MS, None);
            }
            self.timer_outside = true;
        }
    }

    fn kill_timer_outside(&mut self) {
        if self.timer_outside {
            unsafe {
                let _ = KillTimer(self.win.hwnd, TIMER_CLICK_OUTSIDE);
            }
            self.timer_outside = false;
        }
    }

    fn set_timer_hud(&mut self) {
        unsafe {
            let _ = SetTimer(self.win.hwnd, TIMER_HUD_TIMEOUT, HUD_TIMEOUT_MS, None);
        }
        self.timer_hud = true;
    }

    fn kill_timer_hud(&mut self) {
        if self.timer_hud {
            unsafe {
                let _ = KillTimer(self.win.hwnd, TIMER_HUD_TIMEOUT);
            }
            self.timer_hud = false;
        }
    }

    fn set_timer_toast(&mut self) {
        unsafe {
            let _ = SetTimer(self.win.hwnd, TIMER_TOAST_TIMEOUT, TOAST_TIMEOUT_MS, None);
        }
        self.timer_toast = true;
    }

    fn kill_timer_toast(&mut self) {
        if self.timer_toast {
            unsafe {
                let _ = KillTimer(self.win.hwnd, TIMER_TOAST_TIMEOUT);
            }
            self.timer_toast = false;
        }
    }

    fn set_timer_vitals(&mut self) {
        if !self.timer_vitals {
            unsafe {
                let _ = SetTimer(self.win.hwnd, TIMER_VITALS_1S, VITALS_TICK_MS, None);
            }
            self.timer_vitals = true;
        }
    }

    fn kill_timer_vitals(&mut self) {
        if self.timer_vitals {
            unsafe {
                let _ = KillTimer(self.win.hwnd, TIMER_VITALS_1S);
            }
            self.timer_vitals = false;
        }
    }

    fn sync_vitals_timer(&mut self) {
        if self.cfg.notch.enabled
            && !self.fullscreen_lowered
            && self.expanded
            && self.utility_tab == UtilityTab::Vitals
        {
            self.set_timer_vitals();
        } else {
            self.kill_timer_vitals();
        }
    }

    fn sync_call_timer(&mut self) {
        let target = if !self.cfg.notch.enabled || self.fullscreen_lowered {
            0
        } else if self.active_call.is_some() {
            CALL_POLL_ACTIVE_MS
        } else {
            CALL_POLL_IDLE_MS
        };
        if target != self.timer_call_ms {
            unsafe {
                if target == 0 {
                    let _ = KillTimer(self.win.hwnd, TIMER_CALL_POLL);
                } else {
                    let _ = SetTimer(self.win.hwnd, TIMER_CALL_POLL, target, None);
                }
            }
            self.timer_call_ms = target;
        }
    }

    fn kill_all_timers(&mut self) {
        self.kill_timer_expand();
        self.kill_timer_leave();
        self.kill_timer_outside();
        self.kill_timer_hud();
        self.kill_timer_toast();
        self.kill_timer_vitals();
        if self.timer_call_ms != 0 {
            unsafe {
                let _ = KillTimer(self.win.hwnd, TIMER_CALL_POLL);
            }
            self.timer_call_ms = 0;
        }
    }

    fn ensure_art_caches(&mut self) {
        let Some(art) = self.current_art().cloned() else {
            self.art_compact = None;
            self.art_expanded = None;
            return;
        };
        let compact_px = (18.0 * self.scale).round().max(12.0) as u32;
        let compact_r = (5.0 * self.scale).round() as i32;
        if self
            .art_compact
            .as_ref()
            .map(|c| c.gen != art.gen || c.size_px != compact_px || c.radius_px != compact_r)
            .unwrap_or(true)
        {
            self.art_compact = build_rounded_art_pixmap(&art, compact_px, compact_r as f32).map(
                |pixmap| CachedArt {
                    gen: art.gen,
                    size_px: compact_px,
                    radius_px: compact_r,
                    pixmap,
                },
            );
        }

        let expanded_px = (48.0 * self.scale).round().max(32.0) as u32;
        let expanded_r = (10.0 * self.scale).round() as i32;
        if self
            .art_expanded
            .as_ref()
            .map(|c| c.gen != art.gen || c.size_px != expanded_px || c.radius_px != expanded_r)
            .unwrap_or(true)
        {
            self.art_expanded = build_rounded_art_pixmap(&art, expanded_px, expanded_r as f32).map(
                |pixmap| CachedArt {
                    gen: art.gen,
                    size_px: expanded_px,
                    radius_px: expanded_r,
                    pixmap,
                },
            );
        }
    }

    fn hud_target_value(&self) -> f32 {
        match self.hud_kind {
            HudKind::Volume { muted } => {
                if muted {
                    0.0
                } else {
                    self.snap.volume.clamp(0.0, 1.0)
                }
            }
            HudKind::Brightness { pct } => (pct as f32 / 100.0).clamp(0.0, 1.0),
            HudKind::Battery { pct, .. } => (pct as f32 / 100.0).clamp(0.0, 1.0),
        }
    }

    fn step_visualizer(&mut self, dt: f32) {
        let playing = self.is_media_playing();
        if playing {
            self.viz_phase += dt * 7.5;
            if self.viz_phase > std::f32::consts::TAU * 100.0 {
                self.viz_phase -= std::f32::consts::TAU * 100.0;
            }
            let (master, lr) = if self.snap.media_available {
                self.last_audio_peak
            } else {
                let p = self.viz_phase * 0.6;
                let beat = (p.sin() * 0.5 + 0.5) * 0.6 + 0.25;
                (beat, [beat, (beat * 0.92).min(1.0)])
            };
            let env = master.max((lr[0] + lr[1]) * 0.5).clamp(0.0, 1.0);
            let freqs = [1.0f32, 1.37, 0.88, 1.52, 1.13];
            let offsets = [0.0f32, 1.3, 2.4, 3.7, 4.9];
            let ch = [
                lr[0],
                lr[0] * 0.7 + lr[1] * 0.3,
                env,
                lr[0] * 0.3 + lr[1] * 0.7,
                lr[1],
            ];

            for i in 0..5 {
                let wave = ((self.viz_phase * freqs[i] + offsets[i]).sin() * 0.5 + 0.5) * 0.45
                    + ((self.viz_phase * (freqs[i] * 1.7) - offsets[i]).cos() * 0.5 + 0.5) * 0.25;
                let peak = ch[i].max(env * 0.75);
                let target = (0.20 + peak * 0.62 + wave * (0.18 + peak * 0.30)).clamp(0.18, 1.0);
                let rate = if target > self.viz_bars[i] { 24.0 } else { 9.0 };
                let alpha = (1.0 - (-rate * dt).exp()).clamp(0.0, 1.0);
                self.viz_bars[i] += (target - self.viz_bars[i]) * alpha;
            }
        } else {
            let alpha = (1.0 - (-12.0 * dt).exp()).clamp(0.0, 1.0);
            for b in &mut self.viz_bars {
                *b += (0.15 - *b) * alpha;
            }
        }
    }

    fn step_frame(&mut self) -> bool {
        if !self.cfg.notch.enabled || self.fullscreen_lowered || !self.visible {
            self.last_frame = None;
            return false;
        }
        let now_inst = Instant::now();
        let dt = self
            .last_frame
            .map(|prev| now_inst.duration_since(prev).as_secs_f32().clamp(0.001, 0.05))
            .unwrap_or(1.0 / 60.0);
        self.last_frame = Some(now_inst);
        let now_ms = unsafe { GetTickCount64() };

        let mut dirty = std::mem::take(&mut self.needs_render);

        if self.hud_active && now_ms >= self.hud_deadline_ms {
            self.hud_active = false;
            self.kill_timer_hud();
            dirty = true;
        }
        if self.toast.active && now_ms >= self.toast.deadline_ms {
            self.toast.active = false;
            self.kill_timer_toast();
            dirty = true;
        }

        if self.demo.active && self.demo.playing {
            self.demo.position_secs += dt as f64;
            if self.demo.position_secs >= self.demo.duration_secs {
                self.demo.position_secs = 0.0;
            }
            if self.expanded {
                dirty = true;
            }
        }

        let (tw, th, tear, tbr, tex, thud, ttoast, tsh, top) = self.target_geometry();
        let springs_at_rest = self.cur_w.val == tw
            && self.cur_w.vel == 0.0
            && self.cur_h.val == th
            && self.cur_h.vel == 0.0
            && self.cur_ear.val == tear
            && self.cur_ear.vel == 0.0
            && self.cur_bottom_r.val == tbr
            && self.cur_bottom_r.vel == 0.0
            && self.cur_expand_t.val == tex
            && self.cur_expand_t.vel == 0.0
            && self.cur_hud_t.val == thud
            && self.cur_hud_t.vel == 0.0
            && self.cur_toast_t.val == ttoast
            && self.cur_toast_t.vel == 0.0
            && self.cur_shadow_a.val == tsh
            && self.cur_shadow_a.vel == 0.0
            && self.cur_opacity.val == top
            && self.cur_opacity.vel == 0.0;
        let omega = 21.0;
        let mut moving = false;
        moving |= self.cur_w.step(tw, omega, dt);
        moving |= self.cur_h.step(th, omega, dt);
        moving |= self.cur_ear.step(tear, omega, dt);
        moving |= self.cur_bottom_r.step(tbr, omega, dt);
        moving |= self.cur_expand_t.step_unit(tex, omega, dt);
        moving |= self.cur_hud_t.step_unit(thud, 24.0, dt);
        moving |= self.cur_toast_t.step_unit(ttoast, 24.0, dt);
        moving |= self.cur_shadow_a.step_unit(tsh, 18.0, dt);
        moving |= self.cur_opacity.step_unit(top, 20.0, dt);

        if self.hud_active {
            let htarget = self.hud_target_value();
            moving |= self.cur_hud_val.step_unit(htarget, 26.0, dt);
        }

        let springs_active = !springs_at_rest || moving;

        let viz_active = self.has_media()
            && self.is_media_playing()
            && (self.expanded || self.cfg.notch.show_media)
            && (self.cfg.notch.idle_style != NotchIdleStyle::AutoHide
                || self.hovered_strip
                || self.expanded
                || self.cur_opacity.val > 0.02);
        if viz_active {
            let viz_due = self
                .last_viz_step
                .map(|t| now_inst.duration_since(t) >= VIZ_STEP_INTERVAL)
                .unwrap_or(true);
            if viz_due {
                let viz_dt = self
                    .last_viz_step
                    .map(|t| now_inst.duration_since(t).as_secs_f32().clamp(0.001, 0.1))
                    .unwrap_or(1.0 / 30.0);
                if self.snap.media_available {
                    self.last_audio_peak = sysctrl::read_audio_peak();
                }
                self.step_visualizer(viz_dt);
                self.last_viz_step = Some(now_inst);
                dirty = true;
            }
        } else {
            self.last_viz_step = None;
        }

        dirty |= springs_active || self.hud_active || self.toast.active;
        if dirty {
            self.render(springs_active);
        }
        let keep = moving || self.hud_active || self.toast.active || viz_active || self.needs_render;
        if !keep {
            self.last_frame = None;
            self.pixmap = None;
            let auto_hidden_idle = self.cfg.notch.idle_style == NotchIdleStyle::AutoHide
                && !self.expanded
                && !self.hovered_strip
                && !self.hud_active
                && !self.toast.active;
            if !self.visible || auto_hidden_idle {
                self.bg_cache = None;
            }
        }
        keep
    }

    fn compute_window_size(&self, target_w: f32, target_h: f32) -> (i32, i32) {
        let s = self.scale.max(1.0);
        let auto_hidden = self.cfg.notch.idle_style == NotchIdleStyle::AutoHide
            && !self.hovered_strip
            && !self.expanded
            && !self.hud_active
            && !self.toast.active
            && !self.show_compact_media()
            && !self.show_compact_status_dots()
            && self.cur_opacity.val <= 0.02
            && self.cur_h.val <= AUTOHIDE_STRIP_H_DIP * s + 0.5;

        if auto_hidden {
            let w = (compact_width_dip(&self.cfg) * s).ceil().max(40.0) as i32;
            let h = (AUTOHIDE_STRIP_H_DIP * s).ceil().max(3.0) as i32;
            return (w, h);
        }

        stable_window_size_dip(
            self.expanded,
            self.cur_expand_t.val,
            self.cur_w.val / s,
            self.cur_h.val / s,
            self.bottom_drawer != BottomDrawer::None,
            target_w / s,
            target_h / s,
            self.hud_active || self.toast.active,
            self.cur_hud_t.val > 0.004 || self.cur_toast_t.val > 0.004 || self.cur_shadow_a.val > 0.01,
            (self.win_w, self.win_h),
            s,
            self.cfg.notch.idle_style == NotchIdleStyle::Pill,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_backdrop(
        &self,
        pm: &mut Pixmap,
        notch_x: f32,
        notch_y: f32,
        cur_w: f32,
        cur_h: f32,
        cur_ear: f32,
        cur_br: f32,
        expand_t: f32,
        shadow_a: f32,
        opacity: f32,
        accent: Color,
        colors: &IslandColors,
        show_split_cards: bool,
        show_drawer_card: bool,
        animating_geometry: bool,
    ) {
        let s = self.scale;
        let body_path = if cur_ear > 0.25 {
            notch_shape(notch_x, notch_y, cur_w, cur_h, cur_ear, cur_br)
        } else {
            rounded_rect(notch_x, notch_y, cur_w, cur_h, cur_br)
        };

        // 1. Drop shadow: 1 lightweight pass while morphing, 3 soft layers when settled.
        if shadow_a > 0.01 {
            let layers_settled = [
                (0.0f32, 8.0, 10.0, 18.0f32),
                (0.0f32, 4.0, 6.0, 26.0f32),
                (0.0f32, 2.0, 3.0, 34.0f32),
            ];
            let layers_morph = [(0.0f32, 4.0, 6.0, 36.0f32)];
            let layers: &[(f32, f32, f32, f32)] = if animating_geometry {
                &layers_morph
            } else {
                &layers_settled
            };
            for &(ox, oy, spread, base_a) in layers {
                let sp = spread * s;
                let a = (base_a * shadow_a * opacity * colors.shadow_scale)
                    .round()
                    .clamp(0.0, 255.0) as u8;
                if a == 0 {
                    continue;
                }
                let sh_path = if cur_ear > 0.25 {
                    notch_shape(
                        notch_x + ox * s - sp * 0.4,
                        notch_y + oy * s,
                        cur_w + sp * 0.8,
                        cur_h + sp * 0.45,
                        cur_ear + sp * 0.15,
                        cur_br + sp * 0.4,
                    )
                } else {
                    rounded_rect(
                        notch_x + ox * s - sp * 0.4,
                        notch_y + oy * s,
                        cur_w + sp * 0.8,
                        cur_h + sp * 0.45,
                        cur_br + sp * 0.4,
                    )
                };
                if let Some(p) = sh_path {
                    fill_path(pm, &p, Color::from_rgba8(0, 0, 0, a));
                }
            }
        }

        // 2. Fixed Clear-Glass body + specular rim (no per-media color tint shift).
        if let Some(ref p) = body_path {
            fill_path(pm, p, colors.body_fill);

            let border_c = if colors.is_dark {
                Color::from_rgba8(
                    255,
                    255,
                    255,
                    ((24.0 + 12.0 * expand_t) * opacity).round().clamp(0.0, 255.0) as u8,
                )
            } else {
                colors.outer_border
            };
            stroke_path(pm, p, border_c, 1.0 * s);

            if let Some(inner_rim) = colors.inner_rim {
                let inset = 1.0 * s;
                let inner_p = if cur_ear > 0.25 {
                    notch_shape(
                        notch_x + inset,
                        notch_y + inset,
                        (cur_w - 2.0 * inset).max(1.0),
                        (cur_h - 2.0 * inset).max(1.0),
                        (cur_ear - inset).max(0.0),
                        (cur_br - inset).max(0.0),
                    )
                } else {
                    rounded_rect(
                        notch_x + inset,
                        notch_y + inset,
                        (cur_w - 2.0 * inset).max(1.0),
                        (cur_h - 2.0 * inset).max(1.0),
                        (cur_br - inset).max(0.0),
                    )
                };
                if let Some(ip) = inner_p {
                    stroke_path(pm, &ip, inner_rim, 0.9 * s);
                }
            }
        }

        // 3. Static bento card frames & settled album-art ambient glow.
        if show_split_cards {
            let content_a = ((expand_t - 0.35) / 0.65).clamp(0.0, 1.0) * opacity;
            if content_a > 0.02 {
                let content_c = IslandColors::from_palette(&self.palette, accent, content_a);
                let lay = compute_split_deck_layout(notch_x, notch_y, cur_w, cur_h, cur_ear, s);
                self.draw_bento_card(pm, lay.left_card, &content_c);
                self.draw_bento_card(pm, lay.right_card, &content_c);

                if !animating_geometry {
                    let glow_cx = lay.art_x + lay.art_size * 0.5;
                    let glow_cy = lay.art_y + lay.art_size * 0.5;
                    if let Some(glow_path) = circle(glow_cx, glow_cy, lay.art_size * 0.88) {
                        let peak_a = if content_c.is_dark { 46.0 } else { 26.0 };
                        if let Some(sh) = RadialGradient::new(
                            tiny_skia::Point::from_xy(glow_cx, glow_cy),
                            tiny_skia::Point::from_xy(glow_cx, glow_cy),
                            lay.art_size * 0.88,
                            vec![
                                tiny_skia::GradientStop::new(
                                    0.0,
                                    with_alpha(content_c.accent, (peak_a * content_a) as u8),
                                ),
                                tiny_skia::GradientStop::new(
                                    0.6,
                                    with_alpha(content_c.accent, (peak_a * 0.25 * content_a) as u8),
                                ),
                                tiny_skia::GradientStop::new(1.0, Color::from_rgba8(0, 0, 0, 0)),
                            ],
                            tiny_skia::SpreadMode::Pad,
                            Transform::identity(),
                        ) {
                            let mut paint = tiny_skia::Paint::default();
                            paint.shader = sh;
                            paint.anti_alias = true;
                            pm.fill_path(
                                &glow_path,
                                &paint,
                                tiny_skia::FillRule::Winding,
                                Transform::identity(),
                                None,
                            );
                        }
                    }
                }

                if show_drawer_card {
                    let mut pb = PathBuilder::new();
                    pb.move_to(lay.drawer_card.x, lay.drawer_div_y);
                    pb.line_to(lay.drawer_card.x + lay.drawer_card.w, lay.drawer_div_y);
                    if let Some(line) = pb.finish() {
                        stroke_path(pm, &line, content_c.divider, 1.0 * s);
                    }
                    self.draw_bento_card(pm, lay.drawer_card, &content_c);
                }
            }
        }
    }

    fn render(&mut self, animating_geometry: bool) {
        let s = self.scale;
        let (target_w, target_h, _, _, _, _, _, _, _) = self.target_geometry();
        let (win_w, win_h) = self.compute_window_size(target_w, target_h);
        let win_x = self.mon_left + (self.mon_w - win_w) / 2;
        let win_y = self.mon_top;

        let mut pm = match self.pixmap.take() {
            Some(mut existing)
                if existing.width() == win_w as u32 && existing.height() == win_h as u32 =>
            {
                existing.fill(Color::TRANSPARENT);
                existing
            }
            _ => match Pixmap::new(win_w as u32, win_h as u32) {
                Some(p) => p,
                None => return,
            },
        };

        self.win_x = win_x;
        self.win_y = win_y;
        self.win_w = win_w;
        self.win_h = win_h;
        self.hits.clear();

        // AutoHide collapsed sensor strip.
        let auto_hidden = self.cfg.notch.idle_style == NotchIdleStyle::AutoHide
            && !self.hovered_strip
            && !self.expanded
            && !self.hud_active
            && !self.toast.active
            && !self.show_compact_media()
            && !self.show_compact_status_dots()
            && self.cur_opacity.val <= 0.02
            && self.cur_h.val <= AUTOHIDE_STRIP_H_DIP * s + 0.5;
        if auto_hidden {
            pm.fill(Color::from_rgba8(0, 0, 0, 1));
            self.notch_rect_local = [0.0, 0.0, win_w as f32, win_h as f32];
            self.win.present(win_x, win_y, &pm);
            self.pixmap = Some(pm);
            return;
        }

        let cur_w = self.cur_w.val.max(20.0 * s);
        let cur_h = self.cur_h.val.max(AUTOHIDE_STRIP_H_DIP * s);
        let cur_ear = self.cur_ear.val.max(0.0);
        let cur_br = self.cur_bottom_r.val.max(0.0);
        let expand_t = self.cur_expand_t.val.clamp(0.0, 1.0);
        let hud_t = self.cur_hud_t.val.clamp(0.0, 1.0);
        let toast_t = self.cur_toast_t.val.clamp(0.0, 1.0);
        let shadow_a = self.cur_shadow_a.val.clamp(0.0, 1.0);
        let opacity = self.cur_opacity.val.clamp(0.0, 1.0);

        let notch_x = (win_w as f32 - cur_w) * 0.5;
        let is_pill = self.cfg.notch.idle_style == NotchIdleStyle::Pill;
        let notch_y = if is_pill {
            (2.0 + 2.0 * expand_t) * s
        } else {
            0.0
        };
        self.notch_rect_local = [notch_x, notch_y, cur_w, cur_h];

        let accent = self.resolved_accent();
        let colors = IslandColors::from_palette(&self.palette, accent, opacity);
        let show_split_cards = expand_t > 0.35;
        let show_drawer_card = show_split_cards
            && self.bottom_drawer != BottomDrawer::None
            && cur_h > EXPANDED_DECK_H_DIP * s + 28.0 * s;

        if !animating_geometry {
            let key = BgCacheKey {
                win_w: win_w as u32,
                win_h: win_h as u32,
                notch_x_q: (notch_x * 4.0).round() as i32,
                notch_y_q: (notch_y * 4.0).round() as i32,
                cur_w_q: (cur_w * 4.0).round() as i32,
                cur_h_q: (cur_h * 4.0).round() as i32,
                ear_q: (cur_ear * 4.0).round() as i32,
                br_q: (cur_br * 4.0).round() as i32,
                shadow_a_u8: (shadow_a * 255.0).round() as u8,
                opacity_u8: (opacity * 255.0).round() as u8,
                expand_t_u8: (expand_t * 255.0).round() as u8,
                is_dark: colors.is_dark,
                has_media: self.has_media(),
                accent_rgba: color_to_rgba8(accent),
                show_split_cards,
                show_drawer_card,
            };
            if self.bg_cache.as_ref().is_some_and(|c| c.key == key) {
                pm.data_mut()
                    .copy_from_slice(&self.bg_cache.as_ref().unwrap().data);
            } else {
                self.draw_backdrop(
                    &mut pm,
                    notch_x,
                    notch_y,
                    cur_w,
                    cur_h,
                    cur_ear,
                    cur_br,
                    expand_t,
                    shadow_a,
                    opacity,
                    accent,
                    &colors,
                    show_split_cards,
                    show_drawer_card,
                    false,
                );
                self.bg_cache = Some(CachedBg {
                    key,
                    data: pm.data().to_vec(),
                });
            }
        } else {
            self.draw_backdrop(
                &mut pm,
                notch_x,
                notch_y,
                cur_w,
                cur_h,
                cur_ear,
                cur_br,
                expand_t,
                shadow_a,
                opacity,
                accent,
                &colors,
                show_split_cards,
                show_drawer_card,
                true,
            );
        }

        // 3. Content layers.
        if show_split_cards {
            let content_a = ((expand_t - 0.35) / 0.65).clamp(0.0, 1.0) * opacity;
            let content_c = IslandColors::from_palette(&self.palette, accent, content_a);
            self.render_split_deck(
                &mut pm,
                notch_x,
                notch_y,
                cur_w,
                cur_h,
                cur_ear,
                content_a,
                &content_c,
            );
            self.render_side_buttons(&mut pm, notch_x, notch_y, cur_w, expand_t, opacity, accent);
        } else if toast_t > 0.35 {
            let content_a = ((toast_t - 0.35) / 0.65).clamp(0.0, 1.0) * opacity;
            let content_c = IslandColors::from_palette(&self.palette, accent, content_a);
            self.render_toast(&mut pm, notch_x, notch_y, cur_w, cur_h, cur_ear, content_a, &content_c);
        } else if hud_t > 0.35 {
            let content_a = ((hud_t - 0.35) / 0.65).clamp(0.0, 1.0) * opacity;
            let content_c = IslandColors::from_palette(&self.palette, accent, content_a);
            self.render_hud(&mut pm, notch_x, notch_y, cur_w, cur_h, cur_ear, content_a, &content_c);
        } else if (self.show_compact_media() || self.show_compact_status_dots()) && opacity > 0.15 {
            let fade = (1.0 - (expand_t / 0.35).max(hud_t / 0.35).max(toast_t / 0.35)).clamp(0.0, 1.0) * opacity;
            let content_c = IslandColors::from_palette(&self.palette, accent, fade);
            self.render_compact_status(&mut pm, notch_x, notch_y, cur_w, cur_h, cur_ear, fade, &content_c);
        }

        self.win.present(win_x, win_y, &pm);
        self.pixmap = Some(pm);
    }

    #[allow(clippy::too_many_arguments)]
    fn render_compact_status(
        &mut self,
        pm: &mut Pixmap,
        nx: f32,
        ny: f32,
        nw: f32,
        nh: f32,
        ear: f32,
        alpha: f32,
        colors: &IslandColors,
    ) {
        if alpha <= 0.02 {
            return;
        }
        let s = self.scale;
        let inner_x = nx + ear;
        let inner_w = (nw - 2.0 * ear).max(40.0 * s);
        let pad_x = 10.0 * s;
        let cy = ny + nh * 0.5;
        let has_media = self.show_compact_media();
        let mic_muted = notch_tools::cached_mic_state().muted;

        if let Some(ref call) = self.active_call {
            let ico_sz = (17.0 * s).min(nh - 7.0 * s).max(12.0 * s);
            let mut tx = inner_x + pad_x;
            if let Some(ico) = get_exe_icon_opt(&call.exe_path) {
                let paint = PixmapPaint {
                    opacity: alpha,
                    quality: FilterQuality::Bilinear,
                    ..Default::default()
                };
                let sc = ico_sz / ico.width().max(1) as f32;
                pm.draw_pixmap(
                    0,
                    0,
                    ico.as_ref(),
                    &paint,
                    Transform::from_scale(sc, sc).post_translate(tx, cy - ico_sz * 0.5),
                    None,
                );
                tx += ico_sz + 7.0 * s;
            } else {
                let dot_c = ios_green_a(alpha);
                if let Some(d) = circle(tx + 4.5 * s, cy, 4.0 * s) {
                    fill_path(pm, &d, dot_c);
                }
                tx += 14.0 * s;
            }

            let dur_txt = self.call_elapsed_text().unwrap_or_else(|| "0:00".to_string());
            let px = 10.0 * s;
            let (dw, dh) = measure(&dur_txt, px, FontKind::Bold);
            let dur_x = inner_x + inner_w - pad_x - dw;
            draw_text(pm, &dur_txt, dur_x, cy - dh * 0.5, px, FontKind::Bold, ios_green_a(alpha));

            let mut max_name_r = dur_x - 8.0 * s;
            if mic_muted {
                let red = Color::from_rgba8(235, 72, 72, (235.0 * alpha) as u8);
                let dot_cx = dur_x - 9.0 * s;
                if let Some(d) = circle(dot_cx, cy, 3.0 * s) {
                    fill_path(pm, &d, red);
                }
                max_name_r = dot_cx - 7.0 * s;
            }
            let name_fit = fit_ellipsis(call.app_name, px, FontKind::Bold, (max_name_r - tx).max(32.0 * s));
            let (_, nh_txt) = measure(&name_fit, px, FontKind::Bold);
            draw_text(pm, &name_fit, tx, cy - nh_txt * 0.5, px, FontKind::Bold, colors.text);
        } else if has_media {
            self.ensure_art_caches();
            let art_sz = (18.0 * s).min(nh - 6.0 * s).max(12.0 * s);
            let art_x = inner_x + pad_x;
            let art_y = cy - art_sz * 0.5;
            if let Some(ref cached) = self.art_compact {
                let paint = PixmapPaint {
                    opacity: alpha,
                    quality: FilterQuality::Bilinear,
                    ..Default::default()
                };
                let sc = art_sz / cached.pixmap.width() as f32;
                pm.draw_pixmap(
                    0,
                    0,
                    cached.pixmap.as_ref(),
                    &paint,
                    Transform::from_scale(sc, sc).post_translate(art_x, art_y),
                    None,
                );
            } else if !self.snap.media_source_exe.is_empty() {
                if let Some(ico) = get_exe_icon_opt(&self.snap.media_source_exe) {
                    let paint = PixmapPaint {
                        opacity: alpha,
                        quality: FilterQuality::Bilinear,
                        ..Default::default()
                    };
                    let sc = art_sz / ico.width().max(1) as f32;
                    pm.draw_pixmap(
                        0,
                        0,
                        ico.as_ref(),
                        &paint,
                        Transform::from_scale(sc, sc).post_translate(art_x, art_y),
                        None,
                    );
                } else {
                    if let Some(bg) = rounded_rect(art_x, art_y, art_sz, art_sz, 5.0 * s) {
                        fill_path(pm, &bg, with_alpha(colors.accent, (52.0 * alpha) as u8));
                    }
                    draw_music_note_icon(pm, art_x + art_sz * 0.5, cy, art_sz * 0.52, colors.accent, s);
                }
            } else {
                if let Some(bg) = rounded_rect(art_x, art_y, art_sz, art_sz, 5.0 * s) {
                    fill_path(pm, &bg, with_alpha(colors.accent, (52.0 * alpha) as u8));
                }
                draw_music_note_icon(
                    pm,
                    art_x + art_sz * 0.5,
                    cy,
                    art_sz * 0.52,
                    colors.accent,
                    s,
                );
            }

            let viz_w = 24.0 * s;
            let viz_x = inner_x + inner_w - pad_x - viz_w;
            let viz_h = (13.0 * s).min(nh - 8.0 * s).max(8.0 * s);
            draw_visualizer_bars(
                pm,
                viz_x,
                cy - viz_h * 0.5,
                viz_w,
                viz_h,
                &self.viz_bars,
                colors.accent,
                s,
            );

            // Tiny unobtrusive status indicator dot left of visualizer (zero overlap).
            let dot_cx = viz_x - 10.0 * s;
            let dot_r = 3.0 * s;
            if mic_muted {
                let c = Color::from_rgba8(235, 72, 72, (235.0 * alpha) as u8);
                if let Some(d) = circle(dot_cx, cy, dot_r) {
                    fill_path(pm, &d, c);
                }
            }
        } else if mic_muted {
            // Compact idle notch: tiny muted mic indicator dot near the right edge.
            let dot_cx = inner_x + inner_w - pad_x - 3.5 * s;
            let dot_r = 3.2 * s;
            let c = Color::from_rgba8(235, 72, 72, (235.0 * alpha) as u8);
            if let Some(glow) = circle(dot_cx, cy, dot_r + 1.8 * s) {
                fill_path(pm, &glow, with_alpha(c, (48.0 * alpha) as u8));
            }
            if let Some(d) = circle(dot_cx, cy, dot_r) {
                fill_path(pm, &d, c);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_toast(
        &mut self,
        pm: &mut Pixmap,
        nx: f32,
        ny: f32,
        nw: f32,
        nh: f32,
        ear: f32,
        alpha: f32,
        colors: &IslandColors,
    ) {
        if alpha <= 0.02 || !self.toast.active {
            return;
        }
        let s = self.scale;
        let inner_x = nx + ear;
        let inner_w = (nw - 2.0 * ear).max(60.0 * s);
        let pad_x = 12.0 * s;
        let cy = ny + nh * 0.5;
        let mut text_x = inner_x + pad_x;

        if !self.toast.source_exe.is_empty() {
            let ico_sz = (18.0 * s).round();
            if let Some(ico) = get_exe_icon_opt(&self.toast.source_exe) {
                let paint = PixmapPaint {
                    opacity: alpha,
                    quality: FilterQuality::Bilinear,
                    ..Default::default()
                };
                let sc = ico_sz / ico.width().max(1) as f32;
                pm.draw_pixmap(
                    0,
                    0,
                    ico.as_ref(),
                    &paint,
                    Transform::from_scale(sc, sc).post_translate(text_x, cy - ico_sz * 0.5),
                    None,
                );
                text_x += ico_sz + 8.0 * s;
            }
        }

        let px = 11.5 * s;
        let max_w = (inner_x + inner_w - pad_x - text_x).max(40.0 * s);
        let fitted = fit_ellipsis(&self.toast.title, px, FontKind::Bold, max_w);
        let (_, th) = measure(&fitted, px, FontKind::Bold);
        draw_text(pm, &fitted, text_x, cy - th * 0.5, px, FontKind::Bold, colors.text);
    }

    #[allow(clippy::too_many_arguments)]
    fn render_hud(
        &mut self,
        pm: &mut Pixmap,
        nx: f32,
        ny: f32,
        nw: f32,
        nh: f32,
        ear: f32,
        alpha: f32,
        colors: &IslandColors,
    ) {
        if alpha <= 0.02 {
            return;
        }
        let s = self.scale;
        let inner_x = nx + ear;
        let inner_w = (nw - 2.0 * ear).max(80.0 * s);
        let pad_x = 14.0 * s;
        let cy = ny + nh * 0.5;

        let icon_cx = inner_x + pad_x + 8.0 * s;
        let (label, bar_color, val_text, fill_frac) = match self.hud_kind {
            HudKind::Volume { muted } => {
                let v = self.cur_hud_val.val.clamp(0.0, 1.0);
                draw_speaker_icon(pm, icon_cx, cy, 7.0 * s, v, muted, colors.text, s);
                let txt = if muted {
                    "Mute".to_string()
                } else {
                    format!("{}%", (v * 100.0).round() as u8)
                };
                let c = if muted {
                    Color::from_rgba8(235, 72, 72, (245.0 * alpha) as u8)
                } else {
                    colors.accent
                };
                ("Sound", c, txt, if muted { 0.0 } else { v })
            }
            HudKind::Brightness { pct } => {
                let v = self.cur_hud_val.val.clamp(0.0, 1.0);
                let sun_col = if colors.is_dark {
                    Color::from_rgba8(255, 212, 96, (245.0 * alpha) as u8)
                } else {
                    Color::from_rgba8(217, 138, 12, (245.0 * alpha) as u8)
                };
                draw_sun_icon(pm, icon_cx, cy, 6.8 * s, sun_col, s);
                ("Display", sun_col, format!("{pct}%"), v)
            }
            HudKind::Battery { pct, charging } => {
                let v = (pct as f32 / 100.0).clamp(0.0, 1.0);
                let c = if charging {
                    Color::from_rgba8(42, 188, 102, (245.0 * alpha) as u8)
                } else if pct <= 20 {
                    Color::from_rgba8(235, 72, 72, (245.0 * alpha) as u8)
                } else {
                    colors.accent
                };
                draw_battery_icon(pm, icon_cx, cy, 15.0 * s, 9.0 * s, v, charging, colors.text, c, s);
                let lbl = if charging { "Charging" } else { "Low Battery" };
                (lbl, c, format!("{pct}%"), v)
            }
        };

        let px = 11.0 * s;
        let lbl_x = inner_x + pad_x + 22.0 * s;
        let (lbl_w, lbl_h) = measure(label, px, FontKind::Medium);
        draw_text(pm, label, lbl_x, cy - lbl_h * 0.5, px, FontKind::Medium, colors.text_dim);

        let (val_w, val_h) = measure(&val_text, px, FontKind::Medium);
        let right_x = inner_x + inner_w - pad_x;
        draw_text(pm, &val_text, right_x - val_w, cy - val_h * 0.5, px, FontKind::Medium, colors.text);

        let bar_x0 = lbl_x + lbl_w + 10.0 * s;
        let bar_x1 = right_x - val_w - 8.0 * s;
        let bar_w = (bar_x1 - bar_x0).max(28.0 * s);
        let bar_h = 4.5 * s;
        let bar_y = cy - bar_h * 0.5;
        if let Some(track) = rounded_rect(bar_x0, bar_y, bar_w, bar_h, bar_h * 0.5) {
            fill_path(pm, &track, colors.track_bg);
        }
        let fw = bar_w * fill_frac.clamp(0.0, 1.0);
        if fw > 1.0 {
            if let Some(fill) = rounded_rect(bar_x0, bar_y, fw.max(bar_h), bar_h, bar_h * 0.5) {
                fill_path(pm, &fill, bar_color);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_side_buttons(
        &mut self,
        pm: &mut Pixmap,
        nx: f32,
        ny: f32,
        nw: f32,
        expand_t: f32,
        opacity: f32,
        accent: Color,
    ) {
        let side_a = ((expand_t - 0.45) / 0.55).clamp(0.0, 1.0) * opacity;
        if side_a <= 0.02 {
            return;
        }
        let s = self.scale;
        let sc = IslandColors::from_palette(&self.palette, accent, side_a);
        let d = SIDE_BTN_D_DIP * s;
        let r = d * 0.5;
        let slide = (1.0 - side_a) * 10.0 * s;
        let lx = nx - (SIDE_BTN_GAP_DIP + SIDE_BTN_D_DIP) * s + slide;
        let rx = nx + nw + SIDE_BTN_GAP_DIP * s - slide;
        let ty = ny + 50.0 * s;
        let by = ny + 96.0 * s;

        let buttons = [
            (NotchHit::SideWallpaper, lx, ty),
            (NotchHit::SideSnip, lx, by),
            (NotchHit::SideMic, rx, ty),
            (NotchHit::SideMute, rx, by),
        ];

        let mic_muted = self.mic_cache.available && self.mic_cache.muted;
        let in_call = self.active_call.is_some();

        for (kind, bx, by0) in buttons {
            let rect = HitRect {
                kind,
                x0: bx,
                y0: by0,
                x1: bx + d,
                y1: by0 + d,
            };
            self.hits.push(rect);
            let hovered = self.hovered_hit == Some(kind);
            let cx = bx + r;
            let cy = by0 + r;

            if let Some(sh) = circle(cx, cy + 2.5 * s, r + 1.5 * s) {
                fill_path(
                    pm,
                    &sh,
                    Color::from_rgba8(0, 0, 0, (42.0 * side_a * sc.shadow_scale) as u8),
                );
            }

            let red = Color::from_rgba8(235, 72, 72, (240.0 * side_a) as u8);
            let green = ios_green_a(side_a);
            let (fill_c, ring_c, icon_c) = match kind {
                NotchHit::SideMic if mic_muted => (
                    blend_rgba(sc.body_fill, red, if hovered { 0.24 } else { 0.16 }),
                    with_alpha(red, (150.0 * side_a) as u8),
                    red,
                ),
                NotchHit::SideMic if in_call => (
                    blend_rgba(sc.body_fill, green, if hovered { 0.20 } else { 0.12 }),
                    with_alpha(green, (140.0 * side_a) as u8),
                    green,
                ),
                NotchHit::SideMute if self.snap.muted => (
                    blend_rgba(sc.body_fill, red, if hovered { 0.24 } else { 0.16 }),
                    with_alpha(red, (150.0 * side_a) as u8),
                    red,
                ),
                _ => {
                    let fc = if hovered {
                        blend_rgba(sc.body_fill, sc.text, 0.10)
                    } else {
                        sc.body_fill
                    };
                    let rc = if hovered {
                        with_alpha(sc.accent, (170.0 * side_a) as u8)
                    } else {
                        sc.outer_border
                    };
                    let ic = if hovered { sc.accent } else { sc.text };
                    (fc, rc, ic)
                }
            };

            if let Some(bg) = circle(cx, cy, r) {
                fill_path(pm, &bg, fill_c);
                stroke_path(pm, &bg, ring_c, 1.1 * s);
            }

            match kind {
                NotchHit::SideWallpaper => draw_wallpaper_icon(pm, cx, cy, 6.2 * s, icon_c, s),
                NotchHit::SideSnip => draw_snip_icon(pm, cx, cy, 6.0 * s, icon_c, s),
                NotchHit::SideMic => draw_mic_icon(pm, cx, cy, 6.0 * s, mic_muted, icon_c, s),
                NotchHit::SideMute => {
                    let vol = if self.snap.muted { 0.0 } else { self.snap.volume };
                    draw_speaker_icon(pm, cx - 0.5 * s, cy, 5.6 * s, vol, self.snap.muted, icon_c, s);
                }
                _ => {}
            }
        }
    }

    fn draw_bento_card(&self, pm: &mut Pixmap, card: CardRect, colors: &IslandColors) {
        let s = self.scale;
        if let Some(p) = rounded_rect(card.x, card.y, card.w, card.h, 14.0 * s) {
            fill_path(pm, &p, colors.card_fill);
            stroke_path(pm, &p, colors.card_border, 0.9 * s);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_split_deck(
        &mut self,
        pm: &mut Pixmap,
        nx: f32,
        ny: f32,
        nw: f32,
        nh: f32,
        ear: f32,
        alpha: f32,
        colors: &IslandColors,
    ) {
        if alpha <= 0.02 {
            return;
        }
        let s = self.scale;
        let lay = compute_split_deck_layout(nx, ny, nw, nh, ear, s);

        self.render_left_media_card(pm, &lay, alpha, colors);
        self.render_right_utility_card(pm, &lay, alpha, colors);

        if self.bottom_drawer != BottomDrawer::None && nh > EXPANDED_DECK_H_DIP * s + 28.0 * s {
            let dx = lay.drawer_card.x + 12.0 * s;
            let dy = lay.drawer_card.y + 8.0 * s;
            let dw = (lay.drawer_card.w - 24.0 * s).max(120.0 * s);
            let dh = (lay.drawer_card.h - 16.0 * s).max(20.0 * s);
            match self.bottom_drawer {
                BottomDrawer::Lyrics => {
                    let (pos, _) = self.current_media_position();
                    self.render_lyrics_drawer(pm, dx, dy, dw, dh, pos, colors);
                }
                BottomDrawer::UpNext => {
                    self.render_up_next_drawer(pm, dx, dy, dw, dh, colors);
                }
                BottomDrawer::Audio => {
                    self.render_audio_drawer(pm, dx, dy, dw, dh, colors);
                }
                BottomDrawer::None => {}
            }
        }
    }

    fn render_left_media_card(
        &mut self,
        pm: &mut Pixmap,
        lay: &SplitDeckLayout,
        alpha: f32,
        colors: &IslandColors,
    ) {
        self.ensure_art_caches();
        let s = self.scale;

        self.hits.push(lay.seek_bar);
        self.hits.push(lay.shuffle_btn);
        self.hits.push(lay.prev_btn);
        self.hits.push(lay.play_btn);
        self.hits.push(lay.next_btn);
        self.hits.push(lay.audio_btn);

        // Ambient glow behind album art is rendered in the cached backdrop pass.
        let glow_cx = lay.art_x + lay.art_size * 0.5;
        let glow_cy = lay.art_y + lay.art_size * 0.5;

        // 48x48 rounded album art
        if let Some(ref cached) = self.art_expanded {
            let paint = PixmapPaint {
                opacity: alpha,
                quality: FilterQuality::Bilinear,
                ..Default::default()
            };
            let sc = lay.art_size / cached.pixmap.width() as f32;
            pm.draw_pixmap(
                0,
                0,
                cached.pixmap.as_ref(),
                &paint,
                Transform::from_scale(sc, sc).post_translate(lay.art_x, lay.art_y),
                None,
            );
            if let Some(rim) = rounded_rect(lay.art_x, lay.art_y, lay.art_size, lay.art_size, 10.0 * s) {
                stroke_path(pm, &rim, colors.card_border, 0.9 * s);
            }
        } else if let Some(ico) = (!self.snap.media_source_exe.is_empty())
            .then(|| get_exe_icon_opt(&self.snap.media_source_exe))
            .flatten()
        {
            if let Some(bg) = rounded_rect(lay.art_x, lay.art_y, lay.art_size, lay.art_size, 10.0 * s) {
                fill_path(pm, &bg, colors.pill_fill);
                stroke_path(pm, &bg, colors.card_border, 0.9 * s);
            }
            let ico_sz = (lay.art_size * 0.68).round();
            let paint = PixmapPaint {
                opacity: alpha,
                quality: FilterQuality::Bilinear,
                ..Default::default()
            };
            let sc = ico_sz / ico.width().max(1) as f32;
            pm.draw_pixmap(
                0,
                0,
                ico.as_ref(),
                &paint,
                Transform::from_scale(sc, sc)
                    .post_translate(glow_cx - ico_sz * 0.5, glow_cy - ico_sz * 0.5),
                None,
            );
        } else {
            if let Some(bg) = rounded_rect(lay.art_x, lay.art_y, lay.art_size, lay.art_size, 10.0 * s) {
                fill_path(pm, &bg, with_alpha(colors.accent, (36.0 * alpha) as u8));
                stroke_path(pm, &bg, colors.card_border, 0.9 * s);
            }
            draw_music_note_icon(pm, glow_cx, glow_cy, 17.0 * s, colors.accent, s);
        }

        let (title, artist, _source, playing) = self.current_media_meta();
        let shuffle_on = if self.snap.media_available {
            self.snap.media_shuffle.unwrap_or(false)
        } else {
            self.demo.shuffle
        };

        // 4-bar equalizer on right
        let viz_color = if playing {
            colors.accent
        } else {
            with_alpha(colors.text_dim, (110.0 * alpha) as u8)
        };
        let bars4 = [self.viz_bars[0], self.viz_bars[2], self.viz_bars[3], self.viz_bars[4]];
        draw_visualizer_bars_n(pm, lay.viz_x, lay.viz_y, 18.0 * s, 14.0 * s, &bars4, viz_color, s);

        // Title & artist
        let title_px = 12.8 * s;
        let artist_px = 10.5 * s;
        let fitted_title = fit_ellipsis(title, title_px, FontKind::Bold, lay.meta_w);
        draw_text(pm, &fitted_title, lay.meta_x, lay.title_y, title_px, FontKind::Bold, colors.text);

        let artist_text = if !artist.is_empty() {
            artist
        } else if self.demo.active {
            self.demo.album
        } else {
            self.snap.media_album.as_str()
        };
        if !artist_text.is_empty() {
            let fitted_artist = fit_ellipsis(artist_text, artist_px, FontKind::Regular, lay.meta_w);
            draw_text(pm, &fitted_artist, lay.meta_x, lay.artist_y, artist_px, FontKind::Regular, colors.text_dim);
        }

        // Progress row
        let (pos, dur) = self.current_media_position();
        let frac = if dur > 0.0 {
            (pos / dur).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };
        let ts_px = 9.5 * s;
        let elapsed_str = format_duration_mmss(pos);
        let rem_str = format_remaining_mmss(pos, dur);
        let (_, ts_h) = measure(&elapsed_str, ts_px, FontKind::Regular);
        let (rem_w, _) = measure(&rem_str, ts_px, FontKind::Regular);
        draw_text(pm, &elapsed_str, lay.elapsed_x, lay.progress_y - ts_h * 0.5, ts_px, FontKind::Regular, colors.text_dim);
        draw_text(pm, &rem_str, lay.rem_right_x - rem_w, lay.progress_y - ts_h * 0.5, ts_px, FontKind::Regular, colors.text_dim);

        let seek_hovered = self.hovered_hit == Some(NotchHit::SeekBar)
            || matches!(self.dragging, Some((DragTarget::Seek, _)));
        let bar_h = if seek_hovered { 5.5 * s } else { 4.0 * s };
        let bar_y = lay.progress_y - bar_h * 0.5;
        let bar_w = lay.seek_bar.x1 - lay.seek_bar.x0;
        if let Some(track) = rounded_rect(lay.seek_bar.x0, bar_y, bar_w, bar_h, bar_h * 0.5) {
            fill_path(pm, &track, colors.track_bg);
        }
        let fill_w = bar_w * frac;
        if fill_w > 1.0 {
            if let Some(fill) = rounded_rect(lay.seek_bar.x0, bar_y, fill_w.max(bar_h), bar_h, bar_h * 0.5) {
                fill_path(pm, &fill, colors.accent);
            }
        }
        if seek_hovered && dur > 0.0 {
            if let Some(knob) = circle(lay.seek_bar.x0 + fill_w, lay.progress_y, 4.6 * s) {
                fill_path(pm, &knob, colors.text);
            }
        }

        // 5-button transport row
        let draw_btn_hover = |pm: &mut Pixmap, r: HitRect| {
            if self.hovered_hit == Some(r.kind) {
                let cx = (r.x0 + r.x1) * 0.5;
                let cy = (r.y0 + r.y1) * 0.5;
                if let Some(bg) = circle(cx, cy, (r.x1 - r.x0) * 0.5) {
                    fill_path(pm, &bg, colors.pill_hover);
                }
            }
        };

        draw_btn_hover(pm, lay.shuffle_btn);
        draw_shuffle_icon(
            pm,
            (lay.shuffle_btn.x0 + lay.shuffle_btn.x1) * 0.5,
            (lay.shuffle_btn.y0 + lay.shuffle_btn.y1) * 0.5,
            5.6 * s,
            if shuffle_on { colors.accent } else { colors.text_dim },
            s,
        );

        draw_btn_hover(pm, lay.prev_btn);
        draw_skip_icon(
            pm,
            (lay.prev_btn.x0 + lay.prev_btn.x1) * 0.5,
            (lay.prev_btn.y0 + lay.prev_btn.y1) * 0.5,
            5.8 * s,
            false,
            colors.text,
        );

        let play_cx = (lay.play_btn.x0 + lay.play_btn.x1) * 0.5;
        let play_cy = (lay.play_btn.y0 + lay.play_btn.y1) * 0.5;
        if let Some(bg) = circle(play_cx, play_cy, (lay.play_btn.x1 - lay.play_btn.x0) * 0.5) {
            let fill_c = if self.hovered_hit == Some(NotchHit::PlayPause) {
                colors.pill_active
            } else {
                colors.pill_hover
            };
            fill_path(pm, &bg, fill_c);
        }
        if playing {
            draw_pause_icon(pm, play_cx, play_cy, 5.8 * s, colors.text);
        } else {
            draw_play_icon(pm, play_cx + 0.9 * s, play_cy, 6.2 * s, colors.text);
        }

        draw_btn_hover(pm, lay.next_btn);
        draw_skip_icon(
            pm,
            (lay.next_btn.x0 + lay.next_btn.x1) * 0.5,
            (lay.next_btn.y0 + lay.next_btn.y1) * 0.5,
            5.8 * s,
            true,
            colors.text,
        );

        draw_btn_hover(pm, lay.audio_btn);
        let audio_active = self.bottom_drawer == BottomDrawer::Audio;
        draw_speaker_icon(
            pm,
            (lay.audio_btn.x0 + lay.audio_btn.x1) * 0.5 - 0.5 * s,
            (lay.audio_btn.y0 + lay.audio_btn.y1) * 0.5,
            5.6 * s,
            if self.snap.muted { 0.0 } else { self.snap.volume },
            self.snap.muted,
            if audio_active { colors.accent } else { colors.text_dim },
            s,
        );

        // Bottom drawer pills: Lyrics | Up next
        let lx0 = lay.left_card.x + 12.0 * s;
        let lw = lay.left_card.w - 24.0 * s;
        let pill_y = lay.drawer_pills_y;
        let pill_h = lay.drawer_pills_h;
        let tab_px = 10.0 * s;
        let show_lyrics = self.cfg.notch.show_lyrics;
        let pills: Vec<(NotchHit, &str, bool, f32, f32)> = if show_lyrics {
            let gap = 6.0 * s;
            let pw = (lw - gap) * 0.5;
            vec![
                (NotchHit::DrawerLyrics, "Lyrics", self.bottom_drawer == BottomDrawer::Lyrics, lx0, pw),
                (NotchHit::DrawerUpNext, "Up next", self.bottom_drawer == BottomDrawer::UpNext, lx0 + pw + gap, pw),
            ]
        } else {
            vec![(NotchHit::DrawerUpNext, "Up next", self.bottom_drawer == BottomDrawer::UpNext, lx0, lw)]
        };

        for (kind, lbl, active, px0, pw) in pills {
            let rect = HitRect {
                kind,
                x0: px0,
                y0: pill_y,
                x1: px0 + pw,
                y1: pill_y + pill_h,
            };
            self.hits.push(rect);
            let hovered = self.hovered_hit == Some(kind);
            if let Some(bg) = rounded_rect(rect.x0, rect.y0, pw, pill_h, pill_h * 0.5) {
                fill_path(
                    pm,
                    &bg,
                    if active {
                        colors.pill_active
                    } else if hovered {
                        colors.pill_hover
                    } else {
                        colors.pill_fill
                    },
                );
                if active {
                    stroke_path(pm, &bg, with_alpha(colors.accent, (150.0 * alpha) as u8), 0.9 * s);
                }
            }
            let (tw, th) = measure(lbl, tab_px, FontKind::Medium);
            draw_text(
                pm,
                lbl,
                rect.x0 + (pw - tw) * 0.5,
                rect.y0 + (pill_h - th) * 0.5,
                tab_px,
                FontKind::Medium,
                if active { colors.accent } else { colors.text_dim },
            );
        }
    }

    fn render_right_utility_card(
        &mut self,
        pm: &mut Pixmap,
        lay: &SplitDeckLayout,
        alpha: f32,
        colors: &IslandColors,
    ) {
        let s = self.scale;

        // Header capsule: Vitals | Plugins
        if let Some(cap) = rounded_rect(lay.util_cap.x, lay.util_cap.y, lay.util_cap.w, lay.util_cap.h, lay.util_cap.h * 0.5) {
            fill_path(pm, &cap, colors.pill_fill);
            stroke_path(pm, &cap, colors.card_border, 0.8 * s);
        }
        let tabs = [
            (UtilityTab::Vitals, lay.tab_vitals, "Vitals"),
            (UtilityTab::Plugins, lay.tab_plugins, "Plugins"),
        ];
        for (tab, rect, label) in tabs {
            self.hits.push(rect);
            let active = self.utility_tab == tab;
            let hovered = self.hovered_hit == Some(rect.kind);
            if active || hovered {
                let rw = rect.x1 - rect.x0;
                let rh = rect.y1 - rect.y0;
                if let Some(pill) = rounded_rect(rect.x0, rect.y0, rw, rh, rh * 0.5) {
                    fill_path(pm, &pill, if active { colors.pill_active } else { colors.pill_hover });
                }
            }
            let px = 9.8 * s;
            let fk = if active { FontKind::Bold } else { FontKind::Medium };
            let (tw, th) = measure(label, px, fk);
            draw_text(
                pm,
                label,
                rect.x0 + (rect.x1 - rect.x0 - tw) * 0.5,
                rect.y0 + (rect.y1 - rect.y0 - th) * 0.5,
                px,
                fk,
                if active { colors.text } else { colors.text_dim },
            );
        }

        // Settings gear button inside right card header
        self.hits.push(lay.settings_btn);
        let scx = (lay.settings_btn.x0 + lay.settings_btn.x1) * 0.5;
        let scy = (lay.settings_btn.y0 + lay.settings_btn.y1) * 0.5;
        let sr = (lay.settings_btn.x1 - lay.settings_btn.x0) * 0.5;
        if let Some(bg) = circle(scx, scy, sr) {
            fill_path(
                pm,
                &bg,
                if self.hovered_hit == Some(NotchHit::DeckSettings) {
                    colors.pill_hover
                } else {
                    colors.pill_fill
                },
            );
            stroke_path(pm, &bg, colors.card_border, 0.8 * s);
        }
        draw_gear_icon(
            pm,
            scx,
            scy,
            5.4 * s,
            if self.hovered_hit == Some(NotchHit::DeckSettings) {
                colors.text
            } else {
                colors.text_dim
            },
            s,
        );

        let b = lay.util_body;
        match self.utility_tab {
            UtilityTab::Vitals => self.render_util_vitals(pm, b.x, b.y, b.w, b.h, alpha, colors),
            UtilityTab::Plugins => self.render_util_plugins(pm, b.x, b.y, b.w, b.h, alpha, colors),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_util_vitals(
        &mut self,
        pm: &mut Pixmap,
        x: f32,
        y: f32,
        w: f32,
        _h: f32,
        alpha: f32,
        colors: &IslandColors,
    ) {
        let s = self.scale;
        let vit = self.vitals_cache;
        let hist_len = self.vitals_hist_len.min(24);
        let gap = 6.0 * s;
        let card_w = (w - gap) * 0.5;
        let spark_h = 54.0 * s;

        // Row 1: Side-by-side CPU & RAM live sparkline cards
        let cpu_val = if vit.valid {
            format!("{:.0}%", vit.cpu_pct.clamp(0.0, 100.0))
        } else {
            "--".to_string()
        };
        let cpu_sub = if vit.valid {
            format!("Up {}", format_uptime(vit.uptime_secs))
        } else {
            "Sampling...".to_string()
        };
        let cpu_col = if vit.cpu_pct >= 85.0 {
            Color::from_rgba8(235, 72, 72, (245.0 * alpha) as u8)
        } else if vit.cpu_pct >= 70.0 {
            Color::from_rgba8(255, 190, 64, (245.0 * alpha) as u8)
        } else {
            colors.accent
        };
        draw_sparkline_card(
            pm,
            x,
            y,
            card_w,
            spark_h,
            "CPU",
            &cpu_val,
            &cpu_sub,
            &self.cpu_hist[..hist_len],
            cpu_col,
            colors,
            alpha,
            s,
        );

        let ram_val = if vit.valid {
            format!("{:.0}%", vit.ram_pct.clamp(0.0, 100.0))
        } else {
            "--".to_string()
        };
        let ram_sub = if vit.valid {
            format!("{:.1}/{:.0} GB", vit.ram_used_gb, vit.ram_total_gb)
        } else {
            "Sampling...".to_string()
        };
        let ram_col = if vit.ram_pct >= 90.0 {
            Color::from_rgba8(235, 72, 72, (245.0 * alpha) as u8)
        } else if vit.ram_pct >= 75.0 {
            Color::from_rgba8(255, 190, 64, (245.0 * alpha) as u8)
        } else {
            Color::from_rgba8(48, 176, 199, (245.0 * alpha) as u8)
        };
        draw_sparkline_card(
            pm,
            x + card_w + gap,
            y,
            card_w,
            spark_h,
            "RAM",
            &ram_val,
            &ram_sub,
            &self.ram_hist[..hist_len],
            ram_col,
            colors,
            alpha,
            s,
        );

        // Row 2: Compact Disk C: bar
        let dy = y + 57.5 * s;
        let disk_val = if vit.disk_valid {
            format!("{:.0}/{:.0} GB · {:.0}%", vit.disk_used_gb, vit.disk_total_gb, vit.disk_pct.clamp(0.0, 100.0))
        } else {
            "--".to_string()
        };
        let disk_frac = if vit.disk_valid {
            (vit.disk_pct / 100.0).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let disk_col = if vit.disk_pct >= 92.0 {
            Color::from_rgba8(235, 72, 72, (245.0 * alpha) as u8)
        } else if vit.disk_pct >= 85.0 {
            Color::from_rgba8(255, 190, 64, (245.0 * alpha) as u8)
        } else {
            colors.accent
        };
        draw_text(pm, "Disk C:", x + 2.0 * s, dy, 9.5 * s, FontKind::Bold, colors.text);
        let (dvw, _) = measure(&disk_val, 9.2 * s, FontKind::Medium);
        draw_text(pm, &disk_val, x + w - dvw - 2.0 * s, dy, 9.2 * s, FontKind::Medium, colors.text_dim);
        let bar_y = y + 71.0 * s;
        let bar_h = 3.5 * s;
        let bar_w = (w - 4.0 * s).max(20.0 * s);
        if let Some(tr) = rounded_rect(x + 2.0 * s, bar_y, bar_w, bar_h, bar_h * 0.5) {
            fill_path(pm, &tr, colors.track_bg);
        }
        let fw = bar_w * disk_frac;
        if fw > 1.0 {
            if let Some(fl) = rounded_rect(x + 2.0 * s, bar_y, fw.max(bar_h), bar_h, bar_h * 0.5) {
                fill_path(pm, &fl, disk_col);
            }
        }

        // Row 3: Power / Battery card
        let card_y = y + 78.0 * s;
        let card_h = 40.0 * s;
        if let Some(bg) = rounded_rect(x, card_y, w, card_h, 10.0 * s) {
            fill_path(pm, &bg, colors.pill_fill);
            stroke_path(pm, &bg, colors.card_border, 0.8 * s);
        }

        // Clickable Power Mode pill on the right
        let mode_label = self.snap.power_mode.label();
        let m_px = 9.2 * s;
        let (mw, mh) = measure(mode_label, m_px, FontKind::Bold);
        let pill_w = (mw + 14.0 * s).max(46.0 * s);
        let pill_h = 22.0 * s;
        let pill_rect = HitRect {
            kind: NotchHit::VitalsPowerMode,
            x0: x + w - pill_w - 8.0 * s,
            y0: card_y + (card_h - pill_h) * 0.5,
            x1: x + w - 8.0 * s,
            y1: card_y + (card_h + pill_h) * 0.5,
        };
        self.hits.push(pill_rect);
        let phov = self.hovered_hit == Some(NotchHit::VitalsPowerMode);
        let (pfill, ptxt) = match self.snap.power_mode {
            PowerMode::Performance => (
                with_alpha(colors.accent, ((if phov { 64.0 } else { 42.0 }) * alpha) as u8),
                colors.accent,
            ),
            PowerMode::Efficiency => (
                Color::from_rgba8(48, 209, 88, ((if phov { 58.0 } else { 38.0 }) * alpha) as u8),
                ios_green_a(alpha),
            ),
            PowerMode::Balanced => (
                if phov { colors.pill_active } else { colors.pill_hover },
                colors.text,
            ),
        };
        if let Some(pbg) = rounded_rect(pill_rect.x0, pill_rect.y0, pill_w, pill_h, pill_h * 0.5) {
            fill_path(pm, &pbg, pfill);
        }
        draw_text(
            pm,
            mode_label,
            pill_rect.x0 + (pill_w - mw) * 0.5,
            pill_rect.y0 + (pill_h - mh) * 0.5,
            m_px,
            FontKind::Bold,
            ptxt,
        );

        let info_max_w = (pill_rect.x0 - x - 16.0 * s).max(50.0 * s);
        if self.snap.battery_present {
            let pct = self.snap.battery_pct;
            let chg = self.snap.battery_charging;
            let bat_col = if chg {
                ios_green_a(alpha)
            } else if pct <= 20 {
                Color::from_rgba8(235, 72, 72, (245.0 * alpha) as u8)
            } else {
                colors.accent
            };
            draw_battery_icon(
                pm,
                x + 17.0 * s,
                card_y + 13.0 * s,
                14.5 * s,
                8.5 * s,
                pct as f32 / 100.0,
                chg,
                colors.text,
                bat_col,
                s,
            );
            let mut top_lbl = format!("{pct}%");
            if let Some(mw_rate) = self.snap.battery_details.rate_mw {
                if mw_rate != 0 {
                    let watts = mw_rate as f32 / 1000.0;
                    top_lbl = format!("{pct}% · {watts:+.1} W");
                }
            }
            let top_fit = fit_ellipsis(&top_lbl, 10.8 * s, FontKind::Bold, (info_max_w - 22.0 * s).max(30.0 * s));
            draw_text(pm, &top_fit, x + 29.0 * s, card_y + 6.5 * s, 10.8 * s, FontKind::Bold, colors.text);

            let mut sub_lbl = if let Some(secs) = self.snap.battery_remaining_secs {
                if chg {
                    format!("{} to full", format_remaining_hm(secs))
                } else {
                    format!("{} left", format_remaining_hm(secs))
                }
            } else if chg {
                "Charging".to_string()
            } else {
                "On Battery".to_string()
            };
            if let Some(temp) = self.snap.battery_details.temperature_c {
                sub_lbl.push_str(&format!(" · {temp:.0}°C"));
            }
            if let Some(health) = self.snap.battery_details.health_pct {
                sub_lbl.push_str(&format!(" · {health:.0}% Health"));
            }
            let sub_fit = fit_ellipsis(&sub_lbl, 9.4 * s, FontKind::Regular, info_max_w);
            draw_text(pm, &sub_fit, x + 10.0 * s, card_y + 22.5 * s, 9.4 * s, FontKind::Regular, colors.text_dim);
        } else {
            draw_text(pm, "AC Power", x + 10.0 * s, card_y + 6.5 * s, 10.8 * s, FontKind::Bold, colors.text);
            let sub_lbl = format!("Power Mode · {}", self.snap.power_mode.label());
            let sub_fit = fit_ellipsis(&sub_lbl, 9.4 * s, FontKind::Regular, info_max_w);
            draw_text(pm, &sub_fit, x + 10.0 * s, card_y + 22.5 * s, 9.4 * s, FontKind::Regular, colors.text_dim);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_util_plugins(
        &mut self,
        pm: &mut Pixmap,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        alpha: f32,
        colors: &IslandColors,
    ) {
        let s = self.scale;
        if self.plugins_cache.is_empty() {
            let cx = x + w * 0.5;
            let icon_sz = 18.0 * s;
            plugins::draw_plugin_icon(
                pm,
                "sparkle",
                std::path::Path::new("."),
                true,
                cx - icon_sz * 0.5,
                y + 10.0 * s,
                icon_sz,
                colors.accent,
                None,
            );
            let title = "No Canopy plugins";
            let (tw, _) = measure(title, 10.8 * s, FontKind::Bold);
            draw_text(pm, title, cx - tw * 0.5, y + 34.0 * s, 10.8 * s, FontKind::Bold, colors.text);
            let hint = "%APPDATA%\\Canopy\\plugins";
            let (hw, _) = measure(hint, 8.6 * s, FontKind::Regular);
            draw_text(pm, hint, cx - hw * 0.5, y + 51.0 * s, 8.6 * s, FontKind::Regular, colors.text_dim);

            let btn_w = 96.0 * s;
            let btn_h = 24.0 * s;
            let btn_rect = HitRect {
                kind: NotchHit::PluginsOpenSettings,
                x0: cx - btn_w * 0.5,
                y0: y + 76.0 * s,
                x1: cx + btn_w * 0.5,
                y1: y + 76.0 * s + btn_h,
            };
            self.hits.push(btn_rect);
            let hov = self.hovered_hit == Some(NotchHit::PluginsOpenSettings);
            if let Some(bg) = rounded_rect(btn_rect.x0, btn_rect.y0, btn_w, btn_h, btn_h * 0.5) {
                fill_path(pm, &bg, if hov { colors.pill_active } else { colors.pill_hover });
                stroke_path(pm, &bg, colors.card_border, 0.8 * s);
            }
            let lbl = "Open Settings";
            let (lw, lh) = measure(lbl, 9.2 * s, FontKind::Medium);
            draw_text(pm, lbl, btn_rect.x0 + (btn_w - lw) * 0.5, btn_rect.y0 + (btn_h - lh) * 0.5, 9.2 * s, FontKind::Medium, colors.text);
            return;
        }

        if self.selected_plugin_idx >= self.plugins_cache.len() {
            self.selected_plugin_idx = 0;
        }
        let snap = self.plugins_cache[self.selected_plugin_idx].clone();
        let multi = self.plugins_cache.len() > 1;

        // Compact plugin header row
        let hdr_h = 20.0 * s;
        let ref_sz = 18.0 * s;
        let ref_rect = HitRect {
            kind: NotchHit::PluginRefresh,
            x0: x + w - ref_sz,
            y0: y + (hdr_h - ref_sz) * 0.5,
            x1: x + w,
            y1: y + (hdr_h + ref_sz) * 0.5,
        };
        self.hits.push(ref_rect);
        if let Some(bg) = circle((ref_rect.x0 + ref_rect.x1) * 0.5, (ref_rect.y0 + ref_rect.y1) * 0.5, ref_sz * 0.5) {
            fill_path(
                pm,
                &bg,
                if self.hovered_hit == Some(NotchHit::PluginRefresh) {
                    colors.pill_active
                } else {
                    colors.pill_fill
                },
            );
        }
        draw_refresh_icon(
            pm,
            (ref_rect.x0 + ref_rect.x1) * 0.5,
            (ref_rect.y0 + ref_rect.y1) * 0.5,
            4.5 * s,
            if self.hovered_hit == Some(NotchHit::PluginRefresh) {
                colors.text
            } else {
                colors.text_dim
            },
            s,
        );

        let mut name_x = x + 2.0 * s;
        let mut name_right = ref_rect.x0 - 6.0 * s;
        if multi {
            let nav_sz = 16.0 * s;
            let prev_rect = HitRect {
                kind: NotchHit::PluginPrev,
                x0: x,
                y0: y + (hdr_h - nav_sz) * 0.5,
                x1: x + nav_sz,
                y1: y + (hdr_h + nav_sz) * 0.5,
            };
            let next_rect = HitRect {
                kind: NotchHit::PluginNext,
                x0: ref_rect.x0 - 4.0 * s - nav_sz,
                y0: y + (hdr_h - nav_sz) * 0.5,
                x1: ref_rect.x0 - 4.0 * s,
                y1: y + (hdr_h + nav_sz) * 0.5,
            };
            self.hits.push(prev_rect);
            self.hits.push(next_rect);
            for (r, ch) in [(prev_rect, "‹"), (next_rect, "›")] {
                if self.hovered_hit == Some(r.kind) {
                    if let Some(bg) = circle((r.x0 + r.x1) * 0.5, (r.y0 + r.y1) * 0.5, nav_sz * 0.5) {
                        fill_path(pm, &bg, colors.pill_hover);
                    }
                }
                let (cw, cth) = measure(ch, 11.5 * s, FontKind::Bold);
                draw_text(pm, ch, r.x0 + (nav_sz - cw) * 0.5, r.y0 + (nav_sz - cth) * 0.5 - 0.5 * s, 11.5 * s, FontKind::Bold, colors.text_dim);
            }
            name_x = prev_rect.x1 + 3.0 * s;
            name_right = next_rect.x0 - 3.0 * s;
        }

        let name_fit = fit_ellipsis(&snap.name, 9.8 * s, FontKind::Bold, (name_right - name_x).max(36.0 * s));
        let (_, nh) = measure(&name_fit, 9.8 * s, FontKind::Bold);
        draw_text(pm, &name_fit, name_x, y + (hdr_h - nh) * 0.5, 9.8 * s, FontKind::Bold, colors.text);

        let body_y = y + hdr_h + 4.0 * s;
        let body_h = (y + h - body_y).max(20.0 * s);

        let Some(ref payload) = snap.payload else {
            let (msg, col) = if let Some(ref err) = snap.last_error {
                (err.as_str(), Color::from_rgba8(235, 96, 96, (235.0 * alpha) as u8))
            } else {
                ("Loading...", colors.text_dim)
            };
            let fit = fit_ellipsis(msg, 9.0 * s, FontKind::Regular, w - 4.0 * s);
            let (mw, mh) = measure(&fit, 9.0 * s, FontKind::Regular);
            draw_text(pm, &fit, x + (w - mw) * 0.5, body_y + (body_h - mh) * 0.42, 9.0 * s, FontKind::Regular, col);
            return;
        };

        let items: &[PluginItem] = match payload.popover.as_ref() {
            Some(pop) if !pop.items.is_empty() => &pop.items,
            Some(pop) if !pop.tabs.is_empty() => &pop.tabs[0].items,
            _ => &[],
        };

        if items.is_empty() {
            let main_txt = payload.bar.text.as_deref().unwrap_or("Ready");
            let m_fit = fit_ellipsis(main_txt, 14.0 * s, FontKind::Bold, w - 8.0 * s);
            let (mw, _) = measure(&m_fit, 14.0 * s, FontKind::Bold);
            draw_text(pm, &m_fit, x + (w - mw) * 0.5, body_y + 18.0 * s, 14.0 * s, FontKind::Bold, colors.accent);
            if let Some(ref tip) = payload.bar.tooltip {
                let t_fit = fit_ellipsis(tip, 8.8 * s, FontKind::Regular, w - 8.0 * s);
                let (tw, _) = measure(&t_fit, 8.8 * s, FontKind::Regular);
                draw_text(pm, &t_fit, x + (w - tw) * 0.5, body_y + 42.0 * s, 8.8 * s, FontKind::Regular, colors.text_dim);
            }
            return;
        }

        let mut ry = body_y;
        let max_y = y + h;
        let mut shown = 0usize;
        for (item_idx, item) in items.iter().enumerate() {
            if shown >= 4 || ry + 14.0 * s > max_y {
                break;
            }
            match item {
                PluginItem::Divider => continue,
                PluginItem::Header { title, right, .. } => {
                    let r_px = 8.2 * s;
                    let rw = if !right.is_empty() {
                        let rf = fit_ellipsis(right, r_px, FontKind::Regular, w * 0.42);
                        let (m, _) = measure(&rf, r_px, FontKind::Regular);
                        draw_text(pm, &rf, x + w - m - 2.0 * s, ry + 1.0 * s, r_px, FontKind::Regular, colors.text_dim);
                        m + 6.0 * s
                    } else {
                        0.0
                    };
                    let tf = fit_ellipsis(title, 9.2 * s, FontKind::Bold, (w - rw - 4.0 * s).max(36.0 * s));
                    draw_text(pm, &tf, x + 2.0 * s, ry, 9.2 * s, FontKind::Bold, colors.text);
                    ry += 16.0 * s;
                    shown += 1;
                }
                PluginItem::Progress {
                    label,
                    value,
                    left_text,
                    right_text,
                    ..
                } => {
                    let rtxt = if !right_text.is_empty() {
                        right_text.as_str()
                    } else {
                        left_text.as_str()
                    };
                    let r_px = 8.2 * s;
                    let rf = fit_ellipsis(rtxt, r_px, FontKind::Medium, w * 0.5);
                    let (rw, _) = measure(&rf, r_px, FontKind::Medium);
                    if !rf.is_empty() {
                        draw_text(pm, &rf, x + w - rw - 2.0 * s, ry, r_px, FontKind::Medium, colors.text_dim);
                    }
                    let lf = fit_ellipsis(label, 8.8 * s, FontKind::Medium, (w - rw - 8.0 * s).max(36.0 * s));
                    draw_text(pm, &lf, x + 2.0 * s, ry, 8.8 * s, FontKind::Medium, colors.text);
                    let bar_y = ry + 12.5 * s;
                    let bar_h = 4.5 * s;
                    if let Some(tr) = rounded_rect(x + 2.0 * s, bar_y, w - 4.0 * s, bar_h, bar_h * 0.5) {
                        fill_path(pm, &tr, colors.track_bg);
                    }
                    let fw = (w - 4.0 * s) * value.clamp(0.0, 1.0);
                    if fw > 1.0 {
                        if let Some(fl) = rounded_rect(x + 2.0 * s, bar_y, fw.max(bar_h), bar_h, bar_h * 0.5) {
                            fill_path(pm, &fl, colors.accent);
                        }
                    }
                    ry += 22.0 * s;
                    shown += 1;
                }
                PluginItem::Row {
                    label, right_text, ..
                } => {
                    let r_px = 8.6 * s;
                    let rf = fit_ellipsis(right_text, r_px, FontKind::Medium, w * 0.45);
                    let (rw, _) = measure(&rf, r_px, FontKind::Medium);
                    if !rf.is_empty() {
                        draw_text(pm, &rf, x + w - rw - 2.0 * s, ry + 1.0 * s, r_px, FontKind::Medium, colors.text);
                    }
                    let lf = fit_ellipsis(label, 8.8 * s, FontKind::Regular, (w - rw - 8.0 * s).max(36.0 * s));
                    draw_text(pm, &lf, x + 2.0 * s, ry + 1.0 * s, 8.8 * s, FontKind::Regular, colors.text_dim);
                    ry += 16.5 * s;
                    shown += 1;
                }
                PluginItem::Action { label, .. } => {
                    let ph = 20.0 * s;
                    if ry + ph > max_y {
                        break;
                    }
                    let rect = HitRect {
                        kind: NotchHit::PluginAction(item_idx),
                        x0: x,
                        y0: ry,
                        x1: x + w,
                        y1: ry + ph,
                    };
                    self.hits.push(rect);
                    let hov = self.hovered_hit == Some(rect.kind);
                    if let Some(bg) = rounded_rect(rect.x0, rect.y0, w, ph, ph * 0.5) {
                        fill_path(pm, &bg, if hov { colors.pill_active } else { colors.pill_hover });
                        stroke_path(pm, &bg, colors.card_border, 0.7 * s);
                    }
                    let lf = fit_ellipsis(label, 8.8 * s, FontKind::Medium, w - 16.0 * s);
                    let (lw, lh) = measure(&lf, 8.8 * s, FontKind::Medium);
                    draw_text(pm, &lf, x + (w - lw) * 0.5, ry + (ph - lh) * 0.5, 8.8 * s, FontKind::Medium, colors.accent);
                    ry += ph + 3.0 * s;
                    shown += 1;
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_lyrics_drawer(
        &self,
        pm: &mut Pixmap,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        pos_secs: f64,
        colors: &IslandColors,
    ) {
        let s = self.scale;
        let lyr = notch_lyrics::snapshot();
        let msg_px = 11.0 * s;

        match lyr.status {
            LyricsStatus::Idle => {
                let (tw, th) = measure("Play a track to see lyrics", msg_px, FontKind::Regular);
                draw_text(pm, "Play a track to see lyrics", x + (w - tw) * 0.5, y + (h - th) * 0.45, msg_px, FontKind::Regular, colors.text_dim);
            }
            LyricsStatus::Loading => {
                let (tw, th) = measure("Loading lyrics...", msg_px, FontKind::Regular);
                draw_text(pm, "Loading lyrics...", x + (w - tw) * 0.5, y + (h - th) * 0.45, msg_px, FontKind::Regular, colors.text_dim);
            }
            LyricsStatus::NotFound => {
                let (tw, th) = measure("No lyrics found", msg_px, FontKind::Regular);
                draw_text(pm, "No lyrics found", x + (w - tw) * 0.5, y + (h - th) * 0.45, msg_px, FontKind::Regular, colors.text_dim);
            }
            LyricsStatus::Error => {
                let (tw, th) = measure("Lyrics unavailable", msg_px, FontKind::Regular);
                draw_text(pm, "Lyrics unavailable", x + (w - tw) * 0.5, y + (h - th) * 0.45, msg_px, FontKind::Regular, colors.text_dim);
            }
            LyricsStatus::Ready => {
                if lyr.lines.is_empty() {
                    let (tw, th) = measure("No lyrics found", msg_px, FontKind::Regular);
                    draw_text(pm, "No lyrics found", x + (w - tw) * 0.5, y + (h - th) * 0.45, msg_px, FontKind::Regular, colors.text_dim);
                    return;
                }
                let active_idx = notch_lyrics::active_line_index(&lyr, pos_secs);
                let visible = 4usize;
                let start = match active_idx {
                    Some(idx) => idx.saturating_sub(1).min(lyr.lines.len().saturating_sub(visible)),
                    None => 0,
                };
                let row_h = (h / visible as f32).min(20.0 * s).max(16.0 * s);
                for (row, i) in (start..(start + visible).min(lyr.lines.len())).enumerate() {
                    let line = &lyr.lines[i];
                    let is_active = lyr.synced && active_idx == Some(i);
                    let px = if is_active { 11.8 * s } else { 10.2 * s };
                    let kind = if is_active { FontKind::Bold } else { FontKind::Regular };
                    let col = if is_active {
                        colors.text
                    } else {
                        colors.text_dim
                    };
                    let txt = if line.text.trim().is_empty() { "♪" } else { line.text.trim() };
                    let fitted = fit_ellipsis(txt, px, kind, w - 8.0 * s);
                    let (tw, th) = measure(&fitted, px, kind);
                    let ry = y + row as f32 * row_h + (row_h - th) * 0.5;
                    draw_text(pm, &fitted, x + (w - tw) * 0.5, ry, px, kind, col);
                }
            }
        }
    }

    fn render_up_next_drawer(
        &mut self,
        pm: &mut Pixmap,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        colors: &IslandColors,
    ) {
        let s = self.scale;
        if self.snap.media_sessions.is_empty() {
            let px = 11.0 * s;
            let (tw, th) = measure("No active media sessions", px, FontKind::Regular);
            draw_text(pm, "No active media sessions", x + (w - tw) * 0.5, y + (h - th) * 0.45, px, FontKind::Regular, colors.text_dim);
            return;
        }
        let row_h = 26.0 * s;
        let max_rows = ((h / row_h).floor() as usize).clamp(1, 3);
        for (i, sess) in self.snap.media_sessions.iter().take(max_rows).enumerate() {
            let ry = y + i as f32 * row_h;
            let rh = row_h - 3.0 * s;
            let rect = HitRect {
                kind: NotchHit::UpNextSession(i),
                x0: x,
                y0: ry,
                x1: x + w,
                y1: ry + rh,
            };
            self.hits.push(rect);
            let hovered = self.hovered_hit == Some(rect.kind);
            let selected = sess.is_current
                || self
                    .snap
                    .media_selected_source
                    .as_deref()
                    .map(|sel| sel == sess.app_id)
                    .unwrap_or(false);
            if selected || hovered {
                if let Some(bg) = rounded_rect(rect.x0, rect.y0, w, rh, 7.0 * s) {
                    fill_path(pm, &bg, if selected { colors.pill_active } else { colors.pill_hover });
                }
            }
            let cy = rect.y0 + rh * 0.5;
            if let Some(dot) = circle(x + 10.0 * s, cy, 3.0 * s) {
                fill_path(pm, &dot, if sess.playing { colors.accent } else { colors.text_dim });
            }
            let badge = if sess.playing { "Playing" } else { "Paused" };
            let bpx = 9.2 * s;
            let (bw, bh) = measure(badge, bpx, FontKind::Medium);
            draw_text(
                pm,
                badge,
                x + w - bw - 8.0 * s,
                cy - bh * 0.5,
                bpx,
                FontKind::Medium,
                if sess.playing { colors.accent } else { colors.text_dim },
            );

            let label = if !sess.title.is_empty() {
                format!("{} · {}", sess.name, sess.title)
            } else {
                sess.name.clone()
            };
            let px = 10.2 * s;
            let kind = if selected { FontKind::Bold } else { FontKind::Regular };
            let fitted = fit_ellipsis(&label, px, kind, w - bw - 34.0 * s);
            let (_, th) = measure(&fitted, px, kind);
            draw_text(pm, &fitted, x + 20.0 * s, cy - th * 0.5, px, kind, colors.text);
        }
    }

    fn render_audio_drawer(
        &mut self,
        pm: &mut Pixmap,
        x: f32,
        y: f32,
        w: f32,
        _h: f32,
        colors: &IslandColors,
    ) {
        let s = self.scale;
        let col_gap = 18.0 * s;
        let col_w = (w - col_gap) * 0.5;
        let lx = x;
        let rx = x + col_w + col_gap;

        // Vertical divider between Audio left/right columns
        let mut vdiv = PathBuilder::new();
        vdiv.move_to(lx + col_w + col_gap * 0.5, y + 2.0 * s);
        vdiv.line_to(lx + col_w + col_gap * 0.5, y + 80.0 * s);
        if let Some(line) = vdiv.finish() {
            stroke_path(pm, &line, colors.divider, 1.0 * s);
        }

        // Left column: Volume + Mute + slider + Preferred player + Include other players
        let vol_eff = if self.snap.muted { 0.0 } else { self.snap.volume.clamp(0.0, 1.0) };
        let pct_str = if self.snap.muted {
            "Muted".to_string()
        } else {
            format!("{}%", (vol_eff * 100.0).round() as u8)
        };
        let mute_hit = HitRect {
            kind: NotchHit::AudioMute,
            x0: lx,
            y0: y,
            x1: lx + 82.0 * s,
            y1: y + 16.0 * s,
        };
        self.hits.push(mute_hit);
        draw_text(pm, "Volume", lx, y + 1.0 * s, 10.5 * s, FontKind::Bold, colors.text);
        let (pcw, _) = measure(&pct_str, 10.0 * s, FontKind::Medium);
        draw_text(pm, &pct_str, lx + col_w - pcw, y + 1.5 * s, 10.0 * s, FontKind::Medium, colors.text_dim);

        let slider_y = y + 22.0 * s;
        let slider_hit = HitRect {
            kind: NotchHit::AudioVolSlider,
            x0: lx,
            y0: slider_y - 6.0 * s,
            x1: lx + col_w,
            y1: slider_y + 10.0 * s,
        };
        self.hits.push(slider_hit);
        let track_h = 4.5 * s;
        if let Some(tr) = rounded_rect(lx, slider_y, col_w, track_h, track_h * 0.5) {
            fill_path(pm, &tr, colors.track_bg);
        }
        let fw = col_w * vol_eff;
        if fw > 1.0 {
            if let Some(fl) = rounded_rect(lx, slider_y, fw.max(track_h), track_h, track_h * 0.5) {
                fill_path(pm, &fl, colors.accent);
            }
        }
        let thumb_x = (lx + fw).clamp(lx + 5.0 * s, lx + col_w - 5.0 * s);
        if let Some(th) = circle(thumb_x, slider_y + track_h * 0.5, 5.2 * s) {
            fill_path(pm, &th, colors.text);
        }

        // Preferred player pill
        let pref_y = y + 37.0 * s;
        draw_text(pm, "Preferred", lx, pref_y + 3.0 * s, 9.6 * s, FontKind::Regular, colors.text_dim);
        let pref_label = if self.cfg.notch.preferred_player.trim().is_empty() {
            "Automatic".to_string()
        } else {
            self.cfg.notch.preferred_player.clone()
        };
        let pref_fit = fit_ellipsis(&pref_label, 9.0 * s, FontKind::Medium, 92.0 * s);
        let (prw, prh) = measure(&pref_fit, 9.0 * s, FontKind::Medium);
        let pill_w = prw + 14.0 * s;
        let pill_h = 18.0 * s;
        let pref_rect = HitRect {
            kind: NotchHit::AudioPreferredPlayer,
            x0: lx + col_w - pill_w,
            y0: pref_y,
            x1: lx + col_w,
            y1: pref_y + pill_h,
        };
        self.hits.push(pref_rect);
        if let Some(bg) = rounded_rect(pref_rect.x0, pref_rect.y0, pill_w, pill_h, pill_h * 0.5) {
            fill_path(
                pm,
                &bg,
                if self.hovered_hit == Some(NotchHit::AudioPreferredPlayer) {
                    colors.pill_active
                } else {
                    colors.pill_hover
                },
            );
        }
        draw_text(pm, &pref_fit, pref_rect.x0 + 7.0 * s, pref_rect.y0 + (pill_h - prh) * 0.5, 9.0 * s, FontKind::Medium, colors.text);

        // Include other players toggle
        let tog_y = y + 61.0 * s;
        draw_text(pm, "Other players", lx, tog_y + 2.5 * s, 9.6 * s, FontKind::Regular, colors.text_dim);
        let tw = 30.0 * s;
        let th = 17.0 * s;
        let tog_rect = HitRect {
            kind: NotchHit::AudioIncludeOthers,
            x0: lx + col_w - tw,
            y0: tog_y,
            x1: lx + col_w,
            y1: tog_y + th,
        };
        self.hits.push(tog_rect);
        let on = self.cfg.notch.include_other_players;
        if let Some(bg) = rounded_rect(tog_rect.x0, tog_rect.y0, tw, th, th * 0.5) {
            fill_path(pm, &bg, if on { ios_green() } else { colors.track_bg });
        }
        let knob_cx = if on { tog_rect.x1 - th * 0.5 } else { tog_rect.x0 + th * 0.5 };
        if let Some(k) = circle(knob_cx, tog_rect.y0 + th * 0.5, th * 0.38) {
            fill_path(pm, &k, Color::from_rgba8(255, 255, 255, 255));
        }

        // Right column: Music source list
        draw_text(pm, "Music source", rx, y + 1.0 * s, 10.5 * s, FontKind::Bold, colors.text);
        let mut sy = y + 17.0 * s;
        let row_h = 16.0 * s;

        let auto_selected = self.snap.media_selected_source.is_none();
        let auto_rect = HitRect {
            kind: NotchHit::AudioSourceAuto,
            x0: rx - 2.0 * s,
            y0: sy,
            x1: rx + col_w + 2.0 * s,
            y1: sy + row_h,
        };
        self.hits.push(auto_rect);
        if auto_selected || self.hovered_hit == Some(NotchHit::AudioSourceAuto) {
            if let Some(bg) = rounded_rect(auto_rect.x0, auto_rect.y0, auto_rect.x1 - auto_rect.x0, row_h, 5.0 * s) {
                fill_path(pm, &bg, if auto_selected { colors.pill_active } else { colors.pill_hover });
            }
        }
        if auto_selected {
            draw_check_icon(pm, rx + 5.0 * s, sy + row_h * 0.5, 4.0 * s, colors.accent, s);
        }
        draw_text(pm, "Automatic", rx + 15.0 * s, sy + 2.0 * s, 9.4 * s, FontKind::Medium, colors.text);
        sy += row_h + 1.0 * s;

        for (i, sess) in self.snap.media_sessions.iter().take(3).enumerate() {
            let sel = self
                .snap
                .media_selected_source
                .as_deref()
                .map(|id| id == sess.app_id)
                .unwrap_or(false);
            let r = HitRect {
                kind: NotchHit::AudioSource(i),
                x0: rx - 2.0 * s,
                y0: sy,
                x1: rx + col_w + 2.0 * s,
                y1: sy + row_h,
            };
            self.hits.push(r);
            if sel || self.hovered_hit == Some(r.kind) {
                if let Some(bg) = rounded_rect(r.x0, r.y0, r.x1 - r.x0, row_h, 5.0 * s) {
                    fill_path(pm, &bg, if sel { colors.pill_active } else { colors.pill_hover });
                }
            }
            if sel {
                draw_check_icon(pm, rx + 5.0 * s, sy + row_h * 0.5, 4.0 * s, colors.accent, s);
            }
            let badge = if sess.playing { "Playing" } else { "Paused" };
            let (bw, _) = measure(badge, 8.6 * s, FontKind::Medium);
            draw_text(
                pm,
                badge,
                rx + col_w - bw - 2.0 * s,
                sy + 2.8 * s,
                8.6 * s,
                FontKind::Medium,
                if sess.playing { ios_green() } else { colors.text_dim },
            );
            let name = fit_ellipsis(&sess.name, 9.4 * s, FontKind::Regular, col_w - bw - 24.0 * s);
            draw_text(pm, &name, rx + 15.0 * s, sy + 2.0 * s, 9.4 * s, FontKind::Regular, colors.text);
            sy += row_h + 1.0 * s;
        }
    }

    fn point_in_notch_local(&self, x: f32, y: f32) -> bool {
        let [nx, ny, nw, nh] = self.notch_rect_local;
        x >= nx && x <= nx + nw && y >= ny && y <= ny + nh
    }

    fn point_in_interactive_local(&self, x: f32, y: f32) -> bool {
        if self.point_in_notch_local(x, y) {
            return true;
        }
        if self.expanded {
            let [nx, ny, nw, _] = self.notch_rect_local;
            let ext = (SIDE_BTN_GAP_DIP + SIDE_BTN_D_DIP + 4.0) * self.scale;
            return x >= nx - ext
                && x <= nx + nw + ext
                && y >= ny + 40.0 * self.scale
                && y <= ny + 142.0 * self.scale;
        }
        false
    }

    fn cursor_in_interactive_screen(&self) -> bool {
        let mut pt = POINT::default();
        if unsafe { GetCursorPos(&mut pt) }.is_err() {
            return false;
        }
        let lx = (pt.x - self.win_x) as f32;
        let ly = (pt.y - self.win_y) as f32;
        self.point_in_interactive_local(lx, ly)
    }

    fn find_hit(&self, x: f32, y: f32) -> Option<HitRect> {
        self.hits.iter().copied().find(|h| h.contains(x, y))
    }

    fn apply_drag(&mut self, target: DragTarget, rect: HitRect, x: f32) {
        let frac = ((x - rect.x0) / (rect.x1 - rect.x0).max(1.0)).clamp(0.0, 1.0);
        match target {
            DragTarget::Seek => {
                if self.snap.media_available && self.snap.media_duration_secs > 0.0 {
                    let pos = frac as f64 * self.snap.media_duration_secs;
                    self.snap.media_position_secs = pos;
                    self.snap.media_timeline_updated_ms = unsafe { GetTickCount64() };
                    sysctrl::media_seek(pos);
                } else if self.demo.active {
                    self.demo.position_secs = frac as f64 * self.demo.duration_secs;
                }
            }
            DragTarget::AudioVolume => {
                if (frac - self.snap.volume).abs() >= 0.005 || frac == 0.0 || frac == 1.0 {
                    sysctrl::set_volume(frac);
                    self.snap.volume = frac;
                    if frac > 0.0 {
                        self.snap.muted = false;
                    }
                }
            }
        }
        self.needs_render = true;
        frameclock::set_animating(true);
    }

    fn on_mouse_move(&mut self, x: f32, y: f32) {
        if let Some((target, rect)) = self.dragging {
            self.apply_drag(target, rect, x);
            return;
        }

        if !self.tracking_leave {
            let mut tme = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: self.win.hwnd,
                dwHoverTime: 0,
            };
            unsafe {
                let _ = TrackMouseEvent(&mut tme);
            }
            self.tracking_leave = true;
        }

        self.kill_timer_leave();

        if self.cfg.notch.idle_style == NotchIdleStyle::AutoHide && !self.hovered_strip {
            self.hovered_strip = true;
            self.needs_render = true;
            frameclock::set_animating(true);
        }

        if !self.expanded && self.cfg.notch.expand_on_hover && !self.hud_active && !self.toast.active {
            self.set_timer_expand();
        }

        if self.expanded {
            let new_hit = self.find_hit(x, y).map(|h| h.kind);
            if new_hit != self.hovered_hit {
                self.hovered_hit = new_hit;
                self.needs_render = true;
                frameclock::set_animating(true);
            }
        }
    }

    fn on_mouse_leave(&mut self) {
        if self.dragging.is_some() {
            return;
        }
        self.tracking_leave = false;
        self.hovered_hit = None;
        self.kill_timer_expand();

        if self.expanded && !self.demo.pinned {
            self.set_timer_leave();
        } else if self.expanded {
            self.needs_render = true;
            frameclock::set_animating(true);
        } else if self.cfg.notch.idle_style == NotchIdleStyle::AutoHide && self.hovered_strip {
            self.hovered_strip = false;
            self.needs_render = true;
            frameclock::set_animating(true);
        }
    }

    fn on_lbutton_down(&mut self, x: f32, y: f32) -> Option<DeferredAction> {
        if !self.expanded {
            self.expand_now();
            return None;
        }
        let hit = self.find_hit(x, y);
        let Some(h) = hit else {
            if !self.point_in_interactive_local(x, y) {
                self.collapse_animated();
            }
            return None;
        };

        self.demo.pinned = false;
        match h.kind {
            // Left card: Media transport & drawers
            NotchHit::MediaShuffle => {
                if self.snap.media_available {
                    sysctrl::media_toggle_shuffle();
                    self.snap.media_shuffle = Some(!self.snap.media_shuffle.unwrap_or(false));
                } else if self.demo.active {
                    self.demo.shuffle = !self.demo.shuffle;
                }
                self.needs_render = true;
                frameclock::set_animating(true);
            }
            NotchHit::Prev => {
                if self.snap.media_available {
                    sysctrl::media_action(MediaAction::Prev);
                } else if self.demo.active {
                    self.demo.position_secs = 0.0;
                }
                self.needs_render = true;
                frameclock::set_animating(true);
            }
            NotchHit::PlayPause => {
                if self.snap.media_available {
                    sysctrl::media_action(MediaAction::PlayPause);
                    self.snap.media_playing = !self.snap.media_playing;
                    self.last_media_playing = self.snap.media_playing;
                } else if self.demo.active {
                    self.demo.playing = !self.demo.playing;
                }
                self.needs_render = true;
                frameclock::set_animating(true);
            }
            NotchHit::Next => {
                if self.snap.media_available {
                    sysctrl::media_action(MediaAction::Next);
                } else if self.demo.active {
                    self.demo.position_secs = 0.0;
                }
                self.needs_render = true;
                frameclock::set_animating(true);
            }
            NotchHit::MediaAudio => {
                self.bottom_drawer = if self.bottom_drawer == BottomDrawer::Audio {
                    BottomDrawer::None
                } else {
                    sysctrl::request_media_refresh();
                    BottomDrawer::Audio
                };
                self.needs_render = true;
                frameclock::set_animating(true);
            }
            NotchHit::SeekBar => {
                self.dragging = Some((DragTarget::Seek, h));
                unsafe {
                    SetCapture(self.win.hwnd);
                }
                self.apply_drag(DragTarget::Seek, h, x);
            }
            NotchHit::DrawerLyrics => {
                self.bottom_drawer = if self.bottom_drawer == BottomDrawer::Lyrics {
                    BottomDrawer::None
                } else {
                    self.maybe_request_lyrics();
                    BottomDrawer::Lyrics
                };
                self.needs_render = true;
                frameclock::set_animating(true);
            }
            NotchHit::DrawerUpNext => {
                self.bottom_drawer = if self.bottom_drawer == BottomDrawer::UpNext {
                    BottomDrawer::None
                } else {
                    sysctrl::request_media_refresh();
                    BottomDrawer::UpNext
                };
                self.needs_render = true;
                frameclock::set_animating(true);
            }

            // Bottom drawer controls
            NotchHit::UpNextSession(idx) => {
                if let Some(sess) = self.snap.media_sessions.get(idx) {
                    sysctrl::set_media_source(Some(sess.app_id.clone()));
                    sysctrl::request_media_refresh();
                }
                self.needs_render = true;
                frameclock::set_animating(true);
            }
            NotchHit::AudioMute => {
                sysctrl::toggle_mute();
                self.snap.muted = !self.snap.muted;
                self.needs_render = true;
                frameclock::set_animating(true);
            }
            NotchHit::AudioVolSlider => {
                self.dragging = Some((DragTarget::AudioVolume, h));
                unsafe {
                    SetCapture(self.win.hwnd);
                }
                self.apply_drag(DragTarget::AudioVolume, h, x);
            }
            NotchHit::AudioSourceAuto => {
                sysctrl::set_media_source(None);
                self.snap.media_selected_source = None;
                sysctrl::request_media_refresh();
                self.needs_render = true;
                frameclock::set_animating(true);
            }
            NotchHit::AudioSource(idx) => {
                if let Some(sess) = self.snap.media_sessions.get(idx) {
                    let id = sess.app_id.clone();
                    sysctrl::set_media_source(Some(id.clone()));
                    self.snap.media_selected_source = Some(id);
                    sysctrl::request_media_refresh();
                }
                self.needs_render = true;
                frameclock::set_animating(true);
            }
            NotchHit::AudioPreferredPlayer => {
                let mut options: Vec<String> = vec![String::new()];
                for sess in &self.snap.media_sessions {
                    if !sess.name.is_empty() && !options.iter().any(|o| o.eq_ignore_ascii_case(&sess.name)) {
                        options.push(sess.name.clone());
                    }
                }
                let cur_idx = options
                    .iter()
                    .position(|o| o.eq_ignore_ascii_case(&self.cfg.notch.preferred_player))
                    .unwrap_or(0);
                let next = options[(cur_idx + 1) % options.len()].clone();
                self.cfg.notch.preferred_player = next.clone();
                let _ = config::save(&self.cfg);
                sysctrl::set_media_preferences(next, self.cfg.notch.include_other_players);
                sysctrl::request_media_refresh();
                self.needs_render = true;
                frameclock::set_animating(true);
            }
            NotchHit::AudioIncludeOthers => {
                let next = !self.cfg.notch.include_other_players;
                self.cfg.notch.include_other_players = next;
                let _ = config::save(&self.cfg);
                sysctrl::set_media_preferences(self.cfg.notch.preferred_player.clone(), next);
                sysctrl::request_media_refresh();
                self.needs_render = true;
                frameclock::set_animating(true);
            }

            // Right card header
            NotchHit::UtilTabVitals => {
                self.utility_tab = UtilityTab::Vitals;
                let vit = notch_tools::sample_vitals();
                self.vitals_cache = vit;
                self.push_vitals_history(vit);
                self.vitals_tick_count = 0;
                sysctrl::request_battery_refresh();
                self.sync_vitals_timer();
                self.needs_render = true;
                frameclock::set_animating(true);
            }
            NotchHit::UtilTabPlugins => {
                self.utility_tab = UtilityTab::Plugins;
                self.sync_vitals_timer();
                self.plugins_cache = plugins::snapshot();
                if self.selected_plugin_idx >= self.plugins_cache.len() {
                    self.selected_plugin_idx = 0;
                }
                self.needs_render = true;
                frameclock::set_animating(true);
            }
            NotchHit::DeckSettings | NotchHit::PluginsOpenSettings => {
                launcher_ui::open_or_focus_launcher();
            }
            NotchHit::VitalsPowerMode => {
                self.snap.power_mode = sysctrl::cycle_power_mode();
                self.needs_render = true;
                frameclock::set_animating(true);
            }

            // Plugins
            NotchHit::PluginPrev => {
                if self.plugins_cache.len() > 1 {
                    let len = self.plugins_cache.len();
                    self.selected_plugin_idx = (self.selected_plugin_idx + len - 1) % len;
                    self.needs_render = true;
                    frameclock::set_animating(true);
                }
            }
            NotchHit::PluginNext => {
                if self.plugins_cache.len() > 1 {
                    let len = self.plugins_cache.len();
                    self.selected_plugin_idx = (self.selected_plugin_idx + 1) % len;
                    self.needs_render = true;
                    frameclock::set_animating(true);
                }
            }
            NotchHit::PluginRefresh => {
                if let Some(snap) = self.plugins_cache.get(self.selected_plugin_idx) {
                    plugins::trigger_refresh(&snap.id);
                    self.needs_render = true;
                    frameclock::set_animating(true);
                }
            }
            NotchHit::PluginAction(item_idx) => {
                if let Some(snap) = self.plugins_cache.get(self.selected_plugin_idx) {
                    let items: &[PluginItem] = match snap
                        .payload
                        .as_ref()
                        .and_then(|p| p.popover.as_ref())
                    {
                        Some(pop) if !pop.items.is_empty() => &pop.items,
                        Some(pop) if !pop.tabs.is_empty() => &pop.tabs[0].items,
                        _ => &[],
                    };
                    if let Some(PluginItem::Action {
                        open_url,
                        action_id,
                        ..
                    }) = items.get(item_idx)
                    {
                        if let Some(url) = open_url.as_deref() {
                            plugins::open_plugin_url(url);
                        } else if let Some(aid) = action_id.as_deref() {
                            plugins::trigger_action(&snap.id, aid);
                        }
                        self.needs_render = true;
                        frameclock::set_animating(true);
                    }
                }
            }

            // Floating side buttons
            NotchHit::SideWallpaper => {
                let dir = self.cfg.notch.wallpaper_dir.clone();
                if !dir.is_empty() && notch_tools::cycle_wallpaper_in_dir(&dir).is_some() {
                    return None;
                }
                self.collapse_immediate();
                self.render(false);
                return Some(DeferredAction::PickWallpaperFolder);
            }
            NotchHit::SideSnip => {
                self.collapse_immediate();
                self.render(false);
                crate::launcher::open("ms-screenclip:");
            }
            NotchHit::SideMic => {
                self.mic_cache = notch_tools::toggle_mic_mute();
                self.needs_render = true;
                frameclock::set_animating(true);
            }
            NotchHit::SideMute => {
                sysctrl::toggle_mute();
                self.snap.muted = !self.snap.muted;
                self.needs_render = true;
                frameclock::set_animating(true);
            }
        }
        None
    }

    fn on_rbutton_up(&mut self, x: f32, y: f32) -> Option<DeferredAction> {
        if !self.expanded {
            return None;
        }
        if matches!(self.find_hit(x, y).map(|h| h.kind), Some(NotchHit::SideWallpaper)) {
            self.collapse_immediate();
            self.render(false);
            return Some(DeferredAction::PickWallpaperFolder);
        }
        self.collapse_animated();
        if self.cfg.notch.idle_style == NotchIdleStyle::AutoHide {
            self.hovered_strip = false;
        }
        None
    }

    fn on_lbutton_up(&mut self) {
        self.end_drag();
    }

    fn on_timer(&mut self, id: usize) {
        match id {
            TIMER_HOVER_EXPAND => {
                self.kill_timer_expand();
                if self.cfg.notch.enabled
                    && !self.fullscreen_lowered
                    && !self.expanded
                    && self.cfg.notch.expand_on_hover
                    && self.cursor_in_interactive_screen()
                {
                    self.expand_now();
                }
            }
            TIMER_HOVER_LEAVE => {
                self.kill_timer_leave();
                if self.expanded && !self.demo.pinned && !self.cursor_in_interactive_screen() {
                    self.collapse_animated();
                    if self.cfg.notch.idle_style == NotchIdleStyle::AutoHide {
                        self.hovered_strip = false;
                    }
                }
            }
            TIMER_CLICK_OUTSIDE => {
                if !self.expanded {
                    self.kill_timer_outside();
                    return;
                }
                let down = unsafe { (GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16 & 0x8000) != 0 };
                let clicked_edge = down && !self.last_lbutton_down;
                self.last_lbutton_down = down;

                let fg = unsafe { GetForegroundWindow().0 as isize };
                if self.dragging.is_none() && clicked_edge && !self.cursor_in_interactive_screen() {
                    self.collapse_animated();
                    if self.cfg.notch.idle_style == NotchIdleStyle::AutoHide {
                        self.hovered_strip = false;
                    }
                } else if !self.demo.pinned && fg != 0 && self.prev_fg_hwnd != 0 && fg != self.prev_fg_hwnd {
                    self.collapse_animated();
                    if self.cfg.notch.idle_style == NotchIdleStyle::AutoHide {
                        self.hovered_strip = false;
                    }
                }
            }
            TIMER_HUD_TIMEOUT => {
                self.kill_timer_hud();
                if self.hud_active {
                    self.hud_active = false;
                    self.needs_render = true;
                    frameclock::set_animating(true);
                }
            }
            TIMER_TOAST_TIMEOUT => {
                self.kill_timer_toast();
                if self.toast.active {
                    self.toast.active = false;
                    self.needs_render = true;
                    frameclock::set_animating(true);
                }
            }
            TIMER_VITALS_1S => {
                if !self.cfg.notch.enabled
                    || self.fullscreen_lowered
                    || !self.expanded
                    || self.utility_tab != UtilityTab::Vitals
                {
                    self.kill_timer_vitals();
                    return;
                }
                let vit = notch_tools::sample_vitals();
                self.vitals_cache = vit;
                self.push_vitals_history(vit);
                self.vitals_tick_count = self.vitals_tick_count.wrapping_add(1);
                if self.vitals_tick_count % 3 == 0 {
                    sysctrl::request_battery_refresh();
                }
                self.needs_render = true;
                frameclock::set_animating(true);
            }
            TIMER_CALL_POLL => {
                if !self.cfg.notch.enabled || self.fullscreen_lowered {
                    self.sync_call_timer();
                    return;
                }
                if !self.snap.media_available || !self.snap.media_playing || self.snap.media_is_fallback {
                    sysctrl::request_media_refresh();
                }
                match notch_tools::detect_active_call() {
                    Some((app_name, exe_path)) => {
                        self.call_miss_count = 0;
                        let changed = self
                            .active_call
                            .as_ref()
                            .map(|c| c.app_name != app_name)
                            .unwrap_or(true);
                        if changed {
                            self.active_call = Some(notch_tools::ActiveCall {
                                app_name,
                                exe_path,
                                started_ms: unsafe { GetTickCount64() },
                            });
                        }
                        self.mic_cache = notch_tools::read_mic_state();
                        self.sync_call_timer();
                        self.needs_render = true;
                        frameclock::set_animating(true);
                    }
                    None => {
                        if self.active_call.is_some() {
                            self.call_miss_count = self.call_miss_count.saturating_add(1);
                            if self.call_miss_count >= 2 {
                                self.active_call = None;
                                self.call_miss_count = 0;
                                self.sync_call_timer();
                            }
                            self.needs_render = true;
                            frameclock::set_animating(true);
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

// ============================================================================
// Vector Icon Helpers (crisp at all DPI scales)
// ============================================================================

fn draw_visualizer_bars_n<const N: usize>(
    pm: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    levels: &[f32; N],
    color: Color,
    scale: f32,
) {
    let bar_w = (2.6 * scale).min(w / (N as f32 * 1.5));
    let total_bars_w = bar_w * N as f32;
    let gap = if N > 1 {
        ((w - total_bars_w) / (N - 1) as f32).max(1.0 * scale)
    } else {
        0.0
    };
    let cy = y + h * 0.5;
    for (i, &lvl) in levels.iter().enumerate() {
        let bh = (h * lvl.clamp(0.14, 1.0)).max(bar_w);
        let bx = x + i as f32 * (bar_w + gap);
        let by = cy - bh * 0.5;
        if let Some(p) = rounded_rect(bx, by, bar_w, bh, bar_w * 0.5) {
            fill_path(pm, &p, color);
        }
    }
}

fn draw_visualizer_bars(
    pm: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    levels: &[f32; 5],
    color: Color,
    scale: f32,
) {
    draw_visualizer_bars_n(pm, x, y, w, h, levels, color, scale);
}

fn draw_music_note_icon(pm: &mut Pixmap, cx: f32, cy: f32, size: f32, color: Color, scale: f32) {
    let r = size * 0.22;
    let sw = (1.6 * scale).max(1.0);
    if let Some(head1) = circle(cx - size * 0.22, cy + size * 0.28, r) {
        fill_path(pm, &head1, color);
    }
    if let Some(head2) = circle(cx + size * 0.26, cy + size * 0.18, r) {
        fill_path(pm, &head2, color);
    }
    let mut pb = PathBuilder::new();
    pb.move_to(cx - size * 0.05, cy + size * 0.26);
    pb.line_to(cx - size * 0.05, cy - size * 0.34);
    pb.line_to(cx + size * 0.43, cy - size * 0.44);
    pb.line_to(cx + size * 0.43, cy + size * 0.16);
    if let Some(p) = pb.finish() {
        stroke_path_round(pm, &p, color, sw);
    }
}

fn draw_play_icon(pm: &mut Pixmap, cx: f32, cy: f32, r: f32, color: Color) {
    let mut pb = PathBuilder::new();
    pb.move_to(cx - r * 0.68, cy - r * 0.92);
    pb.line_to(cx + r * 0.96, cy);
    pb.line_to(cx - r * 0.68, cy + r * 0.92);
    pb.close();
    if let Some(p) = pb.finish() {
        fill_path(pm, &p, color);
    }
}

fn draw_pause_icon(pm: &mut Pixmap, cx: f32, cy: f32, r: f32, color: Color) {
    let bw = (r * 0.56).max(2.0);
    let bh = r * 1.85;
    let gap = r * 0.42;
    if let Some(l) = rounded_rect(cx - gap * 0.5 - bw, cy - bh * 0.5, bw, bh, bw * 0.35) {
        fill_path(pm, &l, color);
    }
    if let Some(rg) = rounded_rect(cx + gap * 0.5, cy - bh * 0.5, bw, bh, bw * 0.35) {
        fill_path(pm, &rg, color);
    }
}

fn draw_skip_icon(pm: &mut Pixmap, cx: f32, cy: f32, r: f32, forward: bool, color: Color) {
    let dir = if forward { 1.0 } else { -1.0 };
    let mut pb = PathBuilder::new();
    pb.move_to(cx - dir * r * 0.85, cy - r * 0.78);
    pb.line_to(cx + dir * r * 0.45, cy);
    pb.line_to(cx - dir * r * 0.85, cy + r * 0.78);
    pb.close();
    if let Some(tri) = pb.finish() {
        fill_path(pm, &tri, color);
    }
    let bar_w = (r * 0.30).max(1.5);
    let bar_x = if forward {
        cx + r * 0.52
    } else {
        cx - r * 0.52 - bar_w
    };
    if let Some(bar) = rounded_rect(bar_x, cy - r * 0.78, bar_w, r * 1.56, bar_w * 0.4) {
        fill_path(pm, &bar, color);
    }
}

fn draw_shuffle_icon(pm: &mut Pixmap, cx: f32, cy: f32, r: f32, color: Color, scale: f32) {
    let sw = (1.35 * scale).max(1.0);
    let mut pb = PathBuilder::new();
    pb.move_to(cx - r, cy - r * 0.55);
    pb.line_to(cx - r * 0.35, cy - r * 0.55);
    pb.line_to(cx + r * 0.35, cy + r * 0.55);
    pb.line_to(cx + r, cy + r * 0.55);
    pb.move_to(cx - r, cy + r * 0.55);
    pb.line_to(cx - r * 0.35, cy + r * 0.55);
    pb.line_to(cx + r * 0.35, cy - r * 0.55);
    pb.line_to(cx + r, cy - r * 0.55);
    if let Some(p) = pb.finish() {
        stroke_path_round(pm, &p, color, sw);
    }
    let mut arr = PathBuilder::new();
    arr.move_to(cx + r * 0.65, cy - r * 0.85);
    arr.line_to(cx + r, cy - r * 0.55);
    arr.line_to(cx + r * 0.65, cy - r * 0.25);
    arr.move_to(cx + r * 0.65, cy + r * 0.25);
    arr.line_to(cx + r, cy + r * 0.55);
    arr.line_to(cx + r * 0.65, cy + r * 0.85);
    if let Some(ap) = arr.finish() {
        stroke_path_round(pm, &ap, color, sw);
    }
}

fn ios_green_a(alpha: f32) -> Color {
    Color::from_rgba8(48, 209, 88, (245.0 * alpha.clamp(0.0, 1.0)).round() as u8)
}

fn format_remaining_hm(secs: u32) -> String {
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    if h > 0 {
        format!("{h}h {m:02}m")
    } else {
        format!("{}m", m.max(1))
    }
}

fn format_uptime(secs: u64) -> String {
    let d = secs / 86_400;
    let h = (secs % 86_400) / 3600;
    let m = (secs % 3600) / 60;
    if d > 0 {
        format!("{d}d {h}h")
    } else if h > 0 {
        format!("{h}h {m}m")
    } else {
        format!("{m}m")
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_sparkline_card(
    pm: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    title: &str,
    val_text: &str,
    sub_text: &str,
    samples: &[f32],
    line_color: Color,
    colors: &IslandColors,
    alpha: f32,
    scale: f32,
) {
    if let Some(bg) = rounded_rect(x, y, w, h, 9.0 * scale) {
        fill_path(pm, &bg, colors.pill_fill);
        stroke_path(pm, &bg, colors.card_border, 0.8 * scale);
    }
    draw_text(pm, title, x + 6.0 * scale, y + 4.5 * scale, 9.8 * scale, FontKind::Bold, colors.text);
    let (vw, _) = measure(val_text, 10.6 * scale, FontKind::Bold);
    draw_text(pm, val_text, x + w - vw - 6.0 * scale, y + 4.0 * scale, 10.6 * scale, FontKind::Bold, line_color);
    let sub_fit = fit_ellipsis(sub_text, 8.8 * scale, FontKind::Regular, (w - 12.0 * scale).max(20.0 * scale));
    draw_text(pm, &sub_fit, x + 6.0 * scale, y + 16.5 * scale, 8.8 * scale, FontKind::Regular, colors.text_dim);

    let px = x + 6.0 * scale;
    let py = y + 28.5 * scale;
    let pw = (w - 12.0 * scale).max(20.0 * scale);
    let ph = (h - 33.0 * scale).max(12.0 * scale);

    // 50% horizontal guide line
    let mut guide = PathBuilder::new();
    guide.move_to(px, py + ph * 0.5);
    guide.line_to(px + pw, py + ph * 0.5);
    if let Some(gp) = guide.finish() {
        stroke_path(pm, &gp, colors.divider, 0.6 * scale);
    }

    if samples.is_empty() {
        return;
    }

    let mut line_pb = PathBuilder::new();
    let mut area_pb = PathBuilder::new();
    let y_for = |v: f32| py + ph * (1.0 - (v / 100.0).clamp(0.0, 1.0));
    let (last_x, last_y) = if samples.len() == 1 {
        let sy = y_for(samples[0]);
        line_pb.move_to(px, sy);
        line_pb.line_to(px + pw, sy);
        area_pb.move_to(px, py + ph);
        area_pb.line_to(px, sy);
        area_pb.line_to(px + pw, sy);
        area_pb.line_to(px + pw, py + ph);
        area_pb.close();
        (px + pw, sy)
    } else {
        let step = pw / (samples.len() - 1) as f32;
        let first_y = y_for(samples[0]);
        line_pb.move_to(px, first_y);
        area_pb.move_to(px, py + ph);
        area_pb.line_to(px, first_y);
        let mut lx = px;
        let mut ly = first_y;
        for (i, &val) in samples.iter().enumerate().skip(1) {
            lx = px + step * i as f32;
            ly = y_for(val);
            line_pb.line_to(lx, ly);
            area_pb.line_to(lx, ly);
        }
        area_pb.line_to(lx, py + ph);
        area_pb.close();
        (lx, ly)
    };

    if let Some(area) = area_pb.finish() {
        fill_path(pm, &area, with_alpha(line_color, (34.0 * alpha) as u8));
    }
    if let Some(line) = line_pb.finish() {
        stroke_path_round(pm, &line, line_color, 1.45 * scale);
    }
    if let Some(dot) = circle(last_x, last_y, 2.1 * scale) {
        fill_path(pm, &dot, line_color);
    }
}

fn draw_wallpaper_icon(pm: &mut Pixmap, cx: f32, cy: f32, r: f32, color: Color, scale: f32) {
    let sw = (1.25 * scale).max(1.0);
    let w = r * 2.0;
    let h = r * 1.55;
    if let Some(frame) = rounded_rect(cx - r, cy - h * 0.5, w, h, 2.0 * scale) {
        stroke_path(pm, &frame, color, sw);
    }
    if let Some(sun) = circle(cx - r * 0.42, cy - h * 0.16, r * 0.2) {
        fill_path(pm, &sun, color);
    }
    let mut pb = PathBuilder::new();
    pb.move_to(cx - r * 0.78, cy + h * 0.34);
    pb.line_to(cx - r * 0.15, cy - h * 0.06);
    pb.line_to(cx + r * 0.20, cy + h * 0.20);
    pb.line_to(cx + r * 0.52, cy - h * 0.14);
    pb.line_to(cx + r * 0.78, cy + h * 0.34);
    if let Some(mt) = pb.finish() {
        stroke_path_round(pm, &mt, color, sw);
    }
}

fn draw_snip_icon(pm: &mut Pixmap, cx: f32, cy: f32, r: f32, color: Color, scale: f32) {
    let sw = (1.3 * scale).max(1.0);
    let mut pb = PathBuilder::new();
    // Vertical + bottom bar
    pb.move_to(cx - r * 0.55, cy - r * 0.95);
    pb.line_to(cx - r * 0.55, cy + r * 0.55);
    pb.line_to(cx + r * 0.95, cy + r * 0.55);
    // Top + right bar
    pb.move_to(cx - r * 0.95, cy - r * 0.55);
    pb.line_to(cx + r * 0.55, cy - r * 0.55);
    pb.line_to(cx + r * 0.55, cy + r * 0.95);
    if let Some(p) = pb.finish() {
        stroke_path_round(pm, &p, color, sw);
    }
}

fn draw_mic_icon(pm: &mut Pixmap, cx: f32, cy: f32, r: f32, muted: bool, color: Color, scale: f32) {
    let sw = (1.3 * scale).max(1.0);
    let cw = r * 0.68;
    let ch = r * 1.05;
    if let Some(cap) = rounded_rect(cx - cw * 0.5, cy - r * 0.85, cw, ch, cw * 0.5) {
        fill_path(pm, &cap, color);
    }
    let mut pb = PathBuilder::new();
    crate::gfx::shapes::add_circular_arc(&mut pb, cx, cy - r * 0.12, r * 0.66, 0.0, 180.0);
    pb.move_to(cx, cy + r * 0.54);
    pb.line_to(cx, cy + r * 0.88);
    pb.move_to(cx - r * 0.42, cy + r * 0.88);
    pb.line_to(cx + r * 0.42, cy + r * 0.88);
    if let Some(p) = pb.finish() {
        stroke_path_round(pm, &p, color, sw);
    }
    if muted {
        let mut slash = PathBuilder::new();
        slash.move_to(cx - r * 0.82, cy - r * 0.72);
        slash.line_to(cx + r * 0.82, cy + r * 0.72);
        if let Some(sp) = slash.finish() {
            stroke_path_round(pm, &sp, color, sw * 1.15);
        }
    }
}

fn draw_refresh_icon(pm: &mut Pixmap, cx: f32, cy: f32, r: f32, color: Color, scale: f32) {
    let sw = (1.25 * scale).max(1.0);
    let mut pb = PathBuilder::new();
    crate::gfx::shapes::add_circular_arc(&mut pb, cx, cy, r * 0.78, -40.0, 250.0);
    if let Some(arc) = pb.finish() {
        stroke_path_round(pm, &arc, color, sw);
    }
    let ax = cx + r * 0.56;
    let ay = cy - r * 0.52;
    let mut arr = PathBuilder::new();
    arr.move_to(ax - r * 0.42, ay - r * 0.08);
    arr.line_to(ax + r * 0.08, ay + r * 0.02);
    arr.line_to(ax - r * 0.06, ay - r * 0.46);
    if let Some(ap) = arr.finish() {
        stroke_path_round(pm, &ap, color, sw);
    }
}

fn draw_gear_icon(pm: &mut Pixmap, cx: f32, cy: f32, r: f32, color: Color, scale: f32) {
    let sw = (1.25 * scale).max(1.0);
    if let Some(ring) = circle(cx, cy, r * 0.55) {
        stroke_path(pm, &ring, color, sw);
    }
    let mut pb = PathBuilder::new();
    for i in 0..8 {
        let ang = (i as f32 * 45.0).to_radians();
        let (c, s) = (ang.cos(), ang.sin());
        pb.move_to(cx + c * r * 0.68, cy + s * r * 0.68);
        pb.line_to(cx + c * r * 1.0, cy + s * r * 1.0);
    }
    if let Some(p) = pb.finish() {
        stroke_path_round(pm, &p, color, sw * 1.2);
    }
}

fn draw_check_icon(pm: &mut Pixmap, cx: f32, cy: f32, r: f32, color: Color, scale: f32) {
    let mut pb = PathBuilder::new();
    pb.move_to(cx - r * 0.85, cy + r * 0.05);
    pb.line_to(cx - r * 0.15, cy + r * 0.72);
    pb.line_to(cx + r * 0.9, cy - r * 0.65);
    if let Some(p) = pb.finish() {
        stroke_path_round(pm, &p, color, (1.5 * scale).max(1.1));
    }
}

fn draw_speaker_icon(
    pm: &mut Pixmap,
    cx: f32,
    cy: f32,
    r: f32,
    level: f32,
    muted: bool,
    color: Color,
    scale: f32,
) {
    let mut pb = PathBuilder::new();
    pb.move_to(cx - r * 0.92, cy - r * 0.38);
    pb.line_to(cx - r * 0.38, cy - r * 0.38);
    pb.line_to(cx + r * 0.22, cy - r * 0.88);
    pb.line_to(cx + r * 0.22, cy + r * 0.88);
    pb.line_to(cx - r * 0.38, cy + r * 0.38);
    pb.line_to(cx - r * 0.92, cy + r * 0.38);
    pb.close();
    if let Some(body) = pb.finish() {
        fill_path(pm, &body, color);
    }
    let sw = (1.35 * scale).max(1.0);
    if muted {
        let mut x1 = PathBuilder::new();
        x1.move_to(cx + r * 0.52, cy - r * 0.36);
        x1.line_to(cx + r * 1.12, cy + r * 0.36);
        x1.move_to(cx + r * 1.12, cy - r * 0.36);
        x1.line_to(cx + r * 0.52, cy + r * 0.36);
        if let Some(xp) = x1.finish() {
            stroke_path_round(pm, &xp, color, sw);
        }
        return;
    }
    if level > 0.05 {
        let mut w1 = PathBuilder::new();
        crate::gfx::shapes::add_circular_arc(&mut w1, cx + r * 0.24, cy, r * 0.52, -45.0, 45.0);
        if let Some(p) = w1.finish() {
            stroke_path_round(pm, &p, color, sw);
        }
    }
    if level > 0.5 {
        let mut w2 = PathBuilder::new();
        crate::gfx::shapes::add_circular_arc(&mut w2, cx + r * 0.24, cy, r * 0.92, -48.0, 48.0);
        if let Some(p) = w2.finish() {
            stroke_path_round(pm, &p, color, sw);
        }
    }
}

fn draw_sun_icon(pm: &mut Pixmap, cx: f32, cy: f32, r: f32, color: Color, scale: f32) {
    if let Some(core) = circle(cx, cy, r * 0.48) {
        fill_path(pm, &core, color);
    }
    let sw = (1.35 * scale).max(1.0);
    let mut pb = PathBuilder::new();
    for i in 0..8 {
        let ang = (i as f32 * 45.0).to_radians();
        let c = ang.cos();
        let s = ang.sin();
        pb.move_to(cx + c * r * 0.78, cy + s * r * 0.78);
        pb.line_to(cx + c * r * 1.12, cy + s * r * 1.12);
    }
    if let Some(rays) = pb.finish() {
        stroke_path_round(pm, &rays, color, sw);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_battery_icon(
    pm: &mut Pixmap,
    cx: f32,
    cy: f32,
    w: f32,
    h: f32,
    pct: f32,
    charging: bool,
    outline_col: Color,
    fill_col: Color,
    scale: f32,
) {
    let bx = cx - w * 0.5;
    let by = cy - h * 0.5;
    let bw = w - 2.0 * scale;
    let sw = (1.2 * scale).max(1.0);
    if let Some(body) = rounded_rect(bx, by, bw, h, 2.2 * scale) {
        stroke_path(pm, &body, outline_col, sw);
    }
    if let Some(nub) = rounded_rect(bx + bw + 0.8 * scale, cy - h * 0.22, 1.6 * scale, h * 0.44, 0.8 * scale) {
        fill_path(pm, &nub, outline_col);
    }
    let inner_pad = 2.0 * scale;
    let inner_w = (bw - 2.0 * inner_pad).max(1.0);
    let fw = inner_w * pct.clamp(0.08, 1.0);
    if let Some(fill) = rounded_rect(bx + inner_pad, by + inner_pad, fw, h - 2.0 * inner_pad, 1.0 * scale) {
        fill_path(pm, &fill, fill_col);
    }
    if charging {
        let mut pb = PathBuilder::new();
        let bcx = bx + bw * 0.5;
        pb.move_to(bcx + 0.6 * scale, cy - 3.6 * scale);
        pb.line_to(bcx - 1.8 * scale, cy + 0.3 * scale);
        pb.line_to(bcx + 0.2 * scale, cy + 0.3 * scale);
        pb.line_to(bcx - 0.6 * scale, cy + 3.6 * scale);
        pb.line_to(bcx + 1.8 * scale, cy - 0.3 * scale);
        pb.line_to(bcx - 0.2 * scale, cy - 0.3 * scale);
        pb.close();
        if let Some(bolt) = pb.finish() {
            fill_path(pm, &bolt, Color::from_rgba8(10, 10, 13, 255));
        }
    }
}

// ============================================================================
// Window Procedure
// ============================================================================

fn lparam_xy(lparam: LPARAM) -> (f32, f32) {
    let raw = lparam.0 as u32;
    let x = (raw & 0xFFFF) as i16 as f32;
    let y = ((raw >> 16) & 0xFFFF) as i16 as f32;
    (x, y)
}

fn handle_deferred_action(action: DeferredAction) {
    match action {
        DeferredAction::PickWallpaperFolder => {
            if let Some(dir) = notch_tools::pick_wallpaper_folder(HWND::default()) {
                let mut core_hwnd = HWND::default();
                NOTCH.with(|c| {
                    if let Ok(mut g) = c.try_borrow_mut() {
                        if let Some(st) = g.as_mut() {
                            st.cfg.notch.wallpaper_dir = dir.clone();
                            let _ = config::save(&st.cfg);
                            core_hwnd = st.core_hwnd;
                        }
                    }
                });
                let _ = notch_tools::cycle_wallpaper_in_dir(&dir);
                if !core_hwnd.is_invalid() {
                    unsafe {
                        let _ = PostMessageW(core_hwnd, WM_APP_RELOAD_CONFIG, WPARAM(0), LPARAM(0));
                    }
                }
            }
        }
    }
}

unsafe extern "system" fn notch_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_MOUSEMOVE => {
            let (x, y) = lparam_xy(lparam);
            NOTCH.with(|c| {
                if let Ok(mut g) = c.try_borrow_mut() {
                    if let Some(st) = g.as_mut() {
                        st.on_mouse_move(x, y);
                    }
                }
            });
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            NOTCH.with(|c| {
                if let Ok(mut g) = c.try_borrow_mut() {
                    if let Some(st) = g.as_mut() {
                        st.on_mouse_leave();
                    }
                }
            });
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (x, y) = lparam_xy(lparam);
            let deferred = NOTCH.with(|c| {
                c.try_borrow_mut()
                    .ok()
                    .and_then(|mut g| g.as_mut().and_then(|st| st.on_lbutton_down(x, y)))
            });
            if let Some(action) = deferred {
                handle_deferred_action(action);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            NOTCH.with(|c| {
                if let Ok(mut g) = c.try_borrow_mut() {
                    if let Some(st) = g.as_mut() {
                        st.on_lbutton_up();
                    }
                }
            });
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            NOTCH.with(|c| {
                if let Ok(mut g) = c.try_borrow_mut() {
                    if let Some(st) = g.as_mut() {
                        st.dragging = None;
                    }
                }
            });
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            let (x, y) = lparam_xy(lparam);
            let deferred = NOTCH.with(|c| {
                c.try_borrow_mut()
                    .ok()
                    .and_then(|mut g| g.as_mut().and_then(|st| st.on_rbutton_up(x, y)))
            });
            if let Some(action) = deferred {
                handle_deferred_action(action);
            }
            LRESULT(0)
        }
        WM_TIMER => {
            let id = wparam.0;
            NOTCH.with(|c| {
                if let Ok(mut g) = c.try_borrow_mut() {
                    if let Some(st) = g.as_mut() {
                        st.on_timer(id);
                    }
                }
            });
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spring_converges_and_handles_zero_and_large_dt() {
        let mut s = Spring::new(0.0);
        assert!(s.step(100.0, 20.0, 0.0));
        assert_eq!(s.val, 0.0);
        assert_eq!(s.vel, 0.0);

        s.step(100.0, 20.0, 10.0);
        assert!(s.val.is_finite() && s.vel.is_finite());
        assert!(s.val > 0.0 && s.val <= 100.05);

        for _ in 0..60 {
            s.step(100.0, 20.0, 1.0 / 60.0);
        }
        assert!((s.val - 100.0).abs() < 0.1, "spring did not converge: {}", s.val);
        assert_eq!(s.vel, 0.0);

        let mut u = Spring::new(0.0);
        for _ in 0..60 {
            u.step_unit(1.0, 21.0, 1.0 / 60.0);
        }
        assert_eq!(u.val, 1.0);
        assert_eq!(u.vel, 0.0);
    }

    #[test]
    fn reserved_center_width_px_variants_and_scales() {
        let mut cfg = Config::default();

        cfg.notch.enabled = false;
        for scale in [1.0f32, 1.25, 1.5, 2.0] {
            assert_eq!(reserved_center_width_px(&cfg, scale), 0.0);
        }

        cfg.notch.enabled = true;
        cfg.notch.idle_style = NotchIdleStyle::AutoHide;
        for scale in [1.0f32, 1.25, 1.5, 2.0] {
            assert_eq!(reserved_center_width_px(&cfg, scale), 0.0);
        }

        cfg.notch.idle_style = NotchIdleStyle::Notch;
        cfg.notch.width = 188;
        cfg.notch.show_media = true;
        for scale in [1.0f32, 1.25, 1.5, 2.0] {
            assert!((reserved_center_width_px(&cfg, scale) - 260.0 * scale).abs() < 1e-3);
        }

        cfg.notch.idle_style = NotchIdleStyle::Pill;
        cfg.notch.show_media = false;
        for scale in [1.0f32, 1.25, 1.5, 2.0] {
            assert!((reserved_center_width_px(&cfg, scale) - 212.0 * scale).abs() < 1e-3);
        }

        cfg.notch.width = 50;
        assert!((reserved_center_width_px(&cfg, 1.0) - 212.0).abs() < 1e-3);
        cfg.notch.width = 500;
        assert!((reserved_center_width_px(&cfg, 1.0) - 344.0).abs() < 1e-3);
    }

    #[test]
    fn parse_hex_color_valid_and_invalid() {
        assert_eq!(parse_hex_color("#0A84FF"), Some([0x0A, 0x84, 0xFF]));
        assert_eq!(parse_hex_color(" #ff00aa "), Some([0xFF, 0x00, 0xAA]));
        assert_eq!(parse_hex_color("#000000"), Some([0, 0, 0]));
        assert_eq!(parse_hex_color(""), None);
        assert_eq!(parse_hex_color("0A84FF"), None);
        assert_eq!(parse_hex_color("#FFF"), None);
        assert_eq!(parse_hex_color("#0A84FF80"), None);
        assert_eq!(parse_hex_color("#GGGGGG"), None);
    }

    #[test]
    fn format_duration_mmss_cases() {
        assert_eq!(format_duration_mmss(0.0), "0:00");
        assert_eq!(format_duration_mmss(-5.0), "0:00");
        assert_eq!(format_duration_mmss(f64::NAN), "0:00");
        assert_eq!(format_duration_mmss(f64::INFINITY), "0:00");
        assert_eq!(format_duration_mmss(9.9), "0:09");
        assert_eq!(format_duration_mmss(65.0), "1:05");
        assert_eq!(format_duration_mmss(234.0), "3:54");
        assert_eq!(format_duration_mmss(3661.0), "1:01:01");
    }

    #[test]
    fn format_remaining_mmss_cases() {
        assert_eq!(format_remaining_mmss(11.0, 220.0), "-3:29");
        assert_eq!(format_remaining_mmss(0.0, 125.0), "-2:05");
        assert_eq!(format_remaining_mmss(220.0, 220.0), "-0:00");
        assert_eq!(format_remaining_mmss(300.0, 220.0), "-0:00");
        assert_eq!(format_remaining_mmss(10.0, 0.0), "--:--");
        assert_eq!(format_remaining_mmss(10.0, -5.0), "--:--");
        assert_eq!(format_remaining_mmss(f64::NAN, 100.0), "-1:40");
    }

    #[test]
    fn compact_toast_width_clamping() {
        assert_eq!(compute_toast_width_dip(40.0, false), TOAST_MIN_W_DIP);
        assert_eq!(compute_toast_width_dip(40.0, true), TOAST_MIN_W_DIP);
        assert!((compute_toast_width_dip(260.0, false) - 294.0).abs() < 1e-3);
        assert!((compute_toast_width_dip(260.0, true) - 320.0).abs() < 1e-3);
        assert_eq!(compute_toast_width_dip(800.0, true), TOAST_MAX_W_DIP);
    }

    #[test]
    fn collapsed_and_expanded_window_padding() {
        let (px, pb) = window_pad_dip(0.0, false, false);
        assert_eq!(px, COMPACT_PAD_DIP);
        assert_eq!(pb, COMPACT_PAD_DIP);

        let (px_hud, pb_hud) = window_pad_dip(0.0, false, true);
        assert_eq!(px_hud, SHADOW_PAD_X_DIP);
        assert_eq!(pb_hud, SHADOW_PAD_B_DIP);

        let (px_exp, pb_exp) = window_pad_dip(0.5, true, true);
        assert_eq!(px_exp, SHADOW_PAD_X_DIP);
        assert_eq!(pb_exp, SHADOW_PAD_B_DIP);
    }

    #[test]
    fn split_deck_layout_non_overlapping_and_inside_bounds() {
        for s in [1.0f32, 1.25, 1.5] {
            let nx = SHADOW_PAD_X_DIP * s;
            let ny = 4.0 * s;
            let nw = EXPANDED_DECK_W_DIP * s;
            let nh = (EXPANDED_DECK_H_DIP + EXPANDED_DECK_DRAWER_H_DIP) * s;
            let ear = 12.0 * s;

            let lay = compute_split_deck_layout(nx, ny, nw, nh, ear, s);

            // Cards stay inside notch body and do not overlap each other
            assert!(lay.left_card.x >= nx + ear);
            assert!(lay.left_card.x + lay.left_card.w < lay.right_card.x);
            assert!(lay.right_card.x + lay.right_card.w <= nx + nw - ear);
            assert!(lay.drawer_card.x >= nx + ear);
            assert!(lay.drawer_card.x + lay.drawer_card.w <= nx + nw - ear);
            assert!(lay.drawer_card.y > lay.left_card.y + lay.left_card.h);
            assert!(lay.drawer_card.y + lay.drawer_card.h <= ny + nh);

            // Left card media hit rects
            let media_rects = [
                lay.seek_bar,
                lay.shuffle_btn,
                lay.prev_btn,
                lay.play_btn,
                lay.next_btn,
                lay.audio_btn,
            ];
            for r in media_rects {
                assert!(r.x0 >= lay.left_card.x, "left overflow: {:?}", r);
                assert!(r.x1 <= lay.left_card.x + lay.left_card.w, "right overflow: {:?}", r);
                assert!(r.y0 >= lay.left_card.y, "top overflow: {:?}", r);
                assert!(r.y1 <= lay.left_card.y + lay.left_card.h, "bottom overflow: {:?}", r);
            }
            for i in 0..media_rects.len() {
                for j in (i + 1)..media_rects.len() {
                    let a = media_rects[i];
                    let b = media_rects[j];
                    let overlaps = a.x0 < b.x1 && a.x1 > b.x0 && a.y0 < b.y1 && a.y1 > b.y0;
                    assert!(!overlaps, "media rects overlap: {:?} vs {:?}", a, b);
                }
            }
            assert!(lay.art_x + lay.art_size <= lay.meta_x);
            assert!(lay.art_y + lay.art_size <= lay.seek_bar.y0);

            // Right card header hits (2 tabs + settings gear)
            let right_rects = [
                lay.tab_vitals,
                lay.tab_plugins,
                lay.settings_btn,
            ];
            for r in right_rects {
                assert!(r.x0 >= lay.right_card.x, "right-card left overflow: {:?}", r);
                assert!(r.x1 <= lay.right_card.x + lay.right_card.w, "right-card right overflow: {:?}", r);
                assert!(r.y0 >= lay.right_card.y, "right-card top overflow: {:?}", r);
                assert!(r.y1 <= lay.util_body.y, "header overlaps body: {:?}", r);
            }
            for i in 0..right_rects.len() {
                for j in (i + 1)..right_rects.len() {
                    let a = right_rects[i];
                    let b = right_rects[j];
                    let overlaps = a.x0 < b.x1 && a.x1 > b.x0 && a.y0 < b.y1 && a.y1 > b.y0;
                    assert!(!overlaps, "right header rects overlap: {:?} vs {:?}", a, b);
                }
            }
            // Ensure each tab comfortably fits its label at 8.8 * s
            for (tab_rect, lbl) in [
                (lay.tab_vitals, "Vitals"),
                (lay.tab_plugins, "Plugins"),
            ] {
                let (tw, _) = measure(lbl, 9.8 * s, FontKind::Bold);
                let rw = tab_rect.x1 - tab_rect.x0;
                assert!(tw + 4.0 * s <= rw, "tab '{}' ({tw:.1}) overflows width {rw:.1} at scale {s}", lbl);
            }
        }
    }

    #[test]
    fn island_colors_support_dark_and_light_themes() {
        let dark_pal = Palette {
            is_dark: true,
            surface: Color::from_rgba8(24, 24, 28, 224),
            surface_solid: Color::from_rgba8(32, 32, 36, 248),
            text: Color::from_rgba8(255, 255, 255, 255),
            text_dim: Color::from_rgba8(190, 192, 202, 215),
            border: Color::from_rgba8(255, 255, 255, 34),
            accent: Color::from_rgba8(10, 132, 255, 255),
            pill_bg: Color::from_rgba8(32, 32, 36, 240),
            pill_text: Color::from_rgba8(255, 255, 255, 255),
        };
        let light_pal = Palette {
            is_dark: false,
            ..dark_pal
        };

        let dc = IslandColors::from_palette(&dark_pal, dark_pal.accent, 1.0);
        let lc = IslandColors::from_palette(&light_pal, light_pal.accent, 1.0);

        let lum = |c: Color| 0.2126 * c.red() + 0.7152 * c.green() + 0.0722 * c.blue();
        assert!(lum(dc.body_fill) < 0.08, "dark obsidian body should be very dark");
        assert_eq!(color_to_rgba8(dc.body_fill)[..3], [9, 10, 14]);
        assert_eq!(color_to_rgba8(dc.card_fill)[..3], [17, 19, 25]);
        assert!(lum(lc.body_fill) > 0.85, "light body should be light");
        assert!(lum(dc.text) > 0.85, "dark theme text should be bright");
        assert!(lum(lc.text) < 0.25, "light theme text should be dark");
        assert!(dc.inner_rim.is_none());
        assert!(lc.inner_rim.is_some());

        let bright_yellow = tune_accent_for_surface([250, 240, 120], false);
        assert!(lum(bright_yellow) < lum(Color::from_rgba8(250, 240, 120, 255)));
        let deep_navy = tune_accent_for_surface([10, 20, 60], true);
        assert!(lum(deep_navy) > lum(Color::from_rgba8(10, 20, 60, 255)));
    }

    #[test]
    fn window_size_stays_stable_during_collapse() {
        let s = 1.0f32;
        let expanded_sz = stable_window_size_dip(
            true, 1.0, EXPANDED_DECK_W_DIP, EXPANDED_DECK_H_DIP, false,
            EXPANDED_DECK_W_DIP, EXPANDED_DECK_H_DIP, false, false, (0, 0), s, false,
        );
        // Mid-collapse: cur_w/cur_h shrinking toward compact while expand_t > 0.004
        let mid_collapse = stable_window_size_dip(
            false, 0.42, 260.0, 64.0, false,
            188.0, 28.0, false, true, expanded_sz, s, false,
        );
        assert_eq!(mid_collapse, expanded_sz);

        // Once expand_t snaps to 0.0 (and no HUD/toast), shrink to compact envelope
        let settled_compact = stable_window_size_dip(
            false, 0.0, 188.0, 28.0, false,
            188.0, 28.0, false, false, expanded_sz, s, false,
        );
        assert!(settled_compact.0 < expanded_sz.0 && settled_compact.1 < expanded_sz.1);

        // HUD collapse also holds previous window size until spring finishes
        let hud_sz = stable_window_size_dip(
            false, 0.0, HUD_W_DIP, HUD_H_DIP, false,
            HUD_W_DIP, HUD_H_DIP, true, true, settled_compact, s, false,
        );
        let hud_collapsing = stable_window_size_dip(
            false, 0.0, 200.0, 30.0, false,
            188.0, 28.0, false, true, hud_sz, s, false,
        );
        assert_eq!(hud_collapsing, hud_sz);
    }

    #[test]
    fn bg_cache_key_changes_only_when_visual_inputs_change() {
        let base = BgCacheKey {
            win_w: 552,
            win_h: 218,
            notch_x_q: 88,
            notch_y_q: 0,
            cur_w_q: 2032,
            cur_h_q: 768,
            ear_q: 48,
            br_q: 88,
            shadow_a_u8: 255,
            opacity_u8: 255,
            expand_t_u8: 255,
            is_dark: true,
            has_media: true,
            accent_rgba: [10, 132, 255, 255],
            show_split_cards: true,
            show_drawer_card: false,
        };
        assert_eq!(base, base.clone());
        let mut changed_theme = base.clone();
        changed_theme.is_dark = false;
        assert_ne!(base, changed_theme);
        let mut changed_drawer = base.clone();
        changed_drawer.show_drawer_card = true;
        assert_ne!(base, changed_drawer);
    }
}
