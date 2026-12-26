use crate::dwrite_text::TextRunStyle;
use crate::outline::OutlineItem;

pub const A4_WIDTH_PT: f32 = 595.0;
pub const A4_HEIGHT_PT: f32 = 842.0;
pub const MARGIN_PT: f32 = 54.0;
pub const CONTENT_WIDTH_PT: f32 = A4_WIDTH_PT - MARGIN_PT * 2.0; // 487 pt
pub const CONTENT_HEIGHT_PT: f32 = A4_HEIGHT_PT - MARGIN_PT * 2.0; // 734 pt
pub const DEFAULT_BODY_PT: f32 = 11.0;
pub const DEFAULT_MONO_PT: f32 = 10.0;
pub const DEFAULT_LINE_SPACING: f32 = 1.45;
pub const TEXT_SIZE_PRESETS: [u32; 10] = [8, 9, 10, 11, 12, 14, 16, 18, 20, 24];
pub const QUOTE_INDENT_PT: f32 = 16.0;
pub const LIST_INDENT_PT: f32 = 18.0;

/// Per-tab viewing preferences for flowing documents.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextViewSettings {
    pub font_size_pt: f32,
    pub wrap_lines: bool,
    pub monospace: bool,
    pub serif: bool,
}

impl TextViewSettings {
    pub fn plain_text_default() -> Self {
        Self {
            font_size_pt: DEFAULT_MONO_PT,
            wrap_lines: true,
            monospace: true,
            serif: false,
        }
    }

    pub fn markdown_default() -> Self {
        Self {
            font_size_pt: DEFAULT_BODY_PT,
            wrap_lines: true,
            monospace: false,
            serif: false,
        }
    }

    pub fn epub_default() -> Self {
        Self {
            font_size_pt: DEFAULT_BODY_PT,
            wrap_lines: true,
            monospace: false,
            serif: true,
        }
    }

    pub fn next_size_step(self, larger: bool) -> f32 {
        let cur = self.font_size_pt.round() as u32;
        if larger {
            TEXT_SIZE_PRESETS
                .iter()
                .copied()
                .find(|&p| p > cur)
                .unwrap_or(*TEXT_SIZE_PRESETS.last().unwrap_or(&24)) as f32
        } else {
            TEXT_SIZE_PRESETS
                .iter()
                .rev()
                .copied()
                .find(|&p| p < cur)
                .unwrap_or(*TEXT_SIZE_PRESETS.first().unwrap_or(&8)) as f32
        }
    }

    pub fn default_size(self) -> f32 {
        if self.monospace { DEFAULT_MONO_PT } else { DEFAULT_BODY_PT }
    }
}

/// Nested blockquote and list indentation depth on a flowing block.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BlockIndent {
    pub quote: u16,
    pub list: u16,
}

impl BlockIndent {
    pub fn left_pt(self) -> f32 {
        self.quote as f32 * QUOTE_INDENT_PT + self.list as f32 * LIST_INDENT_PT
    }
}

/// Marker drawn before the first line of a list item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ListMarker {
    None,
    Bullet,
    Number(u64),
    Task(bool),
}

/// Horizontal text alignment for GFM table columns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TableAlign {
    None,
    Left,
    Center,
    Right,
}

/// Shared inline element inside flowing blocks.
#[derive(Clone, Debug, PartialEq)]
pub enum Inline {
    Text { text: String, style: TextRunStyle },
    Link { text: String, url: String, style: TextRunStyle },
    Code { text: String, style: TextRunStyle },
    SoftBreak,
    HardBreak,
}

/// Shared block element for plain text, Markdown, and EPUB.
#[derive(Clone, Debug)]
pub enum Block {
    RichParagraph {
        inlines: Vec<Inline>,
        indent: BlockIndent,
        align: crate::dwrite_text::TextHAlign,
        first_line_indent_pt: f32,
        margin_top_pt: f32,
        margin_bottom_pt: f32,
        page_break_before: bool,
        page_break_after: bool,
        char_start: u32,
    },
    Heading {
        level: u8,
        id_slug: String,
        inlines: Vec<Inline>,
        indent: BlockIndent,
        align: crate::dwrite_text::TextHAlign,
        margin_top_pt: f32,
        margin_bottom_pt: f32,
        page_break_before: bool,
        page_break_after: bool,
        char_start: u32,
    },
    CodeBlock { text: String, is_front_matter: bool, indent: BlockIndent, char_start: u32 },
    ListItem {
        marker: ListMarker,
        inlines: Vec<Inline>,
        indent: BlockIndent,
        margin_top_pt: f32,
        margin_bottom_pt: f32,
        char_start: u32,
    },
    Table {
        alignments: Vec<TableAlign>,
        headers: Vec<Vec<Inline>>,
        rows: Vec<Vec<Vec<Inline>>>,
        indent: BlockIndent,
        char_start: u32,
    },
    Rule { indent: BlockIndent, char_start: u32 },
    Image {
        src: String,
        alt: String,
        resolved_path: Option<std::path::PathBuf>,
        zip_entry: Option<String>,
        is_cover_page: bool,
        width_pt: f32,
        height_pt: f32,
        error_note: Option<String>,
        indent: BlockIndent,
        char_start: u32,
    },
}

