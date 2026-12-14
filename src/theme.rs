use tiny_skia::Color;
use windows::core::w;
use windows::Win32::Graphics::Dwm::DwmGetColorizationColor;
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, REG_DWORD,
    REG_VALUE_TYPE,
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

pub fn current_palette(theme_cfg: &str) -> Palette {
    let is_dark = match theme_cfg.to_ascii_lowercase().as_str() {
        "dark" => true,
        "light" => false,
        _ => !read_system_uses_light_theme(),
    };
    let accent = read_accent_color();

    if is_dark {
        Palette {
            is_dark: true,
            surface: Color::from_rgba8(28, 28, 30, 184), // 0.72 * 255 ≈ 184
            surface_solid: Color::from_rgba8(36, 36, 38, 240),
            text: Color::from_rgba8(255, 255, 255, 255),
            text_dim: Color::from_rgba8(200, 200, 208, 190),
            border: Color::from_rgba8(255, 255, 255, 31), // 0.12 * 255 ≈ 31
            accent,
            pill_bg: Color::from_rgba8(32, 32, 34, 232),
            pill_text: Color::from_rgba8(255, 255, 255, 255),
        }
    } else {
        Palette {
            is_dark: false,
            surface: Color::from_rgba8(246, 246, 246, 191), // 0.75 * 255 ≈ 191
            surface_solid: Color::from_rgba8(246, 246, 246, 242),
            text: Color::from_rgba8(28, 28, 30, 255),
            text_dim: Color::from_rgba8(80, 80, 88, 200),
            border: Color::from_rgba8(0, 0, 0, 31),
            accent,
            pill_bg: Color::from_rgba8(245, 245, 247, 238),
            pill_text: Color::from_rgba8(28, 28, 30, 255),
        }
    }
}

/// Crisp opaque light/white palette for system popups (flyouts & Spotlight),
/// matching the native white Win32 menu look regardless of Windows dark mode.
pub fn light_popup_palette() -> Palette {
    let accent = read_accent_color();
    Palette {
        is_dark: false,
        surface: Color::from_rgba8(255, 255, 255, 245),
        surface_solid: Color::from_rgba8(252, 252, 254, 255),
        text: Color::from_rgba8(24, 24, 28, 255),
        text_dim: Color::from_rgba8(104, 104, 114, 255),
        border: Color::from_rgba8(0, 0, 0, 30),
        accent,
        pill_bg: Color::from_rgba8(252, 252, 254, 255),
        pill_text: Color::from_rgba8(24, 24, 28, 255),
    }
}
