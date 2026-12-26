use crate::document::rotated_size;
use crate::safe_alloc::clamp_page_size_pt;

/// Position and zoomed pixel size of one page inside a layout canvas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageBox {
    pub page_index: usize,
    pub left: i64,
    pub top: i64,
    pub width: u32,
    pub height: u32,
}

/// One horizontal row (one page in normal view, or one pair in book view).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LayoutRow {
    pub top: i64,
    pub height: u32,
    pub width: i64,
    pub first_page: usize,
    pub page_count: usize,
    pub left_page: Option<usize>,
    pub right_page: Option<usize>,
}

impl LayoutRow {
    pub fn anchor_page(&self) -> usize {
        self.left_page.or(self.right_page).unwrap_or(0)
    }

    pub fn contains(&self, page: usize) -> bool {
        self.left_page == Some(page) || self.right_page == Some(page)
    }

    pub fn toolbar_pair_1based(&self) -> (usize, Option<usize>) {
        match (self.left_page, self.right_page) {
            (Some(l), Some(r)) => (l + 1, Some(r + 1)),
            _ => (self.anchor_page() + 1, None),
        }
    }
}

/// Document layout built purely from page sizes, rotation, zoom scale, and mode flags.
pub struct Layout {
    pub pages: Vec<PageBox>,
    pub rows: Vec<LayoutRow>,
    pub total_height: i64,
    pub max_width: i64,
}

#[derive(Clone, Copy)]
struct PendingRow {
    left: Option<(usize, u32, u32)>,
    right: Option<(usize, u32, u32)>,
    top: i64,
    height: u32,
    width: i64,
}

/// Pair indices `(left, right)` for book view with optional standalone cover page.
pub fn book_pairs(count: usize, cover_alone: bool) -> Vec<(Option<usize>, Option<usize>)> {
    if count == 0 {
        return Vec::new();
    }
    let mut pairs = Vec::with_capacity(count.div_ceil(2) + 1);
    let start = if cover_alone {
        pairs.push((None, Some(0)));
        1
    } else {
        0
    };
    let mut i = start;
    while i < count {
        let right = (i + 1 < count).then_some(i + 1);
        pairs.push((Some(i), right));
        i += 2;
    }
    pairs
}

/// Find the book-view pair `(left, right)` containing `page`.
pub fn pair_for_page(count: usize, cover_alone: bool, page: usize) -> Option<(Option<usize>, Option<usize>)> {
    if page >= count {
        return None;
    }
    book_pairs(count, cover_alone)
        .into_iter()
        .find(|&(l, r)| l == Some(page) || r == Some(page))
}

/// Compute step target anchor page when advancing by `delta` pages/pairs.
pub fn adjacent_page(count: usize, current: usize, delta: isize, book_view: bool, cover_alone: bool) -> usize {
    if count == 0 {
        return 0;
    }
    if !book_view {
        return if delta >= 0 {
            current.saturating_add(delta as usize).min(count - 1)
        } else {
            current.saturating_sub((-delta) as usize)
        };
    }
    let pairs = book_pairs(count, cover_alone);
    let idx = pairs
        .iter()
        .position(|&(l, r)| l == Some(current) || r == Some(current))
        .unwrap_or(0);
    let next = if delta >= 0 {
        idx.saturating_add(delta as usize).min(pairs.len().saturating_sub(1))
    } else {
        idx.saturating_sub((-delta) as usize)
    };
    pairs[next].0.or(pairs[next].1).unwrap_or(0)
}

fn scaled_size(raw: (f32, f32), rotation: u16, scale: f32) -> (u32, u32) {
    let (cw, ch) = clamp_page_size_pt(raw.0, raw.1);
    let (pt_w, pt_h) = rotated_size(cw, ch, rotation);
    let w = (pt_w as f64 * scale as f64).round().clamp(1.0, u32::MAX as f64) as u32;
    let h = (pt_h as f64 * scale as f64).round().clamp(1.0, u32::MAX as f64) as u32;
    (w, h)
}

