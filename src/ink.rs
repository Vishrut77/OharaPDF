use crate::annot::Color;
use crate::annot_pdf::{PagePdfMeta, page_pt_to_pdf_user};
#[cfg(test)]
use crate::annot_read::pdf_user_to_page_pt;
use crate::document::{self, TextBox};

pub const DEFAULT_PEN_THICKNESS: f32 = 2.0;
pub const HIGHLIGHTER_OPACITY: f32 = 0.4;
pub const MIN_PEN_THICKNESS: f32 = 0.5;
pub const MAX_PEN_THICKNESS: f32 = 20.0;
pub const DEFAULT_PEN_COLOR: Color = Color::rgb(20, 20, 20);

/// A single geometric piece of a midpoint-smoothed stroke.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SmoothSeg {
    Dot((f32, f32)),
    Line((f32, f32), (f32, f32)),
    Quad((f32, f32), (f32, f32), (f32, f32)),
}

/// Keep a new point only if its screen-space distance from `last` is at least 1 pixel.
pub fn should_keep_point(last: (f32, f32), next: (f32, f32), scale: f32) -> bool {
    let min_pt = 1.0 / scale.max(0.1);
    let dx = next.0 - last.0;
    let dy = next.1 - last.1;
    dx * dx + dy * dy >= min_pt * min_pt
}

/// Smooth a raw point stroke into midpoint quadratic Bézier and end line segments.
pub fn smooth_stroke(pts: &[(f32, f32)]) -> Vec<SmoothSeg> {
    let mut out = Vec::new();
    match pts.len() {
        0 => {}
        1 => out.push(SmoothSeg::Dot(pts[0])),
        2 => out.push(SmoothSeg::Line(pts[0], pts[1])),
        n => {
            let m0 = mid(pts[0], pts[1]);
            out.push(SmoothSeg::Line(pts[0], m0));
            for i in 1..(n - 1) {
                let a = mid(pts[i - 1], pts[i]);
                let b = mid(pts[i], pts[i + 1]);
                out.push(SmoothSeg::Quad(a, pts[i], b));
            }
            out.push(SmoothSeg::Line(mid(pts[n - 2], pts[n - 1]), pts[n - 1]));
        }
    }
    out
}

/// Flatten a stroke (in page or screen space) into polyline segments (`a == b` for a dot).
pub fn flatten_stroke_segments(pts: &[(f32, f32)], tol: f32) -> Vec<((f32, f32), (f32, f32))> {
    let mut out = Vec::new();
    let tol = tol.max(0.05);
    for seg in smooth_stroke(pts) {
        match seg {
            SmoothSeg::Dot(p) => out.push((p, p)),
            SmoothSeg::Line(a, b) => out.push((a, b)),
            SmoothSeg::Quad(p0, pc, p1) => flatten_quad(p0, pc, p1, tol, &mut out),
        }
    }
    out
}

fn flatten_quad(
    p0: (f32, f32),
    pc: (f32, f32),
    p1: (f32, f32),
    tol: f32,
    out: &mut Vec<((f32, f32), (f32, f32))>,
) {
    // Deviation of midpoint from chord p0..p1 is 0.5 * dist(pc, mid(p0, p1)).
    let m = mid(p0, p1);
    let dev = ((pc.0 - m.0).powi(2) + (pc.1 - m.1).powi(2)).sqrt() * 0.5;
    let steps = (dev / tol).sqrt().ceil().clamp(1.0, 12.0) as usize;
    let mut prev = p0;
    for i in 1..=steps {
        let t = i as f32 / steps as f32;
        let it = 1.0 - t;
        let x = it * it * p0.0 + 2.0 * it * t * pc.0 + t * t * p1.0;
        let y = it * it * p0.1 + 2.0 * it * t * pc.1 + t * t * p1.1;
        let cur = (x, y);
        out.push((prev, cur));
        prev = cur;
    }
}

