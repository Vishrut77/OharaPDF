//! Pure-Rust, zero-dependency anti-aliased vector icon & UI primitive renderer.

use crate::toolbar::RectPx;

/// Direction for `draw_aa_chevron`.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChevronDir {
    Left,
    Right,
    Up,
    Down,
}

#[inline]
pub fn blend_pixel(buf: &mut [u32], stride: u32, x: u32, y: u32, color: u32, alpha: f32) {
    if alpha <= 0.0 {
        return;
    }
    let idx = y as usize * stride as usize + x as usize;
    let Some(dst) = buf.get_mut(idx) else { return };
    if alpha >= 0.999 {
        *dst = color & 0x00FF_FFFF;
        return;
    }
    let a = alpha.clamp(0.0, 1.0);
    let inv = 1.0 - a;
    let sr = ((color >> 16) & 0xFF) as f32;
    let sg = ((color >> 8) & 0xFF) as f32;
    let sb = (color & 0xFF) as f32;
    let dr = ((*dst >> 16) & 0xFF) as f32;
    let dg = ((*dst >> 8) & 0xFF) as f32;
    let db = (*dst & 0xFF) as f32;
    let r = (dr * inv + sr * a).round() as u32;
    let g = (dg * inv + sg * a).round() as u32;
    let b = (db * inv + sb * a).round() as u32;
    *dst = (r << 16) | (g << 8) | b;
}

#[inline]
fn bounds_with_clip(win_w: u32, win_h: u32, clip: Option<RectPx>) -> (u32, u32, u32, u32) {
    match clip {
        Some(c) => (
            c.x.min(win_w),
            c.y.min(win_h),
            (c.x.saturating_add(c.w)).min(win_w),
            (c.y.saturating_add(c.h)).min(win_h),
        ),
        None => (0, 0, win_w, win_h),
    }
}

#[inline]
fn sd_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let vx = bx - ax;
    let vy = by - ay;
    let wx = px - ax;
    let wy = py - ay;
    let len2 = vx * vx + vy * vy;
    let t = if len2 <= 1e-6 { 0.0 } else { ((wx * vx + wy * vy) / len2).clamp(0.0, 1.0) };
    (wx - t * vx).hypot(wy - t * vy)
}

#[inline]
pub fn rounded_box_sd(px: f32, py: f32, r: RectPx, rad: f32) -> f32 {
    let rad = rad.min(r.w as f32 * 0.5).min(r.h as f32 * 0.5).max(0.0);
    let cx = r.x as f32 + r.w as f32 * 0.5;
    let cy = r.y as f32 + r.h as f32 * 0.5;
    let hx = r.w as f32 * 0.5 - rad;
    let hy = r.h as f32 * 0.5 - rad;
    let qx = (px - cx).abs() - hx;
    let qy = (py - cy).abs() - hy;
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - rad
}

#[inline]
fn sd_triangle(px: f32, py: f32, p0: (f32, f32), p1: (f32, f32), p2: (f32, f32)) -> f32 {
    let e0 = (p1.0 - p0.0, p1.1 - p0.1);
    let e1 = (p2.0 - p1.0, p2.1 - p1.1);
    let e2 = (p0.0 - p2.0, p0.1 - p2.1);

    let v0 = (px - p0.0, py - p0.1);
    let v1 = (px - p1.0, py - p1.1);
    let v2 = (px - p2.0, py - p2.1);

    let proj = |v: (f32, f32), e: (f32, f32)| -> (f32, f32) {
        let len2 = e.0 * e.0 + e.1 * e.1;
        let t = if len2 <= 1e-6 { 0.0 } else { ((v.0 * e.0 + v.1 * e.1) / len2).clamp(0.0, 1.0) };
        (v.0 - e.0 * t, v.1 - e.1 * t)
    };
    let pq0 = proj(v0, e0);
    let pq1 = proj(v1, e1);
    let pq2 = proj(v2, e2);

    let s = (e0.0 * e2.1 - e0.1 * e2.0).signum();
    let c0 = (pq0.0 * pq0.0 + pq0.1 * pq0.1, s * (v0.0 * e0.1 - v0.1 * e0.0));
    let c1 = (pq1.0 * pq1.0 + pq1.1 * pq1.1, s * (v1.0 * e1.1 - v1.1 * e1.0));
    let c2 = (pq2.0 * pq2.0 + pq2.1 * pq2.1, s * (v2.0 * e2.1 - v2.1 * e2.0));

    let best_d2 = c0.0.min(c1.0).min(c2.0);
    let best_s = c0.1.min(c1.1).min(c2.1);
    -best_d2.sqrt() * best_s.signum()
}

/// Fill an arbitrary floating-point rectangle with analytic edge anti-aliasing.
pub fn fill_aa_rect(buf: &mut [u32], win_w: u32, win_h: u32, x: f32, y: f32, w: f32, h: f32, color: u32) {
    if w <= 0.0 || h <= 0.0 || win_w == 0 || win_h == 0 {
        return;
    }
    let x0 = x.floor().max(0.0) as u32;
    let y0 = y.floor().max(0.0) as u32;
    let x1 = ((x + w).ceil().max(0.0) as u32).min(win_w);
    let y1 = ((y + h).ceil().max(0.0) as u32).min(win_h);
    let rx1 = x + w;
    let by1 = y + h;
    for py in y0..y1 {
        let cov_y = ((py as f32 + 1.0).min(by1) - (py as f32).max(y)).clamp(0.0, 1.0);
        if cov_y <= 0.0 {
            continue;
        }
        for px in x0..x1 {
            let cov_x = ((px as f32 + 1.0).min(rx1) - (px as f32).max(x)).clamp(0.0, 1.0);
            let a = cov_x * cov_y;
            if a > 0.0 {
                blend_pixel(buf, win_w, px, py, color, a);
            }
        }
    }
}

