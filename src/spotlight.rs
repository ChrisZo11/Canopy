use crate::activate;
use crate::appindex::{self, SETTINGS_PAGES};
use crate::config::Config;
use crate::gfx::icons;
use crate::gfx::layered::{dip, primary_monitor_info, LayeredWindow};
use crate::gfx::shapes::{circle, fill_path, rounded_rect, stroke_path};
use crate::gfx::text::{draw_text, fit_ellipsis, has_icons_font, measure, FontKind};
use crate::theme::{self, Palette};
use fuzzy_matcher::skim::SkimMatcherV2;
use fuzzy_matcher::FuzzyMatcher;
use std::cell::RefCell;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use tiny_skia::{Color, FilterQuality, PathBuilder, Pixmap, PixmapPaint, Transform};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HANDLE, HGLOBAL, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, VK_CONTROL, VK_DOWN, VK_ESCAPE, VK_RETURN, VK_UP,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, IsWindowVisible, KillTimer, SetTimer, ShowWindow, SW_HIDE, SW_SHOW, SW_SHOWNA,
    SW_SHOWNORMAL, WA_INACTIVE, WM_ACTIVATE, WM_CHAR, WM_KEYDOWN, WM_LBUTTONUP, WM_TIMER,
};

const TIMER_CARET: usize = 30;
const CF_UNICODETEXT: u32 = 13;

#[derive(Clone)]
enum ResultKind {
    Application { parsing: String },
    Settings { uri: String },
    Calculator { value: String },
    Web { url: String },
}

#[derive(Clone)]
struct SearchResult {
    title: String,
    kind_label: &'static str,
    kind: ResultKind,
    score: i64,
}

struct SpotlightState {
    win: LayeredWindow,
    core_hwnd: HWND,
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
    query: String,
    results: Vec<SearchResult>,
    selected: usize,
    caret_on: bool,
    matcher: SkimMatcherV2,
}

thread_local! {
    static SPOTLIGHT: RefCell<Option<SpotlightState>> = const { RefCell::new(None) };
}

pub fn init(cfg: &Config, core_hwnd: HWND) -> Result<(), String> {
    let win = LayeredWindow::create(
        w!("MacShellSpotlight"),
        w!("MacShell Spotlight"),
        true,
        Some(spotlight_wndproc),
    )?;
    let (mon_left, mon_top, mon_w, mon_h, scale) = primary_monitor_info();
    SPOTLIGHT.with(|sp| {
        *sp.borrow_mut() = Some(SpotlightState {
            win,
            core_hwnd,
            cfg: cfg.clone(),
            palette: theme::light_popup_palette(),
            scale,
            mon_left,
            mon_top,
            mon_w,
            mon_h,
            win_x: 0,
            win_y: 0,
            win_w: 1,
            win_h: 1,
            query: String::new(),
            results: Vec::new(),
            selected: 0,
            caret_on: true,
            matcher: SkimMatcherV2::default(),
        });
    });
    Ok(())
}

pub fn destroy() {
    SPOTLIGHT.with(|sp| {
        if let Some(st) = sp.borrow_mut().take() {
            unsafe {
                let _ = KillTimer(st.win.hwnd, TIMER_CARET);
            }
        }
    });
}

pub fn toggle() {
    let info = SPOTLIGHT.with(|sp| {
        let guard = sp.borrow();
        guard
            .as_ref()
            .map(|s| (s.win.hwnd, s.core_hwnd, unsafe { IsWindowVisible(s.win.hwnd).as_bool() }))
    });
    let Some((hwnd, core_hwnd, visible)) = info else {
        return;
    };
    if visible {
        hide();
    } else {
        crate::flyout::hide();
        appindex::refresh_if_stale(core_hwnd);
        SPOTLIGHT.with(|sp| {
            if let Ok(mut guard) = sp.try_borrow_mut() {
                if let Some(s) = guard.as_mut() {
                    s.palette = theme::light_popup_palette();
                    s.query.clear();
                    s.selected = 0;
                    s.caret_on = true;
                    s.recompute_results();
                    s.render();
                }
            }
        });
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetTimer(hwnd, TIMER_CARET, 530, None);
        }
        activate::activate(hwnd);
    }
}

