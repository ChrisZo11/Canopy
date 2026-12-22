use crate::gfx::shapes::{fill_path, rounded_rect};
use crate::gfx::text::{draw_text, measure, FontKind};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{c_void, OsStr};
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::sync::OnceLock;
use tiny_skia::{BlendMode, Color, FilterQuality, Pixmap, PixmapPaint, Transform};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::{
    DeleteObject, GetDC, GetDIBits, GetObjectW, ReleaseDC, BITMAP, BITMAPINFO, BITMAPINFOHEADER,
    BI_RGB, DIB_RGB_COLORS, HBITMAP,
};
use windows::Win32::System::Com::{
    CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT_APARTMENTTHREADED,
};
use windows::Win32::UI::Shell::{
    BHID_EnumItems, IEnumShellItems, IShellItem, IShellItemImageFactory,
    SHCreateItemFromParsingName, SIGDN_PARENTRELATIVEPARSING, SIIGBF, SIIGBF_BIGGERSIZEOK,
    SIIGBF_ICONONLY, SIIGBF_THUMBNAILONLY,
};

thread_local! {
    static ICON_CACHE: RefCell<HashMap<String, Pixmap>> = RefCell::new(HashMap::new());
    static EXE_ICON_CACHE: RefCell<HashMap<String, Option<Pixmap>>> = RefCell::new(HashMap::new());
}

static APPS_FOLDER_FAMILY_MAP: OnceLock<HashMap<String, String>> = OnceLock::new();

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

/// Load a user-chosen custom icon image (`.png`, `.ico`, `.jpg`, `.webp`, `.bmp`, ...)
/// with fallback to the app's default icon if the custom image cannot be loaded.
pub fn get_custom_icon(
    custom_image_path: &str,
    fallback_parsing_path: &str,
    fallback_name: &str,
) -> Pixmap {
    let key = format!("custom:{}", custom_image_path.to_ascii_lowercase());
    if let Some(existing) = ICON_CACHE.with(|c| c.borrow().get(&key).cloned()) {
        return existing;
    }

    if let Some(pixmap) = load_custom_image(custom_image_path, 128) {
        ICON_CACHE.with(|c| {
            c.borrow_mut().insert(key, pixmap.clone());
        });
        return pixmap;
    }

    get_icon(fallback_parsing_path, fallback_name)
}

pub fn get_exe_icon_opt(path: &str) -> Option<Pixmap> {
    if path.is_empty() {
        return None;
    }
    let key = path.to_ascii_lowercase();
    if let Some(existing) = EXE_ICON_CACHE.with(|c| c.borrow().get(&key).cloned()) {
        return existing;
    }
    let pixmap = load_shell_icon(path, 128);
    EXE_ICON_CACHE.with(|c| {
        c.borrow_mut().insert(key, pixmap.clone());
    });
    pixmap
}

pub fn clear_cache() {
    ICON_CACHE.with(|c| c.borrow_mut().clear());
    EXE_ICON_CACHE.with(|c| c.borrow_mut().clear());
}

/// Extract the MSIX/UWP `PackageFamilyName` (`<Name>_<PublisherId>`) from a path
/// located inside `...\WindowsApps\<PackageFullName>\...`.
pub fn windows_apps_package_family(path: &str) -> Option<String> {
    let norm = path.replace('/', "\\");
    let low = norm.to_ascii_lowercase();
    let marker = "\\windowsapps\\";
    let pos = low.find(marker)?;
    let rest = &norm[pos + marker.len()..];
    let pkg_full = rest.split('\\').next()?.trim();
    if pkg_full.is_empty() {
        return None;
    }
    let parts: Vec<&str> = pkg_full.split('_').filter(|p| !p.is_empty()).collect();
    if parts.len() < 2 {
        return None;
    }
    let name = parts[0];
    let publisher_id = parts[parts.len() - 1];
    Some(format!("{name}_{publisher_id}"))
}