/// Fill a rounded rectangle with smooth 1px SDF anti-aliased corners.
pub fn fill_aa_rounded_rect(buf: &mut [u32], win_w: u32, win_h: u32, r: RectPx, rad: f32, color: u32) {
    if r.w == 0 || r.h == 0 || win_w == 0 || win_h == 0 {
        return;
    }
    let x0 = r.x.min(win_w);
    let y0 = r.y.min(win_h);
    let x1 = r.x.saturating_add(r.w).min(win_w);
    let y1 = r.y.saturating_add(r.h).min(win_h);
    let rad = rad.min(r.w as f32 * 0.5).min(r.h as f32 * 0.5).max(0.0);
    for py in y0..y1 {
        for px in x0..x1 {
            let sd = rounded_box_sd(px as f32 + 0.5, py as f32 + 0.5, r, rad);
            let a = (0.5 - sd).clamp(0.0, 1.0);
            if a > 0.0 {
                blend_pixel(buf, win_w, px, py, color, a);
            }
        }
    }
}

/// Fill a rounded rectangle with a crisp 1px AA border and inner fill.
pub fn fill_aa_rounded_rect_border(
    buf: &mut [u32],
    win_w: u32,
    win_h: u32,
    r: RectPx,
    rad: f32,
    fill: u32,
    border: u32,
) {
    fill_aa_rounded_rect(buf, win_w, win_h, r, rad, border);
    if r.w > 2 && r.h > 2 {
        let inner = RectPx { x: r.x + 1, y: r.y + 1, w: r.w - 2, h: r.h - 2 };
        fill_aa_rounded_rect(buf, win_w, win_h, inner, (rad - 1.0).max(0.0), fill);
    }
}

/// Draw a filled anti-aliased disc centered at `(cx, cy)`.
pub fn draw_aa_disc(buf: &mut [u32], win_w: u32, win_h: u32, cx: f32, cy: f32, radius: f32, color: u32) {
    if radius <= 0.0 || win_w == 0 || win_h == 0 {
        return;
    }
    let x0 = (cx - radius - 1.0).floor().max(0.0) as u32;
    let y0 = (cy - radius - 1.0).floor().max(0.0) as u32;
    let x1 = ((cx + radius + 1.5).ceil().max(0.0) as u32).min(win_w);
    let y1 = ((cy + radius + 1.5).ceil().max(0.0) as u32).min(win_h);
    for py in y0..y1 {
        for px in x0..x1 {
            let d = (px as f32 + 0.5 - cx).hypot(py as f32 + 0.5 - cy);
            let a = (radius + 0.5 - d).clamp(0.0, 1.0);
            if a > 0.0 {
                blend_pixel(buf, win_w, px, py, color, a);
            }
        }
    }
}

/// Draw a transparent-interior anti-aliased ring centered at `(cx, cy)`.
pub fn draw_aa_ring(
    buf: &mut [u32],
    win_w: u32,
    win_h: u32,
    cx: f32,
    cy: f32,
    radius: f32,
    stroke: f32,
    color: u32,
) {
    if radius <= 0.0 || stroke <= 0.0 || win_w == 0 || win_h == 0 {
        return;
    }
    let hw = stroke * 0.5;
    let outer = radius + hw;
    let x0 = (cx - outer - 1.0).floor().max(0.0) as u32;
    let y0 = (cy - outer - 1.0).floor().max(0.0) as u32;
    let x1 = ((cx + outer + 1.5).ceil().max(0.0) as u32).min(win_w);
    let y1 = ((cy + outer + 1.5).ceil().max(0.0) as u32).min(win_h);
    for py in y0..y1 {
        for px in x0..x1 {
            let d = (px as f32 + 0.5 - cx).hypot(py as f32 + 0.5 - cy);
            let sd = (d - radius).abs() - hw;
            let a = (0.5 - sd).clamp(0.0, 1.0);
            if a > 0.0 {
                blend_pixel(buf, win_w, px, py, color, a);
            }
        }
    }
}

/// Draw an anti-aliased line segment using a capsule SDF.
#[allow(clippy::too_many_arguments)]
#[allow(dead_code)]
pub fn draw_aa_line(
    buf: &mut [u32],
    win_w: u32,
    win_h: u32,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    width: f32,
    color: u32,
) {
    if width <= 0.0 || win_w == 0 || win_h == 0 {
        return;
    }
    let hw = width * 0.5;
    let pad = hw + 1.5;
    let bx0 = (x0.min(x1) - pad).floor().max(0.0) as u32;
    let by0 = (y0.min(y1) - pad).floor().max(0.0) as u32;
    let bx1 = ((x0.max(x1) + pad).ceil().max(0.0) as u32).min(win_w);
    let by1 = ((y0.max(y1) + pad).ceil().max(0.0) as u32).min(win_h);
    for py in by0..by1 {
        for px in bx0..bx1 {
            let sd = sd_segment(px as f32 + 0.5, py as f32 + 0.5, x0, y0, x1, y1) - hw;
            let a = (0.5 - sd).clamp(0.0, 1.0);
            if a > 0.0 {
                blend_pixel(buf, win_w, px, py, color, a);
            }
        }
    }
}