pub fn show_demo() {
    let hwnd = SPOTLIGHT.with(|sp| {
        let Ok(mut guard) = sp.try_borrow_mut() else {
            return None;
        };
        let s = guard.as_mut()?;
        s.palette = theme::light_popup_palette();
        s.query = "term".to_string();
        s.selected = 0;
        s.caret_on = true;
        s.recompute_results();
        s.render();
        Some(s.win.hwnd)
    });
    if let Some(h) = hwnd {
        unsafe {
            let _ = ShowWindow(h, SW_SHOWNA);
        }
    }
}

pub fn hide() {
    let hwnd = SPOTLIGHT.with(|sp| sp.borrow().as_ref().map(|s| s.win.hwnd));
    if let Some(h) = hwnd {
        unsafe {
            let _ = KillTimer(h, TIMER_CARET);
            let _ = ShowWindow(h, SW_HIDE);
        }
    }
}

pub fn on_index_ready() {
    SPOTLIGHT.with(|sp| {
        if let Ok(mut guard) = sp.try_borrow_mut() {
            if let Some(s) = guard.as_mut() {
                let vis = unsafe { IsWindowVisible(s.win.hwnd).as_bool() };
                if vis {
                    s.recompute_results();
                    s.render();
                }
            }
        }
    });
}

pub fn on_theme_changed(cfg: &Config) {
    SPOTLIGHT.with(|sp| {
        if let Ok(mut guard) = sp.try_borrow_mut() {
            if let Some(s) = guard.as_mut() {
                s.cfg = cfg.clone();
                s.palette = theme::light_popup_palette();
                if unsafe { IsWindowVisible(s.win.hwnd).as_bool() } {
                    s.render();
                }
            }
        }
    });
}

impl SpotlightState {
    fn recompute_results(&mut self) {
        self.results.clear();
        let q = self.query.trim();
        if q.is_empty() {
            self.selected = 0;
            return;
        }

        // Calculator check: query must have a digit and an operator, and evaluate via meval.
        let has_digit = q.chars().any(|c| c.is_ascii_digit());
        let has_op = q.chars().any(|c| matches!(c, '+' | '-' | '*' | '/' | '^' | '%'));
        if has_digit && has_op {
            if let Ok(val) = meval::eval_str(q) {
                if val.is_finite() {
                    let formatted = if (val - val.round()).abs() < 1e-10 {
                        format!("{}", val.round() as i64)
                    } else {
                        format!("{:.6}", val)
                            .trim_end_matches('0')
                            .trim_end_matches('.')
                            .to_string()
                    };
                    self.results.push(SearchResult {
                        title: format!("= {formatted}"),
                        kind_label: "Calculator",
                        kind: ResultKind::Calculator { value: formatted },
                        score: i64::MAX,
                    });
                }
            }
        }

        // Fuzzy match apps + settings, boosted by launch history
        let mut matches: Vec<SearchResult> = Vec::new();
        for app in appindex::apps_snapshot() {
            if let Some(sc) = self.matcher.fuzzy_match(&app.name, q) {
                let hist = appindex::launch_count(&app.name) as i64;
                matches.push(SearchResult {
                    title: app.name,
                    kind_label: "Application",
                    kind: ResultKind::Application {
                        parsing: app.parsing,
                    },
                    score: sc + hist * 10,
                });
            }
        }
        for page in SETTINGS_PAGES {
            if let Some(sc) = self.matcher.fuzzy_match(page.name, q) {
                let hist = appindex::launch_count(page.name) as i64;
                matches.push(SearchResult {
                    title: page.name.to_string(),
                    kind_label: "Settings",
                    kind: ResultKind::Settings {
                        uri: page.uri.to_string(),
                    },
                    score: sc + hist * 10,
                });
            }
        }
        matches.sort_by(|a, b| b.score.cmp(&a.score));
        matches.truncate(6);
        self.results.extend(matches);

        // Web search last
        let url = format!("https://www.google.com/search?q={}", urlencoding::encode(q));
        self.results.push(SearchResult {
            title: format!("Search the web for “{q}”"),
            kind_label: "Web",
            kind: ResultKind::Web { url },
            score: i64::MIN,
        });

        self.results.truncate(8);
        if self.selected >= self.results.len() {
            self.selected = 0;
        }
    }