fn measure_book_row(
    page_sizes: &[(f32, f32)],
    rotation: u16,
    scale: f32,
    gap_px: u32,
    top: i64,
    pair: (Option<usize>, Option<usize>),
) -> PendingRow {
    let left = pair.0.map(|p| {
        let (w, h) = scaled_size(page_sizes[p], rotation, scale);
        (p, w, h)
    });
    let right = pair.1.map(|p| {
        let (w, h) = scaled_size(page_sizes[p], rotation, scale);
        (p, w, h)
    });
    let gap = gap_px as i64;
    let (width, height) = match (left, right) {
        (Some((_, lw, lh)), Some((_, rw, rh))) => ((lw as i64).saturating_add(gap).saturating_add(rw as i64), lh.max(rh)),
        (None, Some((_, rw, rh))) => ((rw as i64).saturating_mul(2).saturating_add(gap), rh),
        (Some((_, lw, lh)), None) => ((lw as i64).saturating_mul(2).saturating_add(gap), lh),
        (None, None) => (0, 0),
    };
    PendingRow { left, right, top, height, width }
}

fn finalize_pending_rows(pending: Vec<PendingRow>, total_height: i64, max_width: i64) -> Layout {
    let mut pages = Vec::with_capacity(pending.len() * 2);
    let mut rows = Vec::with_capacity(pending.len());
    for row in pending {
        let first_page = pages.len();
        let x0 = (max_width.saturating_sub(row.width)) / 2;
        if let Some((p, w, h)) = row.left {
            pages.push(PageBox { page_index: p, left: x0, top: row.top, width: w, height: h });
        }
        if let Some((p, w, h)) = row.right {
            let gap_off = row.width.saturating_sub(w as i64);
            pages.push(PageBox {
                page_index: p,
                left: x0.saturating_add(gap_off),
                top: row.top,
                width: w,
                height: h,
            });
        }
        rows.push(LayoutRow {
            top: row.top,
            height: row.height,
            width: row.width,
            first_page,
            page_count: pages.len() - first_page,
            left_page: row.left.map(|x| x.0),
            right_page: row.right.map(|x| x.0),
        });
    }
    Layout { pages, rows, total_height, max_width }
}

impl Layout {
    /// Build layout for continuous or single-page mode, in normal or book view.
    #[allow(clippy::too_many_arguments)]
    pub fn build(
        page_sizes: &[(f32, f32)],
        rotation: u16,
        scale: f32,
        gap_px: u32,
        continuous: bool,
        book_view: bool,
        cover_alone: bool,
        active_page: usize,
    ) -> Self {
        if page_sizes.is_empty() {
            return Self { pages: Vec::new(), rows: Vec::new(), total_height: 0, max_width: 0 };
        }
        if !book_view {
            return if continuous {
                Self::continuous(page_sizes, rotation, scale, gap_px)
            } else {
                let p = active_page.min(page_sizes.len() - 1);
                Self::single(p, rotated_size(page_sizes[p].0, page_sizes[p].1, rotation), scale)
            };
        }
        let pairs = if continuous {
            book_pairs(page_sizes.len(), cover_alone)
        } else {
            pair_for_page(page_sizes.len(), cover_alone, active_page.min(page_sizes.len() - 1))
                .into_iter()
                .collect()
        };
        Self::from_book_pairs(page_sizes, rotation, scale, gap_px, &pairs)
    }

    fn from_book_pairs(
        page_sizes: &[(f32, f32)],
        rotation: u16,
        scale: f32,
        gap_px: u32,
        pairs: &[(Option<usize>, Option<usize>)],
    ) -> Self {
        let mut pending = Vec::with_capacity(pairs.len());
        let mut y = 0i64;
        let mut max_width = 0i64;
        let gap = gap_px as i64;
        for (i, &pair) in pairs.iter().enumerate() {
            if i > 0 {
                y = y.saturating_add(gap);
            }
            let row = measure_book_row(page_sizes, rotation, scale, gap_px, y, pair);
            y = y.saturating_add(row.height as i64);
            max_width = max_width.max(row.width);
            pending.push(row);
        }
        finalize_pending_rows(pending, y, max_width)
    }

