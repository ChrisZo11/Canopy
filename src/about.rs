use crate::activate;
use crate::config::Config;
use crate::gfx::layered::{dip, primary_monitor_info, LayeredWindow};
use crate::gfx::shapes::{fill_path, rounded_rect, stroke_path, stroke_path_round};
use crate::gfx::text::{draw_text, fit_ellipsis, measure, FontKind};
use crate::theme::{self, Palette};
use std::cell::RefCell;
use tiny_skia::{BlendMode, Color, PathBuilder, Pixmap, PixmapPaint, Transform};
use windows::core::{w, PCWSTR, PWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ, REG_SZ,
    REG_VALUE_TYPE,
};
use windows::Win32::System::SystemInformation::{
    ComputerNameDnsHostname, GetComputerNameExW, GlobalMemoryStatusEx, MEMORYSTATUSEX,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, LoadCursorW, SetCursor, ShowWindow, HTCLIENT, IDC_ARROW, IDC_HAND, SW_HIDE,
    WA_INACTIVE, WM_ACTIVATE, WM_KEYDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_SETCURSOR,
};

const WM_MOUSELEAVE: u32 = 0x02A3;

struct SystemSpecs {
    computer_name: String,
    model: String,
    os_line: String,
    cpu: String,
    gpus: String,
    ram: String,
}

struct AboutState {
    win: LayeredWindow,
    palette: Palette,
    scale: f32,
    win_x: i32,
    win_y: i32,
    win_w: i32,
    win_h: i32,
    specs: SystemSpecs,
}

struct AboutCanopyState {
    win: LayeredWindow,
    palette: Palette,
    scale: f32,
    win_x: i32,
    win_y: i32,
    win_w: i32,
    win_h: i32,
    close_hovered: bool,
    tracking_leave: bool,
    logo_cache: Option<(u32, Pixmap)>,
}

thread_local! {
    static ABOUT: RefCell<Option<AboutState>> = const { RefCell::new(None) };
    static ABOUT_CANOPY: RefCell<Option<AboutCanopyState>> = const { RefCell::new(None) };
}

pub fn show(cfg: &Config, do_activate: bool) {
    ABOUT.with(|a| {
        if a.borrow().is_none() {
            if let Ok(win) = LayeredWindow::create(
                w!("CanopyAbout"),
                w!("About This PC"),
                true,
                Some(about_wndproc),
            ) {
                let (_, _, _, _, scale) = primary_monitor_info();
                let state = AboutState {
                    win,
                    palette: theme::current_palette(&cfg.theme),
                    scale,
                    win_x: 0,
                    win_y: 0,
                    win_w: 1,
                    win_h: 1,
                    specs: gather_specs(),
                };
                *a.borrow_mut() = Some(state);
            }
        }
    });

    let hwnd = ABOUT.with(|a| {
        let mut guard = a.borrow_mut();
        let Some(s) = guard.as_mut() else {
            return None;
        };
        let (ml, mt, mw, mh, scale) = primary_monitor_info();
        s.scale = scale;
        s.palette = theme::current_palette(&cfg.theme);
        s.win_w = dip(320.0, scale);
        s.win_h = dip(400.0, scale);
        s.win_x = ml + (mw - s.win_w) / 2;
        s.win_y = mt + (mh - s.win_h) / 2;
        s.render();
        Some(s.win.hwnd)
    });

    if let Some(h) = hwnd {
        activate::show(h, do_activate);
    }
}

pub fn show_canopy(cfg: &Config, do_activate: bool) {
    ABOUT_CANOPY.with(|a| {
        if a.borrow().is_none() {
            if let Ok(win) = LayeredWindow::create(
                w!("CanopyAboutApp"),
                w!("About Canopy"),
                true,
                Some(about_canopy_wndproc),
            ) {
                let (_, _, _, _, scale) = primary_monitor_info();
                *a.borrow_mut() = Some(AboutCanopyState {
                    win,
                    palette: theme::current_palette(&cfg.theme),
                    scale,
                    win_x: 0,
                    win_y: 0,
                    win_w: 1,
                    win_h: 1,
                    close_hovered: false,
                    tracking_leave: false,
                    logo_cache: None,
                });
            }
        }
    });

    let hwnd = ABOUT_CANOPY.with(|a| {
        let mut guard = a.borrow_mut();
        let Some(s) = guard.as_mut() else {
            return None;
        };
        let (ml, mt, mw, mh, scale) = primary_monitor_info();
        s.scale = scale;
        s.palette = theme::current_palette(&cfg.theme);
        s.win_w = dip(310.0, scale);
        s.win_h = dip(350.0, scale);
        s.win_x = ml + (mw - s.win_w) / 2;
        s.win_y = mt + (mh - s.win_h) / 2;
        s.close_hovered = false;
        s.render();
        Some(s.win.hwnd)
    });

    if let Some(h) = hwnd {
        activate::show(h, do_activate);
    }
}

