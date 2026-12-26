use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::document::{
    Bitmap, Document, LinkTarget, PageText, SearchDocFactory, TextBox, TextChar, rotated_size,
};
use crate::dwrite_text::{self, DrawBlock, StyledTextRun, TextRunStyle};
use crate::flow_layout::{
    A4_HEIGHT_PT, A4_WIDTH_PT, CONTENT_HEIGHT_PT, CONTENT_WIDTH_PT, DEFAULT_LINE_SPACING, FlowPage, MARGIN_PT,
    PageSlice, TextViewSettings, char_offset_at_page_pos, flush_page, page_for_char_offset,
};
use crate::flow_md::MdState;
use crate::outline::OutlineItem;
use crate::text_file::{self, NormalizedText, wrap_ascii_line};

struct PlainTextState {
    norm: Arc<NormalizedText>,
    settings: TextViewSettings,
    pages: Vec<FlowPage>,
    slices: Vec<PageSlice>,
    page_w_pt: f32,
    page_h_pt: f32,
    char_w_pt: f32,
}

enum FlowSource {
    Text(PlainTextState),
    Markdown(MdState),
}

/// Paginated flowing document (`.txt`, `.log`, `.nfo`, `.md`, `.markdown`) backed by DirectWrite.
pub struct FlowDocument {
    inner: Arc<FlowSource>,
}

impl FlowDocument {
    /// Open and paginate a plain-text file from disk.
    pub fn open_text(path: &Path, settings: TextViewSettings) -> Result<Self, String> {
        let cancel = AtomicBool::new(false);
        Self::open_text_with_progress(path, settings, &cancel, &mut |_| {})
    }

    /// Open and paginate a plain-text file, reporting percentage progress and checking cancellation.
    pub fn open_text_with_progress(
        path: &Path,
        settings: TextViewSettings,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(u8),
    ) -> Result<Self, String> {
        let (norm, _enc) = text_file::load_text_file(path)?;
        if cancel.load(Ordering::Relaxed) {
            return Err("Opening cancelled.".to_string());
        }
        Self::from_normalized(Arc::new(norm), settings, cancel, on_progress)
    }

    /// Open and paginate plain-text content directly from an in-memory string (used by MOBI).
    pub fn open_text_from_string(content: &str, settings: TextViewSettings) -> Result<Self, String> {
        let norm = text_file::normalize_lines_and_tabs(content.to_string());
        let cancel = AtomicBool::new(false);
        Self::from_normalized(Arc::new(norm), settings, &cancel, &mut |_| {})
    }

    /// Open and paginate a Markdown file from disk.
    pub fn open_markdown(path: &Path, settings: TextViewSettings) -> Result<Self, String> {
        let cancel = AtomicBool::new(false);
        Self::open_markdown_with_progress(path, settings, &cancel, &mut |_| {})
    }

    /// Open and paginate a Markdown file, reporting percentage progress and checking cancellation.
    pub fn open_markdown_with_progress(
        path: &Path,
        settings: TextViewSettings,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(u8),
    ) -> Result<Self, String> {
        let md = MdState::open_with_progress(path, settings, cancel, on_progress)?;
        Ok(Self { inner: Arc::new(FlowSource::Markdown(md)) })
    }

    /// Re-paginate already-loaded text or Markdown without re-reading the file from disk.
    pub fn repaginate(&self, settings: TextViewSettings) -> Result<Self, String> {
        let cancel = AtomicBool::new(false);
        match self.inner.as_ref() {
            FlowSource::Text(st) => Self::from_normalized(Arc::clone(&st.norm), settings, &cancel, &mut |_| {}),
            FlowSource::Markdown(md) => {
                let next = md.repaginate(settings, &cancel, &mut |_| {})?;
                Ok(Self { inner: Arc::new(FlowSource::Markdown(next)) })
            }
        }
    }

    fn from_normalized(
        norm: Arc<NormalizedText>,
        settings: TextViewSettings,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(u8),
    ) -> Result<Self, String> {
        let metrics = dwrite_text::measure_monospace_metrics(settings.font_size_pt)?;
        let (pages, slices, content_w_pt) =
            paginate_plain_text(&norm, settings, metrics.char_w_pt, metrics.line_h_pt, cancel, on_progress)?;
        let page_w_pt = if settings.wrap_lines {
            A4_WIDTH_PT
        } else {
            (content_w_pt + MARGIN_PT * 2.0).max(A4_WIDTH_PT)
        };
        Ok(Self {
            inner: Arc::new(FlowSource::Text(PlainTextState {
                norm,
                settings,
                pages,
                slices,
                page_w_pt,
                page_h_pt: A4_HEIGHT_PT,
                char_w_pt: metrics.char_w_pt,
            })),
        })
    }