    /// Stack all pages vertically in a single column with `gap_px` between them.
    pub fn continuous(page_sizes: &[(f32, f32)], rotation: u16, scale: f32, gap_px: u32) -> Self {
        let mut pending = Vec::with_capacity(page_sizes.len());
        let mut y = 0i64;
        let mut max_width = 0i64;
        let gap = gap_px as i64;
        for (i, &raw) in page_sizes.iter().enumerate() {
            let (width, height) = scaled_size(raw, rotation, scale);
            if i > 0 {
                y = y.saturating_add(gap);
            }
            pending.push(PendingRow {
                left: Some((i, width, height)),
                right: None,
                top: y,
                height,
                width: width as i64,
            });
            y = y.saturating_add(height as i64);
            max_width = max_width.max(width as i64);
        }
        finalize_pending_rows(pending, y, max_width)
    }

    /// Build a single-page layout so single-page mode shares the exact same drawing path.
    pub fn single(page_index: usize, page_size: (f32, f32), scale: f32) -> Self {
        let (width, height) = scaled_size(page_size, 0, scale);
        Self {
            pages: vec![PageBox { page_index, left: 0, top: 0, width, height }],
            rows: vec![LayoutRow {
                top: 0,
                height,
                width: width as i64,
                first_page: 0,
                page_count: 1,
                left_page: Some(page_index),
                right_page: None,
            }],
            total_height: height as i64,
            max_width: width as i64,
        }
    }

    /// Return the slice of pages belonging to rows that overlap `[y_start, y_end)`.
    pub fn visible_pages(&self, y_start: i64, y_end: i64) -> &[PageBox] {
        if self.rows.is_empty() || y_start >= y_end {
            return &[];
        }
        let r0 = self.rows.partition_point(|r| r.top.saturating_add(r.height as i64) <= y_start);
        let r1 = self.rows.partition_point(|r| r.top < y_end);
        if r0 >= r1 {
            return &[];
        }
        let first = self.rows[r0].first_page;
        let last_row = self.rows[r1 - 1];
        &self.pages[first..last_row.first_page + last_row.page_count]
    }

    /// Return the row overlapping or nearest `y`.
    pub fn row_at_y(&self, y: i64) -> Option<&LayoutRow> {
        if self.rows.is_empty() {
            return None;
        }
        let idx = self.rows.partition_point(|r| r.top <= y).saturating_sub(1);
        Some(&self.rows[idx])
    }

    /// Return the anchor (leftmost) page index at document coordinate `y`.
    pub fn page_at_y(&self, y: i64) -> usize {
        self.row_at_y(y).map_or(0, |r| r.anchor_page())
    }

    /// Return the row containing `page_index`.
    pub fn row_containing_page(&self, page_index: usize) -> Option<&LayoutRow> {
        self.rows.iter().find(|r| r.contains(page_index))
    }

    /// Return the top Y coordinate for a given document page index.
    pub fn page_top(&self, page_index: usize) -> Option<i64> {
        self.pages.iter().find(|p| p.page_index == page_index).map(|p| p.top)
    }

    pub fn max_scroll_x(&self, view_w: u32) -> i64 {
        self.max_width.saturating_sub(view_w as i64).max(0)
    }

    pub fn max_scroll_y(&self, view_h: u32) -> i64 {
        self.total_height.saturating_sub(view_h as i64).max(0)
    }
}

/// Horizontal window offset of an item positioned at `item_left` inside `max_width`.
pub fn doc_item_window_x(win_w: u32, max_width: i64, item_left: i64, scroll_x: i64) -> i64 {
    let canvas_x = if max_width <= win_w as i64 {
        (win_w as i64 - max_width) / 2
    } else {
        -scroll_x
    };
    canvas_x.saturating_add(item_left)
}

