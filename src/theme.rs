use std::ffi::c_void;
use std::path::Path;
use std::sync::OnceLock;
use tiny_skia::{Color, Pixmap};
use windows::core::{w, PCSTR};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Graphics::Dwm::DwmGetColorizationColor;
use windows::Win32::Graphics::Gdi::{GetSysColor, COLOR_DESKTOP};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, REG_DWORD,
    REG_SZ, REG_VALUE_TYPE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    SystemParametersInfoW, SPI_GETDESKWALLPAPER, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
};

#[allow(dead_code)]
#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub is_dark: bool,
    pub surface: Color,
    pub surface_solid: Color,
    pub text: Color,
    pub text_dim: Color,
    pub border: Color,
    pub accent: Color,
    pub pill_bg: Color,
    pub pill_text: Color,
}

fn read_system_uses_light_theme() -> bool {
    unsafe {
        let mut hkey = HKEY::default();
        let subkey = w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey, 0, KEY_READ, &mut hkey).is_err() {
            return false;
        }
        let mut val: u32 = 0;
        let mut size = std::mem::size_of::<u32>() as u32;
        let mut typ = REG_VALUE_TYPE::default();
        let res = RegQueryValueExW(
            hkey,
            w!("SystemUsesLightTheme"),
            None,
            Some(&mut typ),
            Some(&mut val as *mut u32 as *mut u8),
            Some(&mut size),
        );
        let _ = RegCloseKey(hkey);
        if res.is_ok() && typ == REG_DWORD {
            val != 0
        } else {
            false
        }
    }
}

fn read_accent_color() -> Color {
    unsafe {
        let mut argb: u32 = 0;
        let mut opaque = windows::Win32::Foundation::BOOL(0);
        if DwmGetColorizationColor(&mut argb, &mut opaque).is_ok() {
            let r = ((argb >> 16) & 0xFF) as u8;
            let g = ((argb >> 8) & 0xFF) as u8;
            let b = (argb & 0xFF) as u8;
            Color::from_rgba8(r, g, b, 255)
        } else {
            // macOS-like default blue
            Color::from_rgba8(10, 132, 255, 255)
        }
    }
}

fn resolve_is_dark_with(theme_cfg: &str, system_uses_light: bool) -> bool {
    match theme_cfg.to_ascii_lowercase().as_str() {
        "dark" => true,
        "light" => false,
        _ => !system_uses_light,
    }
}

pub fn resolve_is_dark(theme_cfg: &str) -> bool {
    resolve_is_dark_with(theme_cfg, read_system_uses_light_theme())
}

pub fn current_palette(theme_cfg: &str) -> Palette {
    let is_dark = resolve_is_dark(theme_cfg);
    let accent = read_accent_color();

    if is_dark {
        Palette {
            is_dark: true,
            surface: Color::from_rgba8(24, 24, 28, 224),
            surface_solid: Color::from_rgba8(32, 32, 36, 248),
            text: Color::from_rgba8(255, 255, 255, 255),
            text_dim: Color::from_rgba8(190, 192, 202, 215),
            border: Color::from_rgba8(255, 255, 255, 34),
            accent,
            pill_bg: Color::from_rgba8(32, 32, 36, 240),
            pill_text: Color::from_rgba8(255, 255, 255, 255),
        }
    } else {
        Palette {
            is_dark: false,
            surface: Color::from_rgba8(246, 247, 250, 236),
            surface_solid: Color::from_rgba8(250, 250, 252, 250),
            text: Color::from_rgba8(24, 24, 28, 255),
            text_dim: Color::from_rgba8(92, 94, 104, 235),
            border: Color::from_rgba8(0, 0, 0, 30),
            accent,
            pill_bg: Color::from_rgba8(248, 248, 252, 244),
            pill_text: Color::from_rgba8(24, 24, 28, 255),
        }
    }
}

type SetPreferredAppModeFn = unsafe extern "system" fn(i32) -> i32;
type FlushMenuThemesFn = unsafe extern "system" fn();

struct UxThemeMenuFns {
    set_preferred_app_mode: SetPreferredAppModeFn,
    flush_menu_themes: FlushMenuThemesFn,
}

static UXTHEME_MENU_FNS: OnceLock<Option<UxThemeMenuFns>> = OnceLock::new();