    fn render(&mut self) {
        let (ml, mt, mw, mh, scale) = primary_monitor_info();
        self.mon_left = ml;
        self.mon_top = mt;
        self.mon_w = mw;
        self.mon_h = mh;
        self.scale = scale;

        let cap_h = 56.0 * scale;
        let row_h = 44.0 * scale;
        let pad_bottom = if self.results.is_empty() {
            0.0
        } else {
            8.0 * scale
        };

        self.win_w = dip(680.0, scale).min(mw - dip(40.0, scale));
        self.win_h = (cap_h + self.results.len() as f32 * row_h + pad_bottom).ceil() as i32;
        self.win_x = ml + (mw - self.win_w) / 2;
        self.win_y = mt + (mh as f32 * 0.22).round() as i32;

        let Some(mut pm) = Pixmap::new(self.win_w.max(1) as u32, self.win_h.max(1) as u32) else {
            return;
        };
        let wf = self.win_w as f32;
        let hf = self.win_h as f32;
        let radius = 16.0 * scale;

        if let Some(bg) = rounded_rect(1.0, 1.0, wf - 2.0, hf - 2.0, radius) {
            fill_path(&mut pm, &bg, self.palette.surface_solid);
            stroke_path(&mut pm, &bg, Color::from_rgba8(212, 212, 220, 255), 1.0 * scale);
        }

        // Magnifier glyph in search capsule
        draw_magnifier(&mut pm, 20.0 * scale, cap_h * 0.5, scale, self.palette.text_dim);

        let text_x = 52.0 * scale;
        let font_px = 20.0 * scale;
        let max_text_w = wf - text_x - 20.0 * scale;
        if self.query.is_empty() {
            let (_, th) = measure("Spotlight Search", font_px, FontKind::Regular);
            draw_text(
                &mut pm,
                "Spotlight Search",
                text_x,
                (cap_h - th) * 0.5,
                font_px,
                FontKind::Regular,
                self.palette.text_dim,
            );
            if self.caret_on {
                if let Some(cpath) =
                    rounded_rect(text_x, (cap_h - 24.0 * scale) * 0.5, 2.0 * scale, 24.0 * scale, 1.0)
                {
                    fill_path(&mut pm, &cpath, self.palette.accent);
                }
            }
        } else {
            let shown = fit_ellipsis(&self.query, font_px, FontKind::Regular, max_text_w);
            let (tw, th) = measure(&shown, font_px, FontKind::Regular);
            draw_text(
                &mut pm,
                &shown,
                text_x,
                (cap_h - th) * 0.5,
                font_px,
                FontKind::Regular,
                self.palette.text,
            );
            if self.caret_on {
                if let Some(cpath) = rounded_rect(
                    (text_x + tw + 1.0 * scale).min(wf - 18.0 * scale),
                    (cap_h - 24.0 * scale) * 0.5,
                    2.0 * scale,
                    24.0 * scale,
                    1.0,
                ) {
                    fill_path(&mut pm, &cpath, self.palette.accent);
                }
            }
        }

        if !self.results.is_empty() {
            if let Some(div) = rounded_rect(14.0 * scale, cap_h, wf - 28.0 * scale, 1.0, 0.5) {
                fill_path(&mut pm, &div, self.palette.border);
            }
        }

        let icon_sz = 28.0 * scale;
        let row_font = 14.5 * scale;
        let kind_font = 12.0 * scale;

        for (i, item) in self.results.iter().enumerate() {
            let ry = cap_h + i as f32 * row_h;
            let is_sel = i == self.selected;
            if is_sel {
                if let Some(sel_bg) = rounded_rect(
                    8.0 * scale,
                    ry + 3.0 * scale,
                    wf - 16.0 * scale,
                    row_h - 6.0 * scale,
                    9.0 * scale,
                ) {
                    fill_path(&mut pm, &sel_bg, self.palette.accent);
                }
            }

            let ix = 20.0 * scale;
            let iy = ry + (row_h - icon_sz) * 0.5;
            match &item.kind {
                ResultKind::Application { parsing } => {
                    let full_p = if parsing.to_ascii_lowercase().starts_with("shell:")
                        || Path::new(parsing).exists()
                    {
                        parsing.clone()
                    } else {
                        format!(r"shell:AppsFolder\{parsing}")
                    };
                    let ipm = icons::get_icon(&full_p, &item.title);
                    let sx = icon_sz / ipm.width() as f32;
                    let sy = icon_sz / ipm.height() as f32;
                    let paint = PixmapPaint {
                        opacity: 1.0,
                        blend_mode: tiny_skia::BlendMode::SourceOver,
                        quality: FilterQuality::Bicubic,
                    };
                    pm.draw_pixmap(
                        0,
                        0,
                        ipm.as_ref(),
                        &paint,
                        Transform::from_scale(sx, sy).post_translate(ix, iy),
                        None,
                    );
                }
                ResultKind::Settings { .. } => {
                    draw_badge(&mut pm, ix, iy, icon_sz, Color::from_rgba8(120, 124, 134, 255), "⚙");
                }
                ResultKind::Calculator { .. } => {
                    draw_badge(&mut pm, ix, iy, icon_sz, Color::from_rgba8(255, 159, 10, 255), "=");
                }
                ResultKind::Web { .. } => {
                    draw_badge(&mut pm, ix, iy, icon_sz, Color::from_rgba8(10, 132, 255, 255), "W");
                }
            }

            let fg = if is_sel {
                Color::from_rgba8(255, 255, 255, 255)
            } else {
                self.palette.text
            };
            let fg_dim = if is_sel {
                Color::from_rgba8(235, 235, 245, 220)
            } else {
                self.palette.text_dim
            };

            let (kw, kh) = measure(item.kind_label, kind_font, FontKind::Regular);
            let kx = wf - 20.0 * scale - kw;
            draw_text(
                &mut pm,
                item.kind_label,
                kx,
                ry + (row_h - kh) * 0.5,
                kind_font,
                FontKind::Regular,
                fg_dim,
            );

            let tx = ix + icon_sz + 12.0 * scale;
            let max_tw = (kx - tx - 14.0 * scale).max(60.0);
            let title = fit_ellipsis(&item.title, row_font, FontKind::Regular, max_tw);
            let (_, th) = measure(&title, row_font, FontKind::Regular);
            draw_text(
                &mut pm,
                &title,
                tx,
                ry + (row_h - th) * 0.5,
                row_font,
                FontKind::Regular,
                fg,
            );
        }

        self.win.present(self.win_x, self.win_y, &pm);
    }
}