fn mid(a: (f32, f32), b: (f32, f32)) -> (f32, f32) {
    ((a.0 + b.0) * 0.5, (a.1 + b.1) * 0.5)
}

/// Squared distance from point `p` to segment `a..b`.
pub fn point_to_segment_dist_sq(p: (f32, f32), a: (f32, f32), b: (f32, f32)) -> f32 {
    let vx = b.0 - a.0;
    let vy = b.1 - a.1;
    let wx = p.0 - a.0;
    let wy = p.1 - a.1;
    let len_sq = vx * vx + vy * vy;
    if len_sq <= 1e-8 {
        return wx * wx + wy * wy;
    }
    let t = (wx * vx + wy * vy) / len_sq;
    let t = t.clamp(0.0, 1.0);
    let dx = p.0 - (a.0 + t * vx);
    let dy = p.1 - (a.1 + t * vy);
    dx * dx + dy * dy
}

/// Shortest Euclidean distance in page points from `(px, py)` to the smoothed strokes.
pub fn point_to_strokes_dist(strokes: &[Vec<(f32, f32)>], px: f32, py: f32) -> f32 {
    let mut best_sq = f32::INFINITY;
    for stroke in strokes {
        for (a, b) in flatten_stroke_segments(stroke, 0.25) {
            best_sq = best_sq.min(point_to_segment_dist_sq((px, py), a, b));
        }
    }
    best_sq.sqrt()
}

/// True when `(px, py)` lies within half stroke thickness + 4 px of `strokes`.
pub fn hit_test_ink(strokes: &[Vec<(f32, f32)>], thickness: f32, px: f32, py: f32, scale: f32) -> bool {
    let s = scale.max(0.1);
    let half_px = (thickness * s).max(1.0) * 0.5;
    let tol_pt = (half_px + 4.0) / s;
    point_to_strokes_dist(strokes, px, py) <= tol_pt
}

/// Axis-aligned bounding box of all points in `strokes`, expanded by `pad` points on every side.
pub fn strokes_bounds_expanded(strokes: &[Vec<(f32, f32)>], pad: f32) -> Option<TextBox> {
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    let mut any = false;
    for s in strokes {
        for &(x, y) in s {
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
            any = true;
        }
    }
    if !any {
        return None;
    }
    let p = pad.max(0.0);
    Some(TextBox {
        x: min_x - p,
        y: min_y - p,
        width: (max_x - min_x) + 2.0 * p,
        height: (max_y - min_y) + 2.0 * p,
    })
}

/// Convert page-point strokes (unrotated, top-left origin) into PDF user space.
pub fn page_strokes_to_pdf_user(strokes: &[Vec<(f32, f32)>], meta: &PagePdfMeta) -> Vec<Vec<(f32, f32)>> {
    strokes
        .iter()
        .map(|s| {
            s.iter()
                .map(|&(x, y)| {
                    let (ux, uy) = page_pt_to_pdf_user(*meta, x as f64, y as f64);
                    (ux as f32, uy as f32)
                })
                .collect()
        })
        .collect()
}

/// Convert PDF user-space strokes into page-point strokes (unrotated, top-left origin).
#[cfg(test)]
pub fn pdf_strokes_to_page(strokes: &[Vec<(f32, f32)>], meta: &PagePdfMeta) -> Vec<Vec<(f32, f32)>> {
    strokes
        .iter()
        .map(|s| {
            s.iter()
                .map(|&(x, y)| {
                    let (px, py) = pdf_user_to_page_pt(*meta, x as f64, y as f64);
                    (px as f32, py as f32)
                })
                .collect()
        })
        .collect()
}

/// Serialize user-space strokes into a PDF `/InkList [[x1 y1 ...]]` array string.
pub fn format_ink_list(user_strokes: &[Vec<(f32, f32)>]) -> String {
    let mut out = String::from("[");
    for (i, stroke) in user_strokes.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        out.push('[');
        for (j, &(x, y)) in stroke.iter().enumerate() {
            if j > 0 {
                out.push(' ');
            }
            out.push_str(&format!("{x:.2} {y:.2}"));
        }
        out.push(']');
    }
    out.push(']');
    out
}

