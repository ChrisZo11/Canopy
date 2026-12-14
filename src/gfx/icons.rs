use crate::gfx::shapes::{fill_path, rounded_rect};
use crate::gfx::text::{draw_text, measure, FontKind};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use tiny_skia::{Color, Pixmap};
use windows::core::PCWSTR;
use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::{
    DeleteObject, GetDC, GetDIBits, ReleaseDC, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    DIB_RGB_COLORS, HBITMAP,
};
use windows::Win32::UI::Shell::{
    IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_BIGGERSIZEOK, SIIGBF_ICONONLY,
};

thread_local! {
    static ICON_CACHE: RefCell<HashMap<String, Pixmap>> = RefCell::new(HashMap::new());
}

pub fn get_icon(parsing_path: &str, fallback_name: &str) -> Pixmap {
    let key = parsing_path.to_ascii_lowercase();
    if let Some(existing) = ICON_CACHE.with(|c| c.borrow().get(&key).cloned()) {
        return existing;
    }

    let pixmap = load_shell_icon(parsing_path, 128)
        .unwrap_or_else(|| make_fallback_icon(fallback_name, 128));

    ICON_CACHE.with(|c| {
        c.borrow_mut().insert(key, pixmap.clone());
    });
    pixmap
}

#[allow(dead_code)]
pub fn clear_cache() {
    ICON_CACHE.with(|c| c.borrow_mut().clear());
}

fn load_shell_icon(path: &str, size: i32) -> Option<Pixmap> {
    if path.is_empty() {
        return None;
    }
    let wide: Vec<u16> = OsStr::new(path).encode_wide().chain(Some(0)).collect();
    unsafe {
        let factory: IShellItemImageFactory =
            SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None).ok()?;
        let hbmp: HBITMAP = factory
            .GetImage(
                SIZE { cx: size, cy: size },
                SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK,
            )
            .ok()?;

        let res = hbitmap_to_pixmap(hbmp, size as u32, size as u32);
        let _ = DeleteObject(hbmp);
        res
    }
}

unsafe fn hbitmap_to_pixmap(hbmp: HBITMAP, w: u32, h: u32) -> Option<Pixmap> {
    let mut bmi = BITMAPINFO::default();
    bmi.bmiHeader = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: w as i32,
        biHeight: -(h as i32), // top-down
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0,
        ..Default::default()
    };

    let mut buf = vec![0u8; (w * h * 4) as usize];
    let hdc = GetDC(None);
    let lines = GetDIBits(
        hdc,
        hbmp,
        0,
        h,
        Some(buf.as_mut_ptr() as *mut core::ffi::c_void),
        &mut bmi,
        DIB_RGB_COLORS,
    );
    ReleaseDC(None, hdc);
    if lines == 0 {
        return None;
    }

    let mut all_alpha_zero = true;
    let mut has_straight_alpha = false;
    for px in buf.chunks_exact(4) {
        let a = px[3];
        if a != 0 {
            all_alpha_zero = false;
            if px[2] > a || px[1] > a || px[0] > a {
                has_straight_alpha = true;
            }
        }
    }

    let mut pixmap = Pixmap::new(w, h)?;
    let dst = pixmap.data_mut();
    for (src, out) in buf.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
        // BGRA -> premultiplied RGBA
        let b = src[0];
        let g = src[1];
        let r = src[2];
        let a = if all_alpha_zero { 255 } else { src[3] };
        if has_straight_alpha && !all_alpha_zero {
            let af = a as f32 / 255.0;
            out[0] = (r as f32 * af).round() as u8;
            out[1] = (g as f32 * af).round() as u8;
            out[2] = (b as f32 * af).round() as u8;
            out[3] = a;
        } else {
            out[0] = r.min(a);
            out[1] = g.min(a);
            out[2] = b.min(a);
            out[3] = a;
        }
    }

    Some(pixmap)
}

pub fn make_fallback_icon(name: &str, size: u32) -> Pixmap {
    let mut pixmap = Pixmap::new(size, size).expect("pixmap");
    let s = size as f32;
    let pad = s * 0.08;
    let inner = s - pad * 2.0;
    if let Some(p) = rounded_rect(pad, pad, inner, inner, inner * 0.22) {
        fill_path(&mut pixmap, &p, Color::from_rgba8(82, 92, 112, 255));
    }

    let ch = name
        .chars()
        .find(|c| !c.is_whitespace())
        .unwrap_or('?')
        .to_uppercase()
        .to_string();
    let font_px = s * 0.46;
    let (tw, th) = measure(&ch, font_px, FontKind::Bold);
    let tx = (s - tw) * 0.5;
    let ty = (s - th) * 0.5;
    draw_text(
        &mut pixmap,
        &ch,
        tx,
        ty,
        font_px,
        FontKind::Bold,
        Color::from_rgba8(255, 255, 255, 255),
    );
    pixmap
}
