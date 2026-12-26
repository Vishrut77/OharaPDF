use crate::document::{PageText, TextBox, TextChar, rotate_point};

/// Character location in a document's reading-order `PageText`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct TextPos {
    pub page: usize,
    pub char_idx: usize,
}

/// Inclusive selection range between anchor (where drag started) and active end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextSelection {
    pub anchor: TextPos,
    pub active: TextPos,
}

impl TextSelection {
    pub fn ordered(self) -> (TextPos, TextPos) {
        if self.anchor <= self.active {
            (self.anchor, self.active)
        } else {
            (self.active, self.anchor)
        }
    }
}

/// Result of hit-testing a point inside an unrotated page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageHit {
    pub char_idx: usize,
    pub over_text: bool,
}

/// Undo clockwise `0, 90, 180, 270` rotation from rotated page points back to unrotated `(0..w, 0..h)`.
pub fn unrotate_point(base_w: f64, base_h: f64, rx: f64, ry: f64, rotation: u16) -> (f64, f64) {
    match rotation % 360 {
        90 => rotate_point(base_h, base_w, rx, ry, 270),
        180 => rotate_point(base_w, base_h, rx, ry, 180),
        270 => rotate_point(base_h, base_w, rx, ry, 90),
        _ => (rx, ry),
    }
}

/// Convert page-local rotated, zoomed pixels into unrotated page points.
pub fn screen_to_page_points(
    base_w: f32,
    base_h: f32,
    rot_px_x: f64,
    rot_px_y: f64,
    rotation: u16,
    scale: f32,
) -> (f32, f32) {
    let inv = 1.0 / (scale as f64).max(1e-6);
    let (ux, uy) = unrotate_point(base_w as f64, base_h as f64, rot_px_x * inv, rot_px_y * inv, rotation);
    (ux as f32, uy as f32)
}

/// Find the nearest character index in `text` for unrotated page points `(px, py)`,
/// plus whether `(px, py)` directly lies over text (for I-beam cursor).
pub fn hit_test_page(text: &PageText, px: f32, py: f32) -> Option<PageHit> {
    if text.chars.is_empty() {
        return None;
    }
    let lines = collect_line_spans(&text.chars);
    if lines.is_empty() {
        return None;
    }

    let mut best_line_idx = 0usize;
    let mut best_dy = f32::MAX;
    for (i, line) in lines.iter().enumerate() {
        let dy = dist_to_interval(py, line.y0, line.y1);
        if dy < best_dy {
            best_dy = dy;
            best_line_idx = i;
        }
    }

    let line = &lines[best_line_idx];
    let mut best_char = line.start;
    let mut best_dx = f32::MAX;
    let mut over_char = false;
    for (idx, tc) in text.chars[line.start..=line.end].iter().enumerate() {
        let global_idx = line.start + idx;
        if tc.ch == '\n' {
            continue;
        }
        let b = tc.box_pts;
        let dx = dist_to_interval(px, b.x, b.x + b.width);
        let dy = dist_to_interval(py, b.y, b.y + b.height);
        if dx <= 2.0 && dy <= 2.0 && !tc.ch.is_whitespace() {
            over_char = true;
        }
        // Pick character center closest horizontally on this line.
        let center_dist = (px - (b.x + b.width * 0.5)).abs();
        let cmp = dx * 100.0 + center_dist;
        if cmp < best_dx {
            best_dx = cmp;
            best_char = global_idx;
        }
    }
    let over_text = over_char || (best_dy <= 2.0 && dist_to_interval(px, line.x0, line.x1) <= 2.0);
    Some(PageHit { char_idx: best_char, over_text })
}

/// Expand `char_idx` to the surrounding word on the same line (double-click).
pub fn word_range_at(text: &PageText, page: usize, char_idx: usize) -> Option<TextSelection> {
    let tc = text.chars.get(char_idx)?;
    if tc.ch == '\n' {
        return None;
    }
    let line = tc.line;
    let mut start = char_idx;
    let mut end = char_idx;
    if is_word_char(tc.ch) {
        while start > 0 && text.chars[start - 1].line == line && is_word_char(text.chars[start - 1].ch) {
            start -= 1;
        }
        while end + 1 < text.chars.len() && text.chars[end + 1].line == line && is_word_char(text.chars[end + 1].ch) {
            end += 1;
        }
    }
    Some(TextSelection {
        anchor: TextPos { page, char_idx: start },
        active: TextPos { page, char_idx: end },
    })
}

/// Select the full visual line containing `char_idx`, excluding the newline anchor (triple-click).
pub fn line_range_at(text: &PageText, page: usize, char_idx: usize) -> Option<TextSelection> {
    let tc = text.chars.get(char_idx)?;
    let line = tc.line;
    let mut start = None;
    let mut end = None;
    for (i, c) in text.chars.iter().enumerate() {
        if c.line == line && c.ch != '\n' {
            if start.is_none() {
                start = Some(i);
            }
            end = Some(i);
        }
    }
    Some(TextSelection {
        anchor: TextPos { page, char_idx: start? },
        active: TextPos { page, char_idx: end? },
    })
}