    fn unrotated_page_size(&self) -> (f32, f32) {
        match self.inner.as_ref() {
            FlowSource::Text(st) => (st.page_w_pt, st.page_h_pt),
            FlowSource::Markdown(_) => (A4_WIDTH_PT, A4_HEIGHT_PT),
        }
    }

    fn render_unrotated_region(&self, page: usize, zoom: f32, reg_x: u32, reg_y: u32, w: u32, h: u32) -> Result<Bitmap, String> {
        match self.inner.as_ref() {
            FlowSource::Markdown(md) => md.render_unrotated_region(page, zoom, reg_x, reg_y, w, h),
            FlowSource::Text(st) => {
                let p = st.pages.get(page).ok_or_else(|| "Page index out of range.".to_string())?;
                let y_top = reg_y as f32 / zoom - 4.0;
                let y_bot = (reg_y + h) as f32 / zoom + 4.0;
                let style = TextRunStyle::monospace(st.settings.font_size_pt);
                let start = p.first_slice as usize;
                let end = start + p.slice_count as usize;
                let mut blocks = Vec::new();
                for s in &st.slices[start..end] {
                    if s.y_pt + s.height_pt < y_top || s.y_pt > y_bot {
                        continue;
                    }
                    let text = &st.norm.text[s.byte_start as usize..s.byte_end as usize];
                    if text.is_empty() {
                        continue;
                    }
                    blocks.push(DrawBlock::plain(
                        MARGIN_PT,
                        s.y_pt,
                        st.page_w_pt - MARGIN_PT * 2.0,
                        false,
                        DEFAULT_LINE_SPACING,
                        vec![StyledTextRun { text, style }],
                    ));
                }
                dwrite_text::render_blocks_region(&blocks, zoom, reg_x, reg_y, w, h)
            }
        }
    }

    fn render_rotated_region(
        &self,
        page: usize,
        zoom: f32,
        rotation: u16,
        rx: u32,
        ry: u32,
        rw: u32,
        rh: u32,
    ) -> Result<Bitmap, String> {
        let (rw, rh) = crate::safe_alloc::clamp_region_dims(rw, rh);
        let byte_len = crate::safe_alloc::checked_bitmap_len(rw, rh, 4, "flow rotated bitmap")?;
        let (pw_pt, ph_pt) = self.unrotated_page_size();
        let pw_px = (pw_pt * zoom).round().max(1.0) as u32;
        let ph_px = (ph_pt * zoom).round().max(1.0) as u32;
        let (ux0, uy0, uw, uh) = unrotated_subrect(pw_px, ph_px, rotation, rx, ry, rw, rh);
        let src = self.render_unrotated_region(page, zoom, ux0, uy0, uw, uh)?;
        let mut out = crate::safe_alloc::try_bytes_zeroed(byte_len, "flow rotated bitmap")?;
        out.fill(255);
        for dy in 0..rh {
            let gy = ry + dy;
            for dx in 0..rw {
                let gx = rx + dx;
                let (ux, uy) = unrotate_pixel(pw_px, ph_px, rotation, gx, gy);
                if ux >= ux0 && ux < ux0 + uw && uy >= uy0 && uy < uy0 + uh {
                    let s_off = ((uy - uy0) * uw + (ux - ux0)) as usize * 4;
                    let d_off = (dy * rw + dx) as usize * 4;
                    out[d_off..d_off + 4].copy_from_slice(&src.pixels[s_off..s_off + 4]);
                }
            }
        }
        Ok(Bitmap { width: rw, height: rh, pixels: out })
    }
}

impl Document for FlowDocument {
    fn page_count(&self) -> usize {
        match self.inner.as_ref() {
            FlowSource::Text(st) => st.pages.len(),
            FlowSource::Markdown(md) => md.pages.len(),
        }
    }

    fn supports_text(&self) -> bool {
        true
    }

    fn supports_annotations(&self) -> bool {
        false
    }

    fn text_settings(&self) -> Option<TextViewSettings> {
        Some(match self.inner.as_ref() {
            FlowSource::Text(st) => st.settings,
            FlowSource::Markdown(md) => md.settings,
        })
    }

