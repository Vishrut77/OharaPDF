//! Lightweight page thumbnail overview grid for quick navigation in long documents.

use std::collections::{HashMap, HashSet};

use crate::text::TextRenderer;
#[cfg(test)]
use crate::toolbar::RectPx;
use crate::toolpanel;

const GRID_BG: u32 = 0x001E_1E1E;
const CARD_BG: u32 = 0x002B_2B2B;
const CARD_HOVER_BG: u32 = 0x0034_4154;
const CARD_BORDER: u32 = 0x0045_4545;
const ACCENT: u32 = 0x006A_9EFF;
const PLACEHOLDER_BG: u32 = 0x00F2_F2F2;
const TEXT_MAIN: u32 = 0x00EC_ECEC;
const TEXT_MUTED: u32 = 0x00A0_A0A0;

pub const THUMB_MAX_W_PX: u32 = 144;
pub const THUMB_MAX_H_PX: u32 = 192;

pub struct ThumbBitmap {
    pub w: u32,
    pub h: u32,
    pub rgb: Vec<u8>,
}

pub struct GridMetrics {
    pub cols: usize,
    #[cfg_attr(not(test), allow(dead_code))]
    pub rows: usize,
    pub cell_w: u32,
    pub cell_h: u32,
    pub pad: u32,
    pub gap: u32,
    pub start_x: u32,
    pub total_h: i64,
    pub thumb_w: u32,
    pub thumb_h: u32,
    pub label_h: u32,
}

impl GridMetrics {
    pub fn compute(doc_w: u32, page_count: usize, scale: f64) -> Self {
        let s = |v: f64| (v * scale).round().max(1.0) as u32;
        let pad = s(20.0);
        let gap = s(16.0);
        let thumb_w = s(THUMB_MAX_W_PX as f64);
        let thumb_h = s(THUMB_MAX_H_PX as f64);
        let label_h = s(22.0);
        let card_pad = s(8.0);
        let cell_w = thumb_w + card_pad * 2;
        let cell_h = thumb_h + card_pad * 2 + label_h;
        let avail = doc_w.saturating_sub(pad * 2).max(cell_w);
        let cols = (((avail + gap) / (cell_w + gap)) as usize).max(1);
        let rows = if page_count == 0 { 0 } else { page_count.div_ceil(cols) };
        let used_w = cols as u32 * cell_w + (cols.saturating_sub(1) as u32) * gap;
        let start_x = doc_w.saturating_sub(used_w) / 2;
        let total_h = if rows == 0 {
            0
        } else {
            pad as i64 * 2 + rows as i64 * cell_h as i64 + (rows.saturating_sub(1) as i64) * gap as i64
        };
        Self { cols, rows, cell_w, cell_h, pad, gap, start_x, total_h, thumb_w, thumb_h, label_h }
    }

    #[cfg(test)]
    pub fn card_rect(&self, page_idx: usize, doc_x: u32, top_off: u32, scroll_y: i64) -> RectPx {
        let r = page_idx / self.cols;
        let c = page_idx % self.cols;
        let x = doc_x + self.start_x + c as u32 * (self.cell_w + self.gap);
        let y_i = top_off as i64 + self.pad as i64 + r as i64 * (self.cell_h + self.gap) as i64 - scroll_y;
        RectPx { x, y: y_i.max(0) as u32, w: self.cell_w, h: self.cell_h }
    }

    pub fn visible_range(&self, page_count: usize, view_h: u32, scroll_y: i64) -> (usize, usize) {
        if page_count == 0 || self.cols == 0 {
            return (0, 0);
        }
        let step = (self.cell_h + self.gap) as i64;
        let first_row = ((scroll_y - self.pad as i64).max(0) / step) as usize;
        let last_row = ((scroll_y + view_h as i64 - self.pad as i64).max(0) / step) as usize + 1;
        let start = (first_row * self.cols).min(page_count);
        let end = ((last_row + 1) * self.cols).min(page_count);
        (start, end)
    }

    pub fn max_scroll_y(&self, view_h: u32) -> i64 {
        (self.total_h - view_h as i64).max(0)
    }
}

/// Pure thumbnail scale helper keeping aspect ratio inside `(max_w, max_h)`.
pub fn fit_thumb_dims(page_w_pt: f32, page_h_pt: f32, max_w: u32, max_h: u32) -> (u32, u32, f32) {
    let pw = page_w_pt.max(1.0) as f64;
    let ph = page_h_pt.max(1.0) as f64;
    let s = (max_w as f64 / pw).min(max_h as f64 / ph).min(2.0);
    let w = ((pw * s).round() as u32).max(1);
    let h = ((ph * s).round() as u32).max(1);
    (w, h, s as f32)
}