fn uxtheme_menu_fns() -> Option<&'static UxThemeMenuFns> {
    UXTHEME_MENU_FNS
        .get_or_init(|| unsafe {
            let hmod = LoadLibraryExW(
                w!("uxtheme.dll"),
                HANDLE::default(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
            .ok()?;
            let set_mode = GetProcAddress(hmod, PCSTR(135usize as *const u8))?;
            let flush = GetProcAddress(hmod, PCSTR(136usize as *const u8))?;
            Some(UxThemeMenuFns {
                set_preferred_app_mode: std::mem::transmute::<
                    unsafe extern "system" fn() -> isize,
                    SetPreferredAppModeFn,
                >(set_mode),
                flush_menu_themes: std::mem::transmute::<
                    unsafe extern "system" fn() -> isize,
                    FlushMenuThemesFn,
                >(flush),
            })
        })
        .as_ref()
}

/// Applies Dark (ForceDark = 2) or Light (ForceLight = 3) theme to native Win32 popup menus.
pub fn apply_win32_menu_theme(theme_cfg: &str) {
    let Some(fns) = uxtheme_menu_fns() else {
        return;
    };
    let mode = if resolve_is_dark(theme_cfg) { 2 } else { 3 };
    unsafe {
        let _ = (fns.set_preferred_app_mode)(mode);
        (fns.flush_menu_themes)();
    }
}

fn rgb_luminance(r: u8, g: u8, b: u8) -> f32 {
    (0.2126 * r as f32 + 0.7152 * g as f32 + 0.0722 * b as f32) / 255.0
}

fn is_top_strip_dark(pm: &Pixmap, mon_w: i32, mon_h: i32, fill_crop: bool) -> bool {
    let w = pm.width();
    let h = pm.height();
    if w == 0 || h == 0 {
        return true;
    }

    let mut y0: u32 = 0;
    let mut strip_h = ((h as f32) * 0.06).ceil().max(1.0) as u32;
    if fill_crop && mon_w > 0 && mon_h > 0 {
        let img_aspect = w as f32 / h as f32;
        let mon_aspect = mon_w as f32 / mon_h as f32;
        if img_aspect < mon_aspect {
            let vis_h = (w as f32 / mon_aspect).min(h as f32);
            y0 = (((h as f32 - vis_h) * 0.5).round() as u32).min(h.saturating_sub(1));
            strip_h = (vis_h * 0.06).ceil().max(1.0) as u32;
        }
    }

    let y1 = (y0 + strip_h).min(h);
    let data = pm.data();
    let mut lum_sum = 0.0f32;
    let mut count = 0u64;

    for y in y0..y1 {
        let row = (y * w) as usize;
        for x in 0..w as usize {
            let o = (row + x) * 4;
            let a = data[o + 3];
            if a == 0 {
                continue;
            }
            let (r, g, b) = if a < 255 {
                let af = a as f32 / 255.0;
                (
                    (data[o] as f32 / af).round().clamp(0.0, 255.0) as u8,
                    (data[o + 1] as f32 / af).round().clamp(0.0, 255.0) as u8,
                    (data[o + 2] as f32 / af).round().clamp(0.0, 255.0) as u8,
                )
            } else {
                (data[o], data[o + 1], data[o + 2])
            };
            lum_sum += rgb_luminance(r, g, b);
            count += 1;
        }
    }

    if count == 0 {
        true
    } else {
        (lum_sum / count as f32) < 0.54
    }
}

fn read_wallpaper_style_is_fill() -> bool {
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            w!(r"Control Panel\Desktop"),
            0,
            KEY_READ,
            &mut hkey,
        )
        .is_err()
        {
            return true;
        }
        let mut buf = [0u16; 16];
        let mut size = (buf.len() * std::mem::size_of::<u16>()) as u32;
        let mut typ = REG_VALUE_TYPE::default();
        let res = RegQueryValueExW(
            hkey,
            w!("WallpaperStyle"),
            None,
            Some(&mut typ),
            Some(buf.as_mut_ptr() as *mut u8),
            Some(&mut size),
        );
        let _ = RegCloseKey(hkey);
        if res.is_ok() && typ == REG_SZ {
            let u16_len = (size as usize / 2).min(buf.len());
            let end = buf[..u16_len]
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(u16_len);
            let s = String::from_utf16_lossy(&buf[..end]);
            s.trim() == "10"
        } else {
            true
        }
    }
}

