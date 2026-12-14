use crate::activate;
use crate::config::Config;
use crate::gfx::layered::{dip, primary_monitor_info, LayeredWindow};
use crate::gfx::shapes::{fill_path, rounded_rect, stroke_path};
use crate::gfx::text::{draw_text, fit_ellipsis, measure, FontKind};
use crate::theme::{self, Palette};
use std::cell::RefCell;
use tiny_skia::{Color, Pixmap};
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
use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
use windows::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, ShowWindow, SW_HIDE, SW_SHOW, SW_SHOWNA, WA_INACTIVE, WM_ACTIVATE, WM_KEYDOWN,
};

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

thread_local! {
    static ABOUT: RefCell<Option<AboutState>> = const { RefCell::new(None) };
}

pub fn show(cfg: &Config, do_activate: bool) {
    ABOUT.with(|a| {
        if a.borrow().is_none() {
            if let Ok(win) = LayeredWindow::create(
                w!("MacShellAbout"),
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
        unsafe {
            let _ = ShowWindow(h, if do_activate { SW_SHOW } else { SW_SHOWNA });
        }
        if do_activate {
            activate::activate(h);
        }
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
}

pub fn destroy() {
    ABOUT.with(|a| {
        *a.borrow_mut() = None;
    });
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
            }
            LRESULT(0)
        }
        WM_ACTIVATE => {
            if (wparam.0 & 0xFFFF) as u32 == WA_INACTIVE {
                let _ = ShowWindow(hwnd, SW_HIDE);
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