/// Transient overview grid state; dropped completely when the grid closes.
#[derive(Default)]
pub struct ThumbnailGrid {
    pub scroll_y: i64,
    pub hover: Option<usize>,
    pub thumbs: HashMap<usize, ThumbBitmap>,
    pub pending: HashSet<usize>,
}

impl ThumbnailGrid {
    pub fn new(current_page: usize, page_count: usize, doc_w: u32, view_h: u32, scale: f64) -> Self {
        let m = GridMetrics::compute(doc_w, page_count, scale);
        let row = current_page / m.cols.max(1);
        let step = (m.cell_h + m.gap) as i64;
        let scroll_y = (m.pad as i64 + row as i64 * step - (view_h as i64 / 3)).clamp(0, m.max_scroll_y(view_h));
        Self { scroll_y, hover: Some(current_page), thumbs: HashMap::new(), pending: HashSet::new() }
    }

    pub fn evict_outside(&mut self, keep_start: usize, keep_end: usize) {
        self.thumbs.retain(|&p, _| p >= keep_start && p < keep_end);
        self.pending.retain(|&p| p >= keep_start && p < keep_end);
    }

    pub fn hit_test(&self, cx: f64, cy: f64, doc_x: u32, doc_w: u32, top_off: u32, view_h: u32, page_count: usize, scale: f64) -> Option<usize> {
        if cx < doc_x as f64 || cy < top_off as f64 {
            return None;
        }
        let m = GridMetrics::compute(doc_w, page_count, scale);
        let (start, end) = m.visible_range(page_count, view_h, self.scroll_y);
        for p in start..end {
            let r = p / m.cols;
            let c = p % m.cols;
            let x0 = (doc_x + m.start_x + c as u32 * (m.cell_w + m.gap)) as f64;
            let y0 = top_off as f64 + m.pad as f64 + r as f64 * (m.cell_h + m.gap) as f64 - self.scroll_y as f64;
            if cx >= x0 && cx <= x0 + m.cell_w as f64 && cy >= y0 && cy <= y0 + m.cell_h as f64 {
                return Some(p);
            }
        }
        None
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_band(
        &self,
        dst: &mut [u32],
        win_w: u32,
        band_y_off: i32,
        band_h: u32,
        doc_x: u32,
        doc_w: u32,
        top_off: u32,
        view_h: u32,
        page_count: usize,
        current_page: usize,
        page_sizes: &[(f32, f32)],
        scale: f64,
        mut tr: Option<&mut TextRenderer>,
    ) {
        // Fill grid background across document area in this band.
        for row in 0..band_h as usize {
            let start = row * win_w as usize + doc_x as usize;
            let end = (row + 1) * win_w as usize;
            if end <= dst.len() && start < end {
                dst[start..end].fill(GRID_BG);
            }
        }
        let m = GridMetrics::compute(doc_w, page_count, scale);
        let (start, end) = m.visible_range(page_count, view_h, self.scroll_y);
        let card_pad = (8.0 * scale).round().max(2.0) as i32;
        for p in start..end {
            let r = p / m.cols;
            let c = p % m.cols;
            let cx = (doc_x + m.start_x + c as u32 * (m.cell_w + m.gap)) as i32;
            let cy = m.pad as i32 + r as i32 * (m.cell_h + m.gap) as i32 - self.scroll_y as i32 - band_y_off;
            let _ = top_off;
            if cy + m.cell_h as i32 <= 0 || cy >= band_h as i32 {
                continue;
            }
            let active = p == current_page;
            let hovered = self.hover == Some(p);
            let bg = if hovered { CARD_HOVER_BG } else { CARD_BG };
            let border = if active || hovered { ACCENT } else { CARD_BORDER };
            fill_rect_i32(dst, win_w, band_h, cx, cy, m.cell_w as i32, m.cell_h as i32, bg);
            toolpanel_stroke_i32(dst, win_w, band_h, cx, cy, m.cell_w as i32, m.cell_h as i32, border);

            let (pw, ph) = page_sizes.get(p).copied().unwrap_or((595.0, 842.0));
            let (tw, th, _) = fit_thumb_dims(pw, ph, m.thumb_w, m.thumb_h);
            let tx = cx + card_pad + (m.thumb_w.saturating_sub(tw) / 2) as i32;
            let ty = cy + card_pad + (m.thumb_h.saturating_sub(th) / 2) as i32;
            if let Some(tb) = self.thumbs.get(&p) {
                blit_thumb_rgb(dst, win_w, band_h, tx, ty, tw, th, tb);
            } else {
                fill_rect_i32(dst, win_w, band_h, tx, ty, tw as i32, th as i32, PLACEHOLDER_BG);
            }

            let ly = cy + card_pad + m.thumb_h as i32 + (2.0 * scale).round() as i32;
            if let Some(ren) = tr.as_deref_mut() {
                if ly < band_h as i32 && ly + m.label_h as i32 > 0 {
                    let lbl = format!("{}", p + 1);
                    let col = if active { TEXT_MAIN } else { TEXT_MUTED };
                    ren.draw_text_in_rect(dst, win_w, band_h, cx, ly, m.cell_w, m.label_h, &lbl, (12.0 * scale) as f32, col, true, false);
                }
            }
        }
        let _ = toolpanel::ACCENT_COLOR;
    }
}

#[allow(clippy::too_many_arguments)]
fn fill_rect_i32(dst: &mut [u32], w: u32, h: u32, x: i32, y: i32, rw: i32, rh: i32, col: u32) {
    let x0 = x.max(0) as u32;
    let y0 = y.max(0) as u32;
    let x1 = (x + rw).min(w as i32).max(0) as u32;
    let y1 = (y + rh).min(h as i32).max(0) as u32;
    for row in y0..y1 {
        let s = row as usize * w as usize + x0 as usize;
        let e = row as usize * w as usize + x1 as usize;
        if e <= dst.len() {
            dst[s..e].fill(col);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn toolpanel_stroke_i32(dst: &mut [u32], w: u32, h: u32, x: i32, y: i32, rw: i32, rh: i32, col: u32) {
    fill_rect_i32(dst, w, h, x, y, rw, 1, col);
    fill_rect_i32(dst, w, h, x, y + rh - 1, rw, 1, col);
    fill_rect_i32(dst, w, h, x, y, 1, rh, col);
    fill_rect_i32(dst, w, h, x + rw - 1, y, 1, rh, col);
}

#[allow(clippy::too_many_arguments)]
fn blit_thumb_rgb(dst: &mut [u32], win_w: u32, band_h: u32, tx: i32, ty: i32, tw: u32, th: u32, tb: &ThumbBitmap) {
    if tb.w == 0 || tb.h == 0 || tw == 0 || th == 0 {
        return;
    }
    let y0 = ty.max(0);
    let y1 = (ty + th as i32).min(band_h as i32);
    let x0 = tx.max(0);
    let x1 = (tx + tw as i32).min(win_w as i32);
    for py in y0..y1 {
        let sy = (((py - ty) as u64 * tb.h as u64) / th as u64).min(tb.h as u64 - 1) as usize;
        let dst_row = py as usize * win_w as usize;
        for px in x0..x1 {
            let sx = (((px - tx) as u64 * tb.w as u64) / tw as u64).min(tb.w as u64 - 1) as usize;
            let si = (sy * tb.w as usize + sx) * 3;
            if si + 2 < tb.rgb.len() {
                dst[dst_row + px as usize] =
                    ((tb.rgb[si] as u32) << 16) | ((tb.rgb[si + 1] as u32) << 8) | (tb.rgb[si + 2] as u32);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_metrics_and_hit_testing_work() {
        let m = GridMetrics::compute(1000, 25, 1.0);
        assert!(m.cols >= 4);
        assert!(m.rows >= 5);
        let (s, e) = m.visible_range(25, 600, 0);
        assert_eq!(s, 0);
        assert!(e > 0 && e <= 25);

        let mut g = ThumbnailGrid::new(0, 25, 1000, 600, 1.0);
        let r0 = m.card_rect(0, 0, 60, g.scroll_y);
        assert_eq!(g.hit_test(r0.x as f64 + 10.0, r0.y as f64 + 10.0, 0, 1000, 60, 600, 25, 1.0), Some(0));
        g.thumbs.insert(24, ThumbBitmap { w: 1, h: 1, rgb: vec![0, 0, 0] });
        g.evict_outside(0, 8);
        assert!(!g.thumbs.contains_key(&24));

        let (tw, th, _) = fit_thumb_dims(600.0, 800.0, 144, 192);
        assert!(tw <= 144 && th <= 192);
    }
}