/// Vertical position of the document top inside the window.
pub fn doc_window_y(view_h: u32, total_height: i64, scroll_y: i64) -> i64 {
    if total_height <= view_h as i64 {
        (view_h as i64 - total_height) / 2
    } else {
        -scroll_y
    }
}

/// Document Y at the vertical center of the viewport.
pub fn center_doc_y(view_h: u32, total_height: i64, scroll_y: i64) -> i64 {
    if total_height <= view_h as i64 {
        total_height / 2
    } else {
        scroll_y.max(0).saturating_add((view_h / 2) as i64)
    }
}

fn nearest_row_index(rows: &[LayoutRow], doc_y: f64) -> Option<usize> {
    if rows.is_empty() {
        return None;
    }
    let idx = rows.partition_point(|r| (r.top as f64) <= doc_y);
    if idx == 0 {
        return Some(0);
    }
    let prev = rows[idx - 1];
    let prev_bot = (prev.top.saturating_add(prev.height as i64)) as f64;
    if doc_y <= prev_bot || idx >= rows.len() {
        return Some(idx - 1);
    }
    let next = rows[idx];
    let d_prev = (doc_y - prev_bot).abs();
    let d_next = (next.top as f64 - doc_y).abs();
    Some(if d_prev <= d_next { idx - 1 } else { idx })
}

/// Hit-test or clamp `(mx, doc_y)` to a `PageBox` inside `layout` across rows and left/right pairs.
pub fn page_at_point(
    layout: &Layout,
    doc_x: u32,
    doc_w: u32,
    scroll_x: i64,
    mx: f64,
    doc_y: f64,
    clamp_outside: bool,
) -> Option<PageBox> {
    let row_idx = nearest_row_index(&layout.rows, doc_y)?;
    let row = layout.rows[row_idx];
    let row_pages = &layout.pages[row.first_page..row.first_page + row.page_count];
    if !clamp_outside {
        return row_pages.iter().copied().find(|p| {
            let px0 = (doc_x as i64 + doc_item_window_x(doc_w, layout.max_width, p.left, scroll_x)) as f64;
            let p_bot = p.top.saturating_add(p.height as i64) as f64;
            mx >= px0 && mx <= px0 + p.width as f64 && doc_y >= p.top as f64 && doc_y <= p_bot
        });
    }
    row_pages.iter().copied().min_by(|a, b| {
        let da = horiz_dist(a, layout.max_width, doc_x, doc_w, scroll_x, mx);
        let db = horiz_dist(b, layout.max_width, doc_x, doc_w, scroll_x, mx);
        da.total_cmp(&db)
    })
}

fn horiz_dist(p: &PageBox, max_width: i64, doc_x: u32, doc_w: u32, scroll_x: i64, mx: f64) -> f64 {
    let x0 = (doc_x as i64 + doc_item_window_x(doc_w, max_width, p.left, scroll_x)) as f64;
    let x1 = x0 + p.width as f64;
    if mx < x0 { x0 - mx } else if mx > x1 { mx - x1 } else { 0.0 }
}