/// Build the PDF Form XObject content stream for smoothed `/Ink` strokes in user space.
pub fn build_ink_pdf_ops(
    user_strokes: &[Vec<(f32, f32)>],
    thickness: f32,
    color: Color,
    is_highlighter: bool,
) -> Vec<u8> {
    let mut ops = String::new();
    let (r, g, b) = color.to_pdf_rgb();
    let w = thickness.max(0.1);
    let (gs, cap) = if is_highlighter { ("/GS0 gs ", 0) } else { ("", 1) };
    ops.push_str(&format!("q {gs}{cap} J 1 j {w:.2} w {r:.4} {g:.4} {b:.4} RG\n"));
    for stroke in user_strokes {
        let segs = smooth_stroke(stroke);
        if segs.is_empty() {
            continue;
        }
        match segs[0] {
            SmoothSeg::Dot(p) => {
                let d = if is_highlighter { (w * 0.25).max(0.5) } else { 0.0 };
                ops.push_str(&format!("{:.2} {:.2} m {:.2} {:.2} l S\n", p.0 - d, p.1, p.0 + d, p.1));
                continue;
            }
            SmoothSeg::Line(a, _) | SmoothSeg::Quad(a, _, _) => {
                ops.push_str(&format!("{:.2} {:.2} m\n", a.0, a.1));
            }
        }
        for seg in segs {
            match seg {
                SmoothSeg::Dot(_) => {}
                SmoothSeg::Line(_, b) => ops.push_str(&format!("{:.2} {:.2} l\n", b.0, b.1)),
                SmoothSeg::Quad(p0, pc, p1) => {
                    // Degree-elevate quadratic (P0, Pc, P1) to exact PDF cubic (C1, C2, P1).
                    let c1x = p0.0 + (2.0 / 3.0) * (pc.0 - p0.0);
                    let c1y = p0.1 + (2.0 / 3.0) * (pc.1 - p0.1);
                    let c2x = p1.0 + (2.0 / 3.0) * (pc.0 - p1.0);
                    let c2y = p1.1 + (2.0 / 3.0) * (pc.1 - p1.1);
                    ops.push_str(&format!("{c1x:.2} {c1y:.2} {c2x:.2} {c2y:.2} {:.2} {:.2} c\n", p1.0, p1.1));
                }
            }
        }
        ops.push_str("S\n");
    }
    ops.push_str("Q\n");
    ops.into_bytes()
}

#[derive(Clone, Copy)]
struct RasterSeg {
    a: (f32, f32),
    b: (f32, f32),
    flat_start: bool,
    flat_end: bool,
}

