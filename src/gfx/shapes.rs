use tiny_skia::{Color, Paint, Path, PathBuilder, Pixmap, Transform};

/// Builds a rounded rectangle path.
pub fn rounded_rect(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<Path> {
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    let r = r.min(w * 0.5).min(h * 0.5).max(0.0);
    if r <= 0.01 {
        let mut pb = PathBuilder::new();
        pb.push_rect(tiny_skia::Rect::from_xywh(x, y, w, h)?);
        return pb.finish();
    }
    // Kappa for circular arc approximation with cubic Beziers
    let k = 0.552_284_8 * r;
    let x1 = x + w;
    let y1 = y + h;
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x1 - r, y);
    pb.cubic_to(x1 - r + k, y, x1, y + r - k, x1, y + r);
    pb.line_to(x1, y1 - r);
    pb.cubic_to(x1, y1 - r + k, x1 - r + k, y1, x1 - r, y1);
    pb.line_to(x + r, y1);
    pb.cubic_to(x + r - k, y1, x, y1 - r + k, x, y1 - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
    pb.finish()
}

/// Appends a smooth circular arc segment to `pb` from `start_deg` to `end_deg`.
pub fn add_circular_arc(
    pb: &mut PathBuilder,
    cx: f32,
    cy: f32,
    r: f32,
    start_deg: f32,
    end_deg: f32,
) {
    let steps = 18;
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let rad = (start_deg + (end_deg - start_deg) * t).to_radians();
        let px = cx + rad.cos() * r;
        let py = cy + rad.sin() * r;
        if i == 0 {
            pb.move_to(px, py);
        } else {
            pb.line_to(px, py);
        }
    }
}

/// Builds a circle path centered at `(cx, cy)` with radius `r`.
pub fn circle(cx: f32, cy: f32, r: f32) -> Option<Path> {
    PathBuilder::from_circle(cx, cy, r)
}

/// Builds a macOS-style superellipse (squircle, n ≈ 5) inside `(x, y, w, h)`.
#[allow(dead_code)]
pub fn squircle(x: f32, y: f32, w: f32, h: f32) -> Option<Path> {
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    let cx = x + w * 0.5;
    let cy = y + h * 0.5;
    let rx = w * 0.5;
    let ry = h * 0.5;
    let exp = 2.0 / 5.0; // superellipse n = 5
    let steps = 64;
    let mut pb = PathBuilder::new();
    for i in 0..steps {
        let t = (i as f32 / steps as f32) * std::f32::consts::TAU;
        let ct = t.cos();
        let st = t.sin();
        let px = cx + rx * ct.abs().powf(exp) * ct.signum();
        let py = cy + ry * st.abs().powf(exp) * st.signum();
        if i == 0 {
            pb.move_to(px, py);
        } else {
            pb.line_to(px, py);
        }
    }
    pb.close();
    pb.finish()
}

pub fn fill_path(pixmap: &mut Pixmap, path: &Path, color: Color) {
    let mut paint = Paint::default();
    paint.set_color(color);
    paint.anti_alias = true;
    pixmap.fill_path(
        path,
        &paint,
        tiny_skia::FillRule::Winding,
        Transform::identity(),
        None,
    );
}

pub fn stroke_path(pixmap: &mut Pixmap, path: &Path, color: Color, width: f32) {
    let mut paint = Paint::default();
    paint.set_color(color);
    paint.anti_alias = true;
    let stroke = tiny_skia::Stroke {
        width,
        ..Default::default()
    };
    pixmap.stroke_path(path, &paint, &stroke, Transform::identity(), None);
}

pub fn stroke_path_round(pixmap: &mut Pixmap, path: &Path, color: Color, width: f32) {
    let mut paint = Paint::default();
    paint.set_color(color);
    paint.anti_alias = true;
    let stroke = tiny_skia::Stroke {
        width,
        line_cap: tiny_skia::LineCap::Round,
        line_join: tiny_skia::LineJoin::Round,
        ..Default::default()
    };
    pixmap.stroke_path(path, &paint, &stroke, Transform::identity(), None);
}

/// Renders at 4x resolution and 4x4 box-filter downsamples into `dst` at `(dst_x, dst_y)`.
#[allow(dead_code)]
pub fn draw_ssaa_4x<F>(dst: &mut Pixmap, dst_x: i32, dst_y: i32, w: u32, h: u32, draw_fn: F)
where
    F: FnOnce(&mut Pixmap),
{
    draw_ssaa_4x_shadowed(dst, dst_x, dst_y, w, h, None, draw_fn);
}