fn draw_magnifier(pm: &mut Pixmap, x: f32, cy: f32, s: f32, color: Color) {
    if has_icons_font() {
        let px = 18.0 * s;
        let (_, th) = measure("\u{E721}", px, FontKind::Icons);
        draw_text(pm, "\u{E721}", x, cy - th * 0.5, px, FontKind::Icons, color);
        return;
    }
    let cx = x + 8.0 * s;
    let cy0 = cy - 1.5 * s;
    if let Some(c) = circle(cx, cy0, 6.5 * s) {
        stroke_path(pm, &c, color, 1.8 * s);
    }
    let mut pb = PathBuilder::new();
    pb.move_to(cx + 4.8 * s, cy0 + 4.8 * s);
    pb.line_to(cx + 10.5 * s, cy0 + 10.5 * s);
    if let Some(line) = pb.finish() {
        stroke_path(pm, &line, color, 2.0 * s);
    }
}

fn draw_badge(pm: &mut Pixmap, x: f32, y: f32, sz: f32, bg: Color, ch: &str) {
    if let Some(p) = rounded_rect(x, y, sz, sz, sz * 0.24) {
        fill_path(pm, &p, bg);
    }
    let px = sz * 0.56;
    let (tw, th) = measure(ch, px, FontKind::Bold);
    draw_text(
        pm,
        ch,
        x + (sz - tw) * 0.5,
        y + (sz - th) * 0.5,
        px,
        FontKind::Bold,
        Color::from_rgba8(255, 255, 255, 255),
    );
}