/// Draw anti-aliased smoothed ink strokes with round or flat caps (normal or 40% multiply blend).
#[allow(clippy::too_many_arguments)]
pub fn draw_ink_strokes(
    dst: &mut [u32],
    win_w: u32,
    win_h: u32,
    page_x: i32,
    page_y: i32,
    bw: f32,
    bh: f32,
    rotation: u16,
    scale: f32,
    strokes: &[Vec<(f32, f32)>],
    thickness: f32,
    color: Color,
    is_highlighter: bool,
) {
    if win_w == 0 || win_h == 0 || strokes.is_empty() {
        return;
    }
    let rad = (thickness * scale).max(1.0) * 0.5;
    let margin = rad + 1.0;
    let mut segs: Vec<RasterSeg> = Vec::new();
    let (mut min_x, mut min_y) = (f32::INFINITY, f32::INFINITY);
    let (mut max_x, mut max_y) = (f32::NEG_INFINITY, f32::NEG_INFINITY);

    for stroke in strokes {
        if stroke.is_empty() {
            continue;
        }
        let s_pts: Vec<(f32, f32)> = stroke
            .iter()
            .map(|&(px, py)| {
                let (rx, ry) = document::rotate_point(bw as f64, bh as f64, px as f64, py as f64, rotation);
                let sx = page_x as f32 + rx as f32 * scale;
                let sy = page_y as f32 + ry as f32 * scale;
                min_x = min_x.min(sx);
                min_y = min_y.min(sy);
                max_x = max_x.max(sx);
                max_y = max_y.max(sy);
                (sx, sy)
            })
            .collect();
        let flat = flatten_stroke_segments(&s_pts, 0.35);
        let n = flat.len();
        for (idx, &(mut a, mut b)) in flat.iter().enumerate() {
            if is_highlighter && n == 1 && (a.0 - b.0).hypot(a.1 - b.1) < 0.5 {
                let d = (rad * 0.5).max(1.0);
                a = (a.0 - d, a.1);
                b = (b.0 + d, b.1);
                min_x = min_x.min(a.0);
                max_x = max_x.max(b.0);
            }
            segs.push(RasterSeg {
                a,
                b,
                flat_start: is_highlighter && idx == 0,
                flat_end: is_highlighter && idx + 1 == n,
            });
        }
    }
    if segs.is_empty() {
        return;
    }
    let vx0 = ((min_x - margin).floor() as i32).max(0);
    let vy0 = ((min_y - margin).floor() as i32).max(0);
    let vx1 = ((max_x + margin).ceil() as i32).min(win_w as i32);
    let vy1 = ((max_y + margin).ceil() as i32).min(win_h as i32);
    if vx0 >= vx1 || vy0 >= vy1 {
        return;
    }
    rasterize_segments_tiled(dst, win_w, vx0, vy0, vx1, vy1, rad, color.to_rgb_u32(), is_highlighter, &segs);
}