/// Paginated heading location for the sidebar outline and `#anchor` links.
#[derive(Clone, Debug, PartialEq)]
pub struct HeadingEntry {
    pub title: String,
    pub level: u8,
    pub page: usize,
    pub y_pt: f32,
}

/// Build direct children of `parent_first` (`None` = root headings) with nested Markdown hierarchy.
pub fn build_outline_children(
    headings: &[HeadingEntry],
    parent_first: Option<(u32, i32)>,
    depth: u16,
) -> Vec<OutlineItem> {
    let target_parent = parent_first.and_then(|(id, _)| id.checked_sub(1).map(|i| i as usize));
    let mut out = Vec::new();
    for (i, h) in headings.iter().enumerate() {
        let mut p = None;
        for j in (0..i).rev() {
            if headings[j].level < h.level {
                p = Some(j);
                break;
            }
        }
        if p == target_parent {
            let has_child = i + 1 < headings.len() && headings[i + 1].level > h.level;
            out.push(OutlineItem {
                title: h.title.clone(),
                page: Some(h.page),
                dest_y_pt: Some(h.y_pt),
                first_child: has_child.then_some((i as u32 + 1, -1)),
                depth,
                expanded: false,
            });
        }
    }
    out
}

/// Compute table column widths proportional to content length with a safe minimum width.
pub fn compute_table_col_widths(col_max_pt: &[f32], total_w_pt: f32) -> Vec<f32> {
    let n = col_max_pt.len();
    if n == 0 {
        return Vec::new();
    }
    let min_w = 56.0_f32.min((total_w_pt / n as f32).max(12.0));
    let natural: Vec<f32> = col_max_pt.iter().map(|&w| w.max(min_w)).collect();
    let nat_sum: f32 = natural.iter().sum();
    if nat_sum <= total_w_pt {
        return natural;
    }
    let floor_w: Vec<f32> = natural.iter().map(|&w| w.min(min_w)).collect();
    let floor_sum: f32 = floor_w.iter().sum();
    if total_w_pt <= floor_sum {
        return vec![total_w_pt / n as f32; n];
    }
    let avail = total_w_pt - floor_sum;
    let excess: Vec<f32> = natural.iter().zip(&floor_w).map(|(&w, &f)| (w - f).max(0.5)).collect();
    let exc_sum: f32 = excess.iter().sum::<f32>().max(0.001);
    floor_w
        .iter()
        .zip(&excess)
        .map(|(&f, &e)| f + avail * (e / exc_sum))
        .collect()
}

/// One visual line placed on a paginated virtual page (20 bytes).
#[derive(Clone, Copy, Debug)]
pub struct PageSlice {
    pub byte_start: u32,
    pub byte_end: u32,
    pub char_start: u32,
    pub y_pt: f32,
    pub height_pt: f32,
}

/// Metadata for one paginated virtual page (16 bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FlowPage {
    pub first_slice: u32,
    pub slice_count: u32,
    pub start_char: u32,
    pub end_char: u32,
}

/// One paragraph/block descriptor fed into the pure paginator.
#[allow(dead_code)]
#[derive(Clone, Debug)]
pub struct MeasuredBlock {
    pub keep_with_next: bool,
    pub atomic: bool,
    pub lines: Vec<MeasuredLine>,
}

#[allow(dead_code)]
#[derive(Clone, Copy, Debug)]
pub struct MeasuredLine {
    pub byte_start: u32,
    pub byte_end: u32,
    pub char_start: u32,
    pub height_pt: f32,
}

