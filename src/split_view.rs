//! Side-by-side Split View state supporting either the same document (zero extra RAM)
//! or a second independent file in the right pane (freed when Split View closes).

use crate::document::Document;
use crate::text::TextRenderer;

pub const DIVIDER_PX: u32 = 2;
const DIVIDER_COLOR: u32 = 0x0045_4545;
const DIVIDER_FOCUS_COLOR: u32 = 0x006A_9EFF;
const HEADER_BG: u32 = 0x0026_2626;
const HEADER_BORDER: u32 = 0x003B_3B3B;
const HEADER_TEXT: u32 = 0x00D8_D8D8;

/// Independent document held by the right pane when comparing two different files.
pub struct SplitDoc {
    pub title: String,
    pub doc: Box<dyn Document>,
    pub page_sizes: Vec<(f32, f32)>,
}

/// Horizontal geometry of the two split panes inside `[doc_x, doc_x + doc_w)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SplitGeometry {
    pub left_x: u32,
    pub left_w: u32,
    pub divider_x: u32,
    pub divider_w: u32,
    pub right_x: u32,
    pub right_w: u32,
}

pub fn compute_geometry(doc_x: u32, doc_w: u32, scale: f64) -> SplitGeometry {
    let divider_w = ((DIVIDER_PX as f64) * scale).round().max(2.0) as u32;
    if doc_w <= divider_w + 4 {
        return SplitGeometry {
            left_x: doc_x,
            left_w: doc_w,
            divider_x: doc_x + doc_w,
            divider_w: 0,
            right_x: doc_x + doc_w,
            right_w: 0,
        };
    }
    let usable = doc_w - divider_w;
    let left_w = usable / 2;
    let right_w = usable - left_w;
    SplitGeometry {
        left_x: doc_x,
        left_w,
        divider_x: doc_x + left_w,
        divider_w,
        right_x: doc_x + left_w + divider_w,
        right_w,
    }
}

pub fn right_header_h(scale: f64) -> u32 {
    (22.0 * scale).round().max(18.0) as u32
}

/// Cached 3-byte RGB region for the right pane of Split View (dropped when closed).
pub struct SplitRegion {
    pub page_index: usize,
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub scale: f32,
    pub rotation: u16,
    pub rgb: Vec<u8>,
}

impl SplitRegion {
    pub fn covers(&self, x: u32, y: u32, w: u32, h: u32, page: usize, scale: f32, rotation: u16) -> bool {
        self.page_index == page
            && self.rotation == rotation
            && (self.scale - scale).abs() < 0.001
            && self.x <= x
            && self.y <= y
            && self.x + self.width >= x + w
            && self.y + self.height >= y + h
    }
}

pub struct SplitView {
    pub right_page: usize,
    pub right_scroll_y: i64,
    pub right_scroll_x: i64,
    pub focus_right: bool,
    pub right_region: Option<SplitRegion>,
    pub other_doc: Option<SplitDoc>,
}

impl SplitView {
    pub fn new_same_file(current_page: usize, page_count: usize) -> Self {
        let right_page = if page_count > 1 {
            (current_page + 1).min(page_count - 1)
        } else {
            0
        };
        Self {
            right_page,
            right_scroll_y: 0,
            right_scroll_x: 0,
            focus_right: false,
            right_region: None,
            other_doc: None,
        }
    }

    pub fn new_other_file(title: String, doc: Box<dyn Document>, page_sizes: Vec<(f32, f32)>) -> Self {
        Self {
            right_page: 0,
            right_scroll_y: 0,
            right_scroll_x: 0,
            focus_right: true,
            right_region: None,
            other_doc: Some(SplitDoc { title, doc, page_sizes }),
        }
    }

    pub fn is_same_file(&self) -> bool {
        self.other_doc.is_none()
    }

    pub fn right_page_count(&self, active_page_count: usize) -> usize {
        self.other_doc.as_ref().map_or(active_page_count, |d| d.page_sizes.len())
    }

    pub fn right_page_size_pt(&self, active_page_sizes: &[(f32, f32)]) -> (f32, f32) {
        let sizes = self.other_doc.as_ref().map_or(active_page_sizes, |d| &d.page_sizes);
        sizes.get(self.right_page).copied().unwrap_or((595.0, 842.0))
    }