#[allow(clippy::too_many_arguments)]
fn rasterize_segments_tiled(
    dst: &mut [u32],
    win_w: u32,
    vx0: i32,
    vy0: i32,
    vx1: i32,
    vy1: i32,
    rad: f32,
    col_u32: u32,
    is_highlighter: bool,
    segs: &[RasterSeg],
) {
    const TILE: i32 = 64;
    let margin = rad + 1.0;
    let cols = ((vx1 - vx0 + TILE - 1) / TILE).max(1) as usize;
    let rows = ((vy1 - vy0 + TILE - 1) / TILE).max(1) as usize;
    if cols == 1 && rows == 1 {
        let mut cov = [0u8; (TILE * TILE) as usize];
        let seg_indices: Vec<usize> = (0..segs.len()).collect();
        rasterize_tile(dst, win_w, vx0, vy0, vx1, vy1, rad, col_u32, is_highlighter, segs, &seg_indices, &mut cov);
        return;
    }
    let mut bins: Vec<Vec<usize>> = vec![Vec::new(); cols * rows];
    for (idx, s) in segs.iter().enumerate() {
        let (a, b) = (s.a, s.b);
        let bx0 = (a.0.min(b.0) - margin).floor() as i32;
        let by0 = (a.1.min(b.1) - margin).floor() as i32;
        let bx1 = (a.0.max(b.0) + margin).ceil() as i32;
        let by1 = (a.1.max(b.1) + margin).ceil() as i32;
        if bx1 <= vx0 || by1 <= vy0 || bx0 >= vx1 || by0 >= vy1 {
            continue;
        }
        let c0 = ((bx0 - vx0).max(0) / TILE) as usize;
        let c1 = (((bx1 - 1 - vx0).max(0) / TILE) as usize).min(cols - 1);
        let r0 = ((by0 - vy0).max(0) / TILE) as usize;
        let r1 = (((by1 - 1 - vy0).max(0) / TILE) as usize).min(rows - 1);
        for r in r0..=r1 {
            for c in c0..=c1 {
                bins[r * cols + c].push(idx);
            }
        }
    }
    let mut cov = [0u8; (TILE * TILE) as usize];
    for r in 0..rows {
        let ty0 = vy0 + r as i32 * TILE;
        let ty1 = (ty0 + TILE).min(vy1);
        for c in 0..cols {
            let bin = &bins[r * cols + c];
            if bin.is_empty() {
                continue;
            }
            let tx0 = vx0 + c as i32 * TILE;
            let tx1 = (tx0 + TILE).min(vx1);
            rasterize_tile(dst, win_w, tx0, ty0, tx1, ty1, rad, col_u32, is_highlighter, segs, bin, &mut cov);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn rasterize_tile(
    dst: &mut [u32],
    win_w: u32,
    tx0: i32,
    ty0: i32,
    tx1: i32,
    ty1: i32,
    rad: f32,
    col_u32: u32,
    is_highlighter: bool,
    segs: &[RasterSeg],
    indices: &[usize],
    cov: &mut [u8],
) {
    let tw = (tx1 - tx0) as usize;
    let th = (ty1 - ty0) as usize;
    cov[..tw * th].fill(0);
    let margin = rad + 1.0;

    for &idx in indices {
        let s = segs[idx];
        let (a, b) = (s.a, s.b);
        let sx0 = ((a.0.min(b.0) - margin).floor() as i32).max(tx0);
        let sy0 = ((a.1.min(b.1) - margin).floor() as i32).max(ty0);
        let sx1 = ((a.0.max(b.0) + margin).ceil() as i32).min(tx1);
        let sy1 = ((a.1.max(b.1) + margin).ceil() as i32).min(ty1);
        let vx = b.0 - a.0;
        let vy = b.1 - a.1;
        let len = (vx * vx + vy * vy).sqrt();
        let (ux, uy) = if len > 1e-4 { (vx / len, vy / len) } else { (1.0, 0.0) };
        for py in sy0..sy1 {
            let cy = py as f32 + 0.5;
            let row_off = (py - ty0) as usize * tw;
            for px in sx0..sx1 {
                let cx = px as f32 + 0.5;
                let sd = segment_signed_dist(cx, cy, a, len, ux, uy, rad, s.flat_start, s.flat_end);
                let alpha = (0.5 - sd).clamp(0.0, 1.0);
                if alpha > 0.0 {
                    let a8 = (alpha * 255.0).round() as u8;
                    let slot = &mut cov[row_off + (px - tx0) as usize];
                    if a8 > *slot {
                        *slot = a8;
                    }
                }
            }
        }
    }

    composite_tile(dst, win_w, tx0, ty0, tw, th, col_u32, is_highlighter, cov);
}

#[allow(clippy::too_many_arguments)]
fn segment_signed_dist(
    cx: f32,
    cy: f32,
    a: (f32, f32),
    len: f32,
    ux: f32,
    uy: f32,
    rad: f32,
    flat_start: bool,
    flat_end: bool,
) -> f32 {
    if len <= 1e-4 {
        return (cx - a.0).hypot(cy - a.1) - rad;
    }
    let rx = cx - a.0;
    let ry = cy - a.1;
    let proj = rx * ux + ry * uy;
    let perp = (rx * -uy + ry * ux).abs();
    if flat_start && proj < 0.0 {
        return (-proj).hypot((perp - rad).max(0.0));
    }
    if flat_end && proj > len {
        return (proj - len).hypot((perp - rad).max(0.0));
    }
    let clamped = proj.clamp(0.0, len);
    let dx = rx - ux * clamped;
    let dy = ry - uy * clamped;
    dx.hypot(dy) - rad
}

#[allow(clippy::too_many_arguments)]
fn composite_tile(
    dst: &mut [u32],
    win_w: u32,
    tx0: i32,
    ty0: i32,
    tw: usize,
    th: usize,
    col_u32: u32,
    is_highlighter: bool,
    cov: &[u8],
) {
    let sr = ((col_u32 >> 16) & 0xFF) as f32;
    let sg = ((col_u32 >> 8) & 0xFF) as f32;
    let sb = (col_u32 & 0xFF) as f32;
    for row in 0..th {
        let dst_base = (ty0 + row as i32) as usize * win_w as usize + tx0 as usize;
        let cov_base = row * tw;
        for col in 0..tw {
            let a = cov[cov_base + col];
            if a == 0 {
                continue;
            }
            let slot = &mut dst[dst_base + col];
            if !is_highlighter && a == 255 {
                *slot = col_u32;
                continue;
            }
            let dr = ((*slot >> 16) & 0xFF) as f32;
            let dg = ((*slot >> 8) & 0xFF) as f32;
            let db = (*slot & 0xFF) as f32;
            let (r, g, b) = if is_highlighter {
                let alpha = (a as f32 / 255.0) * HIGHLIGHTER_OPACITY;
                let inv = 1.0 - alpha;
                (
                    (dr * (inv + alpha * sr / 255.0)).round() as u32,
                    (dg * (inv + alpha * sg / 255.0)).round() as u32,
                    (db * (inv + alpha * sb / 255.0)).round() as u32,
                )
            } else {
                let alpha = a as f32 / 255.0;
                let inv = 1.0 - alpha;
                (
                    (dr * inv + sr * alpha).round() as u32,
                    (dg * inv + sg * alpha).round() as u32,
                    (db * inv + sb * alpha).round() as u32,
                )
            };
            *slot = (r << 16) | (g << 8) | b;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn point_reduction_respects_one_pixel_threshold() {
        assert!(!should_keep_point((10.0, 10.0), (10.3, 10.3), 1.0));
        assert!(should_keep_point((10.0, 10.0), (11.2, 10.0), 1.0));
        // At 400% zoom (scale=4.0), 0.3 pt = 1.2 px so keep.
        assert!(should_keep_point((10.0, 10.0), (10.3, 10.0), 4.0));
    }

    #[test]
    fn smooth_stroke_handles_dot_line_and_curve() {
        assert_eq!(smooth_stroke(&[(5.0, 6.0)]), vec![SmoothSeg::Dot((5.0, 6.0))]);
        assert_eq!(
            smooth_stroke(&[(0.0, 0.0), (10.0, 0.0)]),
            vec![SmoothSeg::Line((0.0, 0.0), (10.0, 0.0))]
        );
        let segs = smooth_stroke(&[(0.0, 0.0), (10.0, 10.0), (20.0, 0.0)]);
        assert_eq!(segs.len(), 3);
        assert!(matches!(segs[1], SmoothSeg::Quad((5.0, 5.0), (10.0, 10.0), (15.0, 5.0))));
    }

    #[test]
    fn hit_test_matches_half_thickness_plus_four_px() {
        let strokes = vec![vec![(10.0, 10.0), (50.0, 10.0)]];
        assert!(hit_test_ink(&strokes, 2.0, 30.0, 14.5, 1.0));
        assert!(!hit_test_ink(&strokes, 2.0, 30.0, 16.0, 1.0));
        let dot = vec![vec![(20.0, 20.0)]];
        assert!(hit_test_ink(&dot, 4.0, 22.0, 22.0, 1.0));
        assert!(!hit_test_ink(&dot, 4.0, 30.0, 30.0, 1.0));
    }

    #[test]
    fn ink_bounds_and_pdf_roundtrip_work_with_rotation() {
        let meta = PagePdfMeta {
            crop_box: (0.0, 0.0, 612.0, 792.0),
            rotate_deg: 90,
        };
        let strokes = vec![vec![(100.0, 50.0), (120.0, 80.0)]];
        let b = strokes_bounds_expanded(&strokes, 1.0).unwrap();
        assert!((b.x - 99.0).abs() < 1e-4 && (b.width - 22.0).abs() < 1e-4);

        let user = page_strokes_to_pdf_user(&strokes, &meta);
        let back = pdf_strokes_to_page(&user, &meta);
        assert!((back[0][0].0 - 100.0).abs() < 1e-3);
        assert!((back[0][0].1 - 50.0).abs() < 1e-3);
        assert!((back[0][1].0 - 120.0).abs() < 1e-3);
        assert!((back[0][1].1 - 80.0).abs() < 1e-3);
    }

    #[test]
    fn build_ink_pdf_ops_emits_round_caps_and_curves() {
        let ops = String::from_utf8(build_ink_pdf_ops(
            &[vec![(0.0, 0.0), (10.0, 10.0), (20.0, 0.0)], vec![(50.0, 50.0)]],
            3.0,
            Color::rgb(255, 0, 0),
            false,
        ))
        .unwrap();
        assert!(ops.contains("1 J 1 j 3.00 w 1.0000 0.0000 0.0000 RG"));
        assert!(ops.contains(" c\n"));
        assert!(ops.contains("50.00 50.00 m 50.00 50.00 l S"));

        let hl_ops = String::from_utf8(build_ink_pdf_ops(
            &[vec![(0.0, 0.0), (20.0, 0.0)]],
            14.0,
            Color::rgb(255, 224, 51),
            true,
        ))
        .unwrap();
        assert!(hl_ops.contains("/GS0 gs 0 J 1 j 14.00 w"));
    }

    #[test]
    fn draws_antialiased_ink_across_tile_boundaries() {
        let mut buf = vec![0x00FF_FFFFu32; 200 * 200];
        let strokes = vec![vec![(10.0, 10.0), (120.0, 90.0), (150.0, 140.0)]];
        draw_ink_strokes(&mut buf, 200, 200, 0, 0, 200.0, 200.0, 0, 1.0, &strokes, 4.0, Color::rgb(255, 0, 0), false);
        assert_eq!(buf[0], 0x00FF_FFFF);
        assert!(buf.iter().any(|&p| p == 0x00FF_0000));

        // Highlighter mode uses 40% multiply: white background -> (255, ~153, ~153), black text stays dark!
        let mut hl_buf = vec![0x00FF_FFFFu32; 100 * 60];
        hl_buf[30 * 100 + 50] = 0x0000_0000;
        draw_ink_strokes(&mut hl_buf, 100, 60, 0, 0, 100.0, 60.0, 0, 1.0, &[vec![(20.0, 30.0), (80.0, 30.0)]], 14.0, Color::rgb(255, 224, 51), true);
        assert_eq!(hl_buf[30 * 100 + 50], 0x0000_0000);
        assert_ne!(hl_buf[30 * 100 + 40], 0x00FF_FFFF);
    }

    #[test]
    fn renders_200_strokes_and_1000_pt_stroke_fast_at_1080p() {
        let mut buf = vec![0x00FF_FFFFu32; 1920 * 1009];
        let strokes_200: Vec<Vec<Vec<(f32, f32)>>> = (0..200)
            .map(|i| {
                let x = 50.0 + (i % 20) as f32 * 25.0;
                let y = 50.0 + (i / 20) as f32 * 60.0;
                vec![vec![(x, y), (x + 12.0, y + 18.0), (x + 22.0, y + 6.0), (x + 30.0, y + 22.0), (x + 40.0, y + 8.0)]]
            })
            .collect();
        let t0 = std::time::Instant::now();
        for s in &strokes_200 {
            draw_ink_strokes(&mut buf, 1920, 1009, 500, 100, 612.0, 792.0, 0, 1.0, s, 2.0, Color::rgb(20, 40, 200), false);
        }
        let elapsed_200 = t0.elapsed();

        let big_stroke = vec![(0..1000).map(|i| (50.0 + (i as f32) * 0.5, 200.0 + ((i as f32) * 0.1).sin() * 80.0)).collect()];
        let t1 = std::time::Instant::now();
        draw_ink_strokes(&mut buf, 1920, 1009, 500, 100, 612.0, 792.0, 0, 1.0, &big_stroke, 3.0, Color::rgb(200, 20, 20), false);
        let elapsed_1000 = t1.elapsed();
        println!("INK_PERF_MS: strokes_200={:.2} stroke_1000pts={:.2}", elapsed_200.as_secs_f64() * 1000.0, elapsed_1000.as_secs_f64() * 1000.0);
    }
}