/// Draw an anti-aliased wavy stroke along `[x0, x0 + w]` centered at `cy`.
#[allow(clippy::too_many_arguments)]
pub fn draw_aa_wavy_line(
    buf: &mut [u32],
    win_w: u32,
    win_h: u32,
    x0: f32,
    cy: f32,
    w: f32,
    amp: f32,
    step: f32,
    width: f32,
    color: u32,
) {
    if w <= 0.0 || step <= 0.0 || win_w == 0 || win_h == 0 {
        return;
    }
    let mut pts = Vec::with_capacity((w / step).ceil() as usize + 2);
    pts.push((x0, cy));
    let mut x = step;
    let mut sign = -1.0f32;
    while x < w {
        pts.push((x0 + x, cy + sign * amp));
        sign = -sign;
        x += step;
    }
    pts.push((x0 + w, cy + sign * amp * 0.5));

    let hw = width * 0.5;
    let pad = hw + amp + 2.0;
    let bx0 = (x0 - pad).floor().max(0.0) as u32;
    let bx1 = ((x0 + w + pad).ceil().max(0.0) as u32).min(win_w);
    let by0 = (cy - pad).floor().max(0.0) as u32;
    let by1 = ((cy + pad).ceil().max(0.0) as u32).min(win_h);
    for py in by0..by1 {
        for px in bx0..bx1 {
            let fx = px as f32 + 0.5;
            let fy = py as f32 + 0.5;
            let mut min_d = f32::MAX;
            for seg in pts.windows(2) {
                let d = sd_segment(fx, fy, seg[0].0, seg[0].1, seg[1].0, seg[1].1);
                if d < min_d {
                    min_d = d;
                }
            }
            let a = (0.5 - (min_d - hw)).clamp(0.0, 1.0);
            if a > 0.0 {
                blend_pixel(buf, win_w, px, py, color, a);
            }
        }
    }
}

/// Draw a filled anti-aliased triangle with analytic edge coverage, optionally clipped.
#[allow(clippy::too_many_arguments)]
pub fn draw_aa_triangle(
    buf: &mut [u32],
    win_w: u32,
    win_h: u32,
    clip: Option<RectPx>,
    p0: (f32, f32),
    p1: (f32, f32),
    p2: (f32, f32),
    color: u32,
) {
    if win_w == 0 || win_h == 0 {
        return;
    }
    let (cx0, cy0, cx1, cy1) = bounds_with_clip(win_w, win_h, clip);
    let min_x = p0.0.min(p1.0).min(p2.0);
    let max_x = p0.0.max(p1.0).max(p2.0);
    let min_y = p0.1.min(p1.1).min(p2.1);
    let max_y = p0.1.max(p1.1).max(p2.1);
    let x0 = ((min_x - 1.5).floor().max(0.0) as u32).max(cx0);
    let y0 = ((min_y - 1.5).floor().max(0.0) as u32).max(cy0);
    let x1 = ((max_x + 1.5).ceil().max(0.0) as u32).min(cx1);
    let y1 = ((max_y + 1.5).ceil().max(0.0) as u32).min(cy1);
    for py in y0..y1 {
        for px in x0..x1 {
            let sd = sd_triangle(px as f32 + 0.5, py as f32 + 0.5, p0, p1, p2);
            let a = (0.5 - sd).clamp(0.0, 1.0);
            if a > 0.0 {
                blend_pixel(buf, win_w, px, py, color, a);
            }
        }
    }
}

/// Draw an anti-aliased chevron centered at `(cx, cy)` using a two-segment union SDF.
#[allow(dead_code)]
#[allow(clippy::too_many_arguments)]
pub fn draw_aa_chevron(
    buf: &mut [u32],
    win_w: u32,
    win_h: u32,
    cx: f32,
    cy: f32,
    size: f32,
    stroke: f32,
    dir: ChevronDir,
    color: u32,
) {
    if size <= 0.0 || stroke <= 0.0 || win_w == 0 || win_h == 0 {
        return;
    }
    let h = size * 0.5;
    let d = size * 0.28;
    let (p0, pm, p1) = match dir {
        ChevronDir::Left => ((cx + d, cy - h), (cx - d, cy), (cx + d, cy + h)),
        ChevronDir::Right => ((cx - d, cy - h), (cx + d, cy), (cx - d, cy + h)),
        ChevronDir::Up => ((cx - h, cy + d), (cx, cy - d), (cx + h, cy + d)),
        ChevronDir::Down => ((cx - h, cy - d), (cx, cy + d), (cx + h, cy - d)),
    };
    let hw = stroke * 0.5;
    let pad = h + hw + 1.5;
    let x0 = (cx - pad).floor().max(0.0) as u32;
    let y0 = (cy - pad).floor().max(0.0) as u32;
    let x1 = ((cx + pad).ceil().max(0.0) as u32).min(win_w);
    let y1 = ((cy + pad).ceil().max(0.0) as u32).min(win_h);
    for py in y0..y1 {
        for px in x0..x1 {
            let fx = px as f32 + 0.5;
            let fy = py as f32 + 0.5;
            let sd = sd_segment(fx, fy, p0.0, p0.1, pm.0, pm.1)
                .min(sd_segment(fx, fy, pm.0, pm.1, p1.0, p1.1))
                - hw;
            let a = (0.5 - sd).clamp(0.0, 1.0);
            if a > 0.0 {
                blend_pixel(buf, win_w, px, py, color, a);
            }
        }
    }
}

/// Draw a symmetric uniform-stroke anti-aliased close `X` centered in `r`.
pub fn draw_aa_close_x(buf: &mut [u32], win_w: u32, win_h: u32, r: RectPx, scale: f64, color: u32) {
    if r.w == 0 || r.h == 0 || win_w == 0 || win_h == 0 {
        return;
    }
    let cx = r.x as f32 + r.w as f32 * 0.5;
    let cy = r.y as f32 + r.h as f32 * 0.5;
    let max_half = (r.w.min(r.h) as f32 * 0.28).max(2.0);
    let half = (4.1 * scale as f32).min(max_half).max(2.5);
    let hw = (0.78 * scale as f32).max(0.62);
    let pad = half + hw + 1.5;
    let x0 = ((cx - pad).floor().max(0.0) as u32).max(r.x).min(win_w);
    let y0 = ((cy - pad).floor().max(0.0) as u32).max(r.y).min(win_h);
    let x1 = ((cx + pad).ceil().max(0.0) as u32).min(r.x.saturating_add(r.w)).min(win_w);
    let y1 = ((cy + pad).ceil().max(0.0) as u32).min(r.y.saturating_add(r.h)).min(win_h);
    for py in y0..y1 {
        for px in x0..x1 {
            let fx = px as f32 + 0.5;
            let fy = py as f32 + 0.5;
            let d1 = sd_segment(fx, fy, cx - half, cy - half, cx + half, cy + half);
            let d2 = sd_segment(fx, fy, cx - half, cy + half, cx + half, cy - half);
            let sd = d1.min(d2) - hw;
            let a = (0.5 - sd).clamp(0.0, 1.0);
            if a > 0.0 {
                blend_pixel(buf, win_w, px, py, color, a);
            }
        }
    }
}

