use crate::config::TrayIconStyle;
use crate::gfx::shapes::{fill_path, rounded_rect};
use crate::gfx::text::{draw_text, measure, FontKind};
use std::cell::RefCell;
use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::ffi::{c_void, OsStr};
use std::hash::{Hash, Hasher};
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::rc::Rc;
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

const MAX_ICON_CACHE: usize = 96;
const MAX_EXE_ICON_CACHE: usize = 64;
const MAX_MENUBAR_ICON_CACHE: usize = 48;
const MAX_DOCK_SCALED_ICON_CACHE: usize = 64;

#[derive(Hash, PartialEq, Eq)]
struct MenubarIconKey {
    content_hash: u64,
    width: u32,
    height: u32,
    target_size: u32,
    fg_rgba: [u8; 4],
    shadow_rgba: Option<[u8; 4]>,
    style: u8,
}

thread_local! {
    static ICON_CACHE: RefCell<HashMap<String, Rc<Pixmap>>> = RefCell::new(HashMap::new());
    static DOCK_SCALED_ICON_CACHE: RefCell<HashMap<(String, u32), Rc<Pixmap>>> = RefCell::new(HashMap::new());
    static EXE_ICON_CACHE: RefCell<HashMap<String, Option<Pixmap>>> = RefCell::new(HashMap::new());
    static MENUBAR_ICON_CACHE: RefCell<HashMap<MenubarIconKey, Pixmap>> = RefCell::new(HashMap::new());
}

static APPS_FOLDER_FAMILY_MAP: OnceLock<HashMap<String, String>> = OnceLock::new();

pub fn get_icon_rc(parsing_path: &str, fallback_name: &str) -> Rc<Pixmap> {
    let key = parsing_path.to_ascii_lowercase();
    if let Some(existing) = ICON_CACHE.with(|c| c.borrow().get(&key).cloned()) {
        return existing;
    }

    let pixmap = Rc::new(
        load_shell_icon(parsing_path, 128)
            .unwrap_or_else(|| make_fallback_icon(fallback_name, 128)),
    );

    ICON_CACHE.with(|c| {
        let mut map = c.borrow_mut();
        if map.len() >= MAX_ICON_CACHE {
            map.clear();
        }
        map.insert(key, Rc::clone(&pixmap));
    });
    pixmap
}

pub fn get_icon(parsing_path: &str, fallback_name: &str) -> Pixmap {
    (*get_icon_rc(parsing_path, fallback_name)).clone()
}

/// Load a shell icon from `parsing_path`, falling back to `fallback_exe` before using a letter box.
pub fn get_icon_with_fallback_rc(
    parsing_path: &str,
    fallback_exe: &str,
    fallback_name: &str,
) -> Rc<Pixmap> {
    let key = format!("{parsing_path}|{fallback_exe}").to_ascii_lowercase();
    if let Some(existing) = ICON_CACHE.with(|c| c.borrow().get(&key).cloned()) {
        return existing;
    }

    let pixmap = Rc::new(
        load_shell_icon(parsing_path, 128)
            .or_else(|| {
                (!fallback_exe.is_empty() && !fallback_exe.eq_ignore_ascii_case(parsing_path))
                    .then(|| load_shell_icon(fallback_exe, 128))
                    .flatten()
            })
            .unwrap_or_else(|| make_fallback_icon(fallback_name, 128)),
    );

    ICON_CACHE.with(|c| {
        let mut map = c.borrow_mut();
        if map.len() >= MAX_ICON_CACHE {
            map.clear();
        }
        map.insert(key, Rc::clone(&pixmap));
    });
    pixmap
}

