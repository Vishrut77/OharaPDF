use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::document::{LinkTarget, PageText, TextBox, TextChar};
use crate::dwrite_text::{self, DrawBlock, DrawDeco, LaidOutLine, StyledTextRun, TextHAlign, TextRunStyle};
use crate::flow_layout::{
    Block, CONTENT_HEIGHT_PT, CONTENT_WIDTH_PT, DEFAULT_BODY_PT, DEFAULT_LINE_SPACING, DEFAULT_MONO_PT,
    HeadingEntry, Inline, ListMarker, MARGIN_PT, TableAlign, TextViewSettings, build_outline_children,
    compute_table_col_widths,
};
use crate::markdown::{self, ClassifiedLink, inlines_plain_text};
use crate::outline::OutlineItem;

const CODE_PAD_X: f32 = 8.0;
const CODE_PAD_Y: f32 = 6.0;
const TABLE_PAD_X: f32 = 6.0;
const TABLE_PAD_Y: f32 = 4.0;
const COL_QUOTE_BAR: u32 = 0x00C8_CCD2;
const COL_RULE: u32 = 0x00D0_D7DE;
const COL_CODE_BG: u32 = 0x00F4_F5F8;
const COL_FM_BG: u32 = 0x00F0_F1F4;
const COL_CODE_BORDER: u32 = 0x00E1_E4E8;
const COL_TBL_HEAD_BG: u32 = 0x00F0_F3F7;
const COL_TBL_GRID: u32 = 0x00D0_D7DE;
const COL_IMG_BG: u32 = 0x00F6_F8FA;
const COL_IMG_BORDER: u32 = 0x00D0_D7DE;
const COL_PLACEHOLDER_TXT: u32 = 0x0057_606A;
const COL_MARKER: u32 = 0x004A_5058;

#[derive(Clone, Debug)]
pub struct MdPage {
    pub first_frag: u32,
    pub frag_count: u32,
    pub start_char: u32,
    pub end_char: u32,
}

#[derive(Clone, Debug)]
pub struct MdFragment {
    pub block_idx: u32,
    pub x_pt: f32,
    pub y_pt: f32,
    pub w_pt: f32,
    pub h_pt: f32,
    pub char_start: u32,
    pub kind: FragKind,
}

#[derive(Clone, Debug)]
pub enum FragKind {
    Rich {
        byte_start: usize,
        byte_end: usize,
        is_code_box: bool,
        is_front_matter: bool,
        quote_depth: u16,
        marker: Option<(ListMarker, f32)>,
        pad_top_pt: f32,
    },
    Rule {
        quote_depth: u16,
    },
    Image {
        quote_depth: u16,
    },
    Table {
        col_widths: Vec<f32>,
        header_h_pt: f32,
        row_start: usize,
        row_end: usize,
        row_heights: Vec<f32>,
        quote_depth: u16,
    },
}

#[derive(Clone, Debug)]
pub struct LinkHitBox {
    pub href: String,
    pub rect: TextBox,
}

pub struct LaidBlocks {
    pub pages: Vec<MdPage>,
    pub frags: Vec<MdFragment>,
    pub headings: Vec<HeadingEntry>,
    pub anchors: HashMap<String, (usize, f32)>,
}

pub struct MdState {
    pub raw_text: String,
    pub base_dir: Option<PathBuf>,
    pub settings: TextViewSettings,
    pub blocks: Vec<Block>,
    pub pages: Vec<MdPage>,
    pub frags: Vec<MdFragment>,
    pub headings: Vec<HeadingEntry>,
    pub anchors: HashMap<String, (usize, f32)>,
    link_cache: Mutex<Option<(usize, Vec<LinkHitBox>)>>,
}

impl MdState {
    pub fn open_with_progress(
        path: &Path,
        settings: TextViewSettings,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(u8),
    ) -> Result<Self, String> {
        let bytes = std::fs::read(path).map_err(|e| format!("Could not read '{}': {e}", path.display()))?;
        let (raw_text, _enc) = crate::text_file::detect_and_decode(&bytes)?;
        if cancel.load(Ordering::Relaxed) {
            return Err("Opening cancelled.".to_string());
        }
        let base_dir = path.parent().filter(|p| !p.as_os_str().is_empty()).map(Path::to_path_buf);
        Self::from_raw_text(raw_text, base_dir, settings, cancel, on_progress)
    }

    pub fn repaginate(
        &self,
        settings: TextViewSettings,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(u8),
    ) -> Result<Self, String> {
        Self::from_raw_text(self.raw_text.clone(), self.base_dir.clone(), settings, cancel, on_progress)
    }

    fn from_raw_text(
        raw_text: String,
        base_dir: Option<PathBuf>,
        settings: TextViewSettings,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(u8),
    ) -> Result<Self, String> {
        on_progress(5);
        let parsed = markdown::parse_markdown_str(&raw_text, base_dir.as_deref(), settings.font_size_pt);
        let laid = paginate_blocks_layout(&parsed.blocks, settings, cancel, on_progress)?;
        Ok(Self {
            raw_text,
            base_dir: parsed.base_dir,
            settings,
            blocks: parsed.blocks,
            pages: laid.pages,
            frags: laid.frags,
            headings: laid.headings,
            anchors: laid.anchors,
            link_cache: Mutex::new(None),
        })
    }

    pub fn page_for_char(&self, char_offset: u32) -> (usize, f32) {
        if self.pages.is_empty() {
            return (0, 0.0);
        }
        let idx = self.pages.partition_point(|p| p.end_char <= char_offset).min(self.pages.len() - 1);
        let p = &self.pages[idx];
        let s = p.first_frag as usize;
        let e = s + p.frag_count as usize;
        let frs = &self.frags[s..e];
        let pos = frs.partition_point(|f| f.char_start <= char_offset).saturating_sub(1);
        let y_pt = frs.get(pos).map_or(0.0, |f| (f.y_pt - MARGIN_PT).max(0.0));
        (idx, y_pt)
    }

    pub fn char_offset_at(&self, page: usize, offset_pt: f32) -> Option<u32> {
        let p = self.pages.get(page)?;
        let s = p.first_frag as usize;
        let e = s + p.frag_count as usize;
        let target_y = MARGIN_PT + offset_pt.max(0.0);
        let f = self.frags[s..e]
            .iter()
            .find(|f| f.y_pt + f.h_pt * 0.5 >= target_y)
            .or_else(|| self.frags[s..e].first())?;
        Some(f.char_start)
    }

    pub fn outline_children(&self, parent_first: Option<(u32, i32)>, depth: u16) -> Vec<OutlineItem> {
        build_outline_children(&self.headings, parent_first, depth)
    }

    pub fn heading_for_page(&self, page: usize) -> Option<String> {
        let mut best: Option<&str> = None;
        for h in &self.headings {
            if h.page <= page {
                best = Some(h.title.as_str());
            } else {
                break;
            }
        }
        best.map(str::to_string)
    }

    pub fn link_hover_at(&self, page: usize, x_pt: f32, y_pt: f32) -> Option<(String, TextBox)> {
        let mut guard = self.link_cache.lock().ok()?;
        let hits = match &*guard {
            Some((cached_page, boxes)) if *cached_page == page => boxes,
            _ => {
                let computed = self.compute_page_link_boxes(page).unwrap_or_default();
                *guard = Some((page, computed));
                &guard.as_ref()?.1
            }
        };
        let hit = hits.iter().find(|h| {
            x_pt >= h.rect.x
                && x_pt <= h.rect.x + h.rect.width
                && y_pt >= h.rect.y
                && y_pt <= h.rect.y + h.rect.height
        })?;
        match markdown::classify_link(&hit.href, self.base_dir.as_deref()) {
            ClassifiedLink::ExternalUrl(u) => Some((u, hit.rect)),
            ClassifiedLink::Anchor(slug) => Some((format!("#{slug}"), hit.rect)),
            ClassifiedLink::LocalDoc(_) => Some((hit.href.clone(), hit.rect)),
            ClassifiedLink::Blocked => Some((format!("Blocked link: {}", hit.href), hit.rect)),
        }
    }