pub fn on_theme_changed(cfg: &Config) {
    ABOUT.with(|a| {
        if let Ok(mut guard) = a.try_borrow_mut() {
            if let Some(s) = guard.as_mut() {
                s.palette = theme::current_palette(&cfg.theme);
                s.render();
            }
        }
    });
    ABOUT_CANOPY.with(|a| {
        if let Ok(mut guard) = a.try_borrow_mut() {
            if let Some(s) = guard.as_mut() {
                s.palette = theme::current_palette(&cfg.theme);
                s.render();
            }
        }
    });
}

pub fn destroy() {
    ABOUT.with(|a| {
        *a.borrow_mut() = None;
    });
    ABOUT_CANOPY.with(|a| {
        *a.borrow_mut() = None;
    });
}

impl AboutCanopyState {
    fn close_rect(&self) -> (f32, f32, f32, f32) {
        let s = self.scale;
        let wf = self.win_w.max(1) as f32;
        (wf - 36.0 * s, 12.0 * s, 24.0 * s, 24.0 * s)
    }

    fn hit_close(&self, mx: f32, my: f32) -> bool {
        let (x, y, w, h) = self.close_rect();
        mx >= x && mx <= x + w && my >= y && my <= y + h
    }

    fn render(&mut self) {
        let w = self.win_w.max(1) as u32;
        let h = self.win_h.max(1) as u32;
        let Some(mut pm) = Pixmap::new(w, h) else {
            return;
        };

        let s = self.scale;
        let wf = w as f32;
        let hf = h as f32;
        let r = 12.0 * s;

        let bg_col = if self.palette.is_dark {
            Color::from_rgba8(22, 23, 27, 255)
        } else {
            self.palette.surface_solid
        };
        if let Some(bg) = rounded_rect(1.0, 1.0, wf - 2.0, hf - 2.0, r) {
            fill_path(&mut pm, &bg, bg_col);
            stroke_path(&mut pm, &bg, self.palette.border, 1.0 * s);
        }

        // Top-right close button
        let (cx0, cy0, cw, ch) = self.close_rect();
        if self.close_hovered {
            let hover_col = if self.palette.is_dark {
                Color::from_rgba8(255, 255, 255, 24)
            } else {
                Color::from_rgba8(0, 0, 0, 16)
            };
            if let Some(pill) = rounded_rect(cx0, cy0, cw, ch, 6.0 * s) {
                fill_path(&mut pm, &pill, hover_col);
            }
        }
        let ccx = cx0 + cw * 0.5;
        let ccy = cy0 + ch * 0.5;
        let span = 4.5 * s;
        let mut pb = PathBuilder::new();
        pb.move_to(ccx - span, ccy - span);
        pb.line_to(ccx + span, ccy + span);
        pb.move_to(ccx + span, ccy - span);
        pb.line_to(ccx - span, ccy + span);
        if let Some(x_path) = pb.finish() {
            let x_col = if self.close_hovered {
                self.palette.text
            } else {
                self.palette.text_dim
            };
            stroke_path_round(&mut pm, &x_path, x_col, 1.4 * s);
        }

        // Centered Canopy logo
        let icon_sz = 76.0 * s;
        let icon_px = icon_sz.round().max(32.0) as u32;
        if self.logo_cache.as_ref().map(|(p, _)| *p) != Some(icon_px) {
            self.logo_cache =
                crate::launcher_ui::render_canopy_logo(icon_px, s).map(|p| (icon_px, p));
        }
        if let Some((_, ref logo_pm)) = self.logo_cache {
            pm.draw_pixmap(
                ((wf - icon_sz) * 0.5).round() as i32,
                (92.0 * s).round() as i32,
                logo_pm.as_ref(),
                &PixmapPaint {
                    blend_mode: BlendMode::SourceOver,
                    ..PixmapPaint::default()
                },
                Transform::identity(),
                None,
            );
        }

        let name = "Canopy";
        let (nw, _) = measure(name, 19.0 * s, FontKind::Bold);
        draw_text(
            &mut pm,
            name,
            (wf - nw) * 0.5,
            186.0 * s,
            19.0 * s,
            FontKind::Bold,
            self.palette.text,
        );

        let ver = concat!("Version ", env!("CARGO_PKG_VERSION"));
        let (vw, _) = measure(ver, 13.5 * s, FontKind::Regular);
        draw_text(
            &mut pm,
            ver,
            (wf - vw) * 0.5,
            218.0 * s,
            13.5 * s,
            FontKind::Regular,
            self.palette.text_dim,
        );

        let copy = "Copyright © 2026 ChrisZo11";
        let (cw_txt, _) = measure(copy, 12.5 * s, FontKind::Regular);
        draw_text(
            &mut pm,
            copy,
            (wf - cw_txt) * 0.5,
            252.0 * s,
            12.5 * s,
            FontKind::Regular,
            self.palette.text_dim,
        );

        self.win.present(self.win_x, self.win_y, &pm);
    }
}