/// Load a user-chosen custom icon image (`.png`, `.ico`, `.jpg`, `.webp`, `.bmp`, ...)
/// with fallback to the app's default icon if the custom image cannot be loaded.
pub fn get_custom_icon_rc(
    custom_image_path: &str,
    fallback_parsing_path: &str,
    fallback_name: &str,
) -> Rc<Pixmap> {
    let key = format!("custom:{}", custom_image_path.to_ascii_lowercase());
    if let Some(existing) = ICON_CACHE.with(|c| c.borrow().get(&key).cloned()) {
        return existing;
    }

    if let Some(pixmap) = load_custom_image(custom_image_path, 128) {
        let rc = Rc::new(pixmap);
        ICON_CACHE.with(|c| {
            let mut map = c.borrow_mut();
            if map.len() >= MAX_ICON_CACHE {
                map.clear();
            }
            map.insert(key, Rc::clone(&rc));
        });
        return rc;
    }

    get_icon_rc(fallback_parsing_path, fallback_name)
}

pub fn get_custom_icon(
    custom_image_path: &str,
    fallback_parsing_path: &str,
    fallback_name: &str,
) -> Pixmap {
    (*get_custom_icon_rc(custom_image_path, fallback_parsing_path, fallback_name)).clone()
}

/// Returns a cached downsampled icon at `target_px` using area-averaging for crisp base-size dock icons.
pub fn get_scaled_icon_rc(cache_key: &str, src: &Rc<Pixmap>, target_px: u32) -> Rc<Pixmap> {
    let target = target_px.max(1);
    if src.width() == target && src.height() == target {
        return Rc::clone(src);
    }
    let key = (cache_key.to_ascii_lowercase(), target);
    if let Some(existing) = DOCK_SCALED_ICON_CACHE.with(|c| c.borrow().get(&key).cloned()) {
        return existing;
    }
    let scaled = fit_pixmap_square(src, target)
        .map(Rc::new)
        .unwrap_or_else(|| Rc::clone(src));
    DOCK_SCALED_ICON_CACHE.with(|c| {
        let mut map = c.borrow_mut();
        if map.len() >= MAX_DOCK_SCALED_ICON_CACHE {
            map.clear();
        }
        map.insert(key, Rc::clone(&scaled));
    });
    scaled
}

pub fn get_exe_icon_opt(path: &str) -> Option<Pixmap> {
    if path.is_empty() {
        return None;
    }
    let key = path.to_ascii_lowercase();
    if let Some(existing) = EXE_ICON_CACHE.with(|c| c.borrow().get(&key).cloned()) {
        return existing;
    }
    let pixmap = load_shell_icon(path, 64);
    EXE_ICON_CACHE.with(|c| {
        let mut map = c.borrow_mut();
        if map.len() >= MAX_EXE_ICON_CACHE {
            map.clear();
        }
        map.insert(key, pixmap.clone());
    });
    pixmap
}

pub fn clear_cache() {
    ICON_CACHE.with(|c| c.borrow_mut().clear());
    DOCK_SCALED_ICON_CACHE.with(|c| c.borrow_mut().clear());
    EXE_ICON_CACHE.with(|c| c.borrow_mut().clear());
    MENUBAR_ICON_CACHE.with(|c| c.borrow_mut().clear());
    crate::browser_profiles::clear_icon_cache();
}

/// Public wrapper around `load_custom_image` for loading PNG/ICO/image files into a square `Pixmap`.
pub fn load_image_file_pixmap(image_path: &str, size: u32) -> Option<Pixmap> {
    load_custom_image(image_path, size)
}