/// Merge selected characters on `page` into one box per non-empty line, trimming
/// outer whitespace while keeping inner spaces continuous across words.
pub fn selection_boxes(text: &PageText, page: usize, sel: TextSelection) -> Vec<TextBox> {
    if text.chars.is_empty() {
        return Vec::new();
    }
    let (start, end) = sel.ordered();
    if page < start.page || page > end.page {
        return Vec::new();
    }
    let lo = if page == start.page { start.char_idx.min(text.chars.len() - 1) } else { 0 };
    let hi = if page == end.page { end.char_idx.min(text.chars.len() - 1) } else { text.chars.len() - 1 };
    if lo > hi {
        return Vec::new();
    }

    let mut boxes: Vec<TextBox> = Vec::new();
    let mut slice = &text.chars[lo..=hi];
    while !slice.is_empty() {
        let line_id = slice[0].line;
        let len = slice.iter().take_while(|c| c.line == line_id).count();
        let line_chars = &slice[..len];
        if let Some(bx) = trimmed_line_box(line_chars) {
            boxes.push(bx);
        }
        slice = &slice[len..];
    }
    boxes
}

fn trimmed_line_box(line_chars: &[TextChar]) -> Option<TextBox> {
    let first = line_chars.iter().position(|c| c.ch != '\n' && !c.ch.is_whitespace())?;
    let last = line_chars.iter().rposition(|c| c.ch != '\n' && !c.ch.is_whitespace())?;
    let mut bx = line_chars[first].box_pts;
    for tc in &line_chars[first + 1..=last] {
        if tc.ch != '\n' {
            bx = union_box(bx, tc.box_pts);
        }
    }
    Some(bx)
}

/// Build clipboard Unicode text from selected pages in ascending page order, with a blank line between pages.
pub fn build_selected_text(pages: &[(usize, &PageText)], sel: TextSelection) -> String {
    let (start, end) = sel.ordered();
    let mut out = String::new();
    let mut first_non_empty = true;

    for &(page, text) in pages {
        if page < start.page || page > end.page || text.chars.is_empty() {
            continue;
        }
        let lo = if page == start.page { start.char_idx.min(text.chars.len() - 1) } else { 0 };
        let hi = if page == end.page { end.char_idx.min(text.chars.len() - 1) } else { text.chars.len() - 1 };
        if lo > hi {
            continue;
        }
        let mut page_str = String::with_capacity(hi - lo + 1);
        for tc in &text.chars[lo..=hi] {
            page_str.push(tc.ch);
        }
        if !first_non_empty {
            while out.ends_with('\n') {
                out.pop();
            }
            out.push_str("\n\n");
        }
        out.push_str(&page_str);
        first_non_empty = false;
    }
    out
}

struct LineSpan {
    start: usize,
    end: usize,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
}

fn collect_line_spans(chars: &[TextChar]) -> Vec<LineSpan> {
    let mut spans: Vec<LineSpan> = Vec::new();
    for (idx, tc) in chars.iter().enumerate() {
        if tc.ch == '\n' {
            continue;
        }
        let b = tc.box_pts;
        let x1 = b.x + b.width;
        let y1 = b.y + b.height;
        if let Some(last) = spans.last_mut().filter(|s| chars[s.start].line == tc.line) {
            last.end = idx;
            last.x0 = last.x0.min(b.x);
            last.y0 = last.y0.min(b.y);
            last.x1 = last.x1.max(x1);
            last.y1 = last.y1.max(y1);
        } else {
            spans.push(LineSpan { start: idx, end: idx, x0: b.x, y0: b.y, x1, y1 });
        }
    }
    spans
}

