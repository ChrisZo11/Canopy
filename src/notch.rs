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
use crate::sysctrl::{self, MediaAction, MediaArtwork, SystemSnapshot};
use crate::theme::{self, Palette};
use std::cell::RefCell;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tiny_skia::{
    Color, FilterQuality, GradientStop, LineCap, LineJoin, LinearGradient, Paint, PathBuilder,
    Pixmap, PixmapPaint, Point as SkiaPoint, RadialGradient, SpreadMode, Stroke, StrokeDash,
    Transform,
};
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
    VK_LBUTTON,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, GetCursorPos, GetForegroundWindow, KillTimer, LoadCursorW, PostMessageW,
    SetCursor, SetTimer, SetWindowPos, ShowWindow, HWND_BOTTOM, HWND_TOPMOST, IDC_SIZENS,
    MA_NOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SW_HIDE, SW_SHOWNA,
    WM_CAPTURECHANGED, WM_DROPFILES, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE,
    WM_MOUSEMOVE, WM_RBUTTONUP, WM_SETCURSOR, WM_TIMER,
};

const WM_MOUSELEAVE: u32 = 0x02A3;

const TIMER_HOVER_EXPAND: usize = 70;
const TIMER_HOVER_LEAVE: usize = 71;
const TIMER_CLICK_OUTSIDE: usize = 72;
const TIMER_HUD_TIMEOUT: usize = 73;
const TIMER_TOAST_TIMEOUT: usize = 74;
const TIMER_VITALS_1S: usize = 75;
const TIMER_CALL_POLL: usize = 76;
const TIMER_QUICK_TIMER: usize = 77;

const HOVER_EXPAND_MS: u32 = 120;
const HOVER_LEAVE_MS: u32 = 280;
const CLICK_OUTSIDE_MS: u32 = 80;
const HUD_TIMEOUT_MS: u32 = 2000;
const TOAST_TIMEOUT_MS: u32 = 2600;
const VITALS_TICK_MS: u32 = 1000;
const VITALS_HIST_CAP: usize = 30;
const CALL_POLL_IDLE_MS: u32 = 2500;
const CALL_POLL_ACTIVE_MS: u32 = 1000;
const QUICK_TIMER_TICK_MS: u32 = 500;
const VIZ_STEP_INTERVAL: Duration = Duration::from_millis(33);