/// Draw a crisp anti-aliased checkmark centered inside `r`.
pub fn draw_aa_checkmark(buf: &mut [u32], win_w: u32, win_h: u32, r: RectPx, scale: f64, color: u32) {
    if r.w < 4 || r.h < 4 || win_w == 0 || win_h == 0 {
        return;
    }
    let rx = r.x as f32;
    let ry = r.y as f32;
    let rw = r.w as f32;
    let rh = r.h as f32;
    let p0 = (rx + rw * 0.22, ry + rh * 0.54);
    let pm = (rx + rw * 0.43, ry + rh * 0.74);
    let p1 = (rx + rw * 0.80, ry + rh * 0.28);
    let hw = (0.85 * scale as f32).max(0.65);

    let x0 = r.x.min(win_w);
    let y0 = r.y.min(win_h);
    let x1 = r.x.saturating_add(r.w).min(win_w);
    let y1 = r.y.saturating_add(r.h).min(win_h);
    for py in y0..y1 {
        for px in x0..x1 {
            let fx = px as f32 + 0.5;
            let fy = py as f32 + 0.5;
            let sd = sd_segment(fx, fy, p0.0, p0.1, pm.0, pm.1)
                .min(sd_segment(fx, fy, pm.0, pm.1, p1.0, p1.1))
                - hw;
            let a = (0.5 - sd).clamp(0.0, 1.0);
            if a > 0.0 {
                blend_pixel(buf, win_w, px, py, color, a);
            }
        }
    }
}

/// Draw 3 crisp anti-aliased horizontal hamburger bars centered in `r`.
pub fn draw_aa_hamburger(buf: &mut [u32], win_w: u32, win_h: u32, r: RectPx, scale: f64, color: u32) {
    if r.w < 4 || r.h < 4 || win_w == 0 || win_h == 0 {
        return;
    }
    let cx = r.x as f32 + r.w as f32 * 0.5;
    let cy = r.y as f32 + r.h as f32 * 0.5;
    let bar_w = (13.0 * scale as f32).min(r.w as f32 * 0.72).max(7.0);
    let hw_x = (bar_w * 0.5 - 0.8 * scale as f32).max(2.0);
    let hw_y = (0.8 * scale as f32).max(0.6);
    let gap = (4.0 * scale as f32).min(r.h as f32 * 0.28).max(2.4);

    let x0 = r.x.min(win_w);
    let y0 = r.y.min(win_h);
    let x1 = r.x.saturating_add(r.w).min(win_w);
    let y1 = r.y.saturating_add(r.h).min(win_h);
    for py in y0..y1 {
        for px in x0..x1 {
            let fx = px as f32 + 0.5;
            let fy = py as f32 + 0.5;
            let d0 = sd_segment(fx, fy, cx - hw_x, cy - gap, cx + hw_x, cy - gap);
            let d1 = sd_segment(fx, fy, cx - hw_x, cy, cx + hw_x, cy);
            let d2 = sd_segment(fx, fy, cx - hw_x, cy + gap, cx + hw_x, cy + gap);
            let sd = d0.min(d1).min(d2) - hw_y;
            let a = (0.5 - sd).clamp(0.0, 1.0);
            if a > 0.0 {
                blend_pixel(buf, win_w, px, py, color, a);
            }
        }
    }
}

/// Draw a crisp anti-aliased outline folder icon centered in `r`.
pub fn draw_aa_folder(buf: &mut [u32], win_w: u32, win_h: u32, r: RectPx, scale: f64, color: u32) {
    if r.w < 6 || r.h < 6 || win_w == 0 || win_h == 0 {
        return;
    }
    let s = scale as f32;
    let cx = r.x as f32 + r.w as f32 * 0.5;
    let cy = r.y as f32 + r.h as f32 * 0.5;
    let hw = (7.0 * s).min(r.w as f32 * 0.38).max(3.5);
    let hh = (5.2 * s).min(r.h as f32 * 0.32).max(2.6);
    let stroke = (0.68 * s).max(0.55);

    let left = cx - hw;
    let right = cx + hw;
    let top = cy - hh;
    let bot = cy + hh;
    let tab_x = left + hw * 0.78;
    let body_top = top + hh * 0.36;

    let x0 = r.x.min(win_w);
    let y0 = r.y.min(win_h);
    let x1 = r.x.saturating_add(r.w).min(win_w);
    let y1 = r.y.saturating_add(r.h).min(win_h);
    for py in y0..y1 {
        for px in x0..x1 {
            let fx = px as f32 + 0.5;
            let fy = py as f32 + 0.5;
            let d = sd_segment(fx, fy, left, top, tab_x, top)
                .min(sd_segment(fx, fy, tab_x, top, tab_x + hh * 0.28, body_top))
                .min(sd_segment(fx, fy, tab_x + hh * 0.28, body_top, right, body_top))
                .min(sd_segment(fx, fy, right, body_top, right, bot))
                .min(sd_segment(fx, fy, right, bot, left, bot))
                .min(sd_segment(fx, fy, left, bot, left, top));
            let a = (0.5 - (d - stroke)).clamp(0.0, 1.0);
            if a > 0.0 {
                blend_pixel(buf, win_w, px, py, color, a);
            }
        }
    }
}