/// Loads an avatar image (including extensionless PNGs) and center-crops it to fill `size x size`.
pub fn load_avatar_square(image_path: &str, size: u32) -> Option<Pixmap> {
    if image_path.is_empty() || size == 0 {
        return None;
    }
    let mut header = [0u8; 8];
    let is_png = std::fs::File::open(image_path)
        .and_then(|mut f| std::io::Read::read_exact(&mut f, &mut header))
        .is_ok()
        && header == [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

    let raw = if is_png {
        Pixmap::load_png(image_path).ok()?
    } else {
        load_custom_image(image_path, size.max(64))?
    };
    cover_crop_square(&raw, size)
}

fn cover_crop_square(src: &Pixmap, target: u32) -> Option<Pixmap> {
    let sw = src.width();
    let sh = src.height();
    if sw == 0 || sh == 0 || target == 0 {
        return None;
    }
    let crop = sw.min(sh);
    let cx = (sw - crop) / 2;
    let cy = (sh - crop) / 2;
    let mut cropped = Pixmap::new(crop, crop)?;
    if sw == crop && sh == crop {
        cropped.data_mut().copy_from_slice(src.data());
    } else {
        let src_data = src.data();
        let dst_data = cropped.data_mut();
        let sw_u = sw as usize;
        let crop_u = crop as usize;
        let cx_u = cx as usize;
        let cy_u = cy as usize;
        let row_bytes = crop_u * 4;
        for y in 0..crop_u {
            let src_off = ((cy_u + y) * sw_u + cx_u) * 4;
            let dst_off = y * row_bytes;
            dst_data[dst_off..dst_off + row_bytes]
                .copy_from_slice(&src_data[src_off..src_off + row_bytes]);
        }
    }
    if crop == target {
        return Some(cropped);
    }
    if crop > target {
        return downsample_pixmap_area(&cropped, target, target);
    }
    let mut out = Pixmap::new(target, target)?;
    let scale = target as f32 / crop as f32;
    out.draw_pixmap(
        0,
        0,
        cropped.as_ref(),
        &PixmapPaint {
            opacity: 1.0,
            blend_mode: BlendMode::SourceOver,
            quality: FilterQuality::Bilinear,
        },
        Transform::from_scale(scale, scale),
        None,
    );
    Some(out)
}

fn color_to_rgba8(c: Color) -> [u8; 4] {
    [
        (c.red() * 255.0).round().clamp(0.0, 255.0) as u8,
        (c.green() * 255.0).round().clamp(0.0, 255.0) as u8,
        (c.blue() * 255.0).round().clamp(0.0, 255.0) as u8,
        (c.alpha() * 255.0).round().clamp(0.0, 255.0) as u8,
    ]
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn weighted_rgb_dist(r1: f32, g1: f32, b1: f32, r2: f32, g2: f32, b2: f32) -> f32 {
    let dr = r1 - r2;
    let dg = g1 - g2;
    let db = b1 - b2;
    (0.299 * dr * dr + 0.587 * dg * dg + 0.114 * db * db).sqrt()
}

fn apply_drop_shadow(icon: &Pixmap, shadow: Option<Color>) -> Pixmap {
    let Some(sh) = shadow else {
        return icon.clone();
    };
    let w = icon.width();
    let h = icon.height();
    let Some(mut out) = Pixmap::new(w, h) else {
        return icon.clone();
    };
    let src_data = icon.data();
    let dst_data = out.data_mut();

    let sh_a = (sh.alpha() * 255.0).round().clamp(0.0, 255.0) as u32;
    let sh_r = (sh.red() * 255.0).round().clamp(0.0, 255.0) as u32;
    let sh_g = (sh.green() * 255.0).round().clamp(0.0, 255.0) as u32;
    let sh_b = (sh.blue() * 255.0).round().clamp(0.0, 255.0) as u32;

    for y in 0..h {
        let py = y + 1;
        if py >= h {
            break;
        }
        for x in 0..w {
            let si = ((y * w + x) * 4) as usize;
            let a = src_data[si + 3] as u32;
            if a == 0 {
                continue;
            }
            let sa = (a * sh_a + 127) / 255;
            let sr = (sh_r * sa + 127) / 255;
            let sg = (sh_g * sa + 127) / 255;
            let sb = (sh_b * sa + 127) / 255;
            let di = ((py * w + x) * 4) as usize;
            dst_data[di] = sr.min(255) as u8;
            dst_data[di + 1] = sg.min(255) as u8;
            dst_data[di + 2] = sb.min(255) as u8;
            dst_data[di + 3] = sa.min(255) as u8;
        }
    }

    out.draw_pixmap(
        0,
        0,
        icon.as_ref(),
        &PixmapPaint {
            opacity: 1.0,
            blend_mode: BlendMode::SourceOver,
            quality: FilterQuality::Nearest,
        },
        Transform::identity(),
        None,
    );
    out
}

fn build_auto_mono_mask(src: &Pixmap) -> Vec<f32> {
    let w = src.width() as usize;
    let h = src.height() as usize;
    let count = w * h;
    let data = src.data();

    // 1. Unpremultiply RGBA pixels into 0..1 space.
    let mut rgba = vec![[0.0_f32; 4]; count];
    for (i, px) in data.as_chunks::<4>().0.iter().enumerate() {
        let a = px[3] as f32 / 255.0;
        if px[3] == 0 {
            continue;
        }
        rgba[i] = [
            (px[0] as f32 / 255.0 / a).min(1.0),
            (px[1] as f32 / 255.0 / a).min(1.0),
            (px[2] as f32 / 255.0 / a).min(1.0),
            a,
        ];
    }

    let mut mask: Vec<f32> = rgba.iter().map(|p| p[3]).collect();

    // 2. Detect opaque box background via border/corner samples (outer edge + 1px inset).
    if w >= 4 && h >= 4 {
        let mx = w / 2;
        let my = h / 2;
        let coords = [
            // Outer edge
            (0, 0),
            (w - 1, 0),
            (0, h - 1),
            (w - 1, h - 1),
            (mx, 0),
            (mx, h - 1),
            (0, my),
            (w - 1, my),
            // 1px inset
            (1, 1),
            (w - 2, 1),
            (1, h - 2),
            (w - 2, h - 2),
            (mx, 1),
            (mx, h - 2),
            (1, my),
            (w - 2, my),
        ];

        let mut opaque_samples: Vec<[f32; 3]> = Vec::with_capacity(coords.len());
        for (x, y) in coords {
            let p = rgba[y * w + x];
            if p[3] >= 200.0 / 255.0 {
                opaque_samples.push([p[0], p[1], p[2]]);
            }
        }

        if opaque_samples.len() * 4 >= coords.len() * 3 {
            let mut max_dist = 0.0_f32;
            for i in 0..opaque_samples.len() {
                for j in (i + 1)..opaque_samples.len() {
                    let a = opaque_samples[i];
                    let b = opaque_samples[j];
                    let d = weighted_rgb_dist(a[0], a[1], a[2], b[0], b[1], b[2]);
                    if d > max_dist {
                        max_dist = d;
                    }
                }
            }

            if max_dist <= 0.14 {
                let n = opaque_samples.len() as f32;
                let (mut sr, mut sg, mut sb) = (0.0_f32, 0.0_f32, 0.0_f32);
                for s in &opaque_samples {
                    sr += s[0];
                    sg += s[1];
                    sb += s[2];
                }
                let (mr, mg, mb) = (sr / n, sg / n, sb / n);
                for i in 0..count {
                    let p = rgba[i];
                    if p[3] == 0.0 {
                        mask[i] = 0.0;
                    } else {
                        let dist = weighted_rgb_dist(p[0], p[1], p[2], mr, mg, mb);
                        mask[i] = smoothstep(0.08, 0.28, dist) * p[3];
                    }
                }
                return mask;
            }
        }
    }

    // 3. Preserve inner glyph contrast on colorful transparent-corner badges.
    let mut lumas: Vec<f32> = Vec::new();
    for p in &rgba {
        if p[3] >= 64.0 / 255.0 {
            lumas.push(0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2]);
        }
    }
    if lumas.is_empty() {
        return mask;
    }

    lumas.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let (l_lo, l_hi) = if lumas.len() >= 50 {
        let lo_idx = (lumas.len() * 2) / 100;
        let hi_idx = ((lumas.len() * 98) / 100).min(lumas.len() - 1);
        (lumas[lo_idx], lumas[hi_idx])
    } else {
        (lumas[0], lumas[lumas.len() - 1])
    };
    let spread = l_hi - l_lo;
    if spread < 0.22 {
        return mask;
    }

    // Estimate badge body luminance from opaque pixels on the shape's outer edge.
    let mut edge_lumas: Vec<f32> = Vec::new();
    for y in 0..h {
        for x in 0..w {
            let p = rgba[y * w + x];
            if p[3] < 0.5 {
                continue;
            }
            let on_edge = x == 0
                || y == 0
                || x + 1 == w
                || y + 1 == h
                || rgba[y * w + (x - 1)][3] < 0.5
                || rgba[y * w + (x + 1)][3] < 0.5
                || rgba[(y - 1) * w + x][3] < 0.5
                || rgba[(y + 1) * w + x][3] < 0.5;
            if on_edge {
                edge_lumas.push(0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2]);
            }
        }
    }
    let body_l = if !edge_lumas.is_empty() {
        edge_lumas.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        edge_lumas[edge_lumas.len() / 2]
    } else {
        lumas[lumas.len() / 2]
    };

    let max_d = (l_hi - body_l).abs().max((l_lo - body_l).abs()).max(0.22);
    for i in 0..count {
        let p = rgba[i];
        if p[3] == 0.0 {
            continue;
        }
        let l = 0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2];
        let norm_d = (l - body_l).abs() / max_d;
        let glyph_t = smoothstep(0.18, 0.55, norm_d);
        mask[i] = p[3] * (0.40 + 0.60 * glyph_t);
    }
    mask
}