unsafe extern "system" fn about_canopy_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_MOUSEMOVE => {
            let mx = (lparam.0 & 0xFFFF) as i16 as f32;
            let my = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            ABOUT_CANOPY.with(|a| {
                if let Ok(mut guard) = a.try_borrow_mut() {
                    if let Some(s) = guard.as_mut() {
                        if !s.tracking_leave {
                            let mut tme = TRACKMOUSEEVENT {
                                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                                dwFlags: TME_LEAVE,
                                hwndTrack: hwnd,
                                dwHoverTime: 0,
                            };
                            let _ = TrackMouseEvent(&mut tme);
                            s.tracking_leave = true;
                        }
                        let hovered = s.hit_close(mx, my);
                        if hovered != s.close_hovered {
                            s.close_hovered = hovered;
                            s.render();
                        }
                    }
                }
            });
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            ABOUT_CANOPY.with(|a| {
                if let Ok(mut guard) = a.try_borrow_mut() {
                    if let Some(s) = guard.as_mut() {
                        s.tracking_leave = false;
                        if s.close_hovered {
                            s.close_hovered = false;
                            s.render();
                        }
                    }
                }
            });
            LRESULT(0)
        }
        WM_SETCURSOR => {
            if (lparam.0 & 0xFFFF) as u32 == HTCLIENT {
                let hovered = ABOUT_CANOPY.with(|a| {
                    a.try_borrow()
                        .ok()
                        .and_then(|g| g.as_ref().map(|s| s.close_hovered))
                        .unwrap_or(false)
                });
                let cursor_id = if hovered { IDC_HAND } else { IDC_ARROW };
                if let Ok(hcur) = LoadCursorW(None, cursor_id) {
                    SetCursor(hcur);
                }
                return LRESULT(1);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_LBUTTONUP => {
            let mx = (lparam.0 & 0xFFFF) as i16 as f32;
            let my = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            let close = ABOUT_CANOPY.with(|a| {
                a.try_borrow()
                    .ok()
                    .and_then(|g| g.as_ref().map(|s| s.hit_close(mx, my)))
                    .unwrap_or(false)
            });
            if close {
                let _ = ShowWindow(hwnd, SW_HIDE);
                ABOUT_CANOPY.with(|a| {
                    if let Ok(mut g) = a.try_borrow_mut() {
                        if let Some(s) = g.as_mut() {
                            s.win.release_surface();
                        }
                    }
                });
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if wparam.0 as u16 == VK_ESCAPE.0 {
                let _ = ShowWindow(hwnd, SW_HIDE);
                ABOUT_CANOPY.with(|a| {
                    if let Ok(mut g) = a.try_borrow_mut() {
                        if let Some(s) = g.as_mut() {
                            s.win.release_surface();
                        }
                    }
                });
            }
            LRESULT(0)
        }
        WM_ACTIVATE => {
            if (wparam.0 & 0xFFFF) as u32 == WA_INACTIVE {
                let _ = ShowWindow(hwnd, SW_HIDE);
                ABOUT_CANOPY.with(|a| {
                    if let Ok(mut g) = a.try_borrow_mut() {
                        if let Some(s) = g.as_mut() {
                            s.win.release_surface();
                        }
                    }
                });
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

impl AboutState {
    fn render(&mut self) {
        let w = self.win_w.max(1) as u32;
        let h = self.win_h.max(1) as u32;
        let Some(mut pm) = Pixmap::new(w, h) else {
            return;
        };

        let s = self.scale;
        let wf = w as f32;
        let hf = h as f32;
        let r = 16.0 * s;

        if let Some(bg) = rounded_rect(1.0, 1.0, wf - 2.0, hf - 2.0, r) {
            fill_path(&mut pm, &bg, self.palette.surface_solid);
            stroke_path(&mut pm, &bg, self.palette.border, 1.0 * s);
        }

        // Top stylized emblem (2x2 rounded squares inside a subtle circle)
        let cx = wf * 0.5;
        let cy = 62.0 * s;
        let sq = 16.0 * s;
        let gap = 4.0 * s;
        let total = sq * 2.0 + gap;
        let x0 = cx - total * 0.5;
        let y0 = cy - total * 0.5;
        let colors = [
            self.palette.accent,
            Color::from_rgba8(100, 210, 255, 255),
            Color::from_rgba8(94, 92, 230, 255),
            self.palette.accent,
        ];
        for idx in 0..4 {
            let col = (idx % 2) as f32;
            let row = (idx / 2) as f32;
            if let Some(p) = rounded_rect(
                x0 + col * (sq + gap),
                y0 + row * (sq + gap),
                sq,
                sq,
                4.0 * s,
            ) {
                fill_path(&mut pm, &p, colors[idx]);
            }
        }

        // Title & OS subtitle
        let title = fit_ellipsis(&self.specs.computer_name, 20.0 * s, FontKind::Bold, wf - 40.0 * s);
        let (tw, _) = measure(&title, 20.0 * s, FontKind::Bold);
        draw_text(
            &mut pm,
            &title,
            (wf - tw) * 0.5,
            100.0 * s,
            20.0 * s,
            FontKind::Bold,
            self.palette.text,
        );

        let sub = fit_ellipsis(&self.specs.model, 12.0 * s, FontKind::Regular, wf - 40.0 * s);
        let (sw, _) = measure(&sub, 12.0 * s, FontKind::Regular);
        draw_text(
            &mut pm,
            &sub,
            (wf - sw) * 0.5,
            128.0 * s,
            12.0 * s,
            FontKind::Regular,
            self.palette.text_dim,
        );

        // Divider
        if let Some(div) = rounded_rect(24.0 * s, 160.0 * s, wf - 48.0 * s, 1.0 * s, 0.5) {
            fill_path(&mut pm, &div, self.palette.border);
        }

        let rows = [
            ("Chip", self.specs.cpu.as_str()),
            ("Graphics", self.specs.gpus.as_str()),
            ("Memory", self.specs.ram.as_str()),
            ("Windows", self.specs.os_line.as_str()),
        ];

        let label_x = 28.0 * s;
        let val_x = 104.0 * s;
        let val_max_w = wf - val_x - 24.0 * s;
        let mut y = 182.0 * s;
        let row_h = 38.0 * s;

        for (label, value) in rows {
            draw_text(
                &mut pm,
                label,
                label_x,
                y,
                12.5 * s,
                FontKind::Bold,
                self.palette.text_dim,
            );
            let fitted = fit_ellipsis(value, 12.5 * s, FontKind::Regular, val_max_w);
            draw_text(
                &mut pm,
                &fitted,
                val_x,
                y,
                12.5 * s,
                FontKind::Regular,
                self.palette.text,
            );
            y += row_h;
        }

        let hint = "Press Esc or click outside to close";
        let (hw, _) = measure(hint, 11.0 * s, FontKind::Regular);
        draw_text(
            &mut pm,
            hint,
            (wf - hw) * 0.5,
            hf - 32.0 * s,
            11.0 * s,
            FontKind::Regular,
            self.palette.text_dim,
        );

        self.win.present(self.win_x, self.win_y, &pm);
    }
}

unsafe extern "system" fn about_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_KEYDOWN => {
            if wparam.0 as u16 == VK_ESCAPE.0 {
                let _ = ShowWindow(hwnd, SW_HIDE);
                ABOUT.with(|a| {
                    if let Ok(mut g) = a.try_borrow_mut() {
                        if let Some(s) = g.as_mut() {
                            s.win.release_surface();
                        }
                    }
                });
            }
            LRESULT(0)
        }
        WM_ACTIVATE => {
            if (wparam.0 & 0xFFFF) as u32 == WA_INACTIVE {
                let _ = ShowWindow(hwnd, SW_HIDE);
                ABOUT.with(|a| {
                    if let Ok(mut g) = a.try_borrow_mut() {
                        if let Some(s) = g.as_mut() {
                            s.win.release_surface();
                        }
                    }
                });
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn read_hklm_string(subkey: PCWSTR, value_name: PCWSTR) -> Option<String> {
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(HKEY_LOCAL_MACHINE, subkey, 0, KEY_READ, &mut hkey).is_err() {
            return None;
        }
        let mut typ = REG_VALUE_TYPE::default();
        let mut bytes: u32 = 0;
        let q1 = RegQueryValueExW(hkey, value_name, None, Some(&mut typ), None, Some(&mut bytes));
        if q1.is_err() || bytes < 2 || typ != REG_SZ {
            let _ = RegCloseKey(hkey);
            return None;
        }
        let mut buf = vec![0u16; (bytes as usize / 2) + 1];
        let q2 = RegQueryValueExW(
            hkey,
            value_name,
            None,
            Some(&mut typ),
            Some(buf.as_mut_ptr() as *mut u8),
            Some(&mut bytes),
        );
        let _ = RegCloseKey(hkey);
        if q2.is_err() {
            return None;
        }
        let nul = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let s = String::from_utf16_lossy(&buf[..nul]).trim().to_string();
        if s.is_empty() {
            None
        } else {
            Some(s)
        }
    }
}

fn gather_specs() -> SystemSpecs {
    let computer_name = unsafe {
        let mut buf = [0u16; 256];
        let mut len = buf.len() as u32;
        if GetComputerNameExW(ComputerNameDnsHostname, PWSTR(buf.as_mut_ptr()), &mut len).is_ok()
            && len > 0
        {
            String::from_utf16_lossy(&buf[..len as usize])
        } else {
            "This PC".to_string()
        }
    };

    let nt_key = w!(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion");
    let mut prod = read_hklm_string(nt_key, w!("ProductName")).unwrap_or_else(|| "Windows".into());
    let ver = read_hklm_string(nt_key, w!("DisplayVersion")).unwrap_or_default();
    let build = read_hklm_string(nt_key, w!("CurrentBuild")).unwrap_or_default();
    if build.parse::<u32>().unwrap_or(0) >= 22000 && prod.starts_with("Windows 10") {
        prod = prod.replacen("Windows 10", "Windows 11", 1);
    }
    let os_line = match (ver.is_empty(), build.is_empty()) {
        (false, false) => format!("{prod} {ver} (Build {build})"),
        (true, false) => format!("{prod} (Build {build})"),
        _ => prod,
    };

    let cpu = read_hklm_string(
        w!(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0"),
        w!("ProcessorNameString"),
    )
    .unwrap_or_else(|| "Unknown CPU".into());

    let bios_key = w!(r"HARDWARE\DESCRIPTION\System\BIOS");
    let mfg = read_hklm_string(bios_key, w!("SystemManufacturer")).unwrap_or_default();
    let prod_name = read_hklm_string(bios_key, w!("SystemProductName")).unwrap_or_default();
    let model = format!("{mfg} {prod_name}").trim().to_string();
    let model = if model.is_empty() {
        "Windows PC".to_string()
    } else {
        model
    };

    let gpus = unsafe {
        let mut names = Vec::new();
        if let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() {
            let mut idx = 0;
            while let Ok(adapter) = factory.EnumAdapters1(idx) {
                idx += 1;
                if let Ok(desc) = adapter.GetDesc1() {
                    let nul = desc
                        .Description
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(desc.Description.len());
                    let name = String::from_utf16_lossy(&desc.Description[..nul]);
                    if !name.contains("Microsoft Basic Render Driver") && !name.is_empty() {
                        names.push(name);
                    }
                }
            }
        }
        if names.is_empty() {
            "Standard GPU".to_string()
        } else {
            names.join(", ")
        }
    };

    let ram = unsafe {
        let mut ms = MEMORYSTATUSEX {
            dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        if GlobalMemoryStatusEx(&mut ms).is_ok() {
            let gb = ms.ullTotalPhys as f64 / (1024.0 * 1024.0 * 1024.0);
            format!("{gb:.1} GB")
        } else {
            "Unknown".to_string()
        }
    };

    SystemSpecs {
        computer_name,
        model,
        os_line,
        cpu,
        gpus,
        ram,
    }
}