/// Draw an anti-aliased globe with a small magnifying glass (web search) centered in `r`.
pub fn draw_aa_web_search(buf: &mut [u32], win_w: u32, win_h: u32, r: RectPx, scale: f64, color: u32) {
    if r.w < 6 || r.h < 6 || win_w == 0 || win_h == 0 {
        return;
    }
    let s = scale as f32;
    let cx = r.x as f32 + r.w as f32 * 0.45;
    let cy = r.y as f32 + r.h as f32 * 0.46;
    let gr = (6.0 * s).min(r.w as f32 * 0.34).min(r.h as f32 * 0.34).max(3.5);
    let stroke = (0.62 * s).max(0.5);

    // Small magnifier in bottom-right corner.
    let mcx = cx + gr * 0.78;
    let mcy = cy + gr * 0.72;
    let mr = (gr * 0.46).max(2.0);
    let clear_r = mr + stroke * 1.6;
    let h0x = mcx + mr * 0.72;
    let h0y = mcy + mr * 0.72;
    let h1x = mcx + mr * 1.45;
    let h1y = mcy + mr * 1.45;

    let x0 = r.x.min(win_w);
    let y0 = r.y.min(win_h);
    let x1 = r.x.saturating_add(r.w).min(win_w);
    let y1 = r.y.saturating_add(r.h).min(win_h);
    for py in y0..y1 {
        for px in x0..x1 {
            let fx = px as f32 + 0.5;
            let fy = py as f32 + 0.5;

            let mdx = fx - mcx;
            let mdy = fy - mcy;
            let md_center = (mdx * mdx + mdy * mdy).sqrt();

            // Magnifier ring + handle.
            let d_mag = (md_center - mr)
                .abs()
                .min(sd_segment(fx, fy, h0x, h0y, h1x, h1y));
            let a_mag = (0.5 - (d_mag - stroke)).clamp(0.0, 1.0);

            // Globe (masked out under the small magnifier lens for clarity).
            let a_globe = if md_center < clear_r {
                0.0
            } else {
                let gx = fx - cx;
                let gy = fy - cy;
                let gdist = (gx * gx + gy * gy).sqrt();
                let d_outer = (gdist - gr).abs();
                let d_eq = if gdist <= gr { gy.abs() } else { 999.0 };
                // Vertical elliptical meridian approximation.
                let ex = gx / (gr * 0.48);
                let ey = gy / gr;
                let edist = (ex * ex + ey * ey).sqrt();
                let d_mer = (edist - 1.0).abs() * gr * 0.62;
                let d = d_outer.min(d_eq).min(d_mer);
                (0.5 - (d - stroke * 0.9)).clamp(0.0, 1.0)
            };

            let a = a_mag.max(a_globe);
            if a > 0.0 {
                blend_pixel(buf, win_w, px, py, color, a);
            }
        }
    }
}

/// Draw an anti-aliased magnifying glass search icon centered in `r`.
pub fn draw_aa_search(buf: &mut [u32], win_w: u32, win_h: u32, r: RectPx, scale: f64, color: u32) {
    if r.w < 6 || r.h < 6 || win_w == 0 || win_h == 0 {
        return;
    }
    let cx = r.x as f32 + r.w as f32 * 0.43;
    let cy = r.y as f32 + r.h as f32 * 0.43;
    let rad = (4.2 * scale as f32).min(r.w.min(r.h) as f32 * 0.25).max(2.8);
    let stroke = (1.5 * scale as f32).max(1.1);
    let hw = stroke * 0.5;
    let handle_len = (4.4 * scale as f32).max(3.0);
    let hx0 = cx + (rad + hw * 0.4) * 0.7071;
    let hy0 = cy + (rad + hw * 0.4) * 0.7071;
    let hx1 = hx0 + handle_len * 0.7071;
    let hy1 = hy0 + handle_len * 0.7071;

    let x0 = r.x.min(win_w);
    let y0 = r.y.min(win_h);
    let x1 = r.x.saturating_add(r.w).min(win_w);
    let y1 = r.y.saturating_add(r.h).min(win_h);
    for py in y0..y1 {
        for px in x0..x1 {
            let fx = px as f32 + 0.5;
            let fy = py as f32 + 0.5;
            let sd_ring = ((fx - cx).hypot(fy - cy) - rad).abs() - hw;
            let sd_handle = sd_segment(fx, fy, hx0, hy0, hx1, hy1) - hw * 1.1;
            let sd = sd_ring.min(sd_handle);
            let a = (0.5 - sd).clamp(0.0, 1.0);
            if a > 0.0 {
                blend_pixel(buf, win_w, px, py, color, a);
            }
        }
    }
}

/// Draw an anti-aliased round-tip pen icon centered in `r`.
pub fn draw_aa_pen(
    buf: &mut [u32],
    win_w: u32,
    win_h: u32,
    r: RectPx,
    scale: f64,
    body_color: u32,
    tip_color: u32,
) {
    if r.w < 6 || r.h < 6 || win_w == 0 || win_h == 0 {
        return;
    }
    let cx = r.x as f32 + r.w as f32 * 0.5;
    let cy = r.y as f32 + r.h as f32 * 0.5;
    let span = (5.0 * scale as f32).min(r.w.min(r.h) as f32 * 0.28).max(3.2);
    let nib_cx = cx - span * 0.78;
    let nib_cy = cy + span * 0.78;
    let nib_r = (2.1 * scale as f32).max(1.3);

    let sx0 = cx - span * 0.26;
    let sy0 = cy + span * 0.26;
    let sx1 = cx + span * 0.88;
    let sy1 = cy - span * 0.88;
    let body_hw = (1.75 * scale as f32).max(1.15);

    let x0 = r.x.min(win_w);
    let y0 = r.y.min(win_h);
    let x1 = r.x.saturating_add(r.w).min(win_w);
    let y1 = r.y.saturating_add(r.h).min(win_h);
    for py in y0..y1 {
        for px in x0..x1 {
            let fx = px as f32 + 0.5;
            let fy = py as f32 + 0.5;
            let sd_nib = (fx - nib_cx).hypot(fy - nib_cy) - nib_r;
            let sd_body = sd_segment(fx, fy, sx0, sy0, sx1, sy1) - body_hw;
            let a_nib = (0.5 - sd_nib).clamp(0.0, 1.0);
            let a_body = (0.5 - sd_body).clamp(0.0, 1.0);
            if a_nib > 0.0 && a_nib >= a_body {
                blend_pixel(buf, win_w, px, py, tip_color, a_nib);
            } else if a_body > 0.0 {
                blend_pixel(buf, win_w, px, py, body_color, a_body);
            }
        }
    }
}