fn apps_folder_family_map() -> &'static HashMap<String, String> {
    APPS_FOLDER_FAMILY_MAP.get_or_init(|| unsafe {
        let com_init = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        let mut map = HashMap::new();
        if let Ok(folder) =
            SHCreateItemFromParsingName::<_, _, IShellItem>(w!("shell:AppsFolder"), None)
        {
            if let Ok(enum_items) =
                folder.BindToHandler::<_, IEnumShellItems>(None, &BHID_EnumItems)
            {
                loop {
                    let mut slot = [None];
                    let mut fetched: u32 = 0;
                    let hr = enum_items.Next(&mut slot, Some(&mut fetched));
                    if let Some(item) = slot[0].take() {
                        if let Ok(pwstr) = item.GetDisplayName(SIGDN_PARENTRELATIVEPARSING) {
                            let s = pwstr.to_string().ok();
                            CoTaskMemFree(Some(pwstr.0 as *const c_void));
                            if let Some(aumid) = s {
                                if let Some((family, _)) = aumid.split_once('!') {
                                    map.entry(family.to_ascii_lowercase())
                                        .or_insert_with(|| aumid.clone());
                                }
                            }
                        }
                    }
                    if hr.is_err() || fetched == 0 {
                        break;
                    }
                }
            }
        }
        if com_init {
            CoUninitialize();
        }
        map
    })
}

/// Resolve a `WindowsApps\<PackageFullName>\...` file path to its `shell:AppsFolder\<AUMID>` parsing name.
pub fn windows_apps_aumid_for_path(path: &str) -> Option<String> {
    let family = windows_apps_package_family(path)?;
    let low = family.to_ascii_lowercase();
    if let Some(aumid) = apps_folder_family_map().get(&low) {
        return Some(format!(r"shell:AppsFolder\{aumid}"));
    }
    Some(format!(r"shell:AppsFolder\{family}!App"))
}

/// Exact 2D box/area-averaging resampler on premultiplied RGBA `Pixmap`s.
pub fn downsample_pixmap_area(src: &Pixmap, dst_w: u32, dst_h: u32) -> Option<Pixmap> {
    if dst_w == 0 || dst_h == 0 {
        return None;
    }
    let sw = src.width();
    let sh = src.height();
    if sw == 0 || sh == 0 {
        return None;
    }
    if sw == dst_w && sh == dst_h {
        return Some(src.clone());
    }

    let mut dst = Pixmap::new(dst_w, dst_h)?;
    let src_data = src.data();
    let dst_data = dst.data_mut();

    let scale_x = sw as f32 / dst_w as f32;
    let scale_y = sh as f32 / dst_h as f32;

    for dy in 0..dst_h {
        let sy0 = dy as f32 * scale_y;
        let sy1 = (dy + 1) as f32 * scale_y;
        let iy0 = (sy0.floor() as u32).min(sh - 1);
        let iy1 = ((sy1.ceil() as u32).saturating_sub(1)).min(sh - 1);

        for dx in 0..dst_w {
            let sx0 = dx as f32 * scale_x;
            let sx1 = (dx + 1) as f32 * scale_x;
            let ix0 = (sx0.floor() as u32).min(sw - 1);
            let ix1 = ((sx1.ceil() as u32).saturating_sub(1)).min(sw - 1);

            let mut sr = 0.0_f32;
            let mut sg = 0.0_f32;
            let mut sb = 0.0_f32;
            let mut sa = 0.0_f32;
            let mut total_w = 0.0_f32;

            for sy in iy0..=iy1 {
                let wy = (sy1.min((sy + 1) as f32) - sy0.max(sy as f32)).max(0.0);
                if wy == 0.0 {
                    continue;
                }
                let row_off = (sy * sw) as usize;
                for sx in ix0..=ix1 {
                    let wx = (sx1.min((sx + 1) as f32) - sx0.max(sx as f32)).max(0.0);
                    if wx == 0.0 {
                        continue;
                    }
                    let w = wx * wy;
                    let o = (row_off + sx as usize) * 4;
                    sr += src_data[o] as f32 * w;
                    sg += src_data[o + 1] as f32 * w;
                    sb += src_data[o + 2] as f32 * w;
                    sa += src_data[o + 3] as f32 * w;
                    total_w += w;
                }
            }

            let out_off = ((dy * dst_w + dx) * 4) as usize;
            if total_w > 0.0 {
                let a = (sa / total_w).round().clamp(0.0, 255.0) as u8;
                let a_f = a as f32;
                dst_data[out_off] = (sr / total_w).round().clamp(0.0, a_f) as u8;
                dst_data[out_off + 1] = (sg / total_w).round().clamp(0.0, a_f) as u8;
                dst_data[out_off + 2] = (sb / total_w).round().clamp(0.0, a_f) as u8;
                dst_data[out_off + 3] = a;
            }
        }
    }

    Some(dst)
}

