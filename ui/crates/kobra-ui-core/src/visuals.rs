use crate::model::ThumbnailKind;
use qrcode::QrCode;
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};

#[derive(Debug, Clone, Copy)]
pub enum VisualTheme {
    AtelierLight,
    AtelierDark,
    TelemetryDark,
    KineticDark,
}

fn blend_pixel(buf: &mut [u8], w: usize, h: usize, x: i32, y: i32, r: u8, g: u8, b: u8, a: u8) {
    if x < 0 || y < 0 || x >= w as i32 || y >= h as i32 || a == 0 {
        return;
    }
    let idx = (y as usize * w + x as usize) * 4;
    if a == 255 {
        buf[idx] = r;
        buf[idx + 1] = g;
        buf[idx + 2] = b;
        buf[idx + 3] = 255;
        return;
    }
    let alpha = a as f32 / 255.0;
    let inv = 1.0 - alpha;
    buf[idx] = (r as f32 * alpha + buf[idx] as f32 * inv) as u8;
    buf[idx + 1] = (g as f32 * alpha + buf[idx + 1] as f32 * inv) as u8;
    buf[idx + 2] = (b as f32 * alpha + buf[idx + 2] as f32 * inv) as u8;
    buf[idx + 3] = 255;
}

fn fill_rect(
    buf: &mut [u8],
    w: usize,
    h: usize,
    x0: i32,
    y0: i32,
    rw: i32,
    rh: i32,
    color: [u8; 4],
) {
    for y in y0.max(0)..(y0 + rh).min(h as i32) {
        for x in x0.max(0)..(x0 + rw).min(w as i32) {
            blend_pixel(buf, w, h, x, y, color[0], color[1], color[2], color[3]);
        }
    }
}