/// Paginate measured blocks onto A4-height pages honoring keep-with-next and widow/orphan >= 2.
#[allow(dead_code)]
pub fn paginate_blocks(blocks: &[MeasuredBlock], margin_top_pt: f32, content_h_pt: f32) -> (Vec<FlowPage>, Vec<PageSlice>) {
    let mut pages = Vec::new();
    let mut slices = Vec::new();
    let mut cur_y = 0.0f32;
    let mut page_first = 0u32;

    for (bi, blk) in blocks.iter().enumerate() {
        let next_min_h = if blk.keep_with_next {
            blocks.get(bi + 1).map_or(0.0, |nb| first_lines_height(&nb.lines, 2))
        } else {
            0.0
        };
        let blk_h: f32 = blk.lines.iter().map(|l| l.height_pt).sum();
        if (blk.atomic || blk.keep_with_next) && cur_y > 0.0 && cur_y + blk_h + next_min_h > content_h_pt {
            flush_page(&mut pages, &slices, &mut page_first, &mut cur_y);
        }
        paginate_single_block(&blk.lines, margin_top_pt, content_h_pt, &mut pages, &mut slices, &mut page_first, &mut cur_y);
    }
    if slices.len() as u32 > page_first || pages.is_empty() {
        flush_page(&mut pages, &slices, &mut page_first, &mut cur_y);
    }
    (pages, slices)
}

#[allow(dead_code)]
fn first_lines_height(lines: &[MeasuredLine], max_n: usize) -> f32 {
    lines.iter().take(max_n).map(|l| l.height_pt).sum()
}

#[allow(dead_code)]
fn paginate_single_block(
    lines: &[MeasuredLine],
    margin_top_pt: f32,
    content_h_pt: f32,
    pages: &mut Vec<FlowPage>,
    slices: &mut Vec<PageSlice>,
    page_first: &mut u32,
    cur_y: &mut f32,
) {
    let n = lines.len();
    if n == 0 {
        return;
    }
    // Widow/orphan guard: for paragraphs >= 3 lines, require at least 2 lines on current page.
    let min_start = if n >= 3 { first_lines_height(lines, 2) } else { lines[0].height_pt };
    if *cur_y > 0.0 && *cur_y + min_start > content_h_pt {
        flush_page(pages, slices, page_first, cur_y);
    }

    let mut idx = 0usize;
    while idx < n {
        let rem = n - idx;
        let line_h = lines[idx].height_pt;
        // Avoid leaving only 1 orphaned line for the next page when 2 lines can move together.
        if rem == 2 && n >= 3 && *cur_y > 0.0 && *cur_y + line_h + lines[idx + 1].height_pt > content_h_pt {
            flush_page(pages, slices, page_first, cur_y);
        } else if *cur_y > 0.0 && *cur_y + line_h > content_h_pt {
            flush_page(pages, slices, page_first, cur_y);
        }
        let l = lines[idx];
        slices.push(PageSlice {
            byte_start: l.byte_start,
            byte_end: l.byte_end,
            char_start: l.char_start,
            y_pt: margin_top_pt + *cur_y,
            height_pt: l.height_pt,
        });
        *cur_y += l.height_pt;
        idx += 1;
    }
}

pub fn flush_page(pages: &mut Vec<FlowPage>, slices: &[PageSlice], page_first: &mut u32, cur_y: &mut f32) {
    let first = *page_first as usize;
    let end = slices.len();
    let count = (end - first) as u32;
    let (start_char, end_char) = if count > 0 {
        let last_s = slices[end - 1];
        (slices[first].char_start, last_s.char_start + 1)
    } else {
        let prev = pages.last().map_or(0, |p| p.end_char);
        (prev, prev)
    };
    pages.push(FlowPage {
        first_slice: *page_first,
        slice_count: count,
        start_char,
        end_char,
    });
    *page_first = end as u32;
    *cur_y = 0.0;
}

/// Find the page index and y offset (in page points) containing `char_offset`.
pub fn page_for_char_offset(pages: &[FlowPage], slices: &[PageSlice], char_offset: u32) -> (usize, f32) {
    if pages.is_empty() {
        return (0, 0.0);
    }
    let idx = pages.partition_point(|p| p.end_char <= char_offset);
    let page_idx = idx.min(pages.len() - 1);
    let page = pages[page_idx];
    let end = (page.first_slice + page.slice_count) as usize;
    let page_slices = &slices[page.first_slice as usize..end];
    let pos = page_slices.partition_point(|s| s.char_start <= char_offset).saturating_sub(1);
    let y_pt = page_slices.get(pos).map_or(0.0, |s| (s.y_pt - MARGIN_PT).max(0.0));
    (page_idx, y_pt)
}