    pub fn link_at(&self, page: usize, x_pt: f32, y_pt: f32) -> Option<LinkTarget> {
        let mut guard = self.link_cache.lock().ok()?;
        let hits = match &*guard {
            Some((cached_page, boxes)) if *cached_page == page => boxes,
            _ => {
                let computed = self.compute_page_link_boxes(page).unwrap_or_default();
                *guard = Some((page, computed));
                &guard.as_ref()?.1
            }
        };
        let hit = hits.iter().find(|h| {
            x_pt >= h.rect.x
                && x_pt <= h.rect.x + h.rect.width
                && y_pt >= h.rect.y
                && y_pt <= h.rect.y + h.rect.height
        })?;
        match markdown::classify_link(&hit.href, self.base_dir.as_deref()) {
            ClassifiedLink::ExternalUrl(url) => Some(LinkTarget::Url(url)),
            ClassifiedLink::Anchor(slug) => {
                self.anchors.get(&slug).map(|&(pg, y)| LinkTarget::Internal { page: pg, y_pt: y })
            }
            ClassifiedLink::LocalDoc(p) => Some(LinkTarget::OpenFile(p)),
            ClassifiedLink::Blocked => None,
        }
    }

    fn compute_page_link_boxes(&self, page: usize) -> Result<Vec<LinkHitBox>, String> {
        let Some(p) = self.pages.get(page) else { return Ok(Vec::new()) };
        extract_page_slice_links(&self.blocks, &self.frags, p, self.settings)
    }

    pub fn render_unrotated_region(
        &self,
        page: usize,
        zoom: f32,
        reg_x: u32,
        reg_y: u32,
        w: u32,
        h: u32,
    ) -> Result<crate::document::Bitmap, String> {
        let p = self.pages.get(page).ok_or_else(|| "Page index out of range.".to_string())?;
        render_page_slice(&self.blocks, &self.frags, p, self.settings, zoom, reg_x, reg_y, w, h, &|_| None)
    }

    pub fn page_text(&self, page: usize) -> Result<PageText, String> {
        let p = self.pages.get(page).ok_or_else(|| "Page index out of range.".to_string())?;
        extract_page_slice_text(&self.blocks, &self.frags, p, self.settings)
    }
}

/// Extract clickable hyperlink bounding boxes for a single laid-out page slice.
pub fn extract_page_slice_links(
    blocks: &[Block],
    frags: &[MdFragment],
    page: &MdPage,
    settings: TextViewSettings,
) -> Result<Vec<LinkHitBox>, String> {
    let s = page.first_frag as usize;
    let e = s + page.frag_count as usize;
    let mut out = Vec::new();
    for frag in &frags[s..e] {
        let blk = &blocks[frag.block_idx as usize];
        match &frag.kind {
            FragKind::Rich { byte_start, byte_end, .. } => {
                if let Some((inlines, line_sp)) = rich_block_inlines(blk) {
                    let owned = inlines_to_owned_runs_for(inlines, settings);
                    let sliced = slice_runs_by_bytes(&owned, *byte_start, *byte_end);
                    let link_indices: Vec<usize> = sliced
                        .iter()
                        .enumerate()
                        .filter_map(|(i, r)| r.href.as_ref().map(|_| i))
                        .collect();
                    if link_indices.is_empty() {
                        continue;
                    }
                    let db = DrawBlock {
                        x_pt: frag.x_pt,
                        y_pt: frag.y_pt,
                        max_w_pt: frag.w_pt,
                        wrap: true,
                        wrap_chars: false,
                        align: block_align(blk),
                        line_spacing: line_sp,
                        runs: sliced.iter().map(|r| StyledTextRun { text: &r.text, style: r.style }).collect(),
                        bg_rect: None,
                    };
                    for (r_idx, boxes) in dwrite_text::extract_run_boxes_in_block(&db, &link_indices)? {
                        if let Some(href) = &sliced[r_idx].href {
                            for b in boxes {
                                out.push(LinkHitBox { href: href.clone(), rect: b });
                            }
                        }
                    }
                }
            }
            FragKind::Table { col_widths, header_h_pt, row_start, row_end, row_heights, .. } => {
                let Block::Table { alignments, headers, rows, .. } = blk else { continue };
                let header_runs = table_cell_runs_for(headers, true, settings);
                collect_row_link_boxes(frag.x_pt, frag.y_pt, *header_h_pt, col_widths, alignments, &header_runs, &mut out)?;
                let mut ry = frag.y_pt + *header_h_pt;
                for (ri, r) in (*row_start..*row_end).enumerate() {
                    let rh = row_heights.get(ri).copied().unwrap_or(18.0);
                    let cell_runs = table_cell_runs_for(&rows[r], false, settings);
                    collect_row_link_boxes(frag.x_pt, ry, rh, col_widths, alignments, &cell_runs, &mut out)?;
                    ry += rh;
                }
            }
            _ => {}
        }
    }
    Ok(out)
}