/// Render a tray icon sized and styled for the menu bar, cached by content hash and parameters.
pub fn render_menubar_tray_icon(
    src: &Pixmap,
    target_size: u32,
    fg_color: Color,
    shadow: Option<Color>,
    style: TrayIconStyle,
) -> Pixmap {
    let target = target_size.max(1);
    let mut hasher = DefaultHasher::new();
    src.data().hash(&mut hasher);
    let key = MenubarIconKey {
        content_hash: hasher.finish(),
        width: src.width(),
        height: src.height(),
        target_size: target,
        fg_rgba: color_to_rgba8(fg_color),
        shadow_rgba: shadow.map(color_to_rgba8),
        style: match style {
            TrayIconStyle::AutoMono => 0,
            TrayIconStyle::Original => 1,
        },
    };

    if let Some(cached) = MENUBAR_ICON_CACHE.with(|c| c.borrow().get(&key).cloned()) {
        return cached;
    }

    let rendered = match style {
        TrayIconStyle::Original => {
            let fitted = fit_pixmap_square(src, target)
                .unwrap_or_else(|| Pixmap::new(target, target).expect("pixmap"));
            apply_drop_shadow(&fitted, shadow)
        }
        TrayIconStyle::AutoMono => {
            let mask = build_auto_mono_mask(src);
            let sw = src.width();
            let sh = src.height();
            let tinted = if let Some(mut pm) = Pixmap::new(sw, sh) {
                let fg_r = fg_color.red();
                let fg_g = fg_color.green();
                let fg_b = fg_color.blue();
                let fg_a = fg_color.alpha();
                for (m, out) in mask.iter().zip(pm.data_mut().as_chunks_mut::<4>().0) {
                    let a = (*m * fg_a).clamp(0.0, 1.0);
                    let a_u8 = (a * 255.0).round() as u8;
                    out[0] = ((fg_r * a * 255.0).round() as u8).min(a_u8);
                    out[1] = ((fg_g * a * 255.0).round() as u8).min(a_u8);
                    out[2] = ((fg_b * a * 255.0).round() as u8).min(a_u8);
                    out[3] = a_u8;
                }
                pm
            } else {
                src.clone()
            };
            let fitted = fit_pixmap_square(&tinted, target)
                .unwrap_or_else(|| Pixmap::new(target, target).expect("pixmap"));
            apply_drop_shadow(&fitted, shadow)
        }
    };

    MENUBAR_ICON_CACHE.with(|c| {
        let mut map = c.borrow_mut();
        if map.len() >= MAX_MENUBAR_ICON_CACHE {
            map.clear();
        }
        map.insert(key, rendered.clone());
    });
    rendered
}