const EXPANDED_DECK_W_DIP: f32 = 536.0;
const EXPANDED_DECK_H_DIP: f32 = 192.0;
const EXPANDED_DECK_DRAWER_H_DIP: f32 = 114.0;
const LYRICS_DRAWER_MIN_H_DIP: f32 = EXPANDED_DECK_DRAWER_H_DIP;
const LYRICS_DRAWER_MAX_H_DIP: f32 = 420.0;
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
enum VitalsChartMode {
    CpuRam,
    Network,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BottomDrawer {
    None,
    Lyrics,
    UpNext,
    Audio,
    Shelf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DragTarget {
    Seek,
    AudioVolume,
    LyricsResize,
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
    DrawerShelf,

    // Left bento card (Call)
    CallFocusWindow,
    CallToggleMic,

    // Left bento card (Quick Timer)
    TimerPreset(u32),
    TimerAddMin,
    TimerToggle,
    TimerReset,

    // Bottom drawer
    UpNextSession(usize),
    AudioMute,
    AudioVolSlider,
    AudioSourceAuto,
    AudioSource(usize),
    AudioPreferredPlayer,
    AudioIncludeOthers,
    ShelfItem(usize),
    ShelfRemove(usize),
    ShelfClear,
    LyricsResizeHandle,

    // Right bento card header
    UtilTabVitals,
    UtilTabPlugins,
    DeckSettings,

    // Right bento card: Vitals
    VitalsChartLeft,
    VitalsChartRight,
    VitalsDiskCycle,
    VitalsNetToggle,

    // Right bento card: Plugins
    PluginPrev,
    PluginNext,
    PluginPin,
    PluginRefresh,
    PluginAction(usize),
    PluginsOpenSettings,

    // Floating side buttons
    SideSnip,
    SideMic,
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
    show_art_glow: bool,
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
    lyrics_drawer_h_dip: f32,
    resize_drag_offset_y: f32,

    // Cached utility data (refreshed on open/tab-switch/change, zero polling when idle)
    mic_cache: MicState,
    vitals_cache: VitalsSnapshot,
    cpu_hist: [f32; VITALS_HIST_CAP],
    ram_hist: [f32; VITALS_HIST_CAP],
    net_down_hist: [f32; VITALS_HIST_CAP],
    net_up_hist: [f32; VITALS_HIST_CAP],
    vitals_hist_len: usize,
    vitals_chart_mode: VitalsChartMode,
    vitals_disk_idx: usize,
    vitals_scrub_slot: Option<(u8, usize)>,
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
    quick_timer: notch_tools::QuickTimer,
    timer_quick_active: bool,
    file_shelf: notch_tools::FileShelf,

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
        let env_h_dip = if drawer_active {
            cur_h_dip
                .max(target_h_dip)
                .max(EXPANDED_DECK_H_DIP + EXPANDED_DECK_DRAWER_H_DIP)
        } else {
            EXPANDED_DECK_H_DIP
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
    notch_tools::enable_drop_target(win.hwnd);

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
        lyrics_drawer_h_dip: if cfg.notch.lyrics_drawer_height > 0 {
            (cfg.notch.lyrics_drawer_height as f32).clamp(
                LYRICS_DRAWER_MIN_H_DIP,
                ((mon_h as f32 / scale.max(1.0)) - EXPANDED_DECK_H_DIP - 80.0)
                    .clamp(LYRICS_DRAWER_MIN_H_DIP, LYRICS_DRAWER_MAX_H_DIP),
            )
        } else {
            LYRICS_DRAWER_MIN_H_DIP
        },
        resize_drag_offset_y: 0.0,
        mic_cache: notch_tools::cached_mic_state(),
        vitals_cache: notch_tools::sample_vitals(),
        cpu_hist: [0.0; VITALS_HIST_CAP],
        ram_hist: [0.0; VITALS_HIST_CAP],
        net_down_hist: [0.0; VITALS_HIST_CAP],
        net_up_hist: [0.0; VITALS_HIST_CAP],
        vitals_hist_len: 0,
        vitals_chart_mode: VitalsChartMode::CpuRam,
        vitals_disk_idx: 0,
        vitals_scrub_slot: None,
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
        quick_timer: notch_tools::QuickTimer::new(),
        timer_quick_active: false,
        file_shelf: notch_tools::FileShelf::new(),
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
        if !st.cfg.notch.pinned_plugin_id.is_empty() {
            st.plugins_cache = plugins::snapshot();
        }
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
        if !matches!(st.dragging, Some((DragTarget::LyricsResize, _))) {
            let max_h = st.max_lyrics_drawer_h_dip();
            st.lyrics_drawer_h_dip = if st.cfg.notch.lyrics_drawer_height > 0 {
                (st.cfg.notch.lyrics_drawer_height as f32).clamp(LYRICS_DRAWER_MIN_H_DIP, max_h)
            } else {
                LYRICS_DRAWER_MIN_H_DIP
            };
        }

        if !st.fullscreen_lowered {
            if !st.cfg.notch.pinned_plugin_id.is_empty() {
                st.plugins_cache = plugins::snapshot();
            }
            if !was_enabled || !st.visible {
                st.sync_targets_snap();
                st.show_no_activate();
            }
            st.sync_vitals_timer();
            st.sync_call_timer();
            st.sync_quick_timer();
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
        let show_plugins_tab = st.expanded && st.utility_tab == UtilityTab::Plugins;
        let has_pinned = !st.cfg.notch.pinned_plugin_id.is_empty();
        if !st.cfg.notch.enabled || st.fullscreen_lowered || (!show_plugins_tab && !has_pinned) {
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
            st.sync_quick_timer();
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
        self.active_call.is_some()
            || self.quick_timer.is_running()
            || notch_tools::cached_mic_state().muted
    }

    fn pinned_plugin_bar(&self) -> Option<(&PluginSnapshot, &plugins::PluginBar)> {
        let pin_id = self.cfg.notch.pinned_plugin_id.trim();
        if pin_id.is_empty() {
            return None;
        }
        let snap = self
            .plugins_cache
            .iter()
            .find(|p| p.id.eq_ignore_ascii_case(pin_id))?;
        let bar = &snap.payload.as_ref()?.bar;
        let has_icon = bar
            .icon
            .as_deref()
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false);
        let has_text = bar
            .text
            .as_deref()
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false);
        if has_icon || has_text {
            Some((snap, bar))
        } else {
            None
        }
    }

    fn has_pinned_plugin_idle(&self) -> bool {
        self.active_call.is_none()
            && !self.quick_timer.is_running()
            && !self.show_compact_media()
            && self.pinned_plugin_bar().is_some()
    }

    fn push_vitals_history(&mut self, snap: VitalsSnapshot) {
        if !snap.valid {
            return;
        }
        let cpu = snap.cpu_pct.clamp(0.0, 100.0);
        let ram = snap.ram_pct.clamp(0.0, 100.0);
        let net_d = if snap.net_down_bps.is_finite() {
            snap.net_down_bps.max(0.0)
        } else {
            0.0
        };
        let net_u = if snap.net_up_bps.is_finite() {
            snap.net_up_bps.max(0.0)
        } else {
            0.0
        };
        if self.vitals_hist_len < VITALS_HIST_CAP {
            let i = self.vitals_hist_len;
            self.cpu_hist[i] = cpu;
            self.ram_hist[i] = ram;
            self.net_down_hist[i] = net_d;
            self.net_up_hist[i] = net_u;
            self.vitals_hist_len += 1;
        } else {
            self.cpu_hist.rotate_left(1);
            self.ram_hist.rotate_left(1);
            self.net_down_hist.rotate_left(1);
            self.net_up_hist.rotate_left(1);
            let last = VITALS_HIST_CAP - 1;
            self.cpu_hist[last] = cpu;
            self.ram_hist[last] = ram;
            self.net_down_hist[last] = net_d;
            self.net_up_hist[last] = net_u;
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

    fn max_lyrics_drawer_h_dip(&self) -> f32 {
        ((self.mon_h as f32 / self.scale.max(1.0)) - EXPANDED_DECK_H_DIP - 80.0)
            .clamp(LYRICS_DRAWER_MIN_H_DIP, LYRICS_DRAWER_MAX_H_DIP)
    }

    fn clamped_lyrics_drawer_h_dip(&self) -> f32 {
        self.lyrics_drawer_h_dip
            .clamp(LYRICS_DRAWER_MIN_H_DIP, self.max_lyrics_drawer_h_dip())
    }

    fn active_drawer_height_dip(&self) -> f32 {
        match self.bottom_drawer {
            BottomDrawer::None => 0.0,
            BottomDrawer::Lyrics => self.clamped_lyrics_drawer_h_dip(),
            BottomDrawer::UpNext | BottomDrawer::Audio | BottomDrawer::Shelf => {
                EXPANDED_DECK_DRAWER_H_DIP
            }
        }
    }

    fn target_geometry(&self) -> (f32, f32, f32, f32, f32, f32, f32, f32, f32) {
        // Returns (w, h, ear, bottom_r, expand_t, hud_t, toast_t, shadow_a, opacity)
        let s = self.scale;
        if self.expanded {
            let h_dip = EXPANDED_DECK_H_DIP + self.active_drawer_height_dip();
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
        } else if self.active_call.is_some() || self.quick_timer.is_running() {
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
            let w = if self.has_pinned_plugin_idle() {
                compact_width_dip(&self.cfg).clamp(188.0, 248.0) * s
            } else {
                compact_width_dip(&self.cfg) * s
            };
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
        self.vitals_scrub_slot = None;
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
        self.vitals_scrub_slot = None;
        self.tracking_leave = false;
        self.kill_timer_expand();
        self.kill_timer_leave();
        self.kill_timer_outside();
        self.kill_timer_vitals();
        self.sync_targets_snap();
    }

    fn finish_drag(&mut self, release_capture: bool) {
        if let Some((target, _)) = self.dragging.take() {
            if release_capture {
                unsafe {
                    let _ = ReleaseCapture();
                }
            }
            if target == DragTarget::LyricsResize {
                let saved_h = self.clamped_lyrics_drawer_h_dip().round() as i32;
                self.lyrics_drawer_h_dip = saved_h as f32;
                if self.cfg.notch.lyrics_drawer_height != saved_h {
                    self.cfg.notch.lyrics_drawer_height = saved_h;
                    if config::update(|c| c.notch.lyrics_drawer_height = saved_h).is_ok() {
                        self.post_reload_config();
                    }
                }
                self.needs_render = true;
                frameclock::set_animating(true);
            }
        }
    }

    fn post_reload_config(&self) {
        if !self.core_hwnd.0.is_null() {
            unsafe {
                let _ = PostMessageW(self.core_hwnd, WM_APP_RELOAD_CONFIG, WPARAM(0), LPARAM(0));
            }
        }
    }

    fn end_drag(&mut self) {
        self.finish_drag(true);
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

    fn sync_quick_timer(&mut self) {
        let want = self.cfg.notch.enabled
            && !self.fullscreen_lowered
            && self.quick_timer.is_running();
        if want != self.timer_quick_active {
            unsafe {
                if want {
                    let _ = SetTimer(self.win.hwnd, TIMER_QUICK_TIMER, QUICK_TIMER_TICK_MS, None);
                } else {
                    let _ = KillTimer(self.win.hwnd, TIMER_QUICK_TIMER);
                }
            }
            self.timer_quick_active = want;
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
        if self.timer_quick_active {
            unsafe {
                let _ = KillTimer(self.win.hwnd, TIMER_QUICK_TIMER);
            }
            self.timer_quick_active = false;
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

                if !animating_geometry && self.active_call.is_none() && self.has_media() {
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
                show_art_glow: self.active_call.is_none() && self.has_media(),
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
        } else if (self.show_compact_media()
            || self.show_compact_status_dots()
            || self.has_pinned_plugin_idle())
            && opacity > 0.15
        {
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
        } else if self.quick_timer.is_running() {
            let now_ms = unsafe { GetTickCount64() };
            let rem_txt = notch_tools::format_countdown(self.quick_timer.remaining_ms(now_ms));
            let px = 10.0 * s;
            let tx = inner_x + pad_x;
            draw_clock_icon(pm, tx + 6.0 * s, cy, 5.5 * s, colors.accent, s);
            let lbl_x = tx + 16.0 * s;

            let (dw, dh) = measure(&rem_txt, px, FontKind::Bold);
            let dur_x = inner_x + inner_w - pad_x - dw;
            draw_text(pm, &rem_txt, dur_x, cy - dh * 0.5, px, FontKind::Bold, colors.accent);

            let mut max_lbl_r = dur_x - 8.0 * s;
            if mic_muted {
                let red = Color::from_rgba8(235, 72, 72, (235.0 * alpha) as u8);
                let dot_cx = dur_x - 9.0 * s;
                if let Some(d) = circle(dot_cx, cy, 3.0 * s) {
                    fill_path(pm, &d, red);
                }
                max_lbl_r = dot_cx - 7.0 * s;
            }
            let lbl_fit = fit_ellipsis("Timer", px, FontKind::Bold, (max_lbl_r - lbl_x).max(28.0 * s));
            let (_, lh_txt) = measure(&lbl_fit, px, FontKind::Bold);
            draw_text(pm, &lbl_fit, lbl_x, cy - lh_txt * 0.5, px, FontKind::Bold, colors.text);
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
        } else if let Some((snap, bar)) = self.pinned_plugin_bar() {
            let dir = snap.dir.clone();
            let icon = bar.icon.clone();
            let template = bar.template_icon;
            let text = bar.text.clone();

            let right_reserve = if mic_muted {
                let dot_cx = inner_x + inner_w - pad_x - 3.5 * s;
                let dot_r = 3.2 * s;
                let c = Color::from_rgba8(235, 72, 72, (235.0 * alpha) as u8);
                if let Some(glow) = circle(dot_cx, cy, dot_r + 1.8 * s) {
                    fill_path(pm, &glow, with_alpha(c, (48.0 * alpha) as u8));
                }
                if let Some(d) = circle(dot_cx, cy, dot_r) {
                    fill_path(pm, &d, c);
                }
                14.0 * s
            } else {
                0.0
            };

            let avail_w = (inner_w - 2.0 * pad_x - right_reserve).max(24.0 * s);
            let icon_name = icon.as_deref().map(str::trim).filter(|v| !v.is_empty());
            let raw_text = text.as_deref().map(str::trim).filter(|v| !v.is_empty());
            let ico_sz = (14.0 * s).min(nh - 8.0 * s).max(10.0 * s);
            let gap = 6.0 * s;
            let px = 10.0 * s;
            let text_max_w = if icon_name.is_some() {
                (avail_w - ico_sz - gap).max(16.0 * s)
            } else {
                avail_w
            };
            let fitted = raw_text.map(|t| fit_ellipsis(t, px, FontKind::Bold, text_max_w));
            let (tw, th) = fitted
                .as_deref()
                .map(|t| measure(t, px, FontKind::Bold))
                .unwrap_or((0.0, 0.0));
            let total_w = match (icon_name.is_some(), fitted.is_some()) {
                (true, true) => ico_sz + gap + tw,
                (true, false) => ico_sz,
                (false, true) => tw,
                (false, false) => 0.0,
            };
            let mut cx_left = inner_x + pad_x + (avail_w - total_w) * 0.5;
            if let Some(iname) = icon_name {
                plugins::draw_plugin_icon(
                    pm,
                    iname,
                    &dir,
                    template,
                    cx_left,
                    cy - ico_sz * 0.5,
                    ico_sz,
                    colors.text,
                    None,
                );
                cx_left += ico_sz + gap;
            }
            if let Some(t) = fitted.as_deref() {
                draw_text(pm, t, cx_left, cy - th * 0.5, px, FontKind::Bold, colors.text);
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
        let mid_y = ny + (EXPANDED_DECK_H_DIP - SIDE_BTN_D_DIP) * 0.5 * s;

        let buttons = [
            (NotchHit::SideSnip, lx, mid_y),
            (NotchHit::SideMic, rx, mid_y),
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
                NotchHit::SideSnip => draw_snip_icon(pm, cx, cy, 6.0 * s, icon_c, s),
                NotchHit::SideMic => draw_mic_icon(pm, cx, cy, 6.0 * s, mic_muted, icon_c, s),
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

        if self.active_call.is_some() {
            self.render_left_call_card(pm, &lay, alpha, colors);
        } else if self.has_media() {
            self.render_left_media_card(pm, &lay, alpha, colors);
        } else {
            self.render_left_timer_card(pm, &lay, alpha, colors);
        }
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
                BottomDrawer::Shelf => {
                    self.render_shelf_drawer(pm, dx, dy, dw, dh, alpha, colors);
                }
                BottomDrawer::None => {}
            }
        }
    }

    fn render_left_call_card(
        &mut self,
        pm: &mut Pixmap,
        lay: &SplitDeckLayout,
        alpha: f32,
        colors: &IslandColors,
    ) {
        let Some(call) = self.active_call.clone() else {
            return;
        };
        let s = self.scale;
        let pad = 12.0 * s;
        let lx = lay.left_card.x + pad;
        let lw = lay.left_card.w - 2.0 * pad;
        let top_y = lay.left_card.y + 14.0 * s;
        let green = ios_green_a(alpha);
        let red = Color::from_rgba8(235, 72, 72, (245.0 * alpha) as u8);
        let mic_muted = self.mic_cache.available && self.mic_cache.muted;

        let show_shelf = !self.file_shelf.is_empty() || self.bottom_drawer == BottomDrawer::Shelf;
        let elapsed = self.call_elapsed_text().unwrap_or_else(|| "0:00".to_string());
        if show_shelf {
            let slbl = format!("Shelf ({})", self.file_shelf.len());
            let (slw, slh) = measure(&slbl, 8.8 * s, FontKind::Bold);
            let spw = slw + 12.0 * s;
            let sph = 18.0 * s;
            let sr = HitRect {
                kind: NotchHit::DrawerShelf,
                x0: lx + lw - spw,
                y0: top_y + 1.0 * s,
                x1: lx + lw,
                y1: top_y + 1.0 * s + sph,
            };
            // Push before CallFocusWindow header so Shelf clicks win hit-testing.
            self.hits.push(sr);
            let active = self.bottom_drawer == BottomDrawer::Shelf;
            let hov = self.hovered_hit == Some(NotchHit::DrawerShelf);
            if let Some(bg) = rounded_rect(sr.x0, sr.y0, spw, sph, sph * 0.5) {
                fill_path(pm, &bg, if active { colors.pill_active } else if hov { colors.pill_hover } else { colors.pill_fill });
                if active {
                    stroke_path(pm, &bg, with_alpha(colors.accent, (150.0 * alpha) as u8), 0.9 * s);
                }
            }
            draw_text(pm, &slbl, sr.x0 + 6.0 * s, sr.y0 + (sph - slh) * 0.5, 8.8 * s, FontKind::Bold, if active { colors.accent } else { colors.text_dim });
        }

        // Clickable header focuses the call window
        let hdr_hit = HitRect {
            kind: NotchHit::CallFocusWindow,
            x0: lx,
            y0: top_y - 2.0 * s,
            x1: lx + lw,
            y1: top_y + 46.0 * s,
        };
        self.hits.push(hdr_hit);

        let ico_sz = 38.0 * s;
        let ico_cy = top_y + ico_sz * 0.5;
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
                Transform::from_scale(sc, sc).post_translate(lx, top_y),
                None,
            );
        } else if let Some(bg) = circle(lx + ico_sz * 0.5, ico_cy, ico_sz * 0.44) {
            fill_path(pm, &bg, with_alpha(green, (46.0 * alpha) as u8));
            if let Some(dot) = circle(lx + ico_sz * 0.5, ico_cy, 6.0 * s) {
                fill_path(pm, &dot, green);
            }
        }

        let meta_x = lx + ico_sz + 10.0 * s;
        let (name_w, status) = if show_shelf {
            let st = if mic_muted {
                format!("Muted · {elapsed}")
            } else {
                format!("In Call · {elapsed}")
            };
            ((lw - ico_sz - 10.0 * s - 64.0 * s).max(40.0 * s), st)
        } else {
            let (ew, _) = measure(&elapsed, 11.0 * s, FontKind::Bold);
            draw_text(pm, &elapsed, lx + lw - ew, top_y + 3.0 * s, 11.0 * s, FontKind::Bold, green);
            let st = if mic_muted {
                "In Call · Muted".to_string()
            } else {
                "In Call · Mic Live".to_string()
            };
            ((lw - ico_sz - 10.0 * s - ew - 8.0 * s).max(40.0 * s), st)
        };
        let name_fit = fit_ellipsis(call.app_name, 13.0 * s, FontKind::Bold, name_w);
        draw_text(pm, &name_fit, meta_x, top_y + 2.0 * s, 13.0 * s, FontKind::Bold, colors.text);

        let sub_fit = fit_ellipsis(&status, 10.0 * s, FontKind::Regular, (lw - ico_sz - 10.0 * s).max(40.0 * s));
        draw_text(
            pm,
            &sub_fit,
            meta_x,
            top_y + 21.0 * s,
            10.0 * s,
            FontKind::Regular,
            if mic_muted { red } else { colors.text_dim },
        );

        // Prominent Mic Mute toggle pill
        let mic_y = lay.left_card.y + 72.0 * s;
        let mic_h = 38.0 * s;
        let mic_rect = HitRect {
            kind: NotchHit::CallToggleMic,
            x0: lx,
            y0: mic_y,
            x1: lx + lw,
            y1: mic_y + mic_h,
        };
        self.hits.push(mic_rect);
        let mic_hov = self.hovered_hit == Some(NotchHit::CallToggleMic);
        let (mfill, mring, mfg, mlbl) = if mic_muted {
            (
                with_alpha(red, ((if mic_hov { 64.0 } else { 44.0 }) * alpha) as u8),
                with_alpha(red, (165.0 * alpha) as u8),
                red,
                "Unmute Mic",
            )
        } else {
            (
                with_alpha(green, ((if mic_hov { 52.0 } else { 32.0 }) * alpha) as u8),
                with_alpha(green, (130.0 * alpha) as u8),
                green,
                "Mute Mic",
            )
        };
        if let Some(bg) = rounded_rect(mic_rect.x0, mic_rect.y0, lw, mic_h, 12.0 * s) {
            fill_path(pm, &bg, mfill);
            stroke_path(pm, &bg, mring, 1.0 * s);
        }
        let (mlw, mlh) = measure(mlbl, 11.5 * s, FontKind::Bold);
        let group_w = 18.0 * s + mlw;
        let gx = lx + (lw - group_w) * 0.5;
        let gcy = mic_y + mic_h * 0.5;
        draw_mic_icon(pm, gx + 6.0 * s, gcy, 6.0 * s, mic_muted, mfg, s);
        draw_text(pm, mlbl, gx + 18.0 * s, gcy - mlh * 0.5, 11.5 * s, FontKind::Bold, mfg);

        // Focus Call Window pill
        let foc_y = lay.left_card.y + 122.0 * s;
        let foc_h = 30.0 * s;
        let foc_rect = HitRect {
            kind: NotchHit::CallFocusWindow,
            x0: lx,
            y0: foc_y,
            x1: lx + lw,
            y1: foc_y + foc_h,
        };
        self.hits.push(foc_rect);
        let foc_hov = self.hovered_hit == Some(NotchHit::CallFocusWindow);
        if let Some(bg) = rounded_rect(foc_rect.x0, foc_rect.y0, lw, foc_h, foc_h * 0.5) {
            fill_path(pm, &bg, if foc_hov { colors.pill_active } else { colors.pill_hover });
            stroke_path(pm, &bg, colors.card_border, 0.8 * s);
        }
        let flbl = format!("Focus {}", call.app_name);
        let f_fit = fit_ellipsis(&flbl, 10.2 * s, FontKind::Medium, lw - 16.0 * s);
        let (flw, flh) = measure(&f_fit, 10.2 * s, FontKind::Medium);
        draw_text(pm, &f_fit, lx + (lw - flw) * 0.5, foc_y + (foc_h - flh) * 0.5, 10.2 * s, FontKind::Medium, colors.text);
    }

    fn render_left_timer_card(
        &mut self,
        pm: &mut Pixmap,
        lay: &SplitDeckLayout,
        alpha: f32,
        colors: &IslandColors,
    ) {
        let s = self.scale;
        let now_ms = unsafe { GetTickCount64() };
        let pad = 12.0 * s;
        let lx = lay.left_card.x + pad;
        let lw = lay.left_card.w - 2.0 * pad;
        let top_y = lay.left_card.y + 11.0 * s;

        // Header
        draw_clock_icon(pm, lx + 6.0 * s, top_y + 7.0 * s, 5.5 * s, colors.accent, s);
        draw_text(pm, "Quick Timer", lx + 16.0 * s, top_y, 10.5 * s, FontKind::Bold, colors.text);
        if !self.file_shelf.is_empty() || self.bottom_drawer == BottomDrawer::Shelf {
            let slbl = format!("Shelf ({})", self.file_shelf.len());
            let (slw, slh) = measure(&slbl, 8.8 * s, FontKind::Bold);
            let spw = slw + 12.0 * s;
            let sph = 18.0 * s;
            let sr = HitRect {
                kind: NotchHit::DrawerShelf,
                x0: lx + lw - spw,
                y0: top_y - 1.5 * s,
                x1: lx + lw,
                y1: top_y - 1.5 * s + sph,
            };
            self.hits.push(sr);
            let active = self.bottom_drawer == BottomDrawer::Shelf;
            let hov = self.hovered_hit == Some(NotchHit::DrawerShelf);
            if let Some(bg) = rounded_rect(sr.x0, sr.y0, spw, sph, sph * 0.5) {
                fill_path(pm, &bg, if active { colors.pill_active } else if hov { colors.pill_hover } else { colors.pill_fill });
                if active {
                    stroke_path(pm, &bg, with_alpha(colors.accent, (150.0 * alpha) as u8), 0.9 * s);
                }
            }
            draw_text(pm, &slbl, sr.x0 + 6.0 * s, sr.y0 + (sph - slh) * 0.5, 8.8 * s, FontKind::Bold, if active { colors.accent } else { colors.text_dim });
        } else {
            let badge = match self.quick_timer.status() {
                notch_tools::TimerStatus::Running => "Running",
                notch_tools::TimerStatus::Paused => "Paused",
                notch_tools::TimerStatus::Idle => "Ready",
            };
            let badge_col = if self.quick_timer.is_running() {
                colors.accent
            } else {
                colors.text_dim
            };
            let (bw, _) = measure(badge, 9.0 * s, FontKind::Medium);
            draw_text(pm, badge, lx + lw - bw, top_y + 1.5 * s, 9.0 * s, FontKind::Medium, badge_col);
        }

        // Large centered countdown
        let time_str = notch_tools::format_countdown(self.quick_timer.remaining_ms(now_ms));
        let (tw, th) = measure(&time_str, 26.0 * s, FontKind::Bold);
        let time_col = if self.quick_timer.is_active() {
            colors.text
        } else {
            with_alpha(colors.text_dim, (190.0 * alpha) as u8)
        };
        draw_text(
            pm,
            &time_str,
            lx + (lw - tw) * 0.5,
            lay.left_card.y + 44.0 * s - th * 0.2,
            26.0 * s,
            FontKind::Bold,
            time_col,
        );

        // Progress bar when active
        if self.quick_timer.is_active() {
            let bar_y = lay.left_card.y + 78.0 * s;
            let bar_h = 3.8 * s;
            if let Some(tr) = rounded_rect(lx, bar_y, lw, bar_h, bar_h * 0.5) {
                fill_path(pm, &tr, colors.track_bg);
            }
            let fw = lw * self.quick_timer.progress(now_ms);
            if fw > 1.0 {
                if let Some(fl) = rounded_rect(lx, bar_y, fw.max(bar_h), bar_h, bar_h * 0.5) {
                    fill_path(pm, &fl, colors.accent);
                }
            }
        }

        // Preset pills: 5m | 15m | 25m | +1m
        let py = lay.left_card.y + 94.0 * s;
        let ph = 26.0 * s;
        let gap = 5.0 * s;
        let pw = (lw - 3.0 * gap) / 4.0;
        let presets = [
            (NotchHit::TimerPreset(5), "5m"),
            (NotchHit::TimerPreset(15), "15m"),
            (NotchHit::TimerPreset(25), "25m"),
            (NotchHit::TimerAddMin, "+1m"),
        ];
        for (i, (kind, lbl)) in presets.iter().enumerate() {
            let rx = lx + i as f32 * (pw + gap);
            let rect = HitRect {
                kind: *kind,
                x0: rx,
                y0: py,
                x1: rx + pw,
                y1: py + ph,
            };
            self.hits.push(rect);
            let hov = self.hovered_hit == Some(*kind);
            if let Some(bg) = rounded_rect(rect.x0, rect.y0, pw, ph, ph * 0.5) {
                fill_path(pm, &bg, if hov { colors.pill_active } else { colors.pill_hover });
                stroke_path(pm, &bg, colors.card_border, 0.8 * s);
            }
            let (lw0, lh0) = measure(lbl, 9.8 * s, FontKind::Bold);
            draw_text(pm, lbl, rx + (pw - lw0) * 0.5, py + (ph - lh0) * 0.5, 9.8 * s, FontKind::Bold, colors.text);
        }

        // Bottom controls
        let by = lay.left_card.y + 132.0 * s;
        let bh = 24.0 * s;
        if self.quick_timer.is_active() {
            let bgap = 6.0 * s;
            let bw_btn = (lw - bgap) * 0.5;
            let toggle_lbl = if self.quick_timer.is_running() { "Pause" } else { "Start" };
            let controls = [
                (NotchHit::TimerToggle, toggle_lbl, lx, true),
                (NotchHit::TimerReset, "Reset", lx + bw_btn + bgap, false),
            ];
            for (kind, lbl, cx0, primary) in controls {
                let rect = HitRect {
                    kind,
                    x0: cx0,
                    y0: by,
                    x1: cx0 + bw_btn,
                    y1: by + bh,
                };
                self.hits.push(rect);
                let hov = self.hovered_hit == Some(kind);
                if let Some(bg) = rounded_rect(rect.x0, rect.y0, bw_btn, bh, bh * 0.5) {
                    let fc = if primary {
                        with_alpha(colors.accent, ((if hov { 72.0 } else { 48.0 }) * alpha) as u8)
                    } else if hov {
                        colors.pill_active
                    } else {
                        colors.pill_fill
                    };
                    fill_path(pm, &bg, fc);
                    if primary {
                        stroke_path(pm, &bg, with_alpha(colors.accent, (150.0 * alpha) as u8), 0.9 * s);
                    }
                }
                let (lw0, lh0) = measure(lbl, 9.8 * s, FontKind::Bold);
                draw_text(
                    pm,
                    lbl,
                    cx0 + (bw_btn - lw0) * 0.5,
                    by + (bh - lh0) * 0.5,
                    9.8 * s,
                    FontKind::Bold,
                    if primary { colors.accent } else { colors.text_dim },
                );
            }
        } else {
            let hint = "Tap a preset to start";
            let (hw, hh) = measure(hint, 9.4 * s, FontKind::Regular);
            draw_text(pm, hint, lx + (lw - hw) * 0.5, by + (bh - hh) * 0.5, 9.4 * s, FontKind::Regular, colors.text_dim);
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

        // Bottom drawer pills: Lyrics | Up next [| Shelf (N)]
        let lx0 = lay.left_card.x + 12.0 * s;
        let lw = lay.left_card.w - 24.0 * s;
        let pill_y = lay.drawer_pills_y;
        let pill_h = lay.drawer_pills_h;
        let show_lyrics = self.cfg.notch.show_lyrics;
        let show_shelf = !self.file_shelf.is_empty() || self.bottom_drawer == BottomDrawer::Shelf;
        let shelf_lbl = format!("Shelf ({})", self.file_shelf.len());
        let gap = 5.0 * s;
        let mut specs: Vec<(NotchHit, &str, bool)> = Vec::new();
        if show_lyrics {
            specs.push((NotchHit::DrawerLyrics, "Lyrics", self.bottom_drawer == BottomDrawer::Lyrics));
        }
        specs.push((NotchHit::DrawerUpNext, "Up next", self.bottom_drawer == BottomDrawer::UpNext));
        if show_shelf {
            specs.push((NotchHit::DrawerShelf, &shelf_lbl, self.bottom_drawer == BottomDrawer::Shelf));
        }
        let tab_px = if specs.len() >= 3 { 9.2 * s } else { 10.0 * s };
        let pw = (lw - gap * (specs.len() - 1) as f32) / specs.len() as f32;
        let pills: Vec<(NotchHit, &str, bool, f32, f32)> = specs
            .into_iter()
            .enumerate()
            .map(|(i, (kind, lbl, active))| (kind, lbl, active, lx0 + i as f32 * (pw + gap), pw))
            .collect();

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
        let hist_len = self.vitals_hist_len.min(VITALS_HIST_CAP);
        let gap = 6.0 * s;
        let card_w = (w - gap) * 0.5;
        let spark_h = 76.0 * s;

        let left_rect = HitRect {
            kind: NotchHit::VitalsChartLeft,
            x0: x,
            y0: y,
            x1: x + card_w,
            y1: y + spark_h,
        };
        let right_rect = HitRect {
            kind: NotchHit::VitalsChartRight,
            x0: x + card_w + gap,
            y0: y,
            x1: x + w,
            y1: y + spark_h,
        };
        self.hits.push(left_rect);
        self.hits.push(right_rect);

        let left_hov = self.hovered_hit == Some(NotchHit::VitalsChartLeft);
        let right_hov = self.hovered_hit == Some(NotchHit::VitalsChartRight);
        let scrub_left = match self.vitals_scrub_slot {
            Some((0, idx)) if idx < hist_len => Some(idx),
            _ => None,
        };
        let scrub_right = match self.vitals_scrub_slot {
            Some((1, idx)) if idx < hist_len => Some(idx),
            _ => None,
        };

        let sample_peak = |slice: &[f32]| -> f32 {
            slice.iter().copied().fold(0.0f32, |acc, v| {
                if v.is_finite() { acc.max(v) } else { acc }
            })
        };
        let scrub_age_lbl = |idx: usize| -> String {
            let age = hist_len.saturating_sub(1 + idx);
            if age == 0 {
                "Now".to_string()
            } else {
                format!("-{age}s")
            }
        };

        // Row 1: Side-by-side smooth spline cards (CPU/RAM or Net ↓/↑)
        match self.vitals_chart_mode {
            VitalsChartMode::CpuRam => {
                let cpu_slice = &self.cpu_hist[..hist_len];
                let cpu_peak = sample_peak(cpu_slice);
                let cpu_disp = scrub_left.map(|i| cpu_slice[i]).unwrap_or(vit.cpu_pct);
                let cpu_val = if vit.valid {
                    format!("{:.0}%", cpu_disp.clamp(0.0, 100.0))
                } else {
                    "--".to_string()
                };
                let cpu_sub = if !vit.valid {
                    "Sampling...".to_string()
                } else if let Some(si) = scrub_left {
                    format!("{} · Pk {:.0}%", scrub_age_lbl(si), cpu_peak.clamp(0.0, 100.0))
                } else {
                    format!("Up {}", format_uptime(vit.uptime_secs))
                };
                let cpu_col = if cpu_disp >= 85.0 {
                    Color::from_rgba8(235, 72, 72, (245.0 * alpha) as u8)
                } else if cpu_disp >= 70.0 {
                    Color::from_rgba8(255, 190, 64, (245.0 * alpha) as u8)
                } else {
                    colors.accent
                };
                let cpu_ceil = adaptive_pct_ceiling(cpu_slice);
                let cpu_scale_lbl = format!("{cpu_ceil:.0}%");
                draw_sparkline_card(
                    pm,
                    SparklineSpec {
                        x,
                        y,
                        w: card_w,
                        h: spark_h,
                        title: "CPU",
                        val_text: &cpu_val,
                        sub_text: &cpu_sub,
                        scale_label: &cpu_scale_lbl,
                        samples: cpu_slice,
                        y_max: cpu_ceil,
                        line_color: cpu_col,
                        hovered: left_hov,
                        scrub_idx: scrub_left,
                        colors,
                        alpha,
                        scale: s,
                    },
                );

                let ram_slice = &self.ram_hist[..hist_len];
                let ram_disp = scrub_right.map(|i| ram_slice[i]).unwrap_or(vit.ram_pct);
                let ram_val = if vit.valid {
                    format!("{:.0}%", ram_disp.clamp(0.0, 100.0))
                } else {
                    "--".to_string()
                };
                let ram_sub = if !vit.valid {
                    "Sampling...".to_string()
                } else if let Some(si) = scrub_right {
                    let used_at = (ram_disp.clamp(0.0, 100.0) / 100.0) * vit.ram_total_gb;
                    format!("{} · {:.1} GB", scrub_age_lbl(si), used_at)
                } else {
                    format!("{:.1} / {:.0} GB", vit.ram_used_gb, vit.ram_total_gb)
                };
                let ram_col = if ram_disp >= 90.0 {
                    Color::from_rgba8(235, 72, 72, (245.0 * alpha) as u8)
                } else if ram_disp >= 75.0 {
                    Color::from_rgba8(255, 190, 64, (245.0 * alpha) as u8)
                } else {
                    Color::from_rgba8(48, 176, 199, (245.0 * alpha) as u8)
                };
                draw_sparkline_card(
                    pm,
                    SparklineSpec {
                        x: x + card_w + gap,
                        y,
                        w: card_w,
                        h: spark_h,
                        title: "RAM",
                        val_text: &ram_val,
                        sub_text: &ram_sub,
                        scale_label: "100%",
                        samples: ram_slice,
                        y_max: 100.0,
                        line_color: ram_col,
                        hovered: right_hov,
                        scrub_idx: scrub_right,
                        colors,
                        alpha,
                        scale: s,
                    },
                );
            }
            VitalsChartMode::Network => {
                let down_slice = &self.net_down_hist[..hist_len];
                let down_peak = sample_peak(down_slice);
                let down_disp = scrub_left.map(|i| down_slice[i]).unwrap_or(vit.net_down_bps);
                let down_val = if vit.net_valid {
                    notch_tools::format_net_rate(down_disp)
                } else {
                    "--".to_string()
                };
                let down_sub = if !vit.net_valid {
                    "Sampling...".to_string()
                } else if let Some(si) = scrub_left {
                    format!("{} · Pk {}", scrub_age_lbl(si), notch_tools::format_net_rate_short(down_peak))
                } else {
                    format!("Peak {}", notch_tools::format_net_rate(down_peak))
                };
                let down_col = ios_green_a(alpha);
                let down_ceil = adaptive_net_ceiling(down_slice);
                let down_scale_lbl = notch_tools::format_net_rate_short(down_ceil);
                draw_sparkline_card(
                    pm,
                    SparklineSpec {
                        x,
                        y,
                        w: card_w,
                        h: spark_h,
                        title: "Net ↓",
                        val_text: &down_val,
                        sub_text: &down_sub,
                        scale_label: &down_scale_lbl,
                        samples: down_slice,
                        y_max: down_ceil,
                        line_color: down_col,
                        hovered: left_hov,
                        scrub_idx: scrub_left,
                        colors,
                        alpha,
                        scale: s,
                    },
                );

                let up_slice = &self.net_up_hist[..hist_len];
                let up_peak = sample_peak(up_slice);
                let up_disp = scrub_right.map(|i| up_slice[i]).unwrap_or(vit.net_up_bps);
                let up_val = if vit.net_valid {
                    notch_tools::format_net_rate(up_disp)
                } else {
                    "--".to_string()
                };
                let up_sub = if !vit.net_valid {
                    "Sampling...".to_string()
                } else if let Some(si) = scrub_right {
                    format!("{} · Pk {}", scrub_age_lbl(si), notch_tools::format_net_rate_short(up_peak))
                } else {
                    format!("Peak {}", notch_tools::format_net_rate(up_peak))
                };
                let up_col = Color::from_rgba8(175, 130, 255, (245.0 * alpha) as u8);
                let up_ceil = adaptive_net_ceiling(up_slice);
                let up_scale_lbl = notch_tools::format_net_rate_short(up_ceil);
                draw_sparkline_card(
                    pm,
                    SparklineSpec {
                        x: x + card_w + gap,
                        y,
                        w: card_w,
                        h: spark_h,
                        title: "Net ↑",
                        val_text: &up_val,
                        sub_text: &up_sub,
                        scale_label: &up_scale_lbl,
                        samples: up_slice,
                        y_max: up_ceil,
                        line_color: up_col,
                        hovered: right_hov,
                        scrub_idx: scrub_right,
                        colors,
                        alpha,
                        scale: s,
                    },
                );
            }
        }

        // Row 2: Framed bento cards (Disk cycling | Live Network toggle)
        let row2_y = y + 82.0 * s;
        let row2_h = 36.0 * s;
        let pad = 8.0 * s;
        let inner_w = (card_w - 2.0 * pad).max(16.0 * s);

        let disk_rect = HitRect {
            kind: NotchHit::VitalsDiskCycle,
            x0: x,
            y0: row2_y,
            x1: x + card_w,
            y1: row2_y + row2_h,
        };
        let net_rect = HitRect {
            kind: NotchHit::VitalsNetToggle,
            x0: x + card_w + gap,
            y0: row2_y,
            x1: x + w,
            y1: row2_y + row2_h,
        };
        self.hits.push(disk_rect);
        self.hits.push(net_rect);

        let disk_count = (vit.disk_count as usize).min(notch_tools::MAX_DISK_DRIVES);
        if disk_count > 0 && self.vitals_disk_idx >= disk_count {
            self.vitals_disk_idx = 0;
        }
        let disk_hov = self.hovered_hit == Some(NotchHit::VitalsDiskCycle) && disk_count > 1;
        if let Some(bg) = rounded_rect(disk_rect.x0, disk_rect.y0, card_w, row2_h, 10.0 * s) {
            fill_path(pm, &bg, if disk_hov { colors.pill_hover } else { colors.pill_fill });
            stroke_path(pm, &bg, colors.card_border, 0.8 * s);
        }
        let (disk_lbl, disk_sub, disk_pct_lbl, disk_frac, disk_pct) = if disk_count > 0 {
            let d = vit.disks[self.vitals_disk_idx];
            (
                format!("Disk {}:", d.letter),
                format!("{:.0} / {:.0} GB", d.used_gb, d.total_gb),
                format!("{:.0}%", d.pct.clamp(0.0, 100.0)),
                (d.pct / 100.0).clamp(0.0, 1.0),
                d.pct,
            )
        } else if vit.disk_valid {
            (
                "Disk C:".to_string(),
                format!("{:.0} / {:.0} GB", vit.disk_used_gb, vit.disk_total_gb),
                format!("{:.0}%", vit.disk_pct.clamp(0.0, 100.0)),
                (vit.disk_pct / 100.0).clamp(0.0, 1.0),
                vit.disk_pct,
            )
        } else {
            ("Disk C:".to_string(), "--".to_string(), "--".to_string(), 0.0, 0.0)
        };
        let disk_col = if disk_pct >= 92.0 {
            Color::from_rgba8(235, 72, 72, (245.0 * alpha) as u8)
        } else if disk_pct >= 85.0 {
            Color::from_rgba8(255, 190, 64, (245.0 * alpha) as u8)
        } else {
            colors.accent
        };
        draw_text(pm, &disk_lbl, x + pad, row2_y + 6.0 * s, 9.4 * s, FontKind::Bold, colors.text);
        let (dpw, _) = measure(&disk_pct_lbl, 10.0 * s, FontKind::Bold);
        draw_text(pm, &disk_pct_lbl, x + card_w - pad - dpw, row2_y + 5.5 * s, 10.0 * s, FontKind::Bold, disk_col);
        let dsub_fit = fit_ellipsis(
            &disk_sub,
            8.5 * s,
            FontKind::Regular,
            if disk_count > 1 { (inner_w - 22.0 * s).max(20.0 * s) } else { inner_w },
        );
        draw_text(pm, &dsub_fit, x + pad, row2_y + 17.5 * s, 8.5 * s, FontKind::Regular, colors.text_dim);
        if disk_count > 1 {
            let idx_lbl = format!("{}/{}", self.vitals_disk_idx + 1, disk_count);
            let (iw, _) = measure(&idx_lbl, 8.0 * s, FontKind::Regular);
            draw_text(pm, &idx_lbl, x + card_w - pad - iw, row2_y + 17.8 * s, 8.0 * s, FontKind::Regular, colors.text_dim);
        }
        let bar_y = row2_y + 28.5 * s;
        let bar_h = 3.5 * s;
        if let Some(tr) = rounded_rect(x + pad, bar_y, inner_w, bar_h, bar_h * 0.5) {
            fill_path(pm, &tr, colors.track_bg);
        }
        let fw = inner_w * disk_frac;
        if fw > 1.0 {
            if let Some(fl) = rounded_rect(x + pad, bar_y, fw.max(bar_h), bar_h, bar_h * 0.5) {
                fill_path(pm, &fl, disk_col);
            }
        }

        // Right card: Live Network toggle + dual log-scaled activity bars
        let net_hov = self.hovered_hit == Some(NotchHit::VitalsNetToggle);
        let net_active = self.vitals_chart_mode == VitalsChartMode::Network;
        let up_col = Color::from_rgba8(175, 130, 255, (245.0 * alpha) as u8);
        if let Some(bg) = rounded_rect(net_rect.x0, net_rect.y0, card_w, row2_h, 10.0 * s) {
            fill_path(
                pm,
                &bg,
                if net_hov || net_active { colors.pill_hover } else { colors.pill_fill },
            );
            let border = if net_active {
                with_alpha(ios_green_a(alpha), (110.0 * alpha) as u8)
            } else {
                colors.card_border
            };
            stroke_path(pm, &bg, border, 0.8 * s);
        }
        let nx = net_rect.x0;
        draw_text(
            pm,
            "Network",
            nx + pad,
            row2_y + 6.0 * s,
            9.4 * s,
            FontKind::Bold,
            if net_active { ios_green_a(alpha) } else { colors.text },
        );
        if net_active || net_hov {
            let tag = "Charts";
            let (tw, _) = measure(tag, 8.0 * s, FontKind::Medium);
            draw_text(
                pm,
                tag,
                nx + card_w - pad - tw,
                row2_y + 6.6 * s,
                8.0 * s,
                FontKind::Medium,
                if net_active { ios_green_a(alpha) } else { colors.text_dim },
            );
        }
        let down_lbl = if vit.net_valid {
            format!("↓ {}", notch_tools::format_net_rate_short(vit.net_down_bps))
        } else {
            "↓ --".to_string()
        };
        let up_lbl = if vit.net_valid {
            format!("↑ {}", notch_tools::format_net_rate_short(vit.net_up_bps))
        } else {
            "↑ --".to_string()
        };
        let down_col = if vit.net_valid && vit.net_down_bps >= 64.0 {
            ios_green_a(alpha)
        } else {
            colors.text_dim
        };
        let up_txt_col = if vit.net_valid && vit.net_up_bps >= 64.0 {
            up_col
        } else {
            colors.text_dim
        };
        draw_text(pm, &down_lbl, nx + pad, row2_y + 17.5 * s, 8.6 * s, FontKind::Medium, down_col);
        let (uw, _) = measure(&up_lbl, 8.6 * s, FontKind::Medium);
        draw_text(pm, &up_lbl, nx + card_w - pad - uw, row2_y + 17.5 * s, 8.6 * s, FontKind::Medium, up_txt_col);

        let nbar_gap = 4.0 * s;
        let nbar_w = ((inner_w - nbar_gap) * 0.5).max(8.0 * s);
        let down_frac = if vit.net_valid { net_activity_fraction(vit.net_down_bps) } else { 0.0 };
        let up_frac = if vit.net_valid { net_activity_fraction(vit.net_up_bps) } else { 0.0 };
        if let Some(tr) = rounded_rect(nx + pad, bar_y, nbar_w, bar_h, bar_h * 0.5) {
            fill_path(pm, &tr, colors.track_bg);
        }
        if down_frac > 0.01 {
            if let Some(fl) = rounded_rect(nx + pad, bar_y, (nbar_w * down_frac).max(bar_h), bar_h, bar_h * 0.5) {
                fill_path(pm, &fl, ios_green_a(alpha));
            }
        }
        let ux = nx + pad + nbar_w + nbar_gap;
        if let Some(tr) = rounded_rect(ux, bar_y, nbar_w, bar_h, bar_h * 0.5) {
            fill_path(pm, &tr, colors.track_bg);
        }
        if up_frac > 0.01 {
            if let Some(fl) = rounded_rect(ux, bar_y, (nbar_w * up_frac).max(bar_h), bar_h, bar_h * 0.5) {
                fill_path(pm, &fl, up_col);
            }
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
        let pin_rect = HitRect {
            kind: NotchHit::PluginPin,
            x0: ref_rect.x0 - 4.0 * s - ref_sz,
            y0: y + (hdr_h - ref_sz) * 0.5,
            x1: ref_rect.x0 - 4.0 * s,
            y1: y + (hdr_h + ref_sz) * 0.5,
        };
        let is_pinned = snap.id.eq_ignore_ascii_case(&self.cfg.notch.pinned_plugin_id);
        self.hits.push(ref_rect);
        self.hits.push(pin_rect);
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
        if let Some(bg) = circle((pin_rect.x0 + pin_rect.x1) * 0.5, (pin_rect.y0 + pin_rect.y1) * 0.5, ref_sz * 0.5) {
            fill_path(
                pm,
                &bg,
                if is_pinned || self.hovered_hit == Some(NotchHit::PluginPin) {
                    colors.pill_active
                } else {
                    colors.pill_fill
                },
            );
        }
        draw_pin_icon(
            pm,
            (pin_rect.x0 + pin_rect.x1) * 0.5,
            (pin_rect.y0 + pin_rect.y1) * 0.5,
            4.5 * s,
            is_pinned,
            if is_pinned {
                colors.accent
            } else if self.hovered_hit == Some(NotchHit::PluginPin) {
                colors.text
            } else {
                colors.text_dim
            },
            s,
        );

        let mut name_x = x + 2.0 * s;
        let mut name_right = pin_rect.x0 - 6.0 * s;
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
                x0: pin_rect.x0 - 4.0 * s - nav_sz,
                y0: y + (hdr_h - nav_sz) * 0.5,
                x1: pin_rect.x0 - 4.0 * s,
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
        &mut self,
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
        let grip_reserve = 12.0 * s;
        let text_h = (h - grip_reserve).max(20.0 * s);

        match lyr.status {
            LyricsStatus::Idle => {
                let (tw, th) = measure("Play a track to see lyrics", msg_px, FontKind::Regular);
                draw_text(pm, "Play a track to see lyrics", x + (w - tw) * 0.5, y + (text_h - th) * 0.45, msg_px, FontKind::Regular, colors.text_dim);
            }
            LyricsStatus::Loading => {
                let (tw, th) = measure("Loading lyrics...", msg_px, FontKind::Regular);
                draw_text(pm, "Loading lyrics...", x + (w - tw) * 0.5, y + (text_h - th) * 0.45, msg_px, FontKind::Regular, colors.text_dim);
            }
            LyricsStatus::NotFound => {
                let (tw, th) = measure("No lyrics found", msg_px, FontKind::Regular);
                draw_text(pm, "No lyrics found", x + (w - tw) * 0.5, y + (text_h - th) * 0.45, msg_px, FontKind::Regular, colors.text_dim);
            }
            LyricsStatus::Error => {
                let (tw, th) = measure("Lyrics unavailable", msg_px, FontKind::Regular);
                draw_text(pm, "Lyrics unavailable", x + (w - tw) * 0.5, y + (text_h - th) * 0.45, msg_px, FontKind::Regular, colors.text_dim);
            }
            LyricsStatus::Ready => {
                if lyr.lines.is_empty() {
                    let (tw, th) = measure("No lyrics found", msg_px, FontKind::Regular);
                    draw_text(pm, "No lyrics found", x + (w - tw) * 0.5, y + (text_h - th) * 0.45, msg_px, FontKind::Regular, colors.text_dim);
                } else {
                    let active_idx = notch_lyrics::active_line_index(&lyr, pos_secs);
                    let visible = ((text_h / (20.0 * s)).floor() as usize).clamp(4, 24);
                    let context_above = (visible / 3).max(1);
                    let start = match active_idx {
                        Some(idx) => idx
                            .saturating_sub(context_above)
                            .min(lyr.lines.len().saturating_sub(visible)),
                        None => 0,
                    };
                    let row_h = (text_h / visible as f32).min(22.0 * s).max(16.0 * s);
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

        // Bottom resize grip bar
        let handle_rect = HitRect {
            kind: NotchHit::LyricsResizeHandle,
            x0: x,
            y0: y + h - 14.0 * s,
            x1: x + w,
            y1: y + h + 4.0 * s,
        };
        self.hits.push(handle_rect);
        let active = self.hovered_hit == Some(NotchHit::LyricsResizeHandle)
            || matches!(self.dragging, Some((DragTarget::LyricsResize, _)));
        let gw = 36.0 * s;
        let gh = 3.5 * s;
        let gx = x + (w - gw) * 0.5;
        let gy = y + h - 6.0 * s;
        if let Some(grip) = rounded_rect(gx, gy, gw, gh, gh * 0.5) {
            let col = if active {
                colors.accent
            } else {
                with_alpha(colors.text_dim, 95)
            };
            fill_path(pm, &grip, col);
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

    #[allow(clippy::too_many_arguments)]
    fn render_shelf_drawer(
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
        let len = self.file_shelf.len();
        let hdr_h = 15.0 * s;
        let hdr_txt = if len == 0 {
            "Drop files onto notch to stage".to_string()
        } else {
            format!("File Shelf · {len}/{}", notch_tools::MAX_SHELF_ITEMS)
        };
        draw_text(pm, &hdr_txt, x, y, 9.6 * s, FontKind::Bold, colors.text);

        if len > 0 {
            let clbl = "Clear";
            let (cw, ch) = measure(clbl, 8.6 * s, FontKind::Medium);
            let cpw = cw + 12.0 * s;
            let cr = HitRect {
                kind: NotchHit::ShelfClear,
                x0: x + w - cpw,
                y0: y - 1.0 * s,
                x1: x + w,
                y1: y - 1.0 * s + hdr_h,
            };
            self.hits.push(cr);
            let hov = self.hovered_hit == Some(NotchHit::ShelfClear);
            if let Some(bg) = rounded_rect(cr.x0, cr.y0, cpw, hdr_h, hdr_h * 0.5) {
                fill_path(pm, &bg, if hov { colors.pill_active } else { colors.pill_hover });
            }
            draw_text(pm, clbl, cr.x0 + 6.0 * s, cr.y0 + (hdr_h - ch) * 0.5, 8.6 * s, FontKind::Medium, colors.text_dim);
        }

        if len == 0 {
            return;
        }

        let grid_y = y + hdr_h + 3.0 * s;
        let grid_h = (h - hdr_h - 3.0 * s).max(20.0 * s);
        let rows = if len <= 4 { 2 } else { 4 };
        let col_gap = 6.0 * s;
        let row_gap = if rows == 2 { 4.0 * s } else { 2.0 * s };
        let col_w = (w - col_gap) * 0.5;
        let row_h = ((grid_h - row_gap * (rows - 1) as f32) / rows as f32).max(12.0 * s);
        let font_px = if rows == 2 { 9.2 * s } else { 8.0 * s };
        let rm_w = 16.0 * s;

        let items = self.file_shelf.items().to_vec();
        for (i, item) in items.iter().enumerate().take(notch_tools::MAX_SHELF_ITEMS) {
            let col = i % 2;
            let row = i / 2;
            let ix = x + col as f32 * (col_w + col_gap);
            let iy = grid_y + row as f32 * (row_h + row_gap);

            // Register ShelfRemove BEFORE ShelfItem so clicking × wins hit-testing.
            let rm_rect = HitRect {
                kind: NotchHit::ShelfRemove(i),
                x0: ix + col_w - rm_w,
                y0: iy,
                x1: ix + col_w,
                y1: iy + row_h,
            };
            let item_rect = HitRect {
                kind: NotchHit::ShelfItem(i),
                x0: ix,
                y0: iy,
                x1: ix + col_w,
                y1: iy + row_h,
            };
            self.hits.push(rm_rect);
            self.hits.push(item_rect);

            let item_hov = self.hovered_hit == Some(NotchHit::ShelfItem(i));
            let rm_hov = self.hovered_hit == Some(NotchHit::ShelfRemove(i));
            if let Some(bg) = rounded_rect(ix, iy, col_w, row_h, (row_h * 0.35).min(6.0 * s)) {
                fill_path(pm, &bg, if item_hov || rm_hov { colors.pill_active } else { colors.pill_fill });
                stroke_path(pm, &bg, colors.card_border, 0.7 * s);
            }

            let cy = iy + row_h * 0.5;
            let dot_col = if item.is_dir {
                colors.accent
            } else {
                with_alpha(colors.text_dim, (200.0 * alpha) as u8)
            };
            if let Some(dot) = circle(ix + 7.5 * s, cy, if rows == 2 { 2.8 * s } else { 2.2 * s }) {
                fill_path(pm, &dot, dot_col);
            }

            let (xw, xh) = measure("×", font_px, FontKind::Bold);
            draw_text(
                pm,
                "×",
                rm_rect.x0 + (rm_w - xw) * 0.5,
                cy - xh * 0.5,
                font_px,
                FontKind::Bold,
                if rm_hov {
                    Color::from_rgba8(235, 72, 72, (245.0 * alpha) as u8)
                } else {
                    colors.text_dim
                },
            );

            let label = match item.size_bytes {
                Some(sz) if rows == 2 => format!("{} · {}", item.name, notch_tools::format_file_size(sz)),
                _ => item.name.clone(),
            };
            let text_x = ix + 14.0 * s;
            let max_tw = (rm_rect.x0 - text_x - 2.0 * s).max(20.0 * s);
            let fit = fit_ellipsis(&label, font_px, FontKind::Regular, max_tw);
            let (_, th) = measure(&fit, font_px, FontKind::Regular);
            draw_text(pm, &fit, text_x, cy - th * 0.5, font_px, FontKind::Regular, colors.text);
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
                && y >= ny + 72.0 * self.scale
                && y <= ny + 120.0 * self.scale;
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

    fn apply_drag(&mut self, target: DragTarget, rect: HitRect, x: f32, y: f32) {
        match target {
            DragTarget::Seek => {
                let frac = ((x - rect.x0) / (rect.x1 - rect.x0).max(1.0)).clamp(0.0, 1.0);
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
                let frac = ((x - rect.x0) / (rect.x1 - rect.x0).max(1.0)).clamp(0.0, 1.0);
                if (frac - self.snap.volume).abs() >= 0.005 || frac == 0.0 || frac == 1.0 {
                    sysctrl::set_volume(frac);
                    self.snap.volume = frac;
                    if frac > 0.0 {
                        self.snap.muted = false;
                    }
                }
            }
            DragTarget::LyricsResize => {
                let desired_h_px = y + self.resize_drag_offset_y - self.notch_rect_local[1];
                let new_h_dip = (desired_h_px / self.scale.max(1.0) - EXPANDED_DECK_H_DIP)
                    .clamp(LYRICS_DRAWER_MIN_H_DIP, self.max_lyrics_drawer_h_dip());
                self.lyrics_drawer_h_dip = new_h_dip;
                self.cur_h
                    .snap((EXPANDED_DECK_H_DIP + new_h_dip) * self.scale);
            }
        }
        self.needs_render = true;
        frameclock::set_animating(true);
    }

    fn on_mouse_move(&mut self, x: f32, y: f32) {
        if let Some((target, rect)) = self.dragging {
            self.apply_drag(target, rect, x, y);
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
            let hit = self.find_hit(x, y);
            let new_hit = hit.map(|h| h.kind);
            let new_scrub = if self.utility_tab == UtilityTab::Vitals {
                match hit {
                    Some(r) if r.kind == NotchHit::VitalsChartLeft => {
                        compute_scrub_sample(x, r.x0, r.x1, self.scale, self.vitals_hist_len)
                            .map(|idx| (0, idx))
                    }
                    Some(r) if r.kind == NotchHit::VitalsChartRight => {
                        compute_scrub_sample(x, r.x0, r.x1, self.scale, self.vitals_hist_len)
                            .map(|idx| (1, idx))
                    }
                    _ => None,
                }
            } else {
                None
            };
            if new_hit != self.hovered_hit || new_scrub != self.vitals_scrub_slot {
                self.hovered_hit = new_hit;
                self.vitals_scrub_slot = new_scrub;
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
        self.vitals_scrub_slot = None;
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

    fn on_lbutton_down(&mut self, x: f32, y: f32) {
        if !self.expanded {
            self.expand_now();
            return;
        }
        let hit = self.find_hit(x, y);
        let Some(h) = hit else {
            if !self.point_in_interactive_local(x, y) {
                self.collapse_animated();
            }
            return;
        };

        self.demo.pinned = false;
        match h.kind {
            // Left card: Call controls
            NotchHit::CallFocusWindow => {
                if let Some(call) = self.active_call.clone() {
                    if notch_tools::focus_call_window(&call.exe_path) {
                        self.collapse_animated();
                    }
                }
            }
            NotchHit::CallToggleMic => {
                self.mic_cache = notch_tools::toggle_mic_mute();
                self.needs_render = true;
                frameclock::set_animating(true);
            }

            // Left card: Quick Timer
            NotchHit::TimerPreset(mins) => {
                self.quick_timer.start_minutes(mins, unsafe { GetTickCount64() });
                self.sync_quick_timer();
                self.needs_render = true;
                frameclock::set_animating(true);
            }
            NotchHit::TimerAddMin => {
                self.quick_timer.add_minute(unsafe { GetTickCount64() });
                self.sync_quick_timer();
                self.needs_render = true;
                frameclock::set_animating(true);
            }
            NotchHit::TimerToggle => {
                self.quick_timer.toggle_pause(unsafe { GetTickCount64() });
                self.sync_quick_timer();
                self.needs_render = true;
                frameclock::set_animating(true);
            }
            NotchHit::TimerReset => {
                self.quick_timer.reset();
                self.sync_quick_timer();
                self.needs_render = true;
                frameclock::set_animating(true);
            }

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
                self.apply_drag(DragTarget::Seek, h, x, y);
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
            NotchHit::DrawerShelf => {
                self.bottom_drawer = if self.bottom_drawer == BottomDrawer::Shelf {
                    BottomDrawer::None
                } else {
                    BottomDrawer::Shelf
                };
                self.needs_render = true;
                frameclock::set_animating(true);
            }
            NotchHit::ShelfItem(idx) => {
                if let Some(item) = self.file_shelf.items().get(idx).cloned() {
                    if notch_tools::copy_files_to_clipboard(self.win.hwnd, &[item.path.as_str()]) {
                        self.collapse_animated();
                        self.start_toast(format!("Copied {}", item.name), String::new());
                    }
                }
            }
            NotchHit::ShelfRemove(idx) => {
                if self.file_shelf.remove(idx) {
                    if self.file_shelf.is_empty() && self.bottom_drawer == BottomDrawer::Shelf {
                        self.bottom_drawer = BottomDrawer::None;
                    }
                    self.needs_render = true;
                    frameclock::set_animating(true);
                }
            }
            NotchHit::ShelfClear => {
                self.file_shelf.clear();
                if self.bottom_drawer == BottomDrawer::Shelf {
                    self.bottom_drawer = BottomDrawer::None;
                }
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
                self.apply_drag(DragTarget::AudioVolume, h, x, y);
            }
            NotchHit::LyricsResizeHandle => {
                self.resize_drag_offset_y = (self.notch_rect_local[1] + self.cur_h.val) - y;
                self.dragging = Some((DragTarget::LyricsResize, h));
                unsafe {
                    SetCapture(self.win.hwnd);
                }
                self.needs_render = true;
                frameclock::set_animating(true);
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
                if config::update(|c| c.notch.preferred_player = next.clone()).is_ok() {
                    self.post_reload_config();
                }
                sysctrl::set_media_preferences(next, self.cfg.notch.include_other_players);
                sysctrl::request_media_refresh();
                self.needs_render = true;
                frameclock::set_animating(true);
            }
            NotchHit::AudioIncludeOthers => {
                let next = !self.cfg.notch.include_other_players;
                self.cfg.notch.include_other_players = next;
                if config::update(|c| c.notch.include_other_players = next).is_ok() {
                    self.post_reload_config();
                }
                sysctrl::set_media_preferences(self.cfg.notch.preferred_player.clone(), next);
                sysctrl::request_media_refresh();
                self.needs_render = true;
                frameclock::set_animating(true);
            }

            // Right card header
            NotchHit::UtilTabVitals => {
                self.utility_tab = UtilityTab::Vitals;
                self.vitals_scrub_slot = None;
                let vit = notch_tools::sample_vitals();
                self.vitals_cache = vit;
                self.push_vitals_history(vit);
                self.sync_vitals_timer();
                self.needs_render = true;
                frameclock::set_animating(true);
            }
            NotchHit::UtilTabPlugins => {
                self.utility_tab = UtilityTab::Plugins;
                self.vitals_scrub_slot = None;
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
            NotchHit::VitalsChartLeft | NotchHit::VitalsChartRight => {}
            NotchHit::VitalsDiskCycle => {
                let count = (self.vitals_cache.disk_count as usize).min(notch_tools::MAX_DISK_DRIVES);
                if count > 1 {
                    self.vitals_disk_idx = (self.vitals_disk_idx + 1) % count;
                    self.needs_render = true;
                    frameclock::set_animating(true);
                }
            }
            NotchHit::VitalsNetToggle => {
                self.vitals_chart_mode = match self.vitals_chart_mode {
                    VitalsChartMode::CpuRam => VitalsChartMode::Network,
                    VitalsChartMode::Network => VitalsChartMode::CpuRam,
                };
                self.vitals_scrub_slot = None;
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
            NotchHit::PluginPin => {
                if let Some(snap) = self.plugins_cache.get(self.selected_plugin_idx) {
                    let is_pinned = snap.id.eq_ignore_ascii_case(&self.cfg.notch.pinned_plugin_id);
                    let next = if is_pinned {
                        String::new()
                    } else {
                        snap.id.clone()
                    };
                    self.cfg.notch.pinned_plugin_id = next.clone();
                    if config::update(|c| c.notch.pinned_plugin_id = next).is_ok() {
                        self.post_reload_config();
                    }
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
        }
    }

    fn on_files_dropped(&mut self, paths: &[String]) {
        if !self.cfg.notch.enabled || self.fullscreen_lowered {
            return;
        }
        let added = self.file_shelf.add_paths(paths);
        if added > 0 || !self.file_shelf.is_empty() {
            self.bottom_drawer = BottomDrawer::Shelf;
            if !self.expanded {
                self.expand_now();
            } else {
                self.needs_render = true;
                frameclock::set_animating(true);
            }
        }
    }

    fn on_rbutton_up(&mut self, x: f32, y: f32) {
        if !self.expanded {
            return;
        }
        match self.find_hit(x, y).map(|h| h.kind) {
            Some(NotchHit::ShelfItem(idx)) | Some(NotchHit::ShelfRemove(idx)) => {
                if self.file_shelf.remove(idx) {
                    if self.file_shelf.is_empty() && self.bottom_drawer == BottomDrawer::Shelf {
                        self.bottom_drawer = BottomDrawer::None;
                    }
                    self.needs_render = true;
                    frameclock::set_animating(true);
                }
                return;
            }
            _ => {}
        }
        self.collapse_animated();
        if self.cfg.notch.idle_style == NotchIdleStyle::AutoHide {
            self.hovered_strip = false;
        }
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
            TIMER_QUICK_TIMER => {
                let now_ms = unsafe { GetTickCount64() };
                if self.quick_timer.tick(now_ms) {
                    self.sync_quick_timer();
                    notch_tools::play_timer_chime();
                    if !self.expanded {
                        self.start_toast("Timer Done".to_string(), String::new());
                    } else {
                        self.needs_render = true;
                        frameclock::set_animating(true);
                    }
                } else if self.quick_timer.is_running() {
                    self.needs_render = true;
                    frameclock::set_animating(true);
                } else {
                    self.sync_quick_timer();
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

struct SparklineSpec<'a> {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    title: &'a str,
    val_text: &'a str,
    sub_text: &'a str,
    scale_label: &'a str,
    samples: &'a [f32],
    y_max: f32,
    line_color: Color,
    hovered: bool,
    scrub_idx: Option<usize>,
    colors: &'a IslandColors,
    alpha: f32,
    scale: f32,
}

fn adaptive_pct_ceiling(samples: &[f32]) -> f32 {
    let peak = samples
        .iter()
        .copied()
        .fold(0.0f32, |acc, v| if v.is_finite() { acc.max(v) } else { acc });
    if peak <= 20.0 {
        25.0
    } else if peak <= 44.0 {
        50.0
    } else {
        100.0
    }
}

fn adaptive_net_ceiling(samples: &[f32]) -> f32 {
    let peak = samples
        .iter()
        .copied()
        .fold(0.0f32, |acc, v| if v.is_finite() { acc.max(v) } else { acc });
    const STEPS: [f32; 9] = [
        16.0 * 1024.0,
        64.0 * 1024.0,
        256.0 * 1024.0,
        1024.0 * 1024.0,
        5.0 * 1024.0 * 1024.0,
        25.0 * 1024.0 * 1024.0,
        100.0 * 1024.0 * 1024.0,
        500.0 * 1024.0 * 1024.0,
        1024.0 * 1024.0 * 1024.0,
    ];
    for &step in &STEPS {
        if peak <= step * 0.9 {
            return step;
        }
    }
    (peak * 1.2).max(16.0 * 1024.0)
}

fn net_activity_fraction(bps: f32) -> f32 {
    if !bps.is_finite() || bps < 64.0 {
        return 0.0;
    }
    ((bps.log10() - 1.8) / 5.7).clamp(0.06, 1.0)
}

/// Computes Fritsch-Carlson monotone cubic Hermite tangents (`dy/dx`) so the
/// resulting spline stays smooth and never overshoots past neighboring samples.
fn monotone_cubic_tangents(pts: &[(f32, f32)]) -> Vec<f32> {
    let n = pts.len();
    if n == 0 {
        return Vec::new();
    }
    if n == 1 {
        return vec![0.0];
    }
    let mut d = vec![0.0f32; n - 1];
    for i in 0..(n - 1) {
        let dx = pts[i + 1].0 - pts[i].0;
        d[i] = if dx.abs() > 1e-5 {
            (pts[i + 1].1 - pts[i].1) / dx
        } else {
            0.0
        };
    }
    let mut m = vec![0.0f32; n];
    m[0] = d[0];
    m[n - 1] = d[n - 2];
    for i in 1..(n - 1) {
        if d[i - 1] * d[i] <= 0.0 {
            m[i] = 0.0;
        } else {
            m[i] = 0.5 * (d[i - 1] + d[i]);
        }
    }
    for i in 0..(n - 1) {
        if d[i].abs() < 1e-6 {
            m[i] = 0.0;
            m[i + 1] = 0.0;
        } else {
            let a = m[i] / d[i];
            let b = m[i + 1] / d[i];
            let h = (a * a + b * b).sqrt();
            if h > 3.0 {
                let t = 3.0 / h;
                m[i] = t * a * d[i];
                m[i + 1] = t * b * d[i];
            }
        }
    }
    m
}

fn compute_scrub_sample(
    mouse_x: f32,
    card_x0: f32,
    card_x1: f32,
    scale: f32,
    hist_len: usize,
) -> Option<usize> {
    if hist_len == 0 || !mouse_x.is_finite() || mouse_x < card_x0 || mouse_x > card_x1 {
        return None;
    }
    let px = card_x0 + 8.0 * scale;
    let pw = ((card_x1 - card_x0) - 16.0 * scale).max(20.0 * scale);
    if mouse_x < px - 2.0 * scale || mouse_x > px + pw + 2.0 * scale {
        return None;
    }
    let step = pw / (VITALS_HIST_CAP - 1) as f32;
    let start_slot = VITALS_HIST_CAP.saturating_sub(hist_len);
    let rel = ((mouse_x - px) / step).round() as isize;
    if rel < start_slot as isize || rel >= VITALS_HIST_CAP as isize {
        return None;
    }
    let idx = (rel as usize).saturating_sub(start_slot);
    if idx < hist_len { Some(idx) } else { None }
}

fn draw_sparkline_card(pm: &mut Pixmap, spec: SparklineSpec<'_>) {
    let SparklineSpec {
        x,
        y,
        w,
        h,
        title,
        val_text,
        sub_text,
        scale_label,
        samples,
        y_max,
        line_color,
        hovered,
        scrub_idx,
        colors,
        alpha,
        scale,
    } = spec;

    let pad = 8.0 * scale;
    let inner_w = (w - 2.0 * pad).max(20.0 * scale);

    if let Some(bg) = rounded_rect(x, y, w, h, 10.5 * scale) {
        let fill = if hovered { colors.pill_hover } else { colors.pill_fill };
        let border = if hovered || scrub_idx.is_some() {
            with_alpha(line_color, (110.0 * alpha) as u8)
        } else {
            colors.card_border
        };
        fill_path(pm, &bg, fill);
        stroke_path(pm, &bg, border, 0.8 * scale);
    }

    let (title_w, _) = measure(title, 9.4 * scale, FontKind::Bold);
    draw_text(pm, title, x + pad, y + 7.0 * scale, 9.4 * scale, FontKind::Bold, colors.text_dim);
    let hero_px = 14.5 * scale;
    let (hero_w, _) = measure(val_text, hero_px, FontKind::Bold);
    let (val_px, val_w, val_y) = if title_w + hero_w + 6.0 * scale <= inner_w {
        (hero_px, hero_w, y + 4.5 * scale)
    } else {
        let fb_px = 11.2 * scale;
        let (fb_w, _) = measure(val_text, fb_px, FontKind::Bold);
        (fb_px, fb_w, y + 6.0 * scale)
    };
    draw_text(pm, val_text, x + w - pad - val_w, val_y, val_px, FontKind::Bold, line_color);
    let sub_fit = fit_ellipsis(sub_text, 8.8 * scale, FontKind::Regular, inner_w);
    draw_text(pm, &sub_fit, x + pad, y + 21.5 * scale, 8.8 * scale, FontKind::Regular, colors.text_dim);

    let px = x + pad;
    let py = y + 35.5 * scale;
    let pw = inner_w;
    let ph = (h - 42.5 * scale).max(16.0 * scale);
    let baseline_y = py + ph;

    // Subtle bottom baseline
    let mut base_pb = PathBuilder::new();
    base_pb.move_to(px, baseline_y);
    base_pb.line_to(px + pw, baseline_y);
    if let Some(bp) = base_pb.finish() {
        stroke_path(pm, &bp, with_alpha(colors.divider, (120.0 * alpha) as u8), 0.6 * scale);
    }

    // Dashed 50% midpoint guide line
    let mut guide_pb = PathBuilder::new();
    guide_pb.move_to(px, py + ph * 0.5);
    guide_pb.line_to(px + pw, py + ph * 0.5);
    if let Some(gp) = guide_pb.finish() {
        let mut paint = Paint::default();
        paint.set_color(with_alpha(colors.divider, (175.0 * alpha) as u8));
        paint.anti_alias = true;
        let dash = StrokeDash::new(vec![2.0 * scale, 2.5 * scale], 0.0);
        let stroke = Stroke {
            width: 0.65 * scale,
            dash,
            ..Default::default()
        };
        pm.stroke_path(&gp, &paint, &stroke, Transform::identity(), None);
    }

    // Tiny muted Y-axis ceiling label at top-left so it never overlaps the live tip
    if !scale_label.is_empty() {
        let sl_col = with_alpha(colors.text_dim, (135.0 * alpha) as u8);
        draw_text(pm, scale_label, px, py - 1.0 * scale, 7.5 * scale, FontKind::Regular, sl_col);
    }

    if samples.is_empty() {
        return;
    }

    let eff_max = if y_max.is_finite() && y_max > 1e-3 { y_max } else { 100.0 };
    let y_top = py + 1.0 * scale;
    let y_bot = py + ph - 0.5 * scale;
    let y_span = (y_bot - y_top).max(1.0);
    let y_for = |v: f32| {
        let clean = if v.is_finite() { v } else { 0.0 };
        y_bot - y_span * (clean / eff_max).clamp(0.0, 1.0)
    };

    let n = samples.len().min(VITALS_HIST_CAP);
    let slice = &samples[samples.len() - n..];
    let step = pw / (VITALS_HIST_CAP - 1) as f32;
    let start_slot = VITALS_HIST_CAP - n;
    let mut pts: Vec<(f32, f32)> = Vec::with_capacity(n.max(2));
    if n == 1 {
        let sy = y_for(slice[0]);
        let right_x = px + pw;
        let lead_x = (right_x - 8.0 * scale).max(px);
        pts.push((lead_x, sy));
        pts.push((right_x, sy));
    } else {
        for (i, &val) in slice.iter().enumerate() {
            let sx = px + step * (start_slot + i) as f32;
            pts.push((sx, y_for(val)));
        }
    }

    let tangents = monotone_cubic_tangents(&pts);
    let mut line_pb = PathBuilder::new();
    let mut area_pb = PathBuilder::new();
    line_pb.move_to(pts[0].0, pts[0].1);
    area_pb.move_to(pts[0].0, baseline_y);
    area_pb.line_to(pts[0].0, pts[0].1);

    for i in 0..(pts.len() - 1) {
        let (x0, y0) = pts[i];
        let (x1, y1) = pts[i + 1];
        let dx = x1 - x0;
        let c1x = x0 + dx / 3.0;
        let c1y = (y0 + tangents[i] * dx / 3.0).clamp(py, baseline_y);
        let c2x = x1 - dx / 3.0;
        let c2y = (y1 - tangents[i + 1] * dx / 3.0).clamp(py, baseline_y);
        line_pb.cubic_to(c1x, c1y, c2x, c2y, x1, y1);
        area_pb.cubic_to(c1x, c1y, c2x, c2y, x1, y1);
    }

    let (last_x, last_y) = *pts.last().unwrap();
    area_pb.line_to(last_x, baseline_y);
    area_pb.close();

    // Vertical gradient area fill under the spline
    if let Some(area) = area_pb.finish() {
        let (top_a, mid_a) = if colors.is_dark { (82.0, 28.0) } else { (64.0, 20.0) };
        if let Some(shader) = LinearGradient::new(
            SkiaPoint::from_xy(0.0, py),
            SkiaPoint::from_xy(0.0, baseline_y),
            vec![
                GradientStop::new(0.0, with_alpha(line_color, (top_a * alpha) as u8)),
                GradientStop::new(0.55, with_alpha(line_color, (mid_a * alpha) as u8)),
                GradientStop::new(1.0, Color::from_rgba8(0, 0, 0, 0)),
            ],
            SpreadMode::Pad,
            Transform::identity(),
        ) {
            let paint = Paint {
                shader,
                anti_alias: true,
                ..Default::default()
            };
            pm.fill_path(&area, &paint, tiny_skia::FillRule::Winding, Transform::identity(), None);
        }
    }

    // Dual-pass stroke: soft halo glow + crisp primary curve
    if let Some(line) = line_pb.finish() {
        let halo_a = if colors.is_dark { 46.0 } else { 30.0 };
        let mut halo_paint = Paint::default();
        halo_paint.set_color(with_alpha(line_color, (halo_a * alpha) as u8));
        halo_paint.anti_alias = true;
        let halo_stroke = Stroke {
            width: 3.4 * scale,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Default::default()
        };
        pm.stroke_path(&line, &halo_paint, &halo_stroke, Transform::identity(), None);
        stroke_path_round(pm, &line, line_color, 1.55 * scale);
    }

    let core_col = if colors.is_dark {
        Color::from_rgba8(255, 255, 255, (230.0 * alpha) as u8)
    } else {
        Color::from_rgba8(255, 255, 255, (245.0 * alpha) as u8)
    };

    if let Some(raw_si) = scrub_idx {
        let pt_idx = if n == 1 {
            1
        } else {
            raw_si.min(pts.len() - 1)
        };
        let (sx, sy) = pts[pt_idx];
        // Dimmed live dot at right edge
        if let Some(dot) = circle(last_x, last_y, 1.7 * scale) {
            fill_path(pm, &dot, with_alpha(line_color, (110.0 * alpha) as u8));
        }
        // Vertical scrub hairline
        let mut hair_pb = PathBuilder::new();
        hair_pb.move_to(sx, py);
        hair_pb.line_to(sx, baseline_y);
        if let Some(hp) = hair_pb.finish() {
            stroke_path(pm, &hp, with_alpha(colors.text, (85.0 * alpha) as u8), 0.75 * scale);
        }
        // Highlighted scrub node
        if let Some(halo) = circle(sx, sy, 4.4 * scale) {
            fill_path(pm, &halo, with_alpha(line_color, (72.0 * alpha) as u8));
        }
        if let Some(dot) = circle(sx, sy, 2.3 * scale) {
            fill_path(pm, &dot, line_color);
        }
        if let Some(core) = circle(sx, sy, 0.95 * scale) {
            fill_path(pm, &core, core_col);
        }
    } else {
        // Layered live tip dot
        if let Some(halo) = circle(last_x, last_y, 3.8 * scale) {
            fill_path(pm, &halo, with_alpha(line_color, (56.0 * alpha) as u8));
        }
        if let Some(dot) = circle(last_x, last_y, 2.0 * scale) {
            fill_path(pm, &dot, line_color);
        }
        if let Some(core) = circle(last_x, last_y, 0.85 * scale) {
            fill_path(pm, &core, core_col);
        }
    }
}

fn draw_clock_icon(pm: &mut Pixmap, cx: f32, cy: f32, r: f32, color: Color, scale: f32) {
    let sw = (1.25 * scale).max(1.0);
    if let Some(ring) = circle(cx, cy, r) {
        stroke_path(pm, &ring, color, sw);
    }
    let mut pb = PathBuilder::new();
    pb.move_to(cx, cy - r * 0.52);
    pb.line_to(cx, cy);
    pb.line_to(cx + r * 0.42, cy + r * 0.25);
    if let Some(hands) = pb.finish() {
        stroke_path_round(pm, &hands, color, sw);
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

fn draw_pin_icon(
    pm: &mut Pixmap,
    cx: f32,
    cy: f32,
    r: f32,
    filled: bool,
    color: Color,
    scale: f32,
) {
    let sw = (1.2 * scale).max(1.0);
    let mut pb = PathBuilder::new();
    pb.move_to(cx - r * 0.55, cy - r * 0.72);
    pb.line_to(cx + r * 0.55, cy - r * 0.72);
    pb.line_to(cx + r * 0.34, cy + r * 0.08);
    pb.line_to(cx + r * 0.68, cy + r * 0.28);
    pb.line_to(cx - r * 0.68, cy + r * 0.28);
    pb.line_to(cx - r * 0.34, cy + r * 0.08);
    pb.close();
    if let Some(body) = pb.finish() {
        if filled {
            fill_path(pm, &body, color);
        } else {
            stroke_path_round(pm, &body, color, sw);
        }
    }
    let mut stem = PathBuilder::new();
    stem.move_to(cx, cy + r * 0.28);
    stem.line_to(cx, cy + r * 0.92);
    if let Some(sp) = stem.finish() {
        stroke_path_round(pm, &sp, color, sw);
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
            NOTCH.with(|c| {
                if let Ok(mut g) = c.try_borrow_mut() {
                    if let Some(st) = g.as_mut() {
                        st.on_lbutton_down(x, y);
                    }
                }
            });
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
        WM_SETCURSOR => {
            let use_resize = NOTCH.with(|c| {
                c.try_borrow()
                    .ok()
                    .and_then(|g| {
                        g.as_ref().map(|st| {
                            st.hovered_hit == Some(NotchHit::LyricsResizeHandle)
                                || matches!(st.dragging, Some((DragTarget::LyricsResize, _)))
                        })
                    })
                    .unwrap_or(false)
            });
            if use_resize {
                if let Ok(cur) = LoadCursorW(None, IDC_SIZENS) {
                    let _ = SetCursor(cur);
                    return LRESULT(1);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_CAPTURECHANGED => {
            NOTCH.with(|c| {
                if let Ok(mut g) = c.try_borrow_mut() {
                    if let Some(st) = g.as_mut() {
                        st.finish_drag(false);
                    }
                }
            });
            LRESULT(0)
        }
        WM_DROPFILES => {
            let paths = notch_tools::extract_drop_files(wparam);
            NOTCH.with(|c| {
                if let Ok(mut g) = c.try_borrow_mut() {
                    if let Some(st) = g.as_mut() {
                        st.on_files_dropped(&paths);
                    }
                }
            });
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            let (x, y) = lparam_xy(lparam);
            NOTCH.with(|c| {
                if let Ok(mut g) = c.try_borrow_mut() {
                    if let Some(st) = g.as_mut() {
                        st.on_rbutton_up(x, y);
                    }
                }
            });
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

        // Resized taller Lyrics drawer expands window height envelope instead of clipping
        let default_drawer = stable_window_size_dip(
            true, 1.0, EXPANDED_DECK_W_DIP, EXPANDED_DECK_H_DIP + EXPANDED_DECK_DRAWER_H_DIP, true,
            EXPANDED_DECK_W_DIP, EXPANDED_DECK_H_DIP + EXPANDED_DECK_DRAWER_H_DIP, false, false, (0, 0), s, false,
        );
        let tall_drawer = stable_window_size_dip(
            true, 1.0, EXPANDED_DECK_W_DIP, EXPANDED_DECK_H_DIP + 280.0, true,
            EXPANDED_DECK_W_DIP, EXPANDED_DECK_H_DIP + 280.0, false, false, default_drawer, s, false,
        );
        assert!(tall_drawer.1 > default_drawer.1);
        assert_eq!(tall_drawer.0, default_drawer.0);
        // Mid-collapse from tall drawer preserves tall envelope until expand_t settles
        let tall_collapsing = stable_window_size_dip(
            false, 0.5, 300.0, EXPANDED_DECK_H_DIP + 200.0, false,
            188.0, 28.0, false, true, tall_drawer, s, false,
        );
        assert!(tall_collapsing.1 >= (EXPANDED_DECK_H_DIP + 200.0 + SHADOW_PAD_B_DIP) as i32);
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
            show_art_glow: true,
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

    #[test]
    fn vitals_adaptive_ceilings_and_scrub_mapping() {
        assert_eq!(adaptive_pct_ceiling(&[]), 25.0);
        assert_eq!(adaptive_pct_ceiling(&[4.0, 12.0, 20.0]), 25.0);
        assert_eq!(adaptive_pct_ceiling(&[20.1, 35.0, 44.0]), 50.0);
        assert_eq!(adaptive_pct_ceiling(&[45.0, 80.0]), 100.0);

        assert_eq!(adaptive_net_ceiling(&[]), 16.0 * 1024.0);
        assert_eq!(adaptive_net_ceiling(&[10.0 * 1024.0]), 16.0 * 1024.0);
        assert_eq!(adaptive_net_ceiling(&[50.0 * 1024.0]), 64.0 * 1024.0);
        assert_eq!(adaptive_net_ceiling(&[2.0 * 1024.0 * 1024.0]), 5.0 * 1024.0 * 1024.0);
        assert!(adaptive_net_ceiling(&[2.0 * 1024.0 * 1024.0 * 1024.0]) > 2.0 * 1024.0 * 1024.0 * 1024.0);

        // Log activity fraction
        assert_eq!(net_activity_fraction(0.0), 0.0);
        assert_eq!(net_activity_fraction(50.0), 0.0);
        assert!(net_activity_fraction(10_000.0) > 0.06);
        assert!(net_activity_fraction(100_000_000.0) >= 0.99);

        // Right-aligned scrub mapping: card width 120, plot is [8, 112] (pw=104), hist_len=10
        assert_eq!(compute_scrub_sample(10.0, 0.0, 120.0, 1.0, 0), None);
        assert_eq!(compute_scrub_sample(-1.0, 0.0, 120.0, 1.0, 10), None);
        assert_eq!(compute_scrub_sample(121.0, 0.0, 120.0, 1.0, 10), None);
        // Empty left region before start_slot (slot 20) returns None
        assert_eq!(compute_scrub_sample(12.0, 0.0, 120.0, 1.0, 10), None);
        // Rightmost edge maps to newest sample (index 9)
        assert_eq!(compute_scrub_sample(112.0, 0.0, 120.0, 1.0, 10), Some(9));
        // Full history maps left edge to 0, right edge to VITALS_HIST_CAP - 1
        assert_eq!(compute_scrub_sample(8.0, 0.0, 120.0, 1.0, VITALS_HIST_CAP), Some(0));
        assert_eq!(
            compute_scrub_sample(112.0, 0.0, 120.0, 1.0, VITALS_HIST_CAP),
            Some(VITALS_HIST_CAP - 1)
        );
    }

    #[test]
    fn monotone_cubic_tangents_never_overshoot() {
        assert!(monotone_cubic_tangents(&[]).is_empty());
        assert_eq!(monotone_cubic_tangents(&[(0.0, 5.0)]), vec![0.0]);

        // Step jump from 0 to 100 then flat at 100: tangents at corners must be 0
        let pts = [(0.0, 0.0), (10.0, 0.0), (20.0, 100.0), (30.0, 100.0), (40.0, 100.0)];
        let m = monotone_cubic_tangents(&pts);
        assert_eq!(m.len(), pts.len());
        assert!(m.iter().all(|v| v.is_finite()));
        assert_eq!(m[1], 0.0);
        assert_eq!(m[2], 0.0);
        assert_eq!(m[3], 0.0);
        assert_eq!(m[4], 0.0);

        // Evaluate cubic segments on a steep monotonic rise and verify no overshoot outside [y0, y1]
        let steep = [(0.0, 10.0), (10.0, 12.0), (20.0, 90.0), (30.0, 92.0)];
        let ms = monotone_cubic_tangents(&steep);
        for i in 0..(steep.len() - 1) {
            let (x0, y0) = steep[i];
            let (x1, y1) = steep[i + 1];
            let dx = x1 - x0;
            let lo = y0.min(y1) - 1e-3;
            let hi = y0.max(y1) + 1e-3;
            for step in 0..=20 {
                let t = step as f32 / 20.0;
                let t2 = t * t;
                let t3 = t2 * t;
                let h00 = 2.0 * t3 - 3.0 * t2 + 1.0;
                let h10 = t3 - 2.0 * t2 + t;
                let h01 = -2.0 * t3 + 3.0 * t2;
                let h11 = t3 - t2;
                let y = h00 * y0 + h10 * dx * ms[i] + h01 * y1 + h11 * dx * ms[i + 1];
                assert!(y >= lo && y <= hi, "overshoot y={y} outside [{lo}, {hi}]");
            }
        }
    }

    #[test]
    fn draw_sparkline_card_renders_cleanly_all_cases() {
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

        let full: Vec<f32> = (0..VITALS_HIST_CAP).map(|i| (i as f32 * 3.1).sin().abs() * 80.0).collect();
        let datasets: [&[f32]; 4] = [&[], &[12.0], &[8.0, 24.0], &full];

        for colors in [&dc, &lc] {
            for data in datasets {
                for val_text in ["12%", "12.4 MB/s"] {
                    for scrub in [None, if data.is_empty() { None } else { Some(0) }] {
                        let mut pm = Pixmap::new(160, 96).expect("pixmap");
                        draw_sparkline_card(
                            &mut pm,
                            SparklineSpec {
                                x: 4.0,
                                y: 4.0,
                                w: 124.0,
                                h: 76.0,
                                title: "CPU",
                                val_text,
                                sub_text: "Up 1h 24m",
                                scale_label: "25%",
                                samples: data,
                                y_max: adaptive_pct_ceiling(data),
                                line_color: colors.accent,
                                hovered: scrub.is_some(),
                                scrub_idx: scrub,
                                colors,
                                alpha: 1.0,
                                scale: 1.0,
                            },
                        );
                        assert!(pm.data().iter().any(|&b| b > 0));
                    }
                }
            }
        }
    }
}