/// Return the source character offset at `(page, offset_pt)` so view position survives re-pagination.
pub fn char_offset_at_page_pos(pages: &[FlowPage], slices: &[PageSlice], page: usize, offset_pt: f32) -> Option<u32> {
    let p = pages.get(page)?;
    let start = p.first_slice as usize;
    let end = start + p.slice_count as usize;
    let target_y = MARGIN_PT + offset_pt.max(0.0);
    let s = slices[start..end]
        .iter()
        .find(|s| s.y_pt + s.height_pt * 0.5 >= target_y)
        .or_else(|| slices[start..end].first())?;
    Some(s.char_start)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_lines(count: usize, h: f32, start_ch: u32) -> Vec<MeasuredLine> {
        (0..count)
            .map(|i| MeasuredLine {
                byte_start: i as u32 * 10,
                byte_end: (i as u32 + 1) * 10,
                char_start: start_ch + i as u32 * 10,
                height_pt: h,
            })
            .collect()
    }

    #[test]
    fn enforces_widow_orphan_and_heading_keep_with_next() {
        let blocks = vec![
            MeasuredBlock { keep_with_next: false, atomic: false, lines: mk_lines(4, 20.0, 0) },
            MeasuredBlock { keep_with_next: true, atomic: false, lines: mk_lines(1, 25.0, 40) },
            MeasuredBlock { keep_with_next: false, atomic: false, lines: mk_lines(3, 20.0, 50) },
        ];
        // Content height = 100pt. First block uses 80pt. Heading (25pt) + first line (20pt) won't fit -> moves to page 2.
        let (pages, slices) = paginate_blocks(&blocks, MARGIN_PT, 100.0);
        assert_eq!(pages.len(), 2);
        assert_eq!(pages[0].slice_count, 4);
        assert_eq!(pages[1].slice_count, 4);
        assert_eq!(slices[4].char_start, 40);
    }

    #[test]
    fn maps_char_offset_across_repagination() {
        let blocks = vec![
            MeasuredBlock { keep_with_next: false, atomic: false, lines: mk_lines(10, 20.0, 0) },
        ];
        let (p1, s1) = paginate_blocks(&blocks, MARGIN_PT, 100.0);
        let ch = char_offset_at_page_pos(&p1, &s1, 1, 25.0).unwrap();
        assert_eq!(ch, 60);

        // Smaller text (10pt height) puts char 60 back onto page 0.
        let blocks_small = vec![
            MeasuredBlock { keep_with_next: false, atomic: false, lines: mk_lines(10, 10.0, 0) },
        ];
        let (p2, s2) = paginate_blocks(&blocks_small, MARGIN_PT, 100.0);
        let (pg, off_pt) = page_for_char_offset(&p2, &s2, ch);
        assert_eq!(pg, 0);
        assert!((off_pt - 60.0).abs() < 0.01);
    }

    #[test]
    fn outline_children_builds_nested_heading_tree() {
        let headings = vec![
            HeadingEntry { title: "Intro".into(), level: 1, page: 0, y_pt: 54.0 },
            HeadingEntry { title: "Details".into(), level: 2, page: 0, y_pt: 120.0 },
            HeadingEntry { title: "Deep".into(), level: 4, page: 1, y_pt: 70.0 },
            HeadingEntry { title: "Next".into(), level: 2, page: 2, y_pt: 80.0 },
            HeadingEntry { title: "Part II".into(), level: 1, page: 3, y_pt: 54.0 },
        ];
        let roots = build_outline_children(&headings, None, 0);
        assert_eq!(roots.len(), 2);
        assert_eq!(roots[0].title, "Intro");
        assert!(roots[0].first_child.is_some());
        assert_eq!(roots[1].title, "Part II");
        assert_eq!(roots[1].first_child, None);

        let c1 = build_outline_children(&headings, roots[0].first_child, 1);
        assert_eq!(c1.len(), 2);
        assert_eq!(c1[0].title, "Details");
        assert!(c1[0].first_child.is_some());
        assert_eq!(c1[1].title, "Next");
        assert_eq!(c1[1].first_child, None);

        let c2 = build_outline_children(&headings, c1[0].first_child, 2);
        assert_eq!(c2.len(), 1);
        assert_eq!(c2[0].title, "Deep");
        assert_eq!(c2[0].page, Some(1));
    }

    #[test]
    fn table_column_widths_respect_total_and_minimum() {
        let widths = compute_table_col_widths(&[40.0, 200.0, 500.0, 300.0], 487.0);
        let sum: f32 = widths.iter().sum();
        assert!((sum - 487.0).abs() < 0.1);
        assert!(widths.iter().all(|&w| w >= 33.9));
        assert!(widths[2] > widths[3] && widths[3] > widths[1] && widths[1] >= widths[0]);
    }
}