    fn page_start_char(&self, page: usize) -> Option<u32> {
        match self.inner.as_ref() {
            FlowSource::Text(st) => st.pages.get(page).map(|p| p.start_char),
            FlowSource::Markdown(md) => md.pages.get(page).map(|p| p.start_char),
        }
    }

    fn char_offset_at(&self, page: usize, offset_pt: f32) -> Option<u32> {
        match self.inner.as_ref() {
            FlowSource::Text(st) => char_offset_at_page_pos(&st.pages, &st.slices, page, offset_pt),
            FlowSource::Markdown(md) => md.char_offset_at(page, offset_pt),
        }
    }

    fn page_for_char(&self, char_offset: u32) -> Option<(usize, f32)> {
        Some(match self.inner.as_ref() {
            FlowSource::Text(st) => page_for_char_offset(&st.pages, &st.slices, char_offset),
            FlowSource::Markdown(md) => md.page_for_char(char_offset),
        })
    }

    fn repaginate_doc(&self, settings: TextViewSettings) -> Result<Option<Box<dyn Document>>, String> {
        Ok(Some(Box::new(self.repaginate(settings)?)))
    }

    fn has_outline(&self) -> bool {
        matches!(self.inner.as_ref(), FlowSource::Markdown(md) if !md.headings.is_empty())
    }

    fn outline_children(&self, parent_first: Option<(u32, i32)>, depth: u16) -> Vec<OutlineItem> {
        match self.inner.as_ref() {
            FlowSource::Markdown(md) => md.outline_children(parent_first, depth),
            FlowSource::Text(_) => Vec::new(),
        }
    }

    fn outline_heading_for_page(&self, page: usize) -> Option<String> {
        match self.inner.as_ref() {
            FlowSource::Markdown(md) => md.heading_for_page(page),
            FlowSource::Text(_) => None,
        }
    }

    fn link_at(&self, page: usize, x_pt: f32, y_pt: f32) -> Option<LinkTarget> {
        match self.inner.as_ref() {
            FlowSource::Markdown(md) => md.link_at(page, x_pt, y_pt),
            FlowSource::Text(_) => None,
        }
    }

    fn link_hover_at(&self, page: usize, x_pt: f32, y_pt: f32) -> Option<(String, TextBox)> {
        match self.inner.as_ref() {
            FlowSource::Markdown(md) => md.link_hover_at(page, x_pt, y_pt),
            FlowSource::Text(_) => None,
        }
    }

    fn page_size(&self, _page: usize, rotation: u16) -> (f32, f32) {
        let (w, h) = self.unrotated_page_size();
        rotated_size(w, h, rotation)
    }

    fn page_text(&self, page: usize) -> Result<PageText, String> {
        match self.inner.as_ref() {
            FlowSource::Markdown(md) => md.page_text(page),
            FlowSource::Text(st) => {
                let p = st.pages.get(page).ok_or_else(|| "Page index out of range.".to_string())?;
                let start = p.first_slice as usize;
                let end = start + p.slice_count as usize;
                let style = TextRunStyle::monospace(st.settings.font_size_pt);
                let cw = st.char_w_pt;
                let mut chars = Vec::new();
                let mut line_idx = 0usize;

                for s in &st.slices[start..end] {
                    let slice_str = &st.norm.text[s.byte_start as usize..s.byte_end as usize];
                    if slice_str.is_ascii() {
                        for (col, ch) in slice_str.chars().enumerate() {
                            chars.push(TextChar {
                                ch,
                                line: line_idx,
                                box_pts: TextBox { x: MARGIN_PT + col as f32 * cw, y: s.y_pt, width: cw, height: s.height_pt },
                            });
                        }
                    } else {
                        let blk = DrawBlock::plain(
                            MARGIN_PT,
                            s.y_pt,
                            st.page_w_pt - MARGIN_PT * 2.0,
                            false,
                            DEFAULT_LINE_SPACING,
                            vec![StyledTextRun { text: slice_str, style }],
                        );
                        let _ = dwrite_text::extract_block_char_boxes(&blk, line_idx, &mut chars)?;
                    }
                    let end_x = chars.last().filter(|c| c.line == line_idx).map_or(MARGIN_PT, |c| c.box_pts.x + c.box_pts.width);
                    chars.push(TextChar {
                        ch: '\n',
                        line: line_idx,
                        box_pts: TextBox { x: end_x, y: s.y_pt, width: 1.0, height: s.height_pt },
                    });
                    line_idx += 1;
                }
                Ok(PageText { chars })
            }
        }
    }