/// Render a clipped page region for one `MdPage` slice, loading ZIP images on demand if provided.
#[allow(clippy::too_many_arguments)]
pub fn render_page_slice(
    blocks: &[Block],
    frags: &[MdFragment],
    page: &MdPage,
    settings: TextViewSettings,
    zoom: f32,
    reg_x: u32,
    reg_y: u32,
    w: u32,
    h: u32,
    zip_loader: &dyn Fn(&str) -> Option<Vec<u8>>,
) -> Result<crate::document::Bitmap, String> {
    let y_top = reg_y as f32 / zoom - 6.0;
    let y_bot = (reg_y + h) as f32 / zoom + 6.0;
    let s = page.first_frag as usize;
    let e = s + page.frag_count as usize;

    let mut owned_texts: Vec<(usize, OwnedBlockSpec)> = Vec::new();
    let mut decos: Vec<DrawDeco> = Vec::new();

    for (fi, frag) in frags[s..e].iter().enumerate() {
        if frag.y_pt + frag.h_pt < y_top || frag.y_pt > y_bot {
            continue;
        }
        let blk = &blocks[frag.block_idx as usize];
        match &frag.kind {
            FragKind::Rich {
                byte_start,
                byte_end,
                is_code_box,
                is_front_matter,
                quote_depth,
                marker,
                pad_top_pt,
            } => {
                push_quote_bars(*quote_depth, frag.x_pt, frag.y_pt, frag.h_pt, &mut decos);
                if *is_code_box {
                    let bg = if *is_front_matter { COL_FM_BG } else { COL_CODE_BG };
                    decos.push(DrawDeco::FillRect {
                        x_pt: frag.x_pt,
                        y_pt: frag.y_pt,
                        w_pt: frag.w_pt,
                        h_pt: frag.h_pt,
                        color: bg,
                    });
                    decos.push(DrawDeco::StrokeRect {
                        x_pt: frag.x_pt,
                        y_pt: frag.y_pt,
                        w_pt: frag.w_pt,
                        h_pt: frag.h_pt,
                        border_pt: 0.75,
                        color: COL_CODE_BORDER,
                    });
                    let text = block_code_text(blk);
                    let sub = &text[*byte_start..*byte_end];
                    let style = code_block_style(settings.font_size_pt, *is_front_matter);
                    owned_texts.push((
                        fi,
                        OwnedBlockSpec {
                            x_pt: frag.x_pt + CODE_PAD_X,
                            y_pt: frag.y_pt + *pad_top_pt,
                            max_w_pt: (frag.w_pt - CODE_PAD_X * 2.0).max(40.0),
                            wrap_chars: true,
                            align: TextHAlign::Left,
                            line_spacing: 1.38,
                            runs: vec![OwnedRun { text: sub.to_string(), style, href: None }],
                        },
                    ));
                } else if let Some((inlines, line_sp)) = rich_block_inlines(blk) {
                    if let Some((m, first_h)) = marker {
                        push_list_marker(m, frag.x_pt, frag.y_pt, *first_h, settings.font_size_pt, &mut decos, &mut owned_texts, fi);
                    }
                    let owned = inlines_to_owned_runs_for(inlines, settings);
                    let sliced = slice_runs_by_bytes(&owned, *byte_start, *byte_end);
                    owned_texts.push((
                        fi,
                        OwnedBlockSpec {
                            x_pt: frag.x_pt,
                            y_pt: frag.y_pt,
                            max_w_pt: frag.w_pt,
                            wrap_chars: false,
                            align: block_align(blk),
                            line_spacing: line_sp,
                            runs: sliced,
                        },
                    ));
                }
            }
            FragKind::Rule { quote_depth } => {
                push_quote_bars(*quote_depth, frag.x_pt, frag.y_pt, frag.h_pt, &mut decos);
                decos.push(DrawDeco::FillRect {
                    x_pt: frag.x_pt,
                    y_pt: frag.y_pt + frag.h_pt * 0.5 - 0.5,
                    w_pt: frag.w_pt,
                    h_pt: 1.0,
                    color: COL_RULE,
                });
            }
            FragKind::Image { quote_depth } => {
                push_quote_bars(*quote_depth, frag.x_pt, frag.y_pt, frag.h_pt, &mut decos);
                if let Block::Image { src, alt, resolved_path, zip_entry, error_note, .. } = blk {
                    if let Some(entry) = zip_entry {
                        decos.push(DrawDeco::ZipPicture {
                            entry: entry.clone(),
                            x_pt: frag.x_pt,
                            y_pt: frag.y_pt,
                            w_pt: frag.w_pt,
                            h_pt: frag.h_pt,
                        });
                    } else if let Some(img_path) = resolved_path {
                        decos.push(DrawDeco::Picture {
                            path: img_path.clone(),
                            x_pt: frag.x_pt,
                            y_pt: frag.y_pt,
                            w_pt: frag.w_pt,
                            h_pt: frag.h_pt,
                        });
                    } else {
                        decos.push(DrawDeco::FillRect {
                            x_pt: frag.x_pt,
                            y_pt: frag.y_pt,
                            w_pt: frag.w_pt,
                            h_pt: frag.h_pt,
                            color: COL_IMG_BG,
                        });
                        decos.push(DrawDeco::StrokeRect {
                            x_pt: frag.x_pt,
                            y_pt: frag.y_pt,
                            w_pt: frag.w_pt,
                            h_pt: frag.h_pt,
                            border_pt: 1.0,
                            color: COL_IMG_BORDER,
                        });
                        let label = image_placeholder_text(alt, src, error_note.as_deref());
                        let st = TextRunStyle { color: COL_PLACEHOLDER_TXT, ..TextRunStyle::body(9.5) };
                        owned_texts.push((
                            fi,
                            OwnedBlockSpec {
                                x_pt: frag.x_pt + 10.0,
                                y_pt: frag.y_pt + 8.0,
                                max_w_pt: (frag.w_pt - 20.0).max(60.0),
                                wrap_chars: true,
                                align: TextHAlign::Left,
                                line_spacing: 1.35,
                                runs: vec![OwnedRun { text: label, style: st, href: None }],
                            },
                        ));
                    }
                }
            }
            FragKind::Table { col_widths, header_h_pt, row_start, row_end, row_heights, quote_depth } => {
                push_quote_bars(*quote_depth, frag.x_pt, frag.y_pt, frag.h_pt, &mut decos);
                let Block::Table { alignments, headers, rows, .. } = blk else { continue };
                let total_w: f32 = col_widths.iter().sum();
                decos.push(DrawDeco::FillRect {
                    x_pt: frag.x_pt,
                    y_pt: frag.y_pt,
                    w_pt: total_w,
                    h_pt: *header_h_pt,
                    color: COL_TBL_HEAD_BG,
                });
                decos.push(DrawDeco::StrokeRect {
                    x_pt: frag.x_pt,
                    y_pt: frag.y_pt,
                    w_pt: total_w,
                    h_pt: frag.h_pt,
                    border_pt: 0.75,
                    color: COL_TBL_GRID,
                });
                let mut cx = frag.x_pt;
                for &cw in col_widths.iter().take(col_widths.len().saturating_sub(1)) {
                    cx += cw;
                    decos.push(DrawDeco::FillRect {
                        x_pt: cx,
                        y_pt: frag.y_pt,
                        w_pt: 0.75,
                        h_pt: frag.h_pt,
                        color: COL_TBL_GRID,
                    });
                }
                let mut ry = frag.y_pt + *header_h_pt;
                decos.push(DrawDeco::FillRect { x_pt: frag.x_pt, y_pt: ry, w_pt: total_w, h_pt: 1.0, color: COL_TBL_GRID });
                let h_runs = table_cell_runs_for(headers, true, settings);
                push_table_row_blocks(frag.x_pt, frag.y_pt, col_widths, alignments, h_runs, &mut owned_texts, fi);
                for (ri, r) in (*row_start..*row_end).enumerate() {
                    let rh = row_heights.get(ri).copied().unwrap_or(18.0);
                    let cell_runs = table_cell_runs_for(&rows[r], false, settings);
                    push_table_row_blocks(frag.x_pt, ry, col_widths, alignments, cell_runs, &mut owned_texts, fi);
                    ry += rh;
                    if ri + 1 < (*row_end - *row_start) {
                        decos.push(DrawDeco::FillRect { x_pt: frag.x_pt, y_pt: ry, w_pt: total_w, h_pt: 0.75, color: COL_TBL_GRID });
                    }
                }
            }
        }
    }

    let draw_blocks: Vec<DrawBlock<'_>> = owned_texts
        .iter()
        .map(|(_, sp)| DrawBlock {
            x_pt: sp.x_pt,
            y_pt: sp.y_pt,
            max_w_pt: sp.max_w_pt,
            wrap: true,
            wrap_chars: sp.wrap_chars,
            align: sp.align,
            line_spacing: sp.line_spacing,
            runs: sp.runs.iter().map(|r| StyledTextRun { text: &r.text, style: r.style }).collect(),
            bg_rect: None,
        })
        .collect();

    dwrite_text::render_scene_region_with(&decos, &draw_blocks, zoom, reg_x, reg_y, w, h, zip_loader)
}

/// Extract character hit-test boxes for one `MdPage` slice (used for text selection, copy, and Find).
pub fn extract_page_slice_text(
    blocks: &[Block],
    frags: &[MdFragment],
    page: &MdPage,
    settings: TextViewSettings,
) -> Result<PageText, String> {
    let s = page.first_frag as usize;
    let e = s + page.frag_count as usize;
    let mut chars = Vec::new();
    let mut line_idx = 0usize;

    for frag in &frags[s..e] {
        let blk = &blocks[frag.block_idx as usize];
        match &frag.kind {
            FragKind::Rich { byte_start, byte_end, is_code_box, is_front_matter, pad_top_pt, .. } => {
                if *is_code_box {
                    let text = block_code_text(blk);
                    let sub = &text[*byte_start..*byte_end];
                    let style = code_block_style(settings.font_size_pt, *is_front_matter);
                    let db = DrawBlock {
                        x_pt: frag.x_pt + CODE_PAD_X,
                        y_pt: frag.y_pt + *pad_top_pt,
                        max_w_pt: (frag.w_pt - CODE_PAD_X * 2.0).max(40.0),
                        wrap: true,
                        wrap_chars: true,
                        align: TextHAlign::Left,
                        line_spacing: 1.38,
                        runs: vec![StyledTextRun { text: sub, style }],
                        bg_rect: None,
                    };
                    let lines = dwrite_text::extract_block_char_boxes(&db, line_idx, &mut chars)?;
                    push_newline_char(&mut chars, line_idx + lines.saturating_sub(1), frag.y_pt, frag.h_pt);
                    line_idx += lines;
                } else if let Some((inlines, line_sp)) = rich_block_inlines(blk) {
                    let owned = inlines_to_owned_runs_for(inlines, settings);
                    let sliced = slice_runs_by_bytes(&owned, *byte_start, *byte_end);
                    let db = DrawBlock {
                        x_pt: frag.x_pt,
                        y_pt: frag.y_pt,
                        max_w_pt: frag.w_pt,
                        wrap: true,
                        wrap_chars: false,
                        align: block_align(blk),
                        line_spacing: line_sp,
                        runs: sliced.iter().map(|r| StyledTextRun { text: &r.text, style: r.style }).collect(),
                        bg_rect: None,
                    };
                    let lines = dwrite_text::extract_block_char_boxes(&db, line_idx, &mut chars)?;
                    push_newline_char(&mut chars, line_idx + lines.saturating_sub(1), frag.y_pt, frag.h_pt);
                    line_idx += lines;
                }
            }
            FragKind::Table { col_widths, header_h_pt, row_start, row_end, row_heights, .. } => {
                let Block::Table { alignments, headers, rows, .. } = blk else { continue };
                let h_runs = table_cell_runs_for(headers, true, settings);
                extract_row_chars(frag.x_pt, frag.y_pt, *header_h_pt, col_widths, alignments, &h_runs, &mut line_idx, &mut chars)?;
                let mut ry = frag.y_pt + *header_h_pt;
                for (ri, r) in (*row_start..*row_end).enumerate() {
                    let rh = row_heights.get(ri).copied().unwrap_or(18.0);
                    let cell_runs = table_cell_runs_for(&rows[r], false, settings);
                    extract_row_chars(frag.x_pt, ry, rh, col_widths, alignments, &cell_runs, &mut line_idx, &mut chars)?;
                    ry += rh;
                }
            }
            FragKind::Image { .. } => {
                if let Block::Image { alt, src, resolved_path, zip_entry, .. } = blk {
                    let has_img = resolved_path.is_some() || zip_entry.is_some();
                    if !has_img || !alt.is_empty() {
                        let label = if has_img { alt.clone() } else { format!("[Image: {}] {}", alt, src) };
                        let st = TextRunStyle::body(9.5);
                        let db = DrawBlock::plain(frag.x_pt + 6.0, frag.y_pt + 6.0, (frag.w_pt - 12.0).max(40.0), true, 1.35, vec![StyledTextRun { text: &label, style: st }]);
                        let lines = dwrite_text::extract_block_char_boxes(&db, line_idx, &mut chars)?;
                        push_newline_char(&mut chars, line_idx + lines.saturating_sub(1), frag.y_pt, frag.h_pt);
                        line_idx += lines;
                    }
                }
            }
            FragKind::Rule { .. } => {}
        }
    }
    Ok(PageText { chars })
}