fn fit_pixmap_square(src: &Pixmap, target: u32) -> Option<Pixmap> {
    let sw = src.width();
    let sh = src.height();
    if sw == 0 || sh == 0 || target == 0 {
        return None;
    }
    if sw == target && sh == target {
        return Some(src.clone());
    }

    let scale = (target as f32 / sw as f32).min(target as f32 / sh as f32);
    let dw = ((sw as f32 * scale).round() as u32).clamp(1, target);
    let dh = ((sh as f32 * scale).round() as u32).clamp(1, target);
    let ox = ((target - dw) / 2) as i32;
    let oy = ((target - dh) / 2) as i32;

    let mut out = Pixmap::new(target, target)?;
    if dw <= sw && dh <= sh {
        let scaled = downsample_pixmap_area(src, dw, dh)?;
        out.draw_pixmap(
            ox,
            oy,
            scaled.as_ref(),
            &PixmapPaint {
                opacity: 1.0,
                blend_mode: BlendMode::SourceOver,
                quality: FilterQuality::Nearest,
            },
            Transform::identity(),
            None,
        );
    } else {
        out.draw_pixmap(
            0,
            0,
            src.as_ref(),
            &PixmapPaint {
                opacity: 1.0,
                blend_mode: BlendMode::SourceOver,
                quality: FilterQuality::Bilinear,
            },
            Transform::from_scale(dw as f32 / sw as f32, dh as f32 / sh as f32)
                .post_translate(ox as f32, oy as f32),
            None,
        );
    }
    Some(out)
}

/// Load a lightweight thumbnail/preview of an image file (for wallpaper sampling, etc.).
pub fn load_image_preview(path: &str, max_dim: u32) -> Option<Pixmap> {
    if path.is_empty() || max_dim == 0 {
        return None;
    }
    if let Some(pm) = load_shell_icon_with_flags(
        path,
        max_dim as i32,
        SIIGBF_THUMBNAILONLY | SIIGBF_BIGGERSIZEOK,
    ) {
        return Some(pm);
    }
    let mut header = [0u8; 8];
    let mut file = std::fs::File::open(path).ok()?;
    std::io::Read::read_exact(&mut file, &mut header).ok()?;
    if header == [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A] {
        return Pixmap::load_png(path).ok();
    }
    None
}