    fn clone_search_doc(&self) -> Option<SearchDocFactory> {
        let inner = Arc::clone(&self.inner);
        Some(Box::new(move || Ok(Box::new(FlowDocument { inner }))))
    }

    fn render_page(&self, page: usize, zoom: f32, rotation: u16) -> Result<Bitmap, String> {
        let (bw, bh) = self.page_size(page, rotation);
        let w = ((bw * zoom).round() as u32).max(1);
        let h = ((bh * zoom).round() as u32).max(1);
        self.render_region(page, zoom, rotation, 0, 0, w, h, &[])
    }

    fn render_region(
        &self,
        page: usize,
        zoom: f32,
        rotation: u16,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
        _skip_annotations: &[(u32, i32)],
    ) -> Result<Bitmap, String> {
        if width == 0 || height == 0 {
            return Err("Region size must be non-zero.".to_string());
        }
        let (rw, rh) = crate::safe_alloc::clamp_region_dims(width, height);
        let eff_scale = rw as f32 / width as f32;
        let eff_zoom = zoom * eff_scale;
        let eff_x = ((x as f64) * eff_scale as f64).round() as u32;
        let eff_y = ((y as f64) * eff_scale as f64).round() as u32;
        if rotation % 360 == 0 {
            self.render_unrotated_region(page, eff_zoom, eff_x, eff_y, rw, rh)
        } else {
            self.render_rotated_region(page, eff_zoom, rotation, eff_x, eff_y, rw, rh)
        }
    }
}

fn paginate_plain_text(
    norm: &NormalizedText,
    settings: TextViewSettings,
    char_w_pt: f32,
    line_h_pt: f32,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(u8),
) -> Result<(Vec<FlowPage>, Vec<PageSlice>, f32), String> {
    let max_cols = (CONTENT_WIDTH_PT / char_w_pt).floor().max(1.0) as usize;
    let style = TextRunStyle::monospace(settings.font_size_pt);
    let total = norm.lines.len().max(1);
    let mut pages = Vec::new();
    let mut slices = Vec::new();
    let mut page_first = 0u32;
    let mut cur_y = 0.0f32;
    let mut widest_pt = CONTENT_WIDTH_PT;
    let mut line_buf: Vec<(u32, u32, u32, f32)> = Vec::with_capacity(8);

    for (idx, line) in norm.lines.iter().enumerate() {
        if idx & 0xFFF == 0 {
            if cancel.load(Ordering::Relaxed) {
                return Err("Opening cancelled.".to_string());
            }
            on_progress(((idx * 100) / total).min(99) as u8);
        }
        let s_str = &norm.text[line.byte_start as usize..line.byte_end as usize];
        line_buf.clear();
        if line.is_ascii {
            collect_ascii_line(s_str, line.byte_start, line.char_start, settings.wrap_lines, max_cols, char_w_pt, line_h_pt, &mut widest_pt, &mut line_buf);
        } else {
            collect_dwrite_line(s_str, line.byte_start, line.char_start, style, settings.wrap_lines, &mut widest_pt, &mut line_buf)?;
        }
        push_wrapped_line(&line_buf, &mut pages, &mut slices, &mut page_first, &mut cur_y)?;
    }
    if slices.len() as u32 > page_first || pages.is_empty() {
        flush_page(&mut pages, &slices, &mut page_first, &mut cur_y);
    }
    crate::safe_alloc::check_page_count(pages.len())?;
    pages.shrink_to_fit();
    slices.shrink_to_fit();
    on_progress(100);
    Ok((pages, slices, widest_pt))
}

#[allow(clippy::too_many_arguments)]
fn collect_ascii_line(
    s: &str,
    b0: u32,
    ch0: u32,
    wrap: bool,
    max_cols: usize,
    char_w_pt: f32,
    line_h_pt: f32,
    widest_pt: &mut f32,
    out: &mut Vec<(u32, u32, u32, f32)>,
) {
    if !wrap {
        *widest_pt = widest_pt.max(s.len() as f32 * char_w_pt);
        out.push((b0, b0 + s.len() as u32, ch0, line_h_pt));
        return;
    }
    for (rs, re) in wrap_ascii_line(s, max_cols) {
        out.push((b0 + rs as u32, b0 + re as u32, ch0 + rs as u32, line_h_pt));
    }
}