#[derive(Clone)]
struct OwnedRun {
    text: String,
    style: TextRunStyle,
    href: Option<String>,
}

struct OwnedBlockSpec {
    x_pt: f32,
    y_pt: f32,
    max_w_pt: f32,
    wrap_chars: bool,
    align: TextHAlign,
    line_spacing: f32,
    runs: Vec<OwnedRun>,
}

fn push_newline_char(chars: &mut Vec<TextChar>, line: usize, y_pt: f32, h_pt: f32) {
    let end_x = chars.last().filter(|c| c.line == line).map_or(MARGIN_PT, |c| c.box_pts.x + c.box_pts.width);
    chars.push(TextChar {
        ch: '\n',
        line,
        box_pts: TextBox { x: end_x, y: y_pt, width: 1.0, height: h_pt.min(20.0) },
    });
}

fn inlines_to_owned_runs_for(inlines: &[Inline], settings: TextViewSettings) -> Vec<OwnedRun> {
    let mut out = Vec::with_capacity(inlines.len());
    let serif_fam = settings.serif.then(dwrite_text::pick_serif_font);
    let fallback = TextRunStyle {
        font_family: serif_fam.unwrap_or("Segoe UI"),
        ..TextRunStyle::body(settings.font_size_pt)
    };
    let map_style = |mut st: TextRunStyle| -> TextRunStyle {
        if let Some(sf) = serif_fam {
            if st.font_family == "Segoe UI" {
                st.font_family = sf;
            }
        }
        st
    };
    for (idx, inl) in inlines.iter().enumerate() {
        let style = out.last().map_or(fallback, |r: &OwnedRun| r.style);
        match inl {
            Inline::Text { text, style } | Inline::Code { text, style } => {
                if !text.is_empty() {
                    out.push(OwnedRun { text: text.clone(), style: map_style(*style), href: None });
                }
            }
            Inline::Link { text, url, style } => {
                if !text.is_empty() {
                    out.push(OwnedRun { text: text.clone(), style: map_style(*style), href: Some(url.clone()) });
                }
            }
            Inline::SoftBreak => {
                let s = if idx + 1 < inlines.len() { " " } else { "" };
                if !s.is_empty() {
                    out.push(OwnedRun { text: s.to_string(), style, href: None });
                }
            }
            Inline::HardBreak => {
                out.push(OwnedRun { text: "\n".to_string(), style, href: None });
            }
        }
    }
    out
}

fn block_align(blk: &Block) -> TextHAlign {
    match blk {
        Block::RichParagraph { align, .. } | Block::Heading { align, .. } => *align,
        _ => TextHAlign::Left,
    }
}

fn slice_runs_by_bytes(runs: &[OwnedRun], byte_start: usize, byte_end: usize) -> Vec<OwnedRun> {
    let mut off = 0usize;
    let mut out = Vec::new();
    for r in runs {
        let r_end = off + r.text.len();
        if byte_end > off && byte_start < r_end {
            let s = byte_start.saturating_sub(off);
            let e = (byte_end - off).min(r.text.len());
            if s < e {
                out.push(OwnedRun { text: r.text[s..e].to_string(), style: r.style, href: r.href.clone() });
            }
        }
        off = r_end;
    }
    out
}

fn rich_block_inlines(blk: &Block) -> Option<(&[Inline], f32)> {
    match blk {
        Block::Heading { inlines, .. } => Some((inlines, 1.25)),
        Block::RichParagraph { inlines, .. } | Block::ListItem { inlines, .. } => Some((inlines, DEFAULT_LINE_SPACING)),
        _ => None,
    }
}

fn block_code_text(blk: &Block) -> &str {
    match blk {
        Block::CodeBlock { text, .. } => text.as_str(),
        _ => "",
    }
}

fn code_block_style(body_size_pt: f32, is_front_matter: bool) -> TextRunStyle {
    let scale = body_size_pt / DEFAULT_BODY_PT;
    let base = if is_front_matter { 9.0 } else { DEFAULT_MONO_PT };
    TextRunStyle {
        color: if is_front_matter { 0x0057_606A } else { 0x0024_2424 },
        ..TextRunStyle::monospace((base * scale).max(7.5))
    }
}

fn block_indent(blk: &Block) -> crate::flow_layout::BlockIndent {
    match blk {
        Block::RichParagraph { indent, .. }
        | Block::Heading { indent, .. }
        | Block::CodeBlock { indent, .. }
        | Block::ListItem { indent, .. }
        | Block::Table { indent, .. }
        | Block::Rule { indent, .. }
        | Block::Image { indent, .. } => *indent,
    }
}

fn block_char_start(blk: &Block) -> u32 {
    match blk {
        Block::RichParagraph { char_start, .. }
        | Block::Heading { char_start, .. }
        | Block::CodeBlock { char_start, .. }
        | Block::ListItem { char_start, .. }
        | Block::Table { char_start, .. }
        | Block::Rule { char_start, .. }
        | Block::Image { char_start, .. } => *char_start,
    }
}

fn push_quote_bars(quote_depth: u16, frag_x: f32, y_pt: f32, h_pt: f32, decos: &mut Vec<DrawDeco>) {
    for q in 0..quote_depth {
        let bx = frag_x - (quote_depth - q) as f32 * 16.0 + 2.0;
        decos.push(DrawDeco::FillRect {
            x_pt: bx.max(MARGIN_PT - 14.0),
            y_pt,
            w_pt: 2.5,
            h_pt: h_pt.max(2.0),
            color: COL_QUOTE_BAR,
        });
    }
}