/// Draw a clockwise anti-aliased rotate-arrow icon centered in `r`.
pub fn draw_aa_rotate(buf: &mut [u32], win_w: u32, win_h: u32, r: RectPx, scale: f64, color: u32) {
    if r.w < 6 || r.h < 6 || win_w == 0 || win_h == 0 {
        return;
    }
    let cx = r.x as f32 + r.w as f32 * 0.49;
    let cy = r.y as f32 + r.h as f32 * 0.52;
    let rad = (4.8 * scale as f32).min(r.w.min(r.h) as f32 * 0.27).max(3.2);
    let hw = (0.78 * scale as f32).max(0.62);

    let a_start = -25.0_f32.to_radians();
    let a_end = 128.0_f32.to_radians();
    let e1 = (cx + rad * a_start.cos(), cy + rad * a_start.sin());
    let e2 = (cx + rad * a_end.cos(), cy + rad * a_end.sin());

    // Clockwise tangent & outward normal at a_start (-25 deg).
    let tx = -a_start.sin();
    let ty = a_start.cos();
    let nx = a_start.cos();
    let ny = a_start.sin();
    let ah = (3.4 * scale as f32).max(2.4);
    let tip = (e1.0 + tx * ah * 0.62, e1.1 + ty * ah * 0.62);
    let b1 = (e1.0 - tx * ah * 0.42 + nx * ah * 0.66, e1.1 - ty * ah * 0.42 + ny * ah * 0.66);
    let b2 = (e1.0 - tx * ah * 0.42 - nx * ah * 0.66, e1.1 - ty * ah * 0.42 - ny * ah * 0.66);

    let x0 = r.x.min(win_w);
    let y0 = r.y.min(win_h);
    let x1 = r.x.saturating_add(r.w).min(win_w);
    let y1 = r.y.saturating_add(r.h).min(win_h);
    for py in y0..y1 {
        for px in x0..x1 {
            let fx = px as f32 + 0.5;
            let fy = py as f32 + 0.5;
            let dx = fx - cx;
            let dy = fy - cy;
            let ang = dy.atan2(dx).to_degrees();
            let sd_arc = if !(-25.0..=128.0).contains(&ang) {
                (dx.hypot(dy) - rad).abs() - hw
            } else {
                let d1 = (fx - e1.0).hypot(fy - e1.1);
                let d2 = (fx - e2.0).hypot(fy - e2.1);
                d1.min(d2) - hw
            };
            let sd_head = sd_triangle(fx, fy, tip, b1, b2);
            let sd = sd_arc.min(sd_head);
            let a = (0.5 - sd).clamp(0.0, 1.0);
            if a > 0.0 {
                blend_pixel(buf, win_w, px, py, color, a);
            }
        }
    }
}

/// Draw a counter-clockwise rotate-left arrow centered in `r` (horizontal mirror of `draw_aa_rotate`).
pub fn draw_aa_rotate_left(buf: &mut [u32], win_w: u32, win_h: u32, r: RectPx, scale: f64, color: u32) {
    if r.w < 6 || r.h < 6 || win_w == 0 || win_h == 0 {
        return;
    }
    let cx = r.x as f32 + r.w as f32 * 0.51;
    let cy = r.y as f32 + r.h as f32 * 0.52;
    let rad = (4.8 * scale as f32).min(r.w.min(r.h) as f32 * 0.27).max(3.2);
    let hw = (0.78 * scale as f32).max(0.62);

    let a_start = -25.0_f32.to_radians();
    let a_end = 128.0_f32.to_radians();
    let e1 = (cx - rad * a_start.cos(), cy + rad * a_start.sin());
    let e2 = (cx - rad * a_end.cos(), cy + rad * a_end.sin());

    let tx = a_start.sin();
    let ty = a_start.cos();
    let nx = -a_start.cos();
    let ny = a_start.sin();
    let ah = (3.4 * scale as f32).max(2.4);
    let tip = (e1.0 + tx * ah * 0.62, e1.1 + ty * ah * 0.62);
    let b1 = (e1.0 - tx * ah * 0.42 + nx * ah * 0.66, e1.1 - ty * ah * 0.42 + ny * ah * 0.66);
    let b2 = (e1.0 - tx * ah * 0.42 - nx * ah * 0.66, e1.1 - ty * ah * 0.42 - ny * ah * 0.66);

    let x0 = r.x.min(win_w);
    let y0 = r.y.min(win_h);
    let x1 = r.x.saturating_add(r.w).min(win_w);
    let y1 = r.y.saturating_add(r.h).min(win_h);
    for py in y0..y1 {
        for px in x0..x1 {
            let fx = px as f32 + 0.5;
            let fy = py as f32 + 0.5;
            let dx = -(fx - cx);
            let dy = fy - cy;
            let ang = dy.atan2(dx).to_degrees();
            let sd_arc = if !(-25.0..=128.0).contains(&ang) {
                (dx.hypot(dy) - rad).abs() - hw
            } else {
                let d1 = (fx - e1.0).hypot(fy - e1.1);
                let d2 = (fx - e2.0).hypot(fy - e2.1);
                d1.min(d2) - hw
            };
            let sd_head = sd_triangle(fx, fy, tip, b1, b2);
            let sd = sd_arc.min(sd_head);
            let a = (0.5 - sd).clamp(0.0, 1.0);
            if a > 0.0 {
                blend_pixel(buf, win_w, px, py, color, a);
            }
        }
    }
}