fn collect_dwrite_line(
    s: &str,
    b0: u32,
    ch0: u32,
    style: TextRunStyle,
    wrap: bool,
    widest_pt: &mut f32,
    out: &mut Vec<(u32, u32, u32, f32)>,
) -> Result<(), String> {
    // Bound each DirectWrite paragraph chunk so huge single lines cannot exhaust COM memory.
    const MAX_DWRITE_CHUNK_BYTES: usize = 32_768;
    if s.len() <= MAX_DWRITE_CHUNK_BYTES {
        let laid = dwrite_text::layout_styled_lines(&[StyledTextRun { text: s, style }], CONTENT_WIDTH_PT, wrap, DEFAULT_LINE_SPACING)?;
        for l in laid {
            if !wrap {
                *widest_pt = widest_pt.max(l.width_pt);
            }
            out.push((b0 + l.byte_start as u32, b0 + l.byte_end as u32, ch0 + l.char_start as u32, l.height_pt));
        }
        return Ok(());
    }
    let mut off = 0usize;
    let mut ch_off = 0usize;
    while off < s.len() {
        let mut end = (off + MAX_DWRITE_CHUNK_BYTES).min(s.len());
        while end < s.len() && !s.is_char_boundary(end) {
            end -= 1;
        }
        if end == off {
            end = s[off..].chars().next().map_or(s.len(), |c| off + c.len_utf8());
        }
        let sub = &s[off..end];
        let laid = dwrite_text::layout_styled_lines(&[StyledTextRun { text: sub, style }], CONTENT_WIDTH_PT, wrap, DEFAULT_LINE_SPACING)?;
        for l in laid {
            if !wrap {
                *widest_pt = widest_pt.max(l.width_pt);
            }
            out.push((
                b0 + (off + l.byte_start) as u32,
                b0 + (off + l.byte_end) as u32,
                ch0 + (ch_off + l.char_start) as u32,
                l.height_pt,
            ));
        }
        ch_off += sub.chars().count();
        off = end;
    }
    Ok(())
}

fn push_wrapped_line(
    parts: &[(u32, u32, u32, f32)],
    pages: &mut Vec<FlowPage>,
    slices: &mut Vec<PageSlice>,
    page_first: &mut u32,
    cur_y: &mut f32,
) -> Result<(), String> {
    let n = parts.len();
    if n >= 3 && *cur_y > 0.0 && *cur_y + parts[0].3 + parts[1].3 > CONTENT_HEIGHT_PT {
        flush_page(pages, slices, page_first, cur_y);
        if pages.len() > crate::safe_alloc::MAX_PAGE_COUNT {
            return Err(format!("Document has more than {} pages.", crate::safe_alloc::MAX_PAGE_COUNT));
        }
    }
    for (i, &(bs, be, cs, h)) in parts.iter().enumerate() {
        let rem = n - i;
        if rem == 2 && n >= 3 && *cur_y > 0.0 && *cur_y + h + parts[i + 1].3 > CONTENT_HEIGHT_PT {
            flush_page(pages, slices, page_first, cur_y);
        } else if *cur_y > 0.0 && *cur_y + h > CONTENT_HEIGHT_PT {
            flush_page(pages, slices, page_first, cur_y);
        }
        if pages.len() > crate::safe_alloc::MAX_PAGE_COUNT {
            return Err(format!("Document has more than {} pages.", crate::safe_alloc::MAX_PAGE_COUNT));
        }
        slices.push(PageSlice {
            byte_start: bs,
            byte_end: be,
            char_start: cs,
            y_pt: MARGIN_PT + *cur_y,
            height_pt: h,
        });
        *cur_y += h;
    }
    Ok(())
}

fn unrotate_pixel(pw_px: u32, ph_px: u32, rot: u16, gx: u32, gy: u32) -> (u32, u32) {
    match rot % 360 {
        90 => (gy, ph_px.saturating_sub(1).saturating_sub(gx)),
        180 => (pw_px.saturating_sub(1).saturating_sub(gx), ph_px.saturating_sub(1).saturating_sub(gy)),
        270 => (pw_px.saturating_sub(1).saturating_sub(gy), gx),
        _ => (gx, gy),
    }
}