/// Load a custom menu bar icon image from disk and render it as a template or original-color icon.
pub fn load_custom_menubar_icon(
    image_path: &str,
    target_size: u32,
    fg_color: Color,
    shadow: Option<Color>,
    template: bool,
) -> Option<Pixmap> {
    if image_path.is_empty() {
        return None;
    }
    let key = format!("custom:{}", image_path.to_ascii_lowercase());
    let raw = if let Some(existing) = ICON_CACHE.with(|c| c.borrow().get(&key).cloned()) {
        existing
    } else {
        let loaded = Rc::new(load_custom_image(image_path, 128)?);
        ICON_CACHE.with(|c| {
            let mut map = c.borrow_mut();
            if map.len() >= MAX_ICON_CACHE {
                map.clear();
            }
            map.insert(key, Rc::clone(&loaded));
        });
        loaded
    };
    let style = if template {
        TrayIconStyle::AutoMono
    } else {
        TrayIconStyle::Original
    };
    Some(render_menubar_tray_icon(&raw, target_size, fg_color, shadow, style))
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
    let mut bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w as i32,
            biHeight: -(h as i32), // top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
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
    for px in buf.as_chunks::<4>().0 {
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
    for (src, out) in buf.as_chunks::<4>().0.iter().zip(dst.as_chunks_mut::<4>().0) {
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
        for px in src.data_mut().as_chunks_mut::<4>().0 {
            px[0] = 120;
            px[1] = 60;
            px[2] = 30;
            px[3] = 200;
        }
        let dst = downsample_pixmap_area(&src, 24, 24).unwrap();
        assert_eq!(dst.width(), 24);
        assert_eq!(dst.height(), 24);
        for px in dst.data().as_chunks::<4>().0 {
            assert_eq!(*px, [120, 60, 30, 200]);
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
        for px in landscape.data_mut().as_chunks_mut::<4>().0 {
            px.copy_from_slice(&[0, 200, 0, 255]);
        }
        let sq = fit_pixmap_square(&landscape, 4).unwrap();
        assert_eq!(sq.width(), 4);
        assert_eq!(sq.height(), 4);
        // Top row should be transparent padding, middle rows opaque green
        assert_eq!(&sq.data()[0..4], &[0, 0, 0, 0]);
        assert_eq!(&sq.data()[4 * 4..4 * 4 + 4], &[0, 200, 0, 255]);

        let mut portrait = Pixmap::new(2, 4).unwrap();
        for px in portrait.data_mut().as_chunks_mut::<4>().0 {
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

    #[test]
    fn menubar_tray_icon_preserves_transparent_silhouette() {
        let mut src = Pixmap::new(32, 32).unwrap();
        for y in 8..24u32 {
            for x in 8..24u32 {
                let o = ((y * 32 + x) * 4) as usize;
                src.data_mut()[o..o + 4].copy_from_slice(&[255, 255, 255, 255]);
            }
        }
        let fg = Color::from_rgba8(20, 30, 40, 255);
        let out = render_menubar_tray_icon(&src, 16, fg, None, TrayIconStyle::AutoMono);
        assert_eq!(out.width(), 16);
        assert_eq!(out.height(), 16);
        // Corner stays transparent
        assert_eq!(out.data()[3], 0);
        // Center is fully opaque and tinted to fg
        let c = ((8 * 16 + 8) * 4) as usize;
        assert_eq!(&out.data()[c..c + 4], &[20, 30, 40, 255]);
    }

    #[test]
    fn menubar_tray_icon_strips_opaque_box_background() {
        let mut src = Pixmap::new(32, 32).unwrap();
        for y in 0..32u32 {
            for x in 0..32u32 {
                let o = ((y * 32 + x) * 4) as usize;
                if (10..22).contains(&x) && (10..22).contains(&y) {
                    // Dark inner emblem
                    src.data_mut()[o..o + 4].copy_from_slice(&[24, 24, 24, 255]);
                } else {
                    // Opaque light grey box background
                    src.data_mut()[o..o + 4].copy_from_slice(&[225, 225, 225, 255]);
                }
            }
        }
        let fg = Color::from_rgba8(255, 255, 255, 255);
        let out = render_menubar_tray_icon(&src, 16, fg, None, TrayIconStyle::AutoMono);
        // Corner and border must become transparent
        assert_eq!(out.data()[3], 0);
        let border_px = 8 * 4;
        assert_eq!(out.data()[border_px + 3], 0);
        // Inner emblem remains opaque and tinted to fg
        let c = ((8 * 16 + 8) * 4) as usize;
        assert_eq!(&out.data()[c..c + 4], &[255, 255, 255, 255]);
    }

    #[test]
    fn menubar_tray_icon_preserves_inner_glyph_contrast_on_colorful_badge() {
        let mut src = Pixmap::new(32, 32).unwrap();
        let cx = 15.5_f32;
        let cy = 15.5_f32;
        for y in 0..32u32 {
            for x in 0..32u32 {
                let dx = x as f32 - cx;
                let dy = y as f32 - cy;
                let o = ((y * 32 + x) * 4) as usize;
                if dx * dx + dy * dy <= 14.0 * 14.0 {
                    // White cross glyph in the middle of a solid blue circle
                    let in_cross = (dx.abs() <= 2.2 && dy.abs() <= 8.0)
                        || (dy.abs() <= 2.2 && dx.abs() <= 8.0);
                    if in_cross {
                        src.data_mut()[o..o + 4].copy_from_slice(&[255, 255, 255, 255]);
                    } else {
                        src.data_mut()[o..o + 4].copy_from_slice(&[26, 115, 232, 255]);
                    }
                }
            }
        }
        let fg = Color::from_rgba8(245, 248, 255, 255);
        let out = render_menubar_tray_icon(&src, 16, fg, None, TrayIconStyle::AutoMono);
        // Corners remain transparent
        assert_eq!(out.data()[3], 0);
        // Center of white cross glyph has high alpha
        let glyph_a = out.data()[((8 * 16 + 8) * 4 + 3) as usize];
        // Blue circle body pixel away from cross has lower, distinct alpha
        let body_a = out.data()[((4 * 16 + 4) * 4 + 3) as usize];
        assert!(body_a > 40, "expected badge body to stay visible, got {body_a}");
        assert!(glyph_a > 220, "expected inner glyph to stay strong, got {glyph_a}");
        assert!(
            glyph_a.saturating_sub(body_a) >= 80,
            "expected clear contrast between glyph ({glyph_a}) and body ({body_a})"
        );
    }

    #[test]
    fn menubar_tray_icon_original_preserves_colors_and_shadow() {
        let mut src = Pixmap::new(16, 16).unwrap();
        let o = ((4 * 16 + 4) * 4) as usize;
        src.data_mut()[o..o + 4].copy_from_slice(&[220, 40, 40, 255]);
        let out = render_menubar_tray_icon(
            &src,
            16,
            Color::from_rgba8(255, 255, 255, 255),
            Some(Color::from_rgba8(0, 0, 0, 128)),
            TrayIconStyle::Original,
        );
        assert_eq!(&out.data()[o..o + 4], &[220, 40, 40, 255]);
        // Shadow offset (0, 1px)
        let sh_o = ((5 * 16 + 4) * 4) as usize;
        assert!(out.data()[sh_o + 3] > 0);
        assert_eq!(out.data()[sh_o], 0);
    }
}