    pub fn is_over_right(&self, mx: f64, doc_x: u32, doc_w: u32, scale: f64) -> bool {
        let g = compute_geometry(doc_x, doc_w, scale);
        g.right_w > 0 && mx >= g.right_x as f64 && mx < (g.right_x + g.right_w) as f64
    }

    pub fn scroll_right(&mut self, dx: i32, dy: i32, page_w: u32, page_h: u32, pane_w: u32, pane_h: u32, page_count: usize) {
        let max_x = (page_w as i64 - pane_w as i64).max(0);
        let max_y = (page_h as i64 - pane_h as i64).max(0);
        self.right_scroll_x = (self.right_scroll_x + dx as i64).clamp(0, max_x);
        let next_y = self.right_scroll_y + dy as i64;
        if next_y > max_y && dy > 0 && self.right_page + 1 < page_count {
            self.right_page += 1;
            self.right_scroll_y = 0;
            self.right_region = None;
        } else if next_y < 0 && dy < 0 && self.right_page > 0 {
            self.right_page -= 1;
            self.right_scroll_y = i64::MAX / 4;
            self.right_region = None;
        } else {
            self.right_scroll_y = next_y.clamp(0, max_y);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn ensure_region(
        &mut self,
        active_doc: &dyn Document,
        active_page_count: usize,
        scale: f32,
        rotation: u16,
        pane_w: u32,
        pane_h: u32,
        active_skip: &[(u32, i32)],
    ) -> Result<(), String> {
        let (doc, page_count, skip): (&dyn Document, usize, &[(u32, i32)]) = match &self.other_doc {
            Some(od) => (od.doc.as_ref(), od.page_sizes.len(), &[]),
            None => (active_doc, active_page_count, active_skip),
        };
        if page_count == 0 || pane_w == 0 || pane_h == 0 {
            return Ok(());
        }
        self.right_page = self.right_page.min(page_count - 1);
        let (pw_pt, ph_pt) = doc.page_size(self.right_page, rotation);
        let pw = ((pw_pt * scale).round() as u32).max(1);
        let ph = ((ph_pt * scale).round() as u32).max(1);
        let max_x = (pw as i64 - pane_w as i64).max(0);
        let max_y = (ph as i64 - pane_h as i64).max(0);
        self.right_scroll_x = self.right_scroll_x.clamp(0, max_x);
        self.right_scroll_y = self.right_scroll_y.clamp(0, max_y);

        let rx = self.right_scroll_x as u32;
        let ry = self.right_scroll_y as u32;
        let rw = pane_w.min(pw.saturating_sub(rx)).max(1);
        let rh = pane_h.min(ph.saturating_sub(ry)).max(1);
        if self
            .right_region
            .as_ref()
            .is_some_and(|r| r.covers(rx, ry, rw, rh, self.right_page, scale, rotation))
        {
            return Ok(());
        }
        let margin = pane_h / 4;
        let reg_y0 = ry.saturating_sub(margin);
        let reg_y1 = (ry + rh + margin).min(ph);
        let reg_h = reg_y1.saturating_sub(reg_y0).max(1);
        let bmp = doc.render_region(self.right_page, scale, rotation, rx, reg_y0, rw, reg_h, skip)?;
        let len = (bmp.width as usize).saturating_mul(bmp.height as usize).saturating_mul(3);
        let mut rgb = Vec::new();
        if rgb.try_reserve_exact(len).is_err() {
            return Err("Out of memory.".to_string());
        }
        for px in bmp.pixels.chunks_exact(4) {
            rgb.extend_from_slice(&px[..3]);
        }
        self.right_region = Some(SplitRegion {
            page_index: self.right_page,
            x: rx,
            y: reg_y0,
            width: bmp.width,
            height: bmp.height,
            scale,
            rotation,
            rgb,
        });
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_right_band(
        &self,
        dst: &mut [u32],
        win_w: u32,
        geom: SplitGeometry,
        full_pdf_h: u32,
        band_y_off: i32,
        band_pdf_h: u32,
        bg_color: u32,
        scale: f64,
        active_title: &str,
        active_page_count: usize,
        mut tr: Option<&mut TextRenderer>,
    ) {
        if geom.right_w == 0 {
            return;
        }
        let div_col = if self.focus_right { DIVIDER_FOCUS_COLOR } else { DIVIDER_COLOR };
        for row in 0..band_pdf_h as usize {
            let base = row * win_w as usize;
            let d0 = base + geom.divider_x as usize;
            let d1 = (d0 + geom.divider_w as usize).min(dst.len());
            if d0 < d1 {
                dst[d0..d1].fill(div_col);
            }
            let r0 = base + geom.right_x as usize;
            let r1 = (r0 + geom.right_w as usize).min(dst.len());
            if r0 < r1 {
                dst[r0..r1].fill(bg_color);
            }
        }
        let hdr_h = right_header_h(scale);
        let content_h = full_pdf_h.saturating_sub(hdr_h);
        if let Some(reg) = &self.right_region {
            let off_x = ((geom.right_w as i64 - reg.width as i64) / 2).max(0) as i32;
            let off_y = hdr_h as i32
                + if reg.height < content_h {
                    ((content_h as i64 - reg.height as i64) / 2).max(0) as i32
                } else {
                    0
                };
            let dst_x0 = geom.right_x as i32 + off_x;
            let dst_y0 = off_y + reg.y as i32 - self.right_scroll_y as i32 - band_y_off;
            let x0 = dst_x0.max(geom.right_x as i32) as usize;
            let x1 = (dst_x0 + reg.width as i32).min((geom.right_x + geom.right_w) as i32) as usize;
            if x0 < x1 {
                for row in 0..band_pdf_h as usize {
                    let abs_y = band_y_off + row as i32;
                    if abs_y < hdr_h as i32 {
                        continue;
                    }
                    let sy_i = row as i32 - dst_y0;
                    if sy_i < 0 || sy_i >= reg.height as i32 {
                        continue;
                    }
                    let src_row = sy_i as usize * reg.width as usize;
                    let dst_row = row * win_w as usize;
                    for dx in x0..x1 {
                        let sx = (dx as i32 - dst_x0) as usize;
                        let si = (src_row + sx) * 3;
                        if si + 2 < reg.rgb.len() {
                            dst[dst_row + dx] =
                                ((reg.rgb[si] as u32) << 16) | ((reg.rgb[si + 1] as u32) << 8) | (reg.rgb[si + 2] as u32);
                        }
                    }
                }
            }
        }
        // Compact right-pane header bar drawn above content so both panes stay readable.
        if band_y_off < hdr_h as i32 {
            let draw_h = (hdr_h as i32 - band_y_off).min(band_pdf_h as i32).max(0) as u32;
            for row in 0..draw_h as usize {
                let abs_y = band_y_off + row as i32;
                let col = if abs_y + 1 == hdr_h as i32 { HEADER_BORDER } else { HEADER_BG };
                let r0 = row * win_w as usize + geom.right_x as usize;
                let r1 = (r0 + geom.right_w as usize).min(dst.len());
                if r0 < r1 {
                    dst[r0..r1].fill(col);
                }
            }
            if band_y_off == 0 {
                if let Some(ren) = tr.as_deref_mut() {
                    let (title, total) = match &self.other_doc {
                        Some(od) => (od.title.as_str(), od.page_sizes.len()),
                        None => (active_title, active_page_count),
                    };
                    let lbl = format!("{title}  —  page {} / {}", self.right_page + 1, total.max(1));
                    let pad = (8.0 * scale).round() as i32;
                    ren.draw_text_in_rect(
                        dst, win_w, band_pdf_h,
                        geom.right_x as i32 + pad, 0,
                        geom.right_w.saturating_sub(pad as u32 * 2), hdr_h,
                        &lbl, (11.5 * scale) as f32, HEADER_TEXT, false, true,
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_geometry_divides_evenly_with_divider() {
        let g = compute_geometry(200, 1002, 1.0);
        assert_eq!(g.left_x, 200);
        assert_eq!(g.left_w, 500);
        assert_eq!(g.divider_x, 700);
        assert_eq!(g.divider_w, 2);
        assert_eq!(g.right_x, 702);
        assert_eq!(g.right_w, 500);
    }

    #[test]
    fn split_view_scroll_steps_pages_at_bounds() {
        let mut sv = SplitView::new_same_file(0, 3);
        assert_eq!(sv.right_page, 1);
        assert!(sv.is_same_file());
        sv.scroll_right(0, 100, 400, 500, 400, 500, 3);
        assert_eq!(sv.right_page, 2);
        assert_eq!(sv.right_scroll_y, 0);
        sv.scroll_right(0, -100, 400, 500, 400, 500, 3);
        assert_eq!(sv.right_page, 1);
    }
}