#[allow(clippy::too_many_arguments)]
fn push_list_marker(
    marker: &ListMarker,
    x_pt: f32,
    y_pt: f32,
    first_h_pt: f32,
    body_pt: f32,
    decos: &mut Vec<DrawDeco>,
    owned_texts: &mut Vec<(usize, OwnedBlockSpec)>,
    fi: usize,
) {
    match marker {
        ListMarker::None => {}
        ListMarker::Bullet => {
            let st = TextRunStyle { color: COL_MARKER, ..TextRunStyle::body(body_pt) };
            owned_texts.push((
                fi,
                OwnedBlockSpec {
                    x_pt: x_pt - 12.0,
                    y_pt,
                    max_w_pt: 12.0,
                    wrap_chars: false,
                    align: TextHAlign::Left,
                    line_spacing: DEFAULT_LINE_SPACING,
                    runs: vec![OwnedRun { text: "•".to_string(), style: st, href: None }],
                },
            ));
        }
        ListMarker::Number(n) => {
            let st = TextRunStyle { color: COL_MARKER, ..TextRunStyle::body(body_pt) };
            let lbl = format!("{n}.");
            let w = (lbl.len() as f32 * body_pt * 0.65).max(16.0);
            owned_texts.push((
                fi,
                OwnedBlockSpec {
                    x_pt: x_pt - w - 4.0,
                    y_pt,
                    max_w_pt: w,
                    wrap_chars: false,
                    align: TextHAlign::Right,
                    line_spacing: DEFAULT_LINE_SPACING,
                    runs: vec![OwnedRun { text: lbl, style: st, href: None }],
                },
            ));
        }
        ListMarker::Task(checked) => {
            let box_sz = (body_pt * 0.82).clamp(8.0, 14.0);
            let ty = y_pt + (first_h_pt - box_sz) * 0.5;
            decos.push(DrawDeco::Checkbox {
                x_pt: x_pt - box_sz - 5.0,
                y_pt: ty,
                size_pt: box_sz,
                checked: *checked,
                color: COL_MARKER,
            });
        }
    }
}

fn table_cell_runs_for(cells: &[Vec<Inline>], is_header: bool, settings: TextViewSettings) -> Vec<Vec<OwnedRun>> {
    cells
        .iter()
        .map(|cell| {
            let mut runs = inlines_to_owned_runs_for(cell, settings);
            if runs.is_empty() {
                runs.push(OwnedRun { text: String::new(), style: TextRunStyle::body(settings.font_size_pt), href: None });
            }
            if is_header {
                for r in &mut runs {
                    r.style.bold = true;
                }
            }
            runs
        })
        .collect()
}

fn dwrite_align(a: TableAlign) -> TextHAlign {
    match a {
        TableAlign::Center => TextHAlign::Center,
        TableAlign::Right => TextHAlign::Right,
        TableAlign::Left | TableAlign::None => TextHAlign::Left,
    }
}

fn push_table_row_blocks(
    row_x: f32,
    row_y: f32,
    col_widths: &[f32],
    alignments: &[TableAlign],
    cell_runs: Vec<Vec<OwnedRun>>,
    out: &mut Vec<(usize, OwnedBlockSpec)>,
    fi: usize,
) {
    let mut cx = row_x;
    for (ci, (cw, runs)) in col_widths.iter().zip(cell_runs).enumerate() {
        let align = dwrite_align(alignments.get(ci).copied().unwrap_or(TableAlign::None));
        if !runs.iter().all(|r| r.text.is_empty()) {
            out.push((
                fi,
                OwnedBlockSpec {
                    x_pt: cx + TABLE_PAD_X,
                    y_pt: row_y + TABLE_PAD_Y,
                    max_w_pt: (cw - TABLE_PAD_X * 2.0).max(12.0),
                    wrap_chars: false,
                    align,
                    line_spacing: 1.35,
                    runs,
                },
            ));
        }
        cx += cw;
    }
}