fn draw_line_aa(
    buf: &mut [u8],
    w: usize,
    h: usize,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    thickness: f32,
    color: [u8; 4],
) {
    let min_x = (x0.min(x1) - thickness - 1.0).floor().max(0.0) as i32;
    let max_x = (x0.max(x1) + thickness + 1.0).ceil().min((w - 1) as f32) as i32;
    let min_y = (y0.min(y1) - thickness - 1.0).floor().max(0.0) as i32;
    let max_y = (y0.max(y1) + thickness + 1.0).ceil().min((h - 1) as f32) as i32;

    let dx = x1 - x0;
    let dy = y1 - y0;
    let len_sq = dx * dx + dy * dy;

    for y in min_y..=max_y {
        for x in min_x..=max_x {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            let t = if len_sq > 1e-5 {
                (((px - x0) * dx + (py - y0) * dy) / len_sq).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let cx = x0 + t * dx;
            let cy = y0 + t * dy;
            let dist = ((px - cx).powi(2) + (py - cy).powi(2)).sqrt();
            let cov = (thickness * 0.5 + 0.6 - dist).clamp(0.0, 1.0);
            if cov > 0.01 {
                let a = (color[3] as f32 * cov) as u8;
                blend_pixel(buf, w, h, x, y, color[0], color[1], color[2], a);
            }
        }
    }
}

fn fill_polygon(
    buf: &mut [u8],
    w: usize,
    h: usize,
    pts: &[(f32, f32)],
    color: [u8; 4],
) {
    if pts.len() < 3 {
        return;
    }
    let min_y = pts
        .iter()
        .map(|p| p.1)
        .fold(f32::MAX, f32::min)
        .floor()
        .max(0.0) as i32;
    let max_y = pts
        .iter()
        .map(|p| p.1)
        .fold(f32::MIN, f32::max)
        .ceil()
        .min((h - 1) as f32) as i32;

    let mut xs = Vec::with_capacity(pts.len());
    for y in min_y..=max_y {
        let fy = y as f32 + 0.5;
        xs.clear();
        for i in 0..pts.len() {
            let (x1, y1) = pts[i];
            let (x2, y2) = pts[(i + 1) % pts.len()];
            if (y1 <= fy && y2 > fy) || (y2 <= fy && y1 > fy) {
                let t = (fy - y1) / (y2 - y1);
                xs.push(x1 + t * (x2 - x1));
            }
        }
        xs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        for pair in xs.chunks(2) {
            if pair.len() == 2 {
                let x_start = pair[0].floor().max(0.0) as i32;
                let x_end = pair[1].ceil().min((w - 1) as f32) as i32;
                for x in x_start..=x_end {
                    blend_pixel(buf, w, h, x, y, color[0], color[1], color[2], color[3]);
                }
            }
        }
    }
}

/// Isometric 3D box primitive (top, left, right faces) for crisp procedural G-code previews.
fn draw_iso_box(
    buf: &mut [u8],
    w: usize,
    h: usize,
    cx: f32,
    cy: f32,
    scale: f32,
    x0: f32,
    y0: f32,
    z0: f32,
    dx: f32,
    dy: f32,
    dz: f32,
    base: [u8; 3],
) {
    let proj = |x: f32, y: f32, z: f32| -> (f32, f32) {
        let sx = cx + (x - y) * 0.866 * scale;
        let sy = cy + (x + y) * 0.45 * scale - z * scale;
        (sx, sy)
    };

    let p000 = proj(x0, y0, z0);
    let p100 = proj(x0 + dx, y0, z0);
    let p110 = proj(x0 + dx, y0 + dy, z0);
    let p010 = proj(x0, y0 + dy, z0);

    let p001 = proj(x0, y0, z0 + dz);
    let p101 = proj(x0 + dx, y0, z0 + dz);
    let p111 = proj(x0 + dx, y0 + dy, z0 + dz);
    let p011 = proj(x0, y0 + dy, z0 + dz);

    let shade = |f: f32| -> [u8; 4] {
        [
            (base[0] as f32 * f).clamp(0.0, 255.0) as u8,
            (base[1] as f32 * f).clamp(0.0, 255.0) as u8,
            (base[2] as f32 * f).clamp(0.0, 255.0) as u8,
            255,
        ]
    };

    // Left visible face (y = y0 + dy)
    fill_polygon(buf, w, h, &[p010, p110, p111, p011], shade(0.74));
    // Right visible face (x = x0 + dx)
    fill_polygon(buf, w, h, &[p100, p110, p111, p101], shade(0.58));
    // Top face (z = z0 + dz)
    fill_polygon(buf, w, h, &[p001, p101, p111, p011], shade(1.06));

    // Crisp rim highlight on top edges
    let rim = shade(1.25);
    draw_line_aa(buf, w, h, p001.0, p001.1, p101.0, p101.1, 0.9, [rim[0], rim[1], rim[2], 140]);
    draw_line_aa(buf, w, h, p001.0, p001.1, p011.0, p011.1, 0.9, [rim[0], rim[1], rim[2], 140]);
    let _ = p000;
}

/// Generate a shaded isometric 3D G-code thumbnail preview.
pub fn render_thumbnail(kind: ThumbnailKind, theme: VisualTheme, size: u32) -> Image {
    let w = size as usize;
    let h = size as usize;
    let mut raw = vec![0u8; w * h * 4];

    let (bg_top, bg_bot, grid_col) = match theme {
        VisualTheme::AtelierLight => ([241, 236, 226], [229, 221, 208], [186, 177, 162, 110]),
        VisualTheme::AtelierDark => ([28, 33, 44], [17, 20, 28], [62, 73, 96, 130]),
        VisualTheme::TelemetryDark => ([16, 24, 34], [10, 15, 22], [44, 72, 102, 120]),
        VisualTheme::KineticDark => ([30, 33, 50], [20, 22, 34], [76, 82, 118, 110]),
    };

    for y in 0..h {
        let t = y as f32 / (h.max(1) - 1) as f32;
        let r = (bg_top[0] as f32 * (1.0 - t) + bg_bot[0] as f32 * t) as u8;
        let g = (bg_top[1] as f32 * (1.0 - t) + bg_bot[1] as f32 * t) as u8;
        let b = (bg_top[2] as f32 * (1.0 - t) + bg_bot[2] as f32 * t) as u8;
        for x in 0..w {
            let idx = (y * w + x) * 4;
            raw[idx] = r;
            raw[idx + 1] = g;
            raw[idx + 2] = b;
            raw[idx + 3] = 255;
        }
    }

    let cx = w as f32 * 0.50;
    let cy = h as f32 * 0.68;
    let s = size as f32 * 0.14;

    // Build plate isometric grid
    for i in -2..=2 {
        let fi = i as f32;
        let p1 = (cx + (fi - (-2.0)) * 0.866 * s, cy + (fi + (-2.0)) * 0.45 * s);
        let p2 = (cx + (fi - 2.0) * 0.866 * s, cy + (fi + 2.0) * 0.45 * s);
        draw_line_aa(&mut raw, w, h, p1.0, p1.1, p2.0, p2.1, 0.8, grid_col);
        let q1 = (cx + ((-2.0) - fi) * 0.866 * s, cy + ((-2.0) + fi) * 0.45 * s);
        let q2 = (cx + (2.0 - fi) * 0.866 * s, cy + (2.0 + fi) * 0.45 * s);
        draw_line_aa(&mut raw, w, h, q1.0, q1.1, q2.0, q2.1, 0.8, grid_col);
    }

    match kind {
        ThumbnailKind::Benchy => {
            let c = [234, 96, 48];
            // Hull
            draw_iso_box(&mut raw, w, h, cx, cy, s, -1.4, -0.7, 0.0, 2.5, 1.4, 0.65, c);
            // Bow prow
            draw_iso_box(&mut raw, w, h, cx, cy, s, 0.9, -0.5, 0.15, 0.7, 1.0, 0.7, [242, 114, 64]);
            // Cabin
            draw_iso_box(&mut raw, w, h, cx, cy, s, -0.75, -0.55, 0.65, 1.15, 1.1, 1.05, [224, 84, 38]);
            // Cabin roof
            draw_iso_box(&mut raw, w, h, cx, cy, s, -0.85, -0.62, 1.70, 1.35, 1.24, 0.20, [248, 128, 82]);
            // Smokestack
            draw_iso_box(&mut raw, w, h, cx, cy, s, -0.35, -0.18, 1.90, 0.36, 0.36, 0.75, [216, 76, 32]);
        }
        ThumbnailKind::CalibrationCube => {
            let c = [52, 152, 235];
            draw_iso_box(&mut raw, w, h, cx, cy, s, -1.0, -1.0, 0.0, 2.0, 2.0, 2.0, c);
            // Recessed top relief emblem
            draw_iso_box(&mut raw, w, h, cx, cy, s, -0.45, -0.45, 2.0, 0.9, 0.9, 0.12, [96, 186, 252]);
        }
        ThumbnailKind::FanDuct => {
            let c = [36, 186, 156];
            draw_iso_box(&mut raw, w, h, cx, cy, s, -1.2, -1.1, 0.0, 2.4, 0.6, 0.55, c);
            draw_iso_box(&mut raw, w, h, cx, cy, s, -1.2, 0.5, 0.0, 2.4, 0.6, 0.55, c);
            draw_iso_box(&mut raw, w, h, cx, cy, s, -1.2, -1.1, 0.55, 1.1, 2.2, 1.35, [28, 162, 136]);
            draw_iso_box(&mut raw, w, h, cx, cy, s, -0.9, -0.55, 1.90, 0.9, 1.1, 0.55, [54, 210, 180]);
        }
        ThumbnailKind::CableChain => {
            let c = [148, 114, 242];
            for i in 0..3 {
                let o = -1.45 + i as f32 * 0.95;
                draw_iso_box(&mut raw, w, h, cx, cy, s, o, -0.55, 0.0, 0.78, 1.1, 0.68, c);
                draw_iso_box(&mut raw, w, h, cx, cy, s, o + 0.15, -0.35, 0.68, 0.48, 0.7, 0.18, [176, 148, 252]);
            }
        }
        ThumbnailKind::Dragon => {
            let c = [240, 174, 42];
            let segs = [(-1.5, -0.8, 0.55), (-0.8, -0.2, 0.75), (-0.1, 0.4, 0.9), (0.6, 0.1, 1.1), (1.1, -0.6, 0.75)];
            for (x, y, h_seg) in segs {
                draw_iso_box(&mut raw, w, h, cx, cy, s, x, y, 0.0, 0.62, 0.62, h_seg, c);
                draw_iso_box(&mut raw, w, h, cx, cy, s, x + 0.15, y + 0.15, h_seg, 0.3, 0.3, 0.28, [252, 206, 92]);
            }
        }
        ThumbnailKind::Gridfinity => {
            let c = [64, 176, 118];
            draw_iso_box(&mut raw, w, h, cx, cy, s, -1.4, -1.0, 0.0, 2.8, 2.0, 0.3, [48, 146, 96]);
            draw_iso_box(&mut raw, w, h, cx, cy, s, -1.3, -0.9, 0.3, 2.6, 1.8, 1.1, c);
            // Divider rib
            draw_iso_box(&mut raw, w, h, cx, cy, s, -0.1, -0.8, 1.4, 0.2, 1.6, 0.15, [104, 214, 152]);
        }
        ThumbnailKind::SpoolHolder => {
            let c = [226, 98, 128];
            draw_iso_box(&mut raw, w, h, cx, cy, s, -1.2, -0.9, 0.0, 2.4, 1.8, 0.35, c);
            draw_iso_box(&mut raw, w, h, cx, cy, s, -0.35, -0.75, 0.35, 0.7, 0.5, 1.8, [212, 82, 114]);
            draw_iso_box(&mut raw, w, h, cx, cy, s, -0.35, -0.25, 1.65, 0.7, 1.2, 0.45, [242, 126, 152]);
        }
    }

    let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(size, size);
    buffer.make_mut_bytes().copy_from_slice(&raw);
    Image::from_rgba8(buffer)
}

/// Generate a real scannable QR code pixel buffer for the Mainsail URL.
pub fn render_qr_code(url: &str, size: u32, fg: [u8; 3], bg: [u8; 3]) -> Image {
    let code = QrCode::new(url.as_bytes()).unwrap_or_else(|_| QrCode::new(b"http://192.168.3.45/").unwrap());
    let modules = code.width();
    let quiet = 2usize;
    let total = modules + quiet * 2;

    let w = size as usize;
    let h = size as usize;
    let mut raw = vec![0u8; w * h * 4];

    for y in 0..h {
        let my = y * total / h;
        for x in 0..w {
            let mx = x * total / w;
            let is_dark = if mx >= quiet && mx < quiet + modules && my >= quiet && my < quiet + modules {
                code[(mx - quiet, my - quiet)] == qrcode::Color::Dark
            } else {
                false
            };
            let c = if is_dark { fg } else { bg };
            let idx = (y * w + x) * 4;
            raw[idx] = c[0];
            raw[idx + 1] = c[1];
            raw[idx + 2] = c[2];
            raw[idx + 3] = 255;
        }
    }

    let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(size, size);
    buffer.make_mut_bytes().copy_from_slice(&raw);
    Image::from_rgba8(buffer)
}

fn lerp_rgb(a: [u8; 3], b: [u8; 3], t: f32) -> [u8; 3] {
    let t = t.clamp(0.0, 1.0);
    [
        (a[0] as f32 + (b[0] as f32 - a[0] as f32) * t) as u8,
        (a[1] as f32 + (b[1] as f32 - a[1] as f32) * t) as u8,
        (a[2] as f32 + (b[2] as f32 - a[2] as f32) * t) as u8,
    ]
}

/// Bilinearly interpolated 5x5 Bed Mesh topographical heatmap with contour lines & probe dots.
pub fn render_bed_mesh_heatmap(
    grid: &[[f32; 5]; 5],
    loaded: bool,
    probed_points: Option<u8>,
    width: u32,
    height: u32,
    theme: VisualTheme,
) -> Image {
    let w = width as usize;
    let h = height as usize;
    let mut raw = vec![0u8; w * h * 4];

    let empty_bg = match theme {
        VisualTheme::AtelierLight => [234, 228, 217],
        VisualTheme::AtelierDark => [18, 22, 30],
        VisualTheme::TelemetryDark => [15, 22, 32],
        VisualTheme::KineticDark => [28, 31, 46],
    };

    if !loaded && probed_points.is_none() {
        for y in 0..h {
            for x in 0..w {
                let idx = (y * w + x) * 4;
                raw[idx] = empty_bg[0];
                raw[idx + 1] = empty_bg[1];
                raw[idx + 2] = empty_bg[2];
                raw[idx + 3] = 255;
            }
        }
        // Subtle dashed diagonal empty grid
        for i in 1..5 {
            let gx = (i * w / 5) as f32;
            let gy = (i * h / 5) as f32;
            draw_line_aa(&mut raw, w, h, gx, 0.0, gx, h as f32, 1.0, [120, 128, 140, 70]);
            draw_line_aa(&mut raw, w, h, 0.0, gy, w as f32, gy, 1.0, [120, 128, 140, 70]);
        }
        let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(width, height);
        buffer.make_mut_bytes().copy_from_slice(&raw);
        return Image::from_rgba8(buffer);
    }

    let pad = 8usize;
    let iw = (w - pad * 2).max(1);
    let ih = (h - pad * 2).max(1);

    // Fill outer frame
    for y in 0..h {
        for x in 0..w {
            let idx = (y * w + x) * 4;
            raw[idx] = empty_bg[0];
            raw[idx + 1] = empty_bg[1];
            raw[idx + 2] = empty_bg[2];
            raw[idx + 3] = 255;
        }
    }

    // Auto-scale heatmap to actual bed deviation (at least +-0.20 mm) so real
    // tilted beds (e.g. -0.62..+0.73 mm on Kobra 2 Pro) show crisp topography.
    let mut max_abs = 0.20f32;
    for row in grid {
        for &v in row {
            if v.abs() > max_abs {
                max_abs = v.abs();
            }
        }
    }
    let c_low = [52, 134, 242];
    let c_mid = [46, 211, 140];
    let c_high = [255, 107, 53];

    for py in 0..ih {
        let fy = (py as f32 / (ih - 1).max(1) as f32) * 4.0;
        let y0 = (fy.floor() as usize).min(3);
        let ty = fy - y0 as f32;
        for px in 0..iw {
            let fx = (px as f32 / (iw - 1).max(1) as f32) * 4.0;
            let x0 = (fx.floor() as usize).min(3);
            let tx = fx - x0 as f32;

            let v00 = grid[4 - y0][x0];
            let v10 = grid[4 - y0][x0 + 1];
            let v01 = grid[3 - y0][x0];
            let v11 = grid[3 - y0][x0 + 1];
            let top = v00 + (v10 - v00) * tx;
            let bot = v01 + (v11 - v01) * tx;
            let val = top + (bot - top) * ty;

            let norm = ((val + max_abs) / (2.0 * max_abs)).clamp(0.0, 1.0);
            let mut rgb = if norm < 0.5 {
                lerp_rgb(c_low, c_mid, norm * 2.0)
            } else {
                lerp_rgb(c_mid, c_high, (norm - 0.5) * 2.0)
            };

            // Subtle topographic contour lines every 0.05 mm
            let contour_phase = ((val + 1.0) / 0.05).fract();
            if contour_phase < 0.06 || contour_phase > 0.94 {
                rgb = lerp_rgb(rgb, [255, 255, 255], 0.24);
            }

            let idx = ((py + pad) * w + (px + pad)) * 4;
            raw[idx] = rgb[0];
            raw[idx + 1] = rgb[1];
            raw[idx + 2] = rgb[2];
            raw[idx + 3] = 255;
        }
    }

    // Draw 5x5 LeviQ 2.0 probe grid markers
    for r in 0..5 {
        for c in 0..5 {
            let pt_idx = (r * 5 + c) as u8;
            let gx = pad as i32 + (c * iw / 4) as i32;
            let gy = pad as i32 + ((4 - r) * ih / 4) as i32;
            let probed = probed_points.map(|p| pt_idx < p).unwrap_or(true);
            let is_current = probed_points.map(|p| pt_idx == p).unwrap_or(false);
            let dot_col = if is_current {
                [255, 240, 80, 255]
            } else if probed {
                [255, 255, 255, 220]
            } else {
                [20, 24, 30, 150]
            };
            let r_px = if is_current { 3 } else { 2 };
            fill_rect(&mut raw, w, h, gx - r_px, gy - r_px, r_px * 2 + 1, r_px * 2 + 1, dot_col);
        }
    }

    let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(width, height);
    buffer.make_mut_bytes().copy_from_slice(&raw);
    Image::from_rgba8(buffer)
}

/// Live dual-channel temperature history chart (Extruder + Bed + target reference lines).
pub fn render_thermal_chart(
    ext_hist: &[f32],
    bed_hist: &[f32],
    ext_target: f32,
    bed_target: f32,
    width: u32,
    height: u32,
    theme: VisualTheme,
) -> Image {
    let w = width as usize;
    let h = height as usize;
    let mut raw = vec![0u8; w * h * 4];

    let (bg, grid_col, ext_col, bed_col) = match theme {
        VisualTheme::AtelierLight => (
            [250, 247, 242],
            [222, 214, 200, 160],
            [232, 84, 30, 255],
            [37, 99, 235, 255],
        ),
        VisualTheme::AtelierDark => (
            [16, 19, 25],
            [38, 46, 61, 180],
            [255, 107, 53, 255],
            [76, 154, 255, 255],
        ),
        VisualTheme::TelemetryDark => (
            [13, 19, 28],
            [32, 46, 64, 180],
            [255, 149, 0, 255],
            [0, 212, 255, 255],
        ),
        VisualTheme::KineticDark => (
            [24, 26, 38],
            [48, 52, 74, 170],
            [255, 107, 74, 255],
            [20, 184, 166, 255],
        ),
    };

    for y in 0..h {
        for x in 0..w {
            let idx = (y * w + x) * 4;
            raw[idx] = bg[0];
            raw[idx + 1] = bg[1];
            raw[idx + 2] = bg[2];
            raw[idx + 3] = 255;
        }
    }

    let max_temp = 260.0f32;
    let pad_x = 4.0f32;
    let pad_y = 5.0f32;
    let plot_w = (w as f32 - pad_x * 2.0).max(1.0);
    let plot_h = (h as f32 - pad_y * 2.0).max(1.0);

    let y_for = |t: f32| -> f32 { pad_y + plot_h * (1.0 - (t / max_temp).clamp(0.0, 1.0)) };

    // Horizontal reference grid lines (50, 100, 150, 200, 250 C)
    for step in [50.0, 100.0, 150.0, 200.0, 250.0] {
        let gy = y_for(step);
        draw_line_aa(&mut raw, w, h, pad_x, gy, pad_x + plot_w, gy, 0.8, grid_col);
    }

    // Target dashed lines
    for (target, col) in [(ext_target, ext_col), (bed_target, bed_col)] {
        if target > 1.0 {
            let ty = y_for(target);
            let mut x = pad_x;
            while x < pad_x + plot_w {
                let x2 = (x + 5.0).min(pad_x + plot_w);
                draw_line_aa(&mut raw, w, h, x, ty, x2, ty, 1.0, [col[0], col[1], col[2], 125]);
                x += 9.0;
            }
        }
    }

    // Curves
    let draw_series = |raw: &mut [u8], data: &[f32], col: [u8; 4]| {
        if data.len() < 2 {
            return;
        }
        let n = data.len();
        for i in 0..(n - 1) {
            let x0 = pad_x + (i as f32 / (n - 1) as f32) * plot_w;
            let y0 = y_for(data[i]);
            let x1 = pad_x + ((i + 1) as f32 / (n - 1) as f32) * plot_w;
            let y1 = y_for(data[i + 1]);
            draw_line_aa(raw, w, h, x0, y0, x1, y1, 1.8, col);
        }
    };

    draw_series(&mut raw, bed_hist, bed_col);
    draw_series(&mut raw, ext_hist, ext_col);

    let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(width, height);
    buffer.make_mut_bytes().copy_from_slice(&raw);
    Image::from_rgba8(buffer)
}

/// Anti-aliased radial arc progress gauge (used in Telemetry cockpit PFD & Kinetic focal stage).
pub fn render_radial_gauge(
    progress: f32,
    size: u32,
    thickness: f32,
    track_col: [u8; 4],
    fill_col: [u8; 4],
    bg_col: [u8; 4],
) -> Image {
    let w = size as usize;
    let h = size as usize;
    let mut raw = vec![0u8; w * h * 4];
    for i in 0..(w * h) {
        raw[i * 4] = bg_col[0];
        raw[i * 4 + 1] = bg_col[1];
        raw[i * 4 + 2] = bg_col[2];
        raw[i * 4 + 3] = bg_col[3];
    }

    let cx = w as f32 * 0.5;
    let cy = h as f32 * 0.5;
    let radius = (size as f32 * 0.5) - thickness * 0.5 - 2.0;
    let p = progress.clamp(0.0, 1.0);
    let tau = std::f32::consts::TAU;
    let start_angle = -std::f32::consts::FRAC_PI_2; // 12 o'clock

    for y in 0..h {
        for x in 0..w {
            let dx = x as f32 + 0.5 - cx;
            let dy = y as f32 + 0.5 - cy;
            let dist = (dx * dx + dy * dy).sqrt();
            let ring_dist = (dist - radius).abs();
            let cov = (thickness * 0.5 + 0.7 - ring_dist).clamp(0.0, 1.0);
            if cov > 0.01 {
                let mut angle = dy.atan2(dx) - start_angle;
                if angle < 0.0 {
                    angle += tau;
                }
                let frac = angle / tau;
                let col = if frac <= p && p > 0.001 {
                    fill_col
                } else {
                    track_col
                };
                let a = (col[3] as f32 * cov) as u8;
                blend_pixel(&mut raw, w, h, x as i32, y as i32, col[0], col[1], col[2], a);
            }
        }
    }

    let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(width_or_size(size), size);
    buffer.make_mut_bytes().copy_from_slice(&raw);
    Image::from_rgba8(buffer)
}

fn width_or_size(s: u32) -> u32 {
    s
}

/// Decode a real PNG thumbnail (e.g. from Moonraker G-code metadata) into a Slint Image.
pub fn decode_png_thumbnail(bytes: &[u8]) -> Option<Image> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0u8; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).ok()?;
    let w = info.width;
    let h = info.height;
    let data = &buf[..info.buffer_size()];
    let mut rgba = vec![0u8; (w * h * 4) as usize];
    match info.color_type {
        png::ColorType::Rgba => {
            if data.len() == rgba.len() {
                rgba.copy_from_slice(data);
            } else {
                return None;
            }
        }
        png::ColorType::Rgb => {
            for (i, chunk) in data.chunks_exact(3).enumerate() {
                rgba[i * 4] = chunk[0];
                rgba[i * 4 + 1] = chunk[1];
                rgba[i * 4 + 2] = chunk[2];
                rgba[i * 4 + 3] = 255;
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for (i, chunk) in data.chunks_exact(2).enumerate() {
                rgba[i * 4] = chunk[0];
                rgba[i * 4 + 1] = chunk[0];
                rgba[i * 4 + 2] = chunk[0];
                rgba[i * 4 + 3] = chunk[1];
            }
        }
        png::ColorType::Grayscale => {
            for (i, &g) in data.iter().enumerate() {
                rgba[i * 4] = g;
                rgba[i * 4 + 1] = g;
                rgba[i * 4 + 2] = g;
                rgba[i * 4 + 3] = 255;
            }
        }
        _ => return None,
    }
    let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(w, h);
    buffer.make_mut_bytes().copy_from_slice(&rgba);
    Some(Image::from_rgba8(buffer))
}
