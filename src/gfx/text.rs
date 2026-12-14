use fontdue::{Font, FontSettings, Metrics};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use tiny_skia::{Color, Pixmap};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FontKind {
    Regular,
    Medium,
    Bold,
    Icons,
}

struct FontSet {
    regular: Font,
    medium: Font,
    bold: Font,
    icons: Option<Font>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct GlyphKey {
    ch: char,
    px_tenths: u32,
    kind: FontKind,
}

struct CachedGlyph {
    metrics: Metrics,
    bitmap: Vec<u8>,
}

static FONTS: OnceLock<FontSet> = OnceLock::new();
static GLYPH_CACHE: OnceLock<Mutex<HashMap<GlyphKey, CachedGlyph>>> = OnceLock::new();

fn resolve_font_candidates(names: &[&str]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let user_fonts = PathBuf::from(local)
            .join("Microsoft")
            .join("Windows")
            .join("Fonts");
        for name in names {
            out.push(user_fonts.join(name));
        }
    }
    let sys_fonts = PathBuf::from(r"C:\Windows\Fonts");
    for name in names {
        out.push(sys_fonts.join(name));
    }
    out
}

fn load_font(names: &[&str]) -> Option<Font> {
    for p in resolve_font_candidates(names) {
        if let Ok(bytes) = fs::read(&p) {
            if let Ok(font) = Font::from_bytes(bytes, FontSettings::default()) {
                return Some(font);
            }
        }
    }
    None
}

fn fonts() -> &'static FontSet {
    FONTS.get_or_init(|| {
        let regular = load_font(&["Geist-Regular.ttf", "segoeui.ttf", "arial.ttf"])
            .expect("Failed to load regular system font");

        let medium = load_font(&[
            "Geist-Medium.ttf",
            "Geist-Regular.ttf",
            "segoeui.ttf",
            "arial.ttf",
        ])
        .unwrap_or_else(|| {
            load_font(&["segoeui.ttf", "arial.ttf"]).expect("Failed to load fallback font")
        });

        let bold = load_font(&[
            "Geist-SemiBold.ttf",
            "Geist-Bold.ttf",
            "segoeuib.ttf",
            "arialbd.ttf",
        ])
        .unwrap_or_else(|| {
            load_font(&["segoeui.ttf", "arial.ttf"]).expect("Failed to load fallback font")
        });

        let icons = load_font(&["SegoeIcons.ttf", "segmdl2.ttf"]);

        FontSet {
            regular,
            medium,
            bold,
            icons,
        }
    })
}

fn font_for(kind: FontKind) -> &'static Font {
    let fs = fonts();
    match kind {
        FontKind::Regular => &fs.regular,
        FontKind::Medium => &fs.medium,
        FontKind::Bold => &fs.bold,
        FontKind::Icons => fs.icons.as_ref().unwrap_or(&fs.regular),
    }
}

fn with_glyph<F, R>(ch: char, px: f32, kind: FontKind, f: F) -> R
where
    F: FnOnce(&CachedGlyph) -> R,
{
    let cache = GLYPH_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let key = GlyphKey {
        ch,
        px_tenths: (px * 10.0).round().max(1.0) as u32,
        kind,
    };
    let mut guard = cache.lock().unwrap();
    let entry = guard.entry(key).or_insert_with(|| {
        let font = font_for(kind);
        let (metrics, bitmap) = font.rasterize(ch, px);
        CachedGlyph { metrics, bitmap }
    });
    f(entry)
}

pub fn has_icons_font() -> bool {
    fonts().icons.is_some()
}

pub fn line_metrics(px: f32, kind: FontKind) -> (f32, f32) {
    let font = font_for(kind);
    if let Some(lm) = font.horizontal_line_metrics(px) {
        (lm.ascent, lm.new_line_size)
    } else {
        (px * 0.8, px * 1.2)
    }
}