/// Compute clamped fit-width or fit-page zoom percentage for normal or book view.
#[allow(clippy::too_many_arguments)]
pub fn fit_zoom_percent(
    page_sizes: &[(f32, f32)],
    rotation: u16,
    book_view: bool,
    cover_alone: bool,
    page: usize,
    gap_px: u32,
    win_w: u32,
    win_h: u32,
    base_scale: f32,
    min_zoom: u32,
    max_zoom: u32,
    fit_page: bool,
) -> Option<u32> {
    if page_sizes.is_empty() || base_scale <= 0.0 || win_w == 0 || win_h == 0 {
        return None;
    }
    let page = page.min(page_sizes.len() - 1);
    let (w_factor, h_factor) = if !book_view {
        let (pt_w, pt_h) = rotated_size(page_sizes[page].0, page_sizes[page].1, rotation);
        if pt_w <= 0.0 || pt_h <= 0.0 {
            return None;
        }
        (win_w as f32 / (pt_w * base_scale), win_h as f32 / (pt_h * base_scale))
    } else {
        let pair = pair_for_page(page_sizes.len(), cover_alone, page)?;
        let sz = |p: usize| rotated_size(page_sizes[p].0, page_sizes[p].1, rotation);
        let (raw_w, raw_h) = match (pair.0.map(sz), pair.1.map(sz)) {
            (Some((lw, lh)), Some((rw, rh))) => (lw + rw, lh.max(rh)),
            (None, Some((rw, rh))) => (rw * 2.0, rh),
            (Some((lw, lh)), None) => (lw * 2.0, lh),
            (None, None) => return None,
        };
        if raw_w <= 0.0 || raw_h <= 0.0 {
            return None;
        }
        let avail_w = win_w.saturating_sub(gap_px).max(1) as f32;
        (avail_w / (raw_w * base_scale), win_h as f32 / (raw_h * base_scale))
    };
    let factor = if fit_page { w_factor.min(h_factor) } else { w_factor };
    Some(((factor * 100.0).floor() as u32).clamp(min_zoom, max_zoom))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn book_pairing_cover_on_and_off_and_odd_pages() {
        assert_eq!(
            book_pairs(4, true),
            vec![(None, Some(0)), (Some(1), Some(2)), (Some(3), None)]
        );
        assert_eq!(
            book_pairs(4, false),
            vec![(Some(0), Some(1)), (Some(2), Some(3))]
        );
        assert_eq!(
            book_pairs(5, true),
            vec![(None, Some(0)), (Some(1), Some(2)), (Some(3), Some(4))]
        );
        assert_eq!(
            book_pairs(5, false),
            vec![(Some(0), Some(1)), (Some(2), Some(3)), (Some(4), None)]
        );
    }

    #[test]
    fn mixed_sizes_rotation_and_cover_positions_align_properly() {
        let sizes = vec![(400.0, 600.0), (500.0, 700.0), (600.0, 500.0), (450.0, 650.0)];
        // Cover ON: row0=(None,0) right-aligned, row1=(1,2) centered & top-aligned, row2=(3,None) left-aligned
        let lay = Layout::build(&sizes, 0, 1.0, 8, true, true, true, 0);
        assert_eq!(lay.max_width, 500 + 8 + 600); // 1108
        assert_eq!(lay.rows.len(), 3);
        // Page 0 alone on right of 400+8+400=808 centered inside 1108
        let r0_x0 = (1108 - 808) / 2;
        assert_eq!(lay.pages[0], PageBox { page_index: 0, left: r0_x0 + 408, top: 0, width: 400, height: 600 });
        // Pages 1 & 2 share top and are separated by gap 8
        assert_eq!(lay.pages[1], PageBox { page_index: 1, left: 0, top: 608, width: 500, height: 700 });
        assert_eq!(lay.pages[2], PageBox { page_index: 2, left: 508, top: 608, width: 600, height: 500 });
        // Page 3 alone on left of 450+8+450=908 centered inside 1108
        let r2_x0 = (1108 - 908) / 2;
        assert_eq!(lay.pages[3], PageBox { page_index: 3, left: r2_x0, top: 608 + 700 + 8, width: 450, height: 650 });

        // Rotation 90 swaps dimensions and uses row height cleanly
        let rot = Layout::build(&sizes, 90, 1.0, 8, true, true, false, 0);
        assert_eq!(rot.pages[0].width, 600);
        assert_eq!(rot.pages[0].height, 400);
        assert_eq!(rot.pages[1].width, 700);
        assert_eq!(rot.pages[1].height, 500);
        assert_eq!(rot.pages[0].top, rot.pages[1].top);
        assert_eq!(rot.rows[0].height, 500);
        // Mixed height visible_pages never skips taller left page
        assert_eq!(lay.visible_pages(1200, 1300).iter().map(|p| p.page_index).collect::<Vec<_>>(), vec![1, 2]);
    }

    #[test]
    fn book_fit_width_and_fit_page_use_pair_dimensions() {
        let sizes = vec![(600.0, 800.0), (600.0, 800.0), (600.0, 1000.0)];
        let base = 96.0 / 72.0; // 1.3333 -> page 100% is 800 px wide
        // Normal single page width at 100% is 800; in 1608 viewport fit-width -> 201%
        let norm_w = fit_zoom_percent(&sizes, 0, false, false, 1, 8, 1608, 1200, base, 25, 400, false).unwrap();
        assert_eq!(norm_w, 201);
        // Book view pair (1, 2) has width 2*800 + 8 = 1608 -> fit-width gives 100%!
        let book_w = fit_zoom_percent(&sizes, 0, true, true, 1, 8, 1608, 2000, base, 25, 400, false).unwrap();
        assert_eq!(book_w, 100);
        // Fit page on pair (1, 2) uses taller page height 1000pt (1333.3 px at 100%) -> inside win_h=1334 -> 100%
        let book_h = fit_zoom_percent(&sizes, 0, true, true, 1, 8, 2000, 1334, base, 25, 400, true).unwrap();
        assert_eq!(book_h, 100);
    }

    #[test]
    fn hit_test_and_pair_navigation_work_side_by_side() {
        let sizes = vec![(400.0, 600.0); 5];
        let lay = Layout::build(&sizes, 0, 1.0, 8, false, true, true, 1);
        assert_eq!(lay.pages.len(), 2);
        assert_eq!(lay.rows[0].toolbar_pair_1based(), (2, Some(3)));
        // Click left page (x=100) vs gap (x=404) vs right page (x=500) in doc_w=808
        assert_eq!(page_at_point(&lay, 0, 808, 0, 100.0, 100.0, false).map(|p| p.page_index), Some(1));
        assert_eq!(page_at_point(&lay, 0, 808, 0, 404.0, 100.0, false), None);
        assert_eq!(page_at_point(&lay, 0, 808, 0, 500.0, 100.0, false).map(|p| p.page_index), Some(2));
        // Clamped drag in gap snaps cleanly to nearest page
        assert_eq!(page_at_point(&lay, 0, 808, 0, 402.0, 100.0, true).map(|p| p.page_index), Some(1));
        assert_eq!(page_at_point(&lay, 0, 808, 0, 406.0, 100.0, true).map(|p| p.page_index), Some(2));
        assert_eq!(adjacent_page(5, 0, 1, true, true), 1);
        assert_eq!(adjacent_page(5, 1, 1, true, true), 3);
        assert_eq!(adjacent_page(5, 3, -1, true, true), 1);
    }

    #[test]
    fn numeric_safety_for_100k_pages_at_400_percent() {
        let sizes = vec![(595.0f32, 842.0f32); 100_000];
        let scale = (96.0f32 / 72.0) * 4.0;
        let cont = Layout::build(&sizes, 0, scale, 32, true, false, false, 0);
        assert!(cont.total_height > 400_000_000);
        let last_top = cont.page_top(99_999).unwrap();
        assert_eq!(cont.page_at_y(last_top + 100), 99_999);
        assert_eq!(cont.visible_pages(last_top, last_top + 1000).last().unwrap().page_index, 99_999);

        // Large 14400pt pages across 100,000 pages exceed u32::MAX cleanly in i64
        let huge = vec![(14_400.0f32, 14_400.0f32); 100_000];
        let big = Layout::build(&huge, 0, scale, 32, true, false, false, 0);
        assert!(big.total_height > i64::from(u32::MAX));
        let top = big.page_top(99_999).unwrap();
        assert!(top > i64::from(u32::MAX));
        assert_eq!(big.page_at_y(top + 50), 99_999);
        assert_eq!(big.max_scroll_y(1000), big.total_height - 1000);

        let book = Layout::build(&huge, 0, scale, 32, true, true, true, 0);
        assert!(book.total_height > i64::from(i32::MAX));
        let btop = book.page_top(99_999).unwrap();
        assert_eq!(book.page_at_y(btop + 50), 99_999);
        assert_eq!(book.max_scroll_y(1000), book.total_height - 1000);
    }
}