fn execute_selected(reveal_in_explorer: bool) {
    let item = SPOTLIGHT.with(|sp| {
        let Ok(guard) = sp.try_borrow() else {
            return None;
        };
        let s = guard.as_ref()?;
        s.results.get(s.selected).cloned()
    });
    let Some(res) = item else {
        return;
    };

    hide();

    match res.kind {
        ResultKind::Application { parsing } => {
            appindex::record_launch(&res.title);
            if reveal_in_explorer && Path::new(&parsing).exists() {
                let arg = format!("/select,\"{parsing}\"");
                let wide: Vec<u16> = OsStr::new(&arg).encode_wide().chain(Some(0)).collect();
                unsafe {
                    ShellExecuteW(
                        None,
                        w!("open"),
                        w!("explorer.exe"),
                        PCWSTR(wide.as_ptr()),
                        None,
                        SW_SHOWNORMAL,
                    );
                }
            } else {
                appindex::launch_app(&parsing);
            }
        }
        ResultKind::Settings { uri } => {
            appindex::record_launch(&res.title);
            open_shell(&uri);
        }
        ResultKind::Calculator { value } => {
            copy_to_clipboard(&value);
        }
        ResultKind::Web { url } => {
            open_shell(&url);
        }
    }
}

fn open_shell(target: &str) {
    let wide: Vec<u16> = OsStr::new(target).encode_wide().chain(Some(0)).collect();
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

fn read_clipboard_text() -> Option<String> {
    unsafe {
        if OpenClipboard(None).is_err() {
            return None;
        }
        let res = (|| {
            let h = GetClipboardData(CF_UNICODETEXT).ok()?;
            let hg = HGLOBAL(h.0);
            let ptr = GlobalLock(hg) as *const u16;
            if ptr.is_null() {
                return None;
            }
            let mut len = 0usize;
            while *ptr.add(len) != 0 && len < 4096 {
                len += 1;
            }
            let s = String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len));
            let _ = GlobalUnlock(hg);
            Some(s)
        })();
        let _ = CloseClipboard();
        res
    }
}

fn copy_to_clipboard(text: &str) {
    let wide: Vec<u16> = OsStr::new(text).encode_wide().chain(Some(0)).collect();
    let bytes = wide.len() * std::mem::size_of::<u16>();
    unsafe {
        if OpenClipboard(None).is_err() {
            return;
        }
        let _ = EmptyClipboard();
        if let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, bytes) {
            let ptr = GlobalLock(hmem) as *mut u16;
            if !ptr.is_null() {
                std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
                let _ = GlobalUnlock(hmem);
                let _ = SetClipboardData(CF_UNICODETEXT, HANDLE(hmem.0));
            }
        }
        let _ = CloseClipboard();
    }
}

fn delete_prev_word(s: &mut String) {
    while s.ends_with(char::is_whitespace) {
        s.pop();
    }
    while let Some(c) = s.chars().last() {
        if c.is_whitespace() {
            break;
        }
        s.pop();
    }
}