fn unrotated_subrect(pw_px: u32, ph_px: u32, rot: u16, rx: u32, ry: u32, rw: u32, rh: u32) -> (u32, u32, u32, u32) {
    let corners = [(rx, ry), (rx + rw - 1, ry), (rx, ry + rh - 1), (rx + rw - 1, ry + rh - 1)];
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (u32::MAX, u32::MAX, 0u32, 0u32);
    for (cx, cy) in corners {
        let (ux, uy) = unrotate_pixel(pw_px, ph_px, rot, cx, cy);
        min_x = min_x.min(ux);
        min_y = min_y.min(uy);
        max_x = max_x.max(ux);
        max_y = max_y.max(uy);
    }
    (min_x, min_y, (max_x - min_x + 1).max(1), (max_y - min_y + 1).max(1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search;

    #[test]
    fn flow_doc_supports_unicode_page_text_find_rotation_and_repagination() {
        let dir = std::env::temp_dir().join(format!("pdf_spike_flow_doc_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let p = dir.join("sample.txt");
        let body = "First ASCII line\nहिन्दी में क्षत्रिय विद्यालय\nગુજરાતીમાં કૃષ્ણ\nEmoji 😊🚀 end\n";
        let full = body.repeat(25);
        std::fs::write(&p, &full).unwrap();

        let doc = FlowDocument::open_text(&p, TextViewSettings::plain_text_default()).unwrap();
        assert!(doc.page_count() >= 2);
        assert!(doc.supports_text());
        assert!(!doc.supports_annotations());
        assert_eq!(doc.page_size(0, 0), (A4_WIDTH_PT, A4_HEIGHT_PT));
        assert_eq!(doc.page_size(0, 90), (A4_HEIGHT_PT, A4_WIDTH_PT));

        let pt = doc.page_text(0).unwrap();
        assert!(!search::find_matches(&pt, "क्षत्रिय", false).is_empty());
        assert!(!search::find_matches(&pt, "કૃષ્ણ", false).is_empty());

        let bmp0 = doc.render_region(0, 96.0 / 72.0, 0, 0, 0, 300, 300, &[]).unwrap();
        assert_eq!((bmp0.width, bmp0.height), (300, 300));
        let bmp90 = doc.render_region(0, 96.0 / 72.0, 90, 0, 0, 200, 200, &[]).unwrap();
        assert_eq!((bmp90.width, bmp90.height), (200, 200));

        // Bookmark char offset survives re-pagination at larger font size.
        let ch_off = doc.char_offset_at(1, 50.0).unwrap();
        let big = doc.repaginate(TextViewSettings { font_size_pt: 18.0, ..TextViewSettings::plain_text_default() }).unwrap();
        assert!(big.page_count() > doc.page_count());
        let (mapped_page, _) = big.page_for_char(ch_off).unwrap();
        let start_ch = big.page_start_char(mapped_page).unwrap();
        assert!(start_ch <= ch_off);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn flow_doc_markdown_supports_outline_links_and_repagination() {
        let dir = std::env::temp_dir().join(format!("pdf_spike_flow_md_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let p = dir.join("guide.md");
        let mut md = String::from("# Chapter One\n\n## Section A\n\nParagraph text.\n\n");
        for i in 0..80 {
            md.push_str(&format!("Paragraph item number {i} with enough words to fill pages steadily across re-pagination.\n\n"));
        }
        md.push_str("## Section B\n\nBack to [top](#chapter-one).\n");
        std::fs::write(&p, &md).unwrap();

        let doc = FlowDocument::open_markdown(&p, TextViewSettings::markdown_default()).unwrap();
        assert!(doc.has_outline());
        let roots = doc.outline_children(None, 0);
        assert_eq!(roots.len(), 1);
        let children = doc.outline_children(roots[0].first_child, 1);
        assert_eq!(children.len(), 2);
        assert_eq!(children[0].title, "Section A");
        assert_eq!(children[1].title, "Section B");

        let last_pg = doc.page_count() - 1;
        let pt_last = doc.page_text(last_pg).unwrap();
        let top_hits = search::find_matches(&pt_last, "top", false);
        assert!(!top_hits.is_empty());
        let target = doc.link_at(last_pg, top_hits[0].boxes[0].x + 1.0, top_hits[0].boxes[0].y + 2.0);
        assert_eq!(target, Some(LinkTarget::Internal { page: 0, y_pt: 0.0 }));

        let big = doc.repaginate(TextViewSettings { font_size_pt: 18.0, ..TextViewSettings::markdown_default() }).unwrap();
        assert!(big.page_count() > doc.page_count());
        let big_children = big.outline_children(big.outline_children(None, 0)[0].first_child, 1);
        assert!(big_children[1].page >= children[1].page);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