/// Measures the width and height of a single line of text.
pub fn measure(text: &str, px: f32, kind: FontKind) -> (f32, f32) {
    let mut width = 0.0f32;
    for ch in text.chars() {
        width += with_glyph(ch, px, kind, |g| g.metrics.advance_width);
    }
    let (_, line_h) = line_metrics(px, kind);
    (width, line_h)
}

/// Draws text with top-left at `(x, y)` inside `pixmap`. Returns the advance width.
pub fn draw_text(pixmap: &mut Pixmap, text: &str, x: f32, y: f32, px: f32, kind: FontKind, color: Color) -> f32 {
    let (ascent, _) = line_metrics(px, kind);
    let baseline = y + ascent;
    let pw = pixmap.width() as i32;
    let ph = pixmap.height() as i32;
    let data = pixmap.data_mut();

    let tr = color.red() * 255.0;
    let tg = color.green() * 255.0;
    let tb = color.blue() * 255.0;
    let ta = color.alpha();

    let mut pen_x = x;
    for ch in text.chars() {
        let advance = with_glyph(ch, px, kind, |g| {
            let m = g.metrics;
            if m.width > 0 && m.height > 0 {
                let gx0 = pen_x.round() as i32 + m.xmin;
                let gy0 = baseline.round() as i32 - m.height as i32 - m.ymin;

                for row in 0..m.height {
                    let py = gy0 + row as i32;
                    if py < 0 || py >= ph {
                        continue;
                    }
                    let src_row = row * m.width;
                    let dst_row = (py * pw) as usize;
                    for col in 0..m.width {
                        let px_i = gx0 + col as i32;
                        if px_i < 0 || px_i >= pw {
                            continue;
                        }
                        let cov = g.bitmap[src_row + col];
                        if cov == 0 {
                            continue;
                        }
                        let alpha = (cov as f32 / 255.0) * ta;
                        let inv = 1.0 - alpha;
                        let idx = (dst_row + px_i as usize) * 4;

                        let dr = data[idx] as f32;
                        let dg = data[idx + 1] as f32;
                        let db = data[idx + 2] as f32;
                        let da = data[idx + 3] as f32;

                        data[idx] = (tr * alpha + dr * inv).round().clamp(0.0, 255.0) as u8;
                        data[idx + 1] = (tg * alpha + dg * inv).round().clamp(0.0, 255.0) as u8;
                        data[idx + 2] = (tb * alpha + db * inv).round().clamp(0.0, 255.0) as u8;
                        data[idx + 3] = (255.0 * alpha + da * inv).round().clamp(0.0, 255.0) as u8;
                    }
                }
            }
            m.advance_width
        });
        pen_x += advance;
    }

    pen_x - x
}

/// Draws text with a subtle drop shadow behind it, then returns the advance width.
#[allow(clippy::too_many_arguments)]
pub fn draw_text_shadow(
    pixmap: &mut Pixmap,
    text: &str,
    x: f32,
    y: f32,
    px: f32,
    kind: FontKind,
    color: Color,
    shadow: Color,
    dy: f32,
) -> f32 {
    let _ = draw_text(pixmap, text, x, y + dy, px, kind, shadow);
    draw_text(pixmap, text, x, y, px, kind, color)
}

/// Truncates `text` with `…` so its rendered width fits within `max_width`.
pub fn fit_ellipsis(text: &str, px: f32, kind: FontKind, max_width: f32) -> String {
    let (w, _) = measure(text, px, kind);
    if w <= max_width {
        return text.to_string();
    }
    let (ell_w, _) = measure("…", px, kind);
    if ell_w >= max_width {
        return String::new();
    }
    let mut out = String::new();
    let mut cur_w = 0.0f32;
    for ch in text.chars() {
        let cw = with_glyph(ch, px, kind, |g| g.metrics.advance_width);
        if cur_w + cw + ell_w > max_width {
            break;
        }
        out.push(ch);
        cur_w += cw;
    }
    out.push('…');
    out
}