unsafe extern "system" fn spotlight_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_TIMER => {
            if wparam.0 == TIMER_CARET {
                SPOTLIGHT.with(|sp| {
                    if let Ok(mut guard) = sp.try_borrow_mut() {
                        if let Some(s) = guard.as_mut() {
                            s.caret_on = !s.caret_on;
                            s.render();
                        }
                    }
                });
            }
            LRESULT(0)
        }
        WM_ACTIVATE => {
            if (wparam.0 & 0xFFFF) as u32 == WA_INACTIVE && !crate::is_demo_mode() {
                hide();
            }
            LRESULT(0)
        }
        WM_CHAR => {
            let code = wparam.0 as u32;
            if let Some(ch) = char::from_u32(code) {
                if ch == '\x08' {
                    SPOTLIGHT.with(|sp| {
                        if let Ok(mut guard) = sp.try_borrow_mut() {
                            if let Some(s) = guard.as_mut() {
                                s.query.pop();
                                s.caret_on = true;
                                s.recompute_results();
                                s.render();
                            }
                        }
                    });
                } else if ch == '\x7f' {
                    SPOTLIGHT.with(|sp| {
                        if let Ok(mut guard) = sp.try_borrow_mut() {
                            if let Some(s) = guard.as_mut() {
                                delete_prev_word(&mut s.query);
                                s.caret_on = true;
                                s.recompute_results();
                                s.render();
                            }
                        }
                    });
                } else if !ch.is_control() {
                    SPOTLIGHT.with(|sp| {
                        if let Ok(mut guard) = sp.try_borrow_mut() {
                            if let Some(s) = guard.as_mut() {
                                s.query.push(ch);
                                s.caret_on = true;
                                s.recompute_results();
                                s.render();
                            }
                        }
                    });
                }
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u16;
            let ctrl = (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
            if vk == VK_ESCAPE.0 {
                hide();
            } else if vk == VK_UP.0 {
                SPOTLIGHT.with(|sp| {
                    if let Ok(mut guard) = sp.try_borrow_mut() {
                        if let Some(s) = guard.as_mut() {
                            if !s.results.is_empty() {
                                s.selected = if s.selected == 0 {
                                    s.results.len() - 1
                                } else {
                                    s.selected - 1
                                };
                                s.render();
                            }
                        }
                    }
                });
            } else if vk == VK_DOWN.0 {
                SPOTLIGHT.with(|sp| {
                    if let Ok(mut guard) = sp.try_borrow_mut() {
                        if let Some(s) = guard.as_mut() {
                            if !s.results.is_empty() {
                                s.selected = (s.selected + 1) % s.results.len();
                                s.render();
                            }
                        }
                    }
                });
            } else if vk == VK_RETURN.0 {
                execute_selected(ctrl);
            } else if ctrl && vk == b'V' as u16 {
                if let Some(pasted) = read_clipboard_text() {
                    let clean: String = pasted.chars().filter(|c| !c.is_control()).collect();
                    if !clean.is_empty() {
                        SPOTLIGHT.with(|sp| {
                            if let Ok(mut guard) = sp.try_borrow_mut() {
                                if let Some(s) = guard.as_mut() {
                                    s.query.push_str(&clean);
                                    s.caret_on = true;
                                    s.recompute_results();
                                    s.render();
                                }
                            }
                        });
                    }
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let my = ((lparam.0 >> 16) as i16) as f32;
            let clicked = SPOTLIGHT.with(|sp| {
                let Ok(mut guard) = sp.try_borrow_mut() else {
                    return false;
                };
                let Some(s) = guard.as_mut() else {
                    return false;
                };
                let cap_h = 56.0 * s.scale;
                let row_h = 44.0 * s.scale;
                if my >= cap_h {
                    let idx = ((my - cap_h) / row_h).floor() as usize;
                    if idx < s.results.len() {
                        s.selected = idx;
                        return true;
                    }
                }
                false
            });
            if clicked {
                execute_selected(false);
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