/// Draw a purely outlined, transparent-interior printer icon centered in `r`.
/// Never overwrites background pixels inside the printer body or paper trays.
pub fn draw_aa_printer(buf: &mut [u32], win_w: u32, win_h: u32, r: RectPx, scale: f64, color: u32) {
    if r.w < 8 || r.h < 8 || win_w == 0 || win_h == 0 {
        return;
    }
    let s = scale as f32;
    let w = (13.6 * s).min(r.w as f32 * 0.72).max(9.0);
    let h = (12.6 * s).min(r.h as f32 * 0.72).max(8.5);
    let x0 = r.x as f32 + (r.w as f32 - w) * 0.5;
    let y0 = r.y as f32 + (r.h as f32 - h) * 0.5;
    let x1 = x0 + w;
    let y1 = y0 + h;

    let pw = (w * 0.58).max(5.0);
    let px0 = x0 + (w - pw) * 0.5;
    let px1 = px0 + pw;
    let body_y0 = y0 + h * 0.27;
    let body_y1 = y0 + h * 0.74;
    let tray_top = y0 + h * 0.58;
    let hw = (0.65 * s).max(0.55);

    let bx0 = r.x.min(win_w);
    let by0 = r.y.min(win_h);
    let bx1 = r.x.saturating_add(r.w).min(win_w);
    let by1 = r.y.saturating_add(r.h).min(win_h);
    for py in by0..by1 {
        for px in bx0..bx1 {
            let fx = px as f32 + 0.5;
            let fy = py as f32 + 0.5;
            // Top paper outline
            let mut d = sd_segment(fx, fy, px0, body_y0, px0, y0)
                .min(sd_segment(fx, fy, px0, y0, px1, y0))
                .min(sd_segment(fx, fy, px1, y0, px1, body_y0));
            // Printer body outline (left, top, right, and split bottom beside output paper)
            d = d
                .min(sd_segment(fx, fy, x0, body_y0, x1, body_y0))
                .min(sd_segment(fx, fy, x0, body_y0, x0, body_y1))
                .min(sd_segment(fx, fy, x1, body_y0, x1, body_y1))
                .min(sd_segment(fx, fy, x0, body_y1, px0, body_y1))
                .min(sd_segment(fx, fy, px1, body_y1, x1, body_y1));
            // Lower output paper outline
            d = d
                .min(sd_segment(fx, fy, px0, tray_top, px1, tray_top))
                .min(sd_segment(fx, fy, px0, tray_top, px0, y1))
                .min(sd_segment(fx, fy, px0, y1, px1, y1))
                .min(sd_segment(fx, fy, px1, y1, px1, tray_top));

            let sd = d - hw;
            let a = (0.5 - sd).clamp(0.0, 1.0);
            if a > 0.0 {
                blend_pixel(buf, win_w, px, py, color, a);
            }
        }
    }
}

/// Draw 3 horizontally aligned anti-aliased overflow dots centered in `r`.
pub fn draw_aa_dots(buf: &mut [u32], win_w: u32, win_h: u32, r: RectPx, scale: f64, color: u32) {
    if r.w < 6 || r.h < 4 || win_w == 0 || win_h == 0 {
        return;
    }
    let cx = r.x as f32 + r.w as f32 * 0.5;
    let cy = r.y as f32 + r.h as f32 * 0.5;
    let rad = (1.35 * scale as f32).max(1.1);
    let step = (4.5 * scale as f32).min(r.w as f32 * 0.28).max(3.0);
    for k in [-1.0f32, 0.0, 1.0] {
        draw_aa_disc(buf, win_w, win_h, cx + k * step, cy, rad, color);
    }
}

/// Draw an anti-aliased notched bookmark ribbon with optional clip rectangle.
#[allow(clippy::too_many_arguments)]
#[allow(dead_code)]
pub fn draw_aa_ribbon(
    buf: &mut [u32],
    win_w: u32,
    win_h: u32,
    clip: Option<RectPx>,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    color: u32,
) {
    if w <= 1.0 || h <= 2.0 || win_w == 0 || win_h == 0 {
        return;
    }
    let (cx0, cy0, cx1, cy1) = bounds_with_clip(win_w, win_h, clip);
    let x0 = ((x - 1.0).floor().max(0.0) as u32).max(cx0);
    let y0 = ((y - 1.0).floor().max(0.0) as u32).max(cy0);
    let x1 = ((x + w + 1.5).ceil().max(0.0) as u32).min(cx1);
    let y1 = ((y + h + 1.5).ceil().max(0.0) as u32).min(cy1);

    let notch_h = (w * 0.48).max(2.0).min(h * 0.45);
    let half_w = w * 0.5;
    let apex_x = x + half_w;
    let apex_y = y + h - notch_h;
    let inv_hyp = 1.0 / half_w.hypot(notch_h);
    let slope = notch_h / half_w;

    for py in y0..y1 {
        for px in x0..x1 {
            let fx = px as f32 + 0.5;
            let fy = py as f32 + 0.5;
            let d_top = y - fy;
            let d_left = x - fx;
            let d_right = fx - (x + w);
            let dx = (fx - apex_x).abs();
            let edge_y = apex_y + slope * dx;
            let d_notch = (fy - edge_y) * half_w * inv_hyp;
            let sd = d_top.max(d_left).max(d_right).max(d_notch);
            let a = (0.5 - sd).clamp(0.0, 1.0);
            if a > 0.0 {
                blend_pixel(buf, win_w, px, py, color, a);
            }
        }
    }
}