fn collect_row_link_boxes(
    row_x: f32,
    row_y: f32,
    _row_h: f32,
    col_widths: &[f32],
    alignments: &[TableAlign],
    cell_runs: &[Vec<OwnedRun>],
    out: &mut Vec<LinkHitBox>,
) -> Result<(), String> {
    let mut cx = row_x;
    for (ci, (cw, runs)) in col_widths.iter().zip(cell_runs).enumerate() {
        let link_indices: Vec<usize> = runs.iter().enumerate().filter_map(|(i, r)| r.href.as_ref().map(|_| i)).collect();
        if !link_indices.is_empty() {
            let align = dwrite_align(alignments.get(ci).copied().unwrap_or(TableAlign::None));
            let db = DrawBlock {
                x_pt: cx + TABLE_PAD_X,
                y_pt: row_y + TABLE_PAD_Y,
                max_w_pt: (cw - TABLE_PAD_X * 2.0).max(12.0),
                wrap: true,
                wrap_chars: false,
                align,
                line_spacing: 1.35,
                runs: runs.iter().map(|r| StyledTextRun { text: &r.text, style: r.style }).collect(),
                bg_rect: None,
            };
            for (r_idx, boxes) in dwrite_text::extract_run_boxes_in_block(&db, &link_indices)? {
                if let Some(href) = &runs[r_idx].href {
                    for b in boxes {
                        out.push(LinkHitBox { href: href.clone(), rect: b });
                    }
                }
            }
        }
        cx += cw;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn extract_row_chars(
    row_x: f32,
    row_y: f32,
    row_h: f32,
    col_widths: &[f32],
    alignments: &[TableAlign],
    cell_runs: &[Vec<OwnedRun>],
    line_idx: &mut usize,
    chars: &mut Vec<TextChar>,
) -> Result<(), String> {
    let mut cx = row_x;
    for (ci, (cw, runs)) in col_widths.iter().zip(cell_runs).enumerate() {
        let align = dwrite_align(alignments.get(ci).copied().unwrap_or(TableAlign::None));
        if !runs.iter().all(|r| r.text.is_empty()) {
            let db = DrawBlock {
                x_pt: cx + TABLE_PAD_X,
                y_pt: row_y + TABLE_PAD_Y,
                max_w_pt: (cw - TABLE_PAD_X * 2.0).max(12.0),
                wrap: true,
                wrap_chars: false,
                align,
                line_spacing: 1.35,
                runs: runs.iter().map(|r| StyledTextRun { text: &r.text, style: r.style }).collect(),
                bg_rect: None,
            };
            let _ = dwrite_text::extract_block_char_boxes(&db, *line_idx, chars)?;
            chars.push(TextChar {
                ch: ' ',
                line: *line_idx,
                box_pts: TextBox { x: cx + cw - 2.0, y: row_y, width: 1.0, height: row_h },
            });
        }
        cx += cw;
    }
    push_newline_char(chars, *line_idx, row_y, row_h);
    *line_idx += 1;
    Ok(())
}

fn image_placeholder_text(alt: &str, src: &str, err: Option<&str>) -> String {
    let label = if alt.is_empty() { "Image" } else { alt };
    let note = err.unwrap_or("Unavailable");
    format!("[{label}] ({note})\n{src}")
}

// ---------------------------------------------------------------------------
// Markdown Paginator
// ---------------------------------------------------------------------------

struct PagedBuilder {
    pages: Vec<MdPage>,
    frags: Vec<MdFragment>,
    headings: Vec<HeadingEntry>,
    anchors: HashMap<String, (usize, f32)>,
    page_first_frag: u32,
    cur_y: f32,
}

impl PagedBuilder {
    fn new() -> Self {
        Self {
            pages: Vec::new(),
            frags: Vec::new(),
            headings: Vec::new(),
            anchors: HashMap::new(),
            page_first_frag: 0,
            cur_y: 0.0,
        }
    }

    fn flush_page(&mut self) {
        let first = self.page_first_frag as usize;
        let end = self.frags.len();
        let count = (end - first) as u32;
        let (start_char, end_char) = if count > 0 {
            (self.frags[first].char_start, self.frags[end - 1].char_start + 1)
        } else {
            let prev = self.pages.last().map_or(0, |p| p.end_char);
            (prev, prev)
        };
        self.pages.push(MdPage { first_frag: self.page_first_frag, frag_count: count, start_char, end_char });
        self.page_first_frag = end as u32;
        self.cur_y = 0.0;
    }

    fn cur_page_idx(&self) -> usize {
        self.pages.len()
    }
}

/// Lay out and paginate `blocks` onto A4 pages under `settings` (shared by Markdown and EPUB).
pub fn paginate_blocks_layout(
    blocks: &[Block],
    settings: TextViewSettings,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(u8),
) -> Result<LaidBlocks, String> {
    let mut pb = PagedBuilder::new();
    let n = blocks.len().max(1);

    let mut idx = 0usize;
    while idx < blocks.len() {
        if idx & 0xFF == 0 {
            if cancel.load(Ordering::Relaxed) {
                return Err("Opening cancelled.".to_string());
            }
            on_progress((10 + (idx * 85) / n).min(99) as u8);
        }
        let blk = &blocks[idx];
        let indent = block_indent(blk);
        let x_pt = MARGIN_PT + indent.left_pt();
        let max_w_pt = (CONTENT_WIDTH_PT - indent.left_pt()).max(80.0);

        match blk {
            Block::Heading { level, id_slug, inlines, align, margin_top_pt, margin_bottom_pt, page_break_before, page_break_after, .. } => {
                if *page_break_before && pb.cur_y > 0.0 {
                    pb.flush_page();
                }
                let scale = settings.font_size_pt / DEFAULT_BODY_PT;
                let default_above = match *level { 1 => 14.0, 2 => 11.0, _ => 8.0 } * scale;
                let space_above = if pb.cur_y > 0.0 { default_above.max(*margin_top_pt) } else { 0.0 };
                let space_below = (5.0 * scale).max(*margin_bottom_pt);
                let owned = inlines_to_owned_runs_for(inlines, settings);
                let styled: Vec<StyledTextRun<'_>> = owned.iter().map(|r| StyledTextRun { text: &r.text, style: r.style }).collect();
                let lines = dwrite_text::measure_styled_block(&styled, max_w_pt, true, false, *align, 1.25)?;
                let h_pt: f32 = lines.iter().map(|l| l.height_pt).sum();
                let next_min = blocks.get(idx + 1).map_or(Ok(0.0), |nb| min_height_of_next(nb, settings.font_size_pt))?;
                if pb.cur_y > 0.0 && pb.cur_y + space_above + h_pt + space_below + next_min > CONTENT_HEIGHT_PT {
                    pb.flush_page();
                } else {
                    pb.cur_y += space_above;
                }
                let page_y = MARGIN_PT + pb.cur_y;
                let pg = pb.cur_page_idx();
                let plain = inlines_plain_text(inlines);
                pb.headings.push(HeadingEntry { title: plain, level: *level, page: pg, y_pt: (page_y - MARGIN_PT).max(0.0) });
                if !id_slug.is_empty() {
                    pb.anchors.entry(id_slug.clone()).or_insert((pg, (page_y - MARGIN_PT).max(0.0)));
                }
                let total_bytes = owned.iter().map(|r| r.text.len()).sum();
                pb.frags.push(MdFragment {
                    block_idx: idx as u32,
                    x_pt,
                    y_pt: page_y,
                    w_pt: max_w_pt,
                    h_pt,
                    char_start: block_char_start(blk),
                    kind: FragKind::Rich {
                        byte_start: 0,
                        byte_end: total_bytes,
                        is_code_box: false,
                        is_front_matter: false,
                        quote_depth: indent.quote,
                        marker: None,
                        pad_top_pt: 0.0,
                    },
                });
                pb.cur_y += h_pt + space_below;
                if *page_break_after {
                    pb.flush_page();
                }
            }
            Block::RichParagraph { inlines, align, first_line_indent_pt, margin_top_pt, margin_bottom_pt, page_break_before, page_break_after, .. } => {
                if *page_break_before && pb.cur_y > 0.0 {
                    pb.flush_page();
                }
                if pb.cur_y > 0.0 && *margin_top_pt > 0.0 {
                    pb.cur_y += *margin_top_pt;
                }
                let owned = inlines_to_owned_runs_for(inlines, settings);
                let gap = *margin_bottom_pt;
                if *first_line_indent_pt > 1.0 && !owned.is_empty() {
                    place_indented_paragraph(&mut pb, idx as u32, block_char_start(blk), x_pt, max_w_pt, *first_line_indent_pt, &owned, *align, indent.quote, gap)?;
                } else {
                    let styled: Vec<StyledTextRun<'_>> = owned.iter().map(|r| StyledTextRun { text: &r.text, style: r.style }).collect();
                    let lines = dwrite_text::measure_styled_block(&styled, max_w_pt, true, false, *align, DEFAULT_LINE_SPACING)?;
                    place_split_text_lines(&mut pb, idx as u32, block_char_start(blk), x_pt, max_w_pt, &lines, false, false, indent.quote, None, gap);
                }
                if *page_break_after {
                    pb.flush_page();
                }
            }
            Block::ListItem { marker, inlines, margin_top_pt, margin_bottom_pt, .. } => {
                if pb.cur_y > 0.0 && *margin_top_pt > 0.0 {
                    pb.cur_y += *margin_top_pt;
                }
                let owned = inlines_to_owned_runs_for(inlines, settings);
                let styled: Vec<StyledTextRun<'_>> = owned.iter().map(|r| StyledTextRun { text: &r.text, style: r.style }).collect();
                let lines = dwrite_text::measure_styled_block(&styled, max_w_pt, true, false, TextHAlign::Left, DEFAULT_LINE_SPACING)?;
                let gap = if *margin_bottom_pt > 0.0 { *margin_bottom_pt } else { 3.5 * (settings.font_size_pt / DEFAULT_BODY_PT) };
                place_split_text_lines(&mut pb, idx as u32, block_char_start(blk), x_pt, max_w_pt, &lines, false, false, indent.quote, Some(marker.clone()), gap);
            }
            Block::CodeBlock { text, is_front_matter, .. } => {
                let st = code_block_style(settings.font_size_pt, *is_front_matter);
                let inner_w = (max_w_pt - CODE_PAD_X * 2.0).max(40.0);
                let lines = dwrite_text::measure_styled_block(
                    &[StyledTextRun { text, style: st }],
                    inner_w,
                    true,
                    true,
                    TextHAlign::Left,
                    1.38,
                )?;
                let lines_h: f32 = lines.iter().map(|l| l.height_pt).sum();
                let total_h = lines_h + CODE_PAD_Y * 2.0;
                if pb.cur_y > 0.0 && total_h <= CONTENT_HEIGHT_PT && pb.cur_y + total_h > CONTENT_HEIGHT_PT {
                    pb.flush_page();
                }
                place_split_code_lines(&mut pb, idx as u32, block_char_start(blk), x_pt, max_w_pt, &lines, *is_front_matter, indent.quote);
                pb.cur_y += 7.0 * (settings.font_size_pt / DEFAULT_BODY_PT);
            }
            Block::Rule { .. } => {
                let h = 14.0;
                if pb.cur_y > 0.0 && pb.cur_y + h > CONTENT_HEIGHT_PT {
                    pb.flush_page();
                }
                pb.frags.push(MdFragment {
                    block_idx: idx as u32,
                    x_pt,
                    y_pt: MARGIN_PT + pb.cur_y,
                    w_pt: max_w_pt,
                    h_pt: h,
                    char_start: block_char_start(blk),
                    kind: FragKind::Rule { quote_depth: indent.quote },
                });
                pb.cur_y += h + 4.0;
            }
            Block::Image { width_pt, height_pt, is_cover_page, .. } => {
                if *is_cover_page {
                    if pb.cur_y > 0.0 {
                        pb.flush_page();
                    }
                    let (max_cw, max_ch) = (crate::flow_layout::A4_WIDTH_PT - 24.0, crate::flow_layout::A4_HEIGHT_PT - 24.0);
                    let scale = (max_cw / (*width_pt).max(1.0)).min(max_ch / (*height_pt).max(1.0)).min(1.0);
                    let dw = (*width_pt * scale).max(12.0);
                    let dh = (*height_pt * scale).max(12.0);
                    pb.frags.push(MdFragment {
                        block_idx: idx as u32,
                        x_pt: (crate::flow_layout::A4_WIDTH_PT - dw) * 0.5,
                        y_pt: (crate::flow_layout::A4_HEIGHT_PT - dh) * 0.5,
                        w_pt: dw,
                        h_pt: dh,
                        char_start: block_char_start(blk),
                        kind: FragKind::Image { quote_depth: 0 },
                    });
                    pb.flush_page();
                } else {
                    let w = (*width_pt).min(max_w_pt);
                    let h = (*height_pt).min(CONTENT_HEIGHT_PT);
                    if pb.cur_y > 0.0 && pb.cur_y + h > CONTENT_HEIGHT_PT {
                        pb.flush_page();
                    }
                    pb.frags.push(MdFragment {
                        block_idx: idx as u32,
                        x_pt,
                        y_pt: MARGIN_PT + pb.cur_y,
                        w_pt: w,
                        h_pt: h,
                        char_start: block_char_start(blk),
                        kind: FragKind::Image { quote_depth: indent.quote },
                    });
                    pb.cur_y += h + 8.0;
                }
            }
            Block::Table { alignments, headers, rows, .. } => {
                place_table_block(
                    &mut pb,
                    idx as u32,
                    block_char_start(blk),
                    x_pt,
                    max_w_pt,
                    alignments,
                    headers,
                    rows,
                    indent.quote,
                    settings,
                )?;
                pb.cur_y += 8.0;
            }
        }
        if pb.pages.len() >= crate::safe_alloc::MAX_PAGE_COUNT {
            return Err(format!("Document has more than {} pages.", crate::safe_alloc::MAX_PAGE_COUNT));
        }
        idx += 1;
    }

    if pb.frags.len() as u32 > pb.page_first_frag || pb.pages.is_empty() {
        pb.flush_page();
    }
    crate::safe_alloc::check_page_count(pb.pages.len())?;
    on_progress(100);
    Ok(LaidBlocks {
        pages: pb.pages,
        frags: pb.frags,
        headings: pb.headings,
        anchors: pb.anchors,
    })
}

#[allow(clippy::too_many_arguments)]
fn place_indented_paragraph(
    pb: &mut PagedBuilder,
    block_idx: u32,
    char_start: u32,
    x_pt: f32,
    max_w_pt: f32,
    first_indent: f32,
    owned: &[OwnedRun],
    align: TextHAlign,
    quote_depth: u16,
    gap: f32,
) -> Result<(), String> {
    let w0 = (max_w_pt - first_indent).max(40.0);
    let styled0: Vec<StyledTextRun<'_>> = owned.iter().map(|r| StyledTextRun { text: &r.text, style: r.style }).collect();
    let lines0 = dwrite_text::measure_styled_block(&styled0, w0, true, false, align, DEFAULT_LINE_SPACING)?;
    let Some(first_line) = lines0.first().copied() else { return Ok(()) };
    if lines0.len() == 1 {
        place_split_text_lines(pb, block_idx, char_start, x_pt + first_indent, w0, &lines0, false, false, quote_depth, None, gap);
        return Ok(());
    }
    let tail_runs = slice_runs_by_bytes(owned, first_line.byte_end, owned.iter().map(|r| r.text.len()).sum());
    let tail_styled: Vec<StyledTextRun<'_>> = tail_runs.iter().map(|r| StyledTextRun { text: &r.text, style: r.style }).collect();
    let tail_lines = dwrite_text::measure_styled_block(&tail_styled, max_w_pt, true, false, align, DEFAULT_LINE_SPACING)?;
    if pb.cur_y > 0.0 && pb.cur_y + first_line.height_pt + tail_lines.first().map_or(0.0, |l| l.height_pt) > CONTENT_HEIGHT_PT {
        pb.flush_page();
    }
    pb.frags.push(MdFragment {
        block_idx,
        x_pt: x_pt + first_indent,
        y_pt: MARGIN_PT + pb.cur_y,
        w_pt: w0,
        h_pt: first_line.height_pt,
        char_start,
        kind: FragKind::Rich {
            byte_start: first_line.byte_start,
            byte_end: first_line.byte_end,
            is_code_box: false,
            is_front_matter: false,
            quote_depth,
            marker: None,
            pad_top_pt: 0.0,
        },
    });
    pb.cur_y += first_line.height_pt;
    let shifted: Vec<LaidOutLine> = tail_lines
        .into_iter()
        .map(|l| LaidOutLine {
            byte_start: first_line.byte_end + l.byte_start,
            byte_end: first_line.byte_end + l.byte_end,
            char_start: first_line.char_start + lines0[1].char_start + l.char_start,
            ..l
        })
        .collect();
    place_split_text_lines(pb, block_idx, char_start, x_pt, max_w_pt, &shifted, false, false, quote_depth, None, gap);
    Ok(())
}

fn min_height_of_next(blk: &Block, body_pt: f32) -> Result<f32, String> {
    match blk {
        Block::Image { height_pt, .. } => Ok((*height_pt).min(CONTENT_HEIGHT_PT)),
        Block::Rule { .. } => Ok(14.0),
        Block::CodeBlock { text, is_front_matter, indent, .. } => {
            let st = code_block_style(body_pt, *is_front_matter);
            let w = (CONTENT_WIDTH_PT - indent.left_pt() - CODE_PAD_X * 2.0).max(40.0);
            let lines = dwrite_text::measure_styled_block(&[StyledTextRun { text, style: st }], w, true, true, TextHAlign::Left, 1.38)?;
            let first2: f32 = lines.iter().take(2).map(|l| l.height_pt).sum();
            Ok(first2 + CODE_PAD_Y * 2.0)
        }
        Block::Table { .. } => Ok(44.0),
        _ => Ok((body_pt * DEFAULT_LINE_SPACING * 2.0).min(48.0)),
    }
}

#[allow(clippy::too_many_arguments)]
fn place_split_text_lines(
    pb: &mut PagedBuilder,
    block_idx: u32,
    char_start: u32,
    x_pt: f32,
    max_w_pt: f32,
    lines: &[LaidOutLine],
    is_code_box: bool,
    is_front_matter: bool,
    quote_depth: u16,
    mut marker: Option<ListMarker>,
    after_gap: f32,
) {
    let n = lines.len();
    if n == 0 {
        return;
    }
    let min_start: f32 = if n >= 3 { lines.iter().take(2).map(|l| l.height_pt).sum() } else { lines[0].height_pt };
    if pb.cur_y > 0.0 && pb.cur_y + min_start > CONTENT_HEIGHT_PT {
        pb.flush_page();
    }

    let mut start_idx = 0usize;
    while start_idx < n {
        let mut end_idx = start_idx;
        let mut slice_h = 0.0f32;
        while end_idx < n {
            let lh = lines[end_idx].height_pt;
            let rem = n - end_idx;
            if end_idx > start_idx {
                if pb.cur_y + slice_h + lh > CONTENT_HEIGHT_PT {
                    break;
                }
                if rem == 2 && n >= 3 && pb.cur_y + slice_h + lh + lines[end_idx + 1].height_pt > CONTENT_HEIGHT_PT {
                    break;
                }
            }
            slice_h += lh;
            end_idx += 1;
        }
        if end_idx == start_idx {
            end_idx = start_idx + 1;
            slice_h = lines[start_idx].height_pt;
        }
        let b0 = lines[start_idx].byte_start;
        let b1 = lines[end_idx - 1].byte_end;
        let first_h = lines[start_idx].height_pt;
        let ch = char_start + lines[start_idx].char_start as u32;
        pb.frags.push(MdFragment {
            block_idx,
            x_pt,
            y_pt: MARGIN_PT + pb.cur_y,
            w_pt: max_w_pt,
            h_pt: slice_h,
            char_start: ch,
            kind: FragKind::Rich {
                byte_start: b0,
                byte_end: b1,
                is_code_box,
                is_front_matter,
                quote_depth,
                marker: marker.take().map(|m| (m, first_h)),
                pad_top_pt: 0.0,
            },
        });
        pb.cur_y += slice_h;
        start_idx = end_idx;
        if start_idx < n {
            pb.flush_page();
        }
    }
    pb.cur_y += after_gap;
}

#[allow(clippy::too_many_arguments)]
fn place_split_code_lines(
    pb: &mut PagedBuilder,
    block_idx: u32,
    char_start: u32,
    x_pt: f32,
    max_w_pt: f32,
    lines: &[LaidOutLine],
    is_front_matter: bool,
    quote_depth: u16,
) {
    let n = lines.len();
    if n == 0 {
        return;
    }
    let mut start_idx = 0usize;
    while start_idx < n {
        if pb.cur_y > 0.0 && pb.cur_y + CODE_PAD_Y * 2.0 + lines[start_idx].height_pt > CONTENT_HEIGHT_PT {
            pb.flush_page();
        }
        let mut end_idx = start_idx;
        let mut inner_h = 0.0f32;
        while end_idx < n {
            let lh = lines[end_idx].height_pt;
            if end_idx > start_idx && pb.cur_y + CODE_PAD_Y * 2.0 + inner_h + lh > CONTENT_HEIGHT_PT {
                break;
            }
            inner_h += lh;
            end_idx += 1;
        }
        let box_h = inner_h + CODE_PAD_Y * 2.0;
        pb.frags.push(MdFragment {
            block_idx,
            x_pt,
            y_pt: MARGIN_PT + pb.cur_y,
            w_pt: max_w_pt,
            h_pt: box_h,
            char_start: char_start + lines[start_idx].char_start as u32,
            kind: FragKind::Rich {
                byte_start: lines[start_idx].byte_start,
                byte_end: lines[end_idx - 1].byte_end,
                is_code_box: true,
                is_front_matter,
                quote_depth,
                marker: None,
                pad_top_pt: CODE_PAD_Y,
            },
        });
        pb.cur_y += box_h;
        start_idx = end_idx;
        if start_idx < n {
            pb.flush_page();
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn place_table_block(
    pb: &mut PagedBuilder,
    block_idx: u32,
    char_start: u32,
    x_pt: f32,
    max_w_pt: f32,
    alignments: &[TableAlign],
    headers: &[Vec<Inline>],
    rows: &[Vec<Vec<Inline>>],
    quote_depth: u16,
    settings: TextViewSettings,
) -> Result<(), String> {
    let body_pt = settings.font_size_pt;
    let ncols = alignments.len();
    if ncols == 0 {
        return Ok(());
    }
    if ncols > 128 || rows.len().saturating_mul(ncols) > 100_000 {
        return Err(format!(
            "Table is too large ({} rows x {} columns; limit is 128 columns and 100,000 cells).",
            rows.len(),
            ncols
        ));
    }
    let mut nat_w = vec![24.0f32; ncols];
    let measure_row_natural = |cells: &[Vec<Inline>], is_head: bool, out: &mut [f32]| -> Result<(), String> {
        let cell_runs = table_cell_runs_for(cells, is_head, settings);
        for (ci, runs) in cell_runs.iter().enumerate() {
            if runs.iter().all(|r| r.text.is_empty()) {
                continue;
            }
            let st: Vec<StyledTextRun<'_>> = runs.iter().map(|r| StyledTextRun { text: &r.text, style: r.style }).collect();
            let lines = dwrite_text::measure_styled_block(&st, 10_000.0, false, false, TextHAlign::Left, 1.35)?;
            let mw = lines.iter().map(|l| l.width_pt).fold(0.0f32, f32::max);
            out[ci] = out[ci].max(mw + TABLE_PAD_X * 2.0 + 6.0);
        }
        Ok(())
    };
    measure_row_natural(headers, true, &mut nat_w)?;
    for r in rows {
        measure_row_natural(r, false, &mut nat_w)?;
    }
    let col_widths = compute_table_col_widths(&nat_w, max_w_pt);

    let measure_row_h = |cells: &[Vec<Inline>], is_head: bool| -> Result<f32, String> {
        let cell_runs = table_cell_runs_for(cells, is_head, settings);
        let mut max_h = body_pt * 1.35 + TABLE_PAD_Y * 2.0;
        for (cw, runs) in col_widths.iter().zip(&cell_runs) {
            if runs.iter().all(|r| r.text.is_empty()) {
                continue;
            }
            let st: Vec<StyledTextRun<'_>> = runs.iter().map(|r| StyledTextRun { text: &r.text, style: r.style }).collect();
            let lines = dwrite_text::measure_styled_block(&st, (cw - TABLE_PAD_X * 2.0).max(12.0), true, false, TextHAlign::Left, 1.35)?;
            let h: f32 = lines.iter().map(|l| l.height_pt).sum();
            max_h = max_h.max(h + TABLE_PAD_Y * 2.0);
        }
        Ok(max_h)
    };

    let header_h = measure_row_h(headers, true)?;
    let mut row_heights = Vec::with_capacity(rows.len());
    for r in rows {
        row_heights.push(measure_row_h(r, false)?);
    }
    let total_h = header_h + row_heights.iter().sum::<f32>();
    if pb.cur_y > 0.0 && total_h <= CONTENT_HEIGHT_PT && pb.cur_y + total_h > CONTENT_HEIGHT_PT {
        pb.flush_page();
    } else if pb.cur_y > 0.0 && pb.cur_y + header_h + row_heights.first().copied().unwrap_or(0.0) > CONTENT_HEIGHT_PT {
        pb.flush_page();
    }

    let total_w: f32 = col_widths.iter().sum();
    if rows.is_empty() {
        pb.frags.push(MdFragment {
            block_idx,
            x_pt,
            y_pt: MARGIN_PT + pb.cur_y,
            w_pt: total_w,
            h_pt: header_h,
            char_start,
            kind: FragKind::Table {
                col_widths,
                header_h_pt: header_h,
                row_start: 0,
                row_end: 0,
                row_heights: Vec::new(),
                quote_depth,
            },
        });
        pb.cur_y += header_h;
        return Ok(());
    }

    let mut r_idx = 0usize;
    while r_idx < rows.len() {
        if pb.cur_y > 0.0 && pb.cur_y + header_h + row_heights[r_idx] > CONTENT_HEIGHT_PT {
            pb.flush_page();
        }
        let mut end = r_idx;
        let mut used_h = header_h;
        while end < rows.len() {
            let rh = row_heights[end];
            if end > r_idx && pb.cur_y + used_h + rh > CONTENT_HEIGHT_PT {
                break;
            }
            used_h += rh;
            end += 1;
        }
        pb.frags.push(MdFragment {
            block_idx,
            x_pt,
            y_pt: MARGIN_PT + pb.cur_y,
            w_pt: total_w,
            h_pt: used_h,
            char_start,
            kind: FragKind::Table {
                col_widths: col_widths.clone(),
                header_h_pt: header_h,
                row_start: r_idx,
                row_end: end,
                row_heights: row_heights[r_idx..end].to_vec(),
                quote_depth,
            },
        });
        pb.cur_y += used_h;
        r_idx = end;
        if r_idx < rows.len() {
            pb.flush_page();
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow_layout::A4_WIDTH_PT;
    use crate::search;

    #[test]
    fn markdown_renders_finds_links_anchors_and_splits_tables() {
        let mut md = String::from(
            "# Overview\n\nIntro paragraph with `code_here`, **bold**, ~~old~~, [site](https://example.com) and [anchor](#overview).\n\n\
             - [x] First task\n- [ ] Second task\n\n\
             | Col A | Col B | Col C |\n| :--- | :---: | ---: |\n",
        );
        for i in 0..45 {
            md.push_str(&format!("| Row {i} | Center {i} | Right {i} |\n"));
        }
        let dir = std::env::temp_dir().join(format!("pdf_spike_md_test_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let p = dir.join("doc.md");
        std::fs::write(&p, &md).unwrap();

        let cancel = AtomicBool::new(false);
        let st = MdState::open_with_progress(&p, TextViewSettings::markdown_default(), &cancel, &mut |_| {}).unwrap();
        assert!(st.pages.len() >= 2, "45-row table must span >= 2 pages repeating header");
        assert!((st.pages[0].start_char..=st.pages[0].end_char).contains(&0));
        let ol = st.outline_children(None, 0);
        assert_eq!(ol.len(), 1);
        assert_eq!(ol[0].title, "Overview");

        // Second page must contain a Table fragment repeating the header.
        let p1 = &st.pages[1];
        let s1 = p1.first_frag as usize;
        assert!(matches!(st.frags[s1].kind, FragKind::Table { .. }));

        // Text extraction & Find work across page 0 (including table cells row by row).
        let pt0 = st.page_text(0).unwrap();
        assert!(!search::find_matches(&pt0, "code_here", false).is_empty());
        assert!(!search::find_matches(&pt0, "Row 0", false).is_empty());

        // Find link hit coordinates on page 0 from its hover boxes.
        let boxes = st.compute_page_link_boxes(0).unwrap();
        assert_eq!(boxes.len(), 2);
        let ext = &boxes[0];
        let anc = &boxes[1];
        assert_eq!(
            st.link_at(0, ext.rect.x + 2.0, ext.rect.y + 2.0),
            Some(LinkTarget::Url("https://example.com".to_string()))
        );
        assert_eq!(
            st.link_at(0, anc.rect.x + 2.0, anc.rect.y + 2.0),
            Some(LinkTarget::Internal { page: 0, y_pt: 0.0 })
        );

        let bmp = st.render_unrotated_region(0, 96.0 / 72.0, 0, 0, (A4_WIDTH_PT * 96.0 / 72.0) as u32, 800).unwrap();
        assert!(bmp.width > 500 && bmp.height == 800);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