/// Renders at 4x resolution, box-filter downsamples, and optionally draws a 1px drop shadow.
pub fn draw_ssaa_4x_shadowed<F>(
    dst: &mut Pixmap,
    dst_x: i32,
    dst_y: i32,
    w: u32,
    h: u32,
    shadow: Option<Color>,
    draw_fn: F,
) where
    F: FnOnce(&mut Pixmap),
{
    if w == 0 || h == 0 {
        return;
    }
    let Some(mut hi) = Pixmap::new(w * 4, h * 4) else {
        return;
    };
    draw_fn(&mut hi);

    let hi_w = (w * 4) as usize;
    let hi_data = hi.data();
    let mut down = vec![0u8; (w * h * 4) as usize];

    for y in 0..h as usize {
        for x in 0..w as usize {
            let mut sr: u32 = 0;
            let mut sg: u32 = 0;
            let mut sb: u32 = 0;
            let mut sa: u32 = 0;
            for sy in 0..4 {
                let row = ((y * 4 + sy) * hi_w + x * 4) * 4;
                for sx in 0..4 {
                    let o = row + sx * 4;
                    sr += hi_data[o] as u32;
                    sg += hi_data[o + 1] as u32;
                    sb += hi_data[o + 2] as u32;
                    sa += hi_data[o + 3] as u32;
                }
            }
            let a = ((sa + 8) / 16).min(255) as u8;
            let r = (((sr + 8) / 16).min(a as u32)) as u8;
            let g = (((sg + 8) / 16).min(a as u32)) as u8;
            let b = (((sb + 8) / 16).min(a as u32)) as u8;
            let idx = (y * w as usize + x) * 4;
            down[idx] = r;
            down[idx + 1] = g;
            down[idx + 2] = b;
            down[idx + 3] = a;
        }
    }

    let dw = dst.width() as i32;
    let dh = dst.height() as i32;
    let dst_data = dst.data_mut();

    if let Some(sh) = shadow {
        let sh_a = (sh.alpha() * 255.0).round() as u32;
        let sh_r = (sh.red() * 255.0).round() as u32;
        let sh_g = (sh.green() * 255.0).round() as u32;
        let sh_b = (sh.blue() * 255.0).round() as u32;
        for y in 0..h as i32 {
            let py = dst_y + y + 1;
            if py < 0 || py >= dh {
                continue;
            }
            for x in 0..w as i32 {
                let px = dst_x + x;
                if px < 0 || px >= dw {
                    continue;
                }
                let idx = ((y as usize) * (w as usize) + (x as usize)) * 4;
                let a = down[idx + 3] as u32;
                if a == 0 {
                    continue;
                }
                let sa = (a * sh_a + 127) / 255;
                let sr = (sh_r * sa + 127) / 255;
                let sg = (sh_g * sa + 127) / 255;
                let sb = (sh_b * sa + 127) / 255;
                let inv = 255 - sa;
                let di = ((py as usize) * (dw as usize) + (px as usize)) * 4;
                dst_data[di] = (sr + (dst_data[di] as u32 * inv + 127) / 255).min(255) as u8;
                dst_data[di + 1] = (sg + (dst_data[di + 1] as u32 * inv + 127) / 255).min(255) as u8;
                dst_data[di + 2] = (sb + (dst_data[di + 2] as u32 * inv + 127) / 255).min(255) as u8;
                dst_data[di + 3] = (sa + (dst_data[di + 3] as u32 * inv + 127) / 255).min(255) as u8;
            }
        }
    }

    for y in 0..h as i32 {
        let py = dst_y + y;
        if py < 0 || py >= dh {
            continue;
        }
        for x in 0..w as i32 {
            let px = dst_x + x;
            if px < 0 || px >= dw {
                continue;
            }
            let idx = ((y as usize) * (w as usize) + (x as usize)) * 4;
            let sr = down[idx] as u32;
            let sg = down[idx + 1] as u32;
            let sb = down[idx + 2] as u32;
            let sa = down[idx + 3] as u32;
            if sa == 0 {
                continue;
            }
            let inv = 255 - sa;
            let di = ((py as usize) * (dw as usize) + (px as usize)) * 4;
            dst_data[di] = (sr + (dst_data[di] as u32 * inv + 127) / 255).min(255) as u8;
            dst_data[di + 1] = (sg + (dst_data[di + 1] as u32 * inv + 127) / 255).min(255) as u8;
            dst_data[di + 2] = (sb + (dst_data[di + 2] as u32 * inv + 127) / 255).min(255) as u8;
            dst_data[di + 3] = (sa + (dst_data[di + 3] as u32 * inv + 127) / 255).min(255) as u8;
        }
    }
}

/// Renders a clean, flat, non-glossy translucent glass capsule pill.
pub fn draw_clear_glass_pill(
    pixmap: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    scale: f32,
) {
    if w <= 0.0 || h <= 0.0 {
        return;
    }

    // 1. Very subtle outer matte hairline so edges stay clean over bright backgrounds
    if let Some(outer) = rounded_rect(
        x - 0.5 * scale,
        y - 0.5 * scale,
        w + 1.0 * scale,
        h + 1.0 * scale,
        radius + 0.5 * scale,
    ) {
        stroke_path(pixmap, &outer, Color::from_rgba8(0, 0, 0, 24), 0.75 * scale);
    }

    // 2. Uniform, flat translucent glass fill + calm thin border
    if let Some(body) = rounded_rect(x, y, w, h, radius) {
        fill_path(pixmap, &body, Color::from_rgba8(245, 248, 252, 48));
        stroke_path(pixmap, &body, Color::from_rgba8(255, 255, 255, 92), 1.0 * scale);
    }
}