/// Draw a pill toggle switch with AA rounded track, optional off-border, and AA circular knob.
#[allow(clippy::too_many_arguments)]
pub fn draw_aa_toggle_pill(
    buf: &mut [u32],
    win_w: u32,
    win_h: u32,
    pill: RectPx,
    scale: f64,
    checked: bool,
    on_fill: u32,
    off_fill: u32,
    off_border: u32,
    knob_color: u32,
) {
    if pill.w < 6 || pill.h < 6 || win_w == 0 || win_h == 0 {
        return;
    }
    let pill_rad = pill.h as f32 * 0.5;
    if checked {
        fill_aa_rounded_rect(buf, win_w, win_h, pill, pill_rad, on_fill);
    } else {
        fill_aa_rounded_rect_border(buf, win_w, win_h, pill, pill_rad, off_fill, off_border);
    }
    let margin = (3.0 * scale as f32).max(2.0);
    let kr = (pill.h as f32 * 0.5 - margin).max(3.0);
    let kx = if checked {
        pill.x as f32 + pill.w as f32 - margin - kr
    } else {
        pill.x as f32 + margin + kr
    };
    let ky = pill.y as f32 + pill.h as f32 * 0.5;
    draw_aa_disc(buf, win_w, win_h, kx, ky, kr, knob_color);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aa_primitives_produce_smooth_edge_coverage_and_symmetry() {
        let bg = 0x0024_2424u32;
        let fg = 0x00EC_ECECu32;
        let mut buf = vec![bg; 40 * 40];
        let r = RectPx { x: 8, y: 8, w: 24, h: 24 };
        draw_aa_close_x(&mut buf, 40, 40, r, 1.0, fg);

        // Should contain full foreground pixels, background pixels, and intermediate AA pixels.
        assert!(buf.iter().any(|&p| p == fg));
        assert!(buf.iter().any(|&p| p != bg && p != fg));
        // Horizontal and vertical symmetry around center of `r` (x in 8..32, y in 8..32).
        for y in 0..24 {
            for x in 0..24 {
                let p_tl = buf[(8 + y) * 40 + (8 + x)];
                let p_tr = buf[(8 + y) * 40 + (31 - x)];
                let p_bl = buf[(31 - y) * 40 + (8 + x)];
                assert_eq!(p_tl, p_tr);
                assert_eq!(p_tl, p_bl);
            }
        }
    }

    #[test]
    fn aa_disc_and_ring_leave_ring_interior_transparent() {
        let bg = 0x0036_475Eu32;
        let fg = 0x006A_9EFFu32;
        let mut buf = vec![bg; 32 * 32];
        draw_aa_ring(&mut buf, 32, 32, 16.0, 16.0, 7.0, 1.8, fg);
        // Center pixel of ring must remain untouched background color.
        assert_eq!(buf[16 * 32 + 16], bg);
        assert!(buf.iter().any(|&p| p != bg));

        // Disc fills center.
        draw_aa_disc(&mut buf, 32, 32, 16.0, 16.0, 3.0, fg);
        assert_eq!(buf[16 * 32 + 16], fg);
    }

    #[test]
    fn all_icons_are_bounds_safe_across_scales_and_clipped_rects() {
        for scale in [1.0, 1.25, 1.5, 2.0] {
            let w = (48.0 * scale) as u32;
            let h = (48.0 * scale) as u32;
            let mut buf = vec![0x002A_2A2Au32; (w * h) as usize];
            let r = RectPx { x: 4, y: 4, w: w - 8, h: h - 8 };
            let clip = Some(RectPx { x: 6, y: 6, w: w - 12, h: h - 12 });

            fill_aa_rect(&mut buf, w, h, -2.5, 3.25, 10.5, 8.75, 0x00FF_0000);
            fill_aa_rounded_rect_border(&mut buf, w, h, r, 4.0 * scale as f32, 0x0030_3030, 0x0050_5050);
            draw_aa_line(&mut buf, w, h, -4.0, 2.0, w as f32 + 4.0, h as f32 - 2.0, 1.5 * scale as f32, 0x00EE_EEEE);
            draw_aa_triangle(&mut buf, w, h, clip, (8.0, 8.0), (20.0, 14.0), (8.0, 20.0), 0x00EE_EEEE);
            for dir in [ChevronDir::Left, ChevronDir::Right, ChevronDir::Up, ChevronDir::Down] {
                draw_aa_chevron(&mut buf, w, h, 16.0, 16.0, 8.0 * scale as f32, 1.5 * scale as f32, dir, 0x00EE_EEEE);
            }
            draw_aa_checkmark(&mut buf, w, h, r, scale, 0x00EE_EEEE);
            draw_aa_hamburger(&mut buf, w, h, r, scale, 0x00EE_EEEE);
            draw_aa_search(&mut buf, w, h, r, scale, 0x00EE_EEEE);
            draw_aa_pen(&mut buf, w, h, r, scale, 0x00EE_EEEE, 0x00FF_D000);
            draw_aa_rotate(&mut buf, w, h, r, scale, 0x00EE_EEEE);
            draw_aa_printer(&mut buf, w, h, r, scale, 0x00EE_EEEE);
            draw_aa_dots(&mut buf, w, h, r, scale, 0x00EE_EEEE);
            draw_aa_ribbon(&mut buf, w, h, clip, 8.0, 2.0, 12.0 * scale as f32, 20.0 * scale as f32, 0x006A_9EFF);
            draw_aa_toggle_pill(&mut buf, w, h, RectPx { x: 4, y: 10, w: 30, h: 16 }, scale, true, 0x006A_9EFF, 0x0017_1717, 0x0048_4848, 0x00F4_F4F4);

            // Edge cases: zero-size and out-of-bounds must never panic.
            draw_aa_close_x(&mut buf, w, h, RectPx::ZERO, scale, 0x00FF_FFFF);
            draw_aa_printer(&mut buf, w, h, RectPx { x: w + 10, y: h + 10, w: 20, h: 20 }, scale, 0x00FF_FFFF);
            draw_aa_ribbon(&mut buf, 0, 0, None, 0.0, 0.0, 10.0, 16.0, 0x00FF_FFFF);
        }
    }
}