fn load_custom_image(image_path: &str, size: u32) -> Option<Pixmap> {
    if image_path.is_empty() {
        return None;
    }
    let ext = Path::new(image_path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();

    if ext == "png" {
        let pm = Pixmap::load_png(image_path).ok()?;
        return fit_pixmap_square(&pm, size);
    }
    if ext == "ico" {
        return load_shell_icon_with_flags(
            image_path,
            size as i32,
            SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK,
        );
    }

    let raw = load_shell_icon_with_flags(
        image_path,
        size as i32,
        SIIGBF_THUMBNAILONLY | SIIGBF_BIGGERSIZEOK,
    )
    .or_else(|| load_shell_icon_with_flags(image_path, size as i32, SIIGBF_BIGGERSIZEOK))?;
    fit_pixmap_square(&raw, size)
}

fn load_shell_icon(path: &str, size: i32) -> Option<Pixmap> {
    if path.is_empty() {
        return None;
    }
    let flags = SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK;
    if let Some(apps_path) = windows_apps_aumid_for_path(path) {
        if let Some(pm) = load_shell_icon_with_flags(&apps_path, size, flags) {
            return Some(pm);
        }
    }
    load_shell_icon_with_flags(path, size, flags)
}

fn load_shell_icon_with_flags(path: &str, size: i32, flags: SIIGBF) -> Option<Pixmap> {
    if path.is_empty() {
        return None;
    }
    let wide: Vec<u16> = OsStr::new(path).encode_wide().chain(Some(0)).collect();
    unsafe {
        let factory: IShellItemImageFactory =
            SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None).ok()?;
        let hbmp: HBITMAP = factory
            .GetImage(SIZE { cx: size, cy: size }, flags)
            .ok()?;

        let mut bmp = BITMAP::default();
        let got = GetObjectW(
            hbmp,
            std::mem::size_of::<BITMAP>() as i32,
            Some(&mut bmp as *mut BITMAP as *mut c_void),
        );
        let (bw, bh) = if got != 0 && bmp.bmWidth > 0 && bmp.bmHeight > 0 {
            (bmp.bmWidth as u32, bmp.bmHeight as u32)
        } else {
            (size as u32, size as u32)
        };
        let res = hbitmap_to_pixmap(hbmp, bw, bh);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downsample_preserves_solid_and_premultiplied_invariants() {
        let mut src = Pixmap::new(128, 128).unwrap();
        for px in src.data_mut().chunks_exact_mut(4) {
            px[0] = 120;
            px[1] = 60;
            px[2] = 30;
            px[3] = 200;
        }
        let dst = downsample_pixmap_area(&src, 24, 24).unwrap();
        assert_eq!(dst.width(), 24);
        assert_eq!(dst.height(), 24);
        for px in dst.data().chunks_exact(4) {
            assert_eq!(px, [120, 60, 30, 200]);
            assert!(px[0] <= px[3] && px[1] <= px[3] && px[2] <= px[3]);
        }
    }

    #[test]
    fn downsample_averages_stripes_with_transparency() {
        let mut src = Pixmap::new(4, 4).unwrap();
        for y in 0..4u32 {
            for x in 0..4u32 {
                let o = ((y * 4 + x) * 4) as usize;
                if x < 2 {
                    // Opaque red
                    src.data_mut()[o] = 200;
                    src.data_mut()[o + 1] = 0;
                    src.data_mut()[o + 2] = 0;
                    src.data_mut()[o + 3] = 200;
                } else {
                    // Transparent
                    src.data_mut()[o..o + 4].fill(0);
                }
            }
        }
        let dst = downsample_pixmap_area(&src, 1, 1).unwrap();
        assert_eq!(dst.data(), &[100, 0, 0, 100]);
    }

    #[test]
    fn extracts_windows_apps_package_family() {
        let p = r"C:\Program Files\WindowsApps\5319275A.WhatsAppDesktop_2.2647.101.0_x64__cv1g1gvanyjgm\WhatsApp.Root.exe";
        assert_eq!(
            windows_apps_package_family(p).as_deref(),
            Some("5319275A.WhatsAppDesktop_cv1g1gvanyjgm")
        );
        assert_eq!(
            windows_apps_package_family(r"C:\Program Files\WezTerm\wezterm-gui.exe"),
            None
        );
    }

    #[test]
    fn fit_pixmap_square_centers_non_square_images() {
        let mut landscape = Pixmap::new(8, 4).unwrap();
        for px in landscape.data_mut().chunks_exact_mut(4) {
            px.copy_from_slice(&[0, 200, 0, 255]);
        }
        let sq = fit_pixmap_square(&landscape, 4).unwrap();
        assert_eq!(sq.width(), 4);
        assert_eq!(sq.height(), 4);
        // Top row should be transparent padding, middle rows opaque green
        assert_eq!(&sq.data()[0..4], &[0, 0, 0, 0]);
        assert_eq!(&sq.data()[4 * 4..4 * 4 + 4], &[0, 200, 0, 255]);

        let mut portrait = Pixmap::new(2, 4).unwrap();
        for px in portrait.data_mut().chunks_exact_mut(4) {
            px.copy_from_slice(&[50, 100, 150, 255]);
        }
        let sq_up = fit_pixmap_square(&portrait, 8).unwrap();
        assert_eq!(sq_up.width(), 8);
        assert_eq!(sq_up.height(), 8);
        // Leftmost column is transparent padding; center pixel is opaque
        assert_eq!(&sq_up.data()[0..4], &[0, 0, 0, 0]);
        let mid_off = ((4 * 8 + 4) * 4) as usize;
        assert_eq!(sq_up.data()[mid_off + 3], 255);
    }
}