fn newest_cached_wallpaper() -> Option<String> {
    let appdata = std::env::var_os("APPDATA")?;
    let dir = Path::new(&appdata)
        .join("Microsoft")
        .join("Windows")
        .join("Themes")
        .join("CachedFiles");
    let entries = std::fs::read_dir(dir).ok()?;
    let mut best: Option<(std::time::SystemTime, String)> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        let ext_ok = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| {
                let low = e.to_ascii_lowercase();
                low == "jpg" || low == "jpeg" || low == "png"
            })
            .unwrap_or(false);
        if !ext_ok {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let Ok(mtime) = meta.modified() else {
            continue;
        };
        if best.as_ref().map(|(t, _)| mtime > *t).unwrap_or(true) {
            best = Some((mtime, path.to_string_lossy().into_owned()));
        }
    }
    best.map(|(_, p)| p)
}

/// Samples the visible top strip of the current desktop wallpaper (or solid desktop color)
/// and returns `Some(true)` if dark, `Some(false)` if bright, or `None` if unavailable.
pub fn wallpaper_top_is_dark(mon_w: i32, mon_h: i32) -> Option<bool> {
    let mut buf = [0u16; 520];
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETDESKWALLPAPER,
            buf.len() as u32,
            Some(buf.as_mut_ptr() as *mut c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_ok()
    };
    if !ok {
        return None;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let path = String::from_utf16_lossy(&buf[..end]);

    if path.trim().is_empty() {
        let col = unsafe { GetSysColor(COLOR_DESKTOP) };
        let r = (col & 0xFF) as u8;
        let g = ((col >> 8) & 0xFF) as u8;
        let b = ((col >> 16) & 0xFF) as u8;
        return Some(rgb_luminance(r, g, b) < 0.54);
    }

    let mut preview = crate::gfx::icons::load_image_preview(&path, 160);
    if preview.is_none() && Path::new(&path).extension().is_none() {
        if let Some(cached) = newest_cached_wallpaper() {
            preview = crate::gfx::icons::load_image_preview(&cached, 160);
        }
    }

    preview.map(|pm| is_top_strip_dark(&pm, mon_w, mon_h, read_wallpaper_style_is_fill()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid_pm(w: u32, h: u32, r: u8, g: u8, b: u8) -> Pixmap {
        let mut pm = Pixmap::new(w, h).unwrap();
        pm.fill(Color::from_rgba8(r, g, b, 255));
        pm
    }

    #[test]
    fn resolve_is_dark_respects_config_and_system() {
        assert!(resolve_is_dark_with("dark", true));
        assert!(resolve_is_dark_with("DARK", false));
        assert!(!resolve_is_dark_with("light", false));
        assert!(!resolve_is_dark_with("LIGHT", true));
        assert!(!resolve_is_dark_with("auto", true));
        assert!(resolve_is_dark_with("auto", false));
        assert!(!resolve_is_dark_with("unknown", true));
        assert!(resolve_is_dark_with("unknown", false));
    }

    #[test]
    fn palettes_have_matching_flags_and_contrast() {
        let dark = current_palette("dark");
        let light = current_palette("light");
        assert!(dark.is_dark);
        assert!(!light.is_dark);
        assert!(dark.text.red() > 0.9 && dark.surface.red() < 0.2);
        assert!(light.text.red() < 0.2 && light.surface.red() > 0.9);
    }

    #[test]
    fn top_strip_luminance_detects_dark_bright_and_fill_crop() {
        let dark = solid_pm(100, 100, 12, 14, 18);
        assert!(is_top_strip_dark(&dark, 1920, 1080, true));

        let bright_sky = solid_pm(100, 100, 150, 200, 250);
        assert!(!is_top_strip_dark(&bright_sky, 1920, 1080, true));

        // Tall 100x200 image in 16:9 Fill mode: visible band is y in [72, 128).
        // Paint edges white and the visible middle band dark.
        let mut tall = solid_pm(100, 200, 255, 255, 255);
        for y in 70..130 {
            for x in 0..100 {
                let o = ((y * 100 + x) * 4) as usize;
                tall.data_mut()[o] = 10;
                tall.data_mut()[o + 1] = 10;
                tall.data_mut()[o + 2] = 12;
                tall.data_mut()[o + 3] = 255;
            }
        }
        assert!(is_top_strip_dark(&tall, 1920, 1080, true));
        assert!(!is_top_strip_dark(&tall, 1920, 1080, false));
    }
}