fn dist_to_interval(val: f32, lo: f32, hi: f32) -> f32 {
    if val < lo {
        lo - val
    } else if val > hi {
        val - hi
    } else {
        0.0
    }
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

fn union_box(a: TextBox, b: TextBox) -> TextBox {
    let x0 = a.x.min(b.x);
    let y0 = a.y.min(b.y);
    let x1 = (a.x + a.width).max(b.x + b.width);
    let y1 = (a.y + a.height).max(b.y + b.height);
    TextBox {
        x: x0,
        y: y0,
        width: (x1 - x0).max(0.0),
        height: (y1 - y0).max(0.0),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        TextPos, TextSelection, build_selected_text, hit_test_page, line_range_at,
        screen_to_page_points, selection_boxes, unrotate_point, word_range_at,
    };
    use crate::document::{PageText, TextBox, TextChar, rotate_point};

    fn make_page(lines: &[&str]) -> PageText {
        let mut chars = Vec::new();
        for (line_idx, text) in lines.iter().enumerate() {
            if line_idx > 0 {
                chars.push(TextChar {
                    ch: '\n',
                    line: line_idx - 1,
                    box_pts: TextBox { x: 0.0, y: 0.0, width: 0.0, height: 0.0 },
                });
            }
            for (col, ch) in text.chars().enumerate() {
                chars.push(TextChar {
                    ch,
                    line: line_idx,
                    box_pts: TextBox {
                        x: 20.0 + col as f32 * 10.0,
                        y: 30.0 + line_idx as f32 * 20.0,
                        width: 10.0,
                        height: 12.0,
                    },
                });
            }
        }
        PageText { chars }
    }

    #[test]
    fn hit_test_snaps_between_lines_and_outside_text() {
        let page = make_page(&["Hello world", "Second line"]);
        // Directly over 'e' in "Hello".
        let hit = hit_test_page(&page, 34.0, 35.0);
        assert_eq!(hit.map(|h| (h.char_idx, h.over_text)), Some((1, true)));

        // Far right of line 1: snaps to last char 'd', not over text.
        let right = hit_test_page(&page, 500.0, 35.0);
        assert_eq!(right.map(|h| (h.char_idx, h.over_text)), Some((10, false)));

        // Empty scanned page returns None.
        assert_eq!(hit_test_page(&PageText::default(), 50.0, 50.0), None);
    }

    #[test]
    fn word_and_line_selection_and_backward_drag_order() {
        let page = make_page(&["Hello world!", "Next line"]);
        let w = word_range_at(&page, 0, 7);
        assert_eq!(w, Some(TextSelection {
            anchor: TextPos { page: 0, char_idx: 6 },
            active: TextPos { page: 0, char_idx: 10 },
        }));
        assert_eq!(build_selected_text(&[(0, &page)], w.unwrap_or_else(|| unreachable!())), "world");

        let l = line_range_at(&page, 0, 2);
        assert_eq!(build_selected_text(&[(0, &page)], l.unwrap_or_else(|| unreachable!())), "Hello world!");

        let rev = TextSelection {
            anchor: TextPos { page: 0, char_idx: 10 },
            active: TextPos { page: 0, char_idx: 6 },
        };
        assert_eq!(build_selected_text(&[(0, &page)], rev), "world");
    }

    #[test]
    fn multi_page_selection_adds_blank_line_and_per_line_boxes() {
        let p0 = make_page(&["First page", "line two"]);
        let p1 = make_page(&["Second page"]);
        let sel = TextSelection {
            anchor: TextPos { page: 0, char_idx: 6 },
            active: TextPos { page: 1, char_idx: 5 },
        };
        let copied = build_selected_text(&[(0, &p0), (1, &p1)], sel);
        assert_eq!(copied, "page\nline two\n\nSecond");
        assert_eq!(selection_boxes(&p0, 0, sel).len(), 2);
        assert_eq!(selection_boxes(&p1, 1, sel).len(), 1);
    }

    #[test]
    fn selection_boxes_trim_whitespace_edges_and_blank_lines() {
        // Each char is 10pt wide starting at x=20.0.
        let page = make_page(&["  foo bar  ", "   ", "  baz  "]);
        let sel = TextSelection {
            anchor: TextPos { page: 0, char_idx: 0 },
            active: TextPos { page: 0, char_idx: page.chars.len() - 1 },
        };
        let boxes = selection_boxes(&page, 0, sel);
        assert_eq!(boxes.len(), 2);
        // Line 0: "foo bar" -> chars 2..=8 -> x=40..110 (width 70, inner space included).
        assert!((boxes[0].x - 40.0).abs() < 1e-4);
        assert!((boxes[0].width - 70.0).abs() < 1e-4);
        // Line 2: "baz" -> x=40..70 (width 30), space-only line 1 skipped.
        assert!((boxes[1].x - 40.0).abs() < 1e-4);
        assert!((boxes[1].width - 30.0).abs() < 1e-4);

        // Selecting inside only whitespace produces no boxes.
        let space_only = TextSelection {
            anchor: TextPos { page: 0, char_idx: 12 },
            active: TextPos { page: 0, char_idx: 14 },
        };
        assert!(selection_boxes(&page, 0, space_only).is_empty());
    }

    #[test]
    fn unrotate_point_inverts_all_four_rotations() {
        for rot in [0u16, 90, 180, 270] {
            let (rx, ry) = rotate_point(600.0, 800.0, 123.0, 456.0, rot);
            let (ux, uy) = unrotate_point(600.0, 800.0, rx, ry, rot);
            assert!((ux - 123.0).abs() < 1e-6);
            assert!((uy - 456.0).abs() < 1e-6);

            let (sx, sy) = screen_to_page_points(600.0, 800.0, rx * 2.0, ry * 2.0, rot, 2.0);
            assert!((sx - 123.0).abs() < 1e-4);
            assert!((sy - 456.0).abs() < 1e-4);
        }
    }
}
