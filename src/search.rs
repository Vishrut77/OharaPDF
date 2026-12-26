use crate::document::{PageText, TextBox, TextChar};

/// Search match containing one bounding box per line spanned by the match.
#[derive(Clone, Debug, PartialEq)]
pub struct Match {
    pub boxes: Vec<TextBox>,
}

struct NormStream {
    chars: Vec<char>,
    // Maps each normalized char index back to its source `TextChar` index (`None` for collapsed spaces).
    src: Vec<Option<usize>>,
}

/// Find all matches of `query` in `text`, collapsing runs of spaces/line breaks so phrases
/// match across extra whitespace or line wraps, and returning one box per line per match.
pub fn find_matches(text: &PageText, query: &str, case_sensitive: bool) -> Vec<Match> {
    let norm_query = normalize_query(query, case_sensitive);
    if norm_query.is_empty() {
        return Vec::new();
    }

    let stream = normalize_page_text(text, case_sensitive);
    let qlen = norm_query.len();
    if stream.chars.len() < qlen {
        return Vec::new();
    }

    let mut matches = Vec::new();
    let mut i = 0;
    while i + qlen <= stream.chars.len() {
        if stream.chars[i..i + qlen] == norm_query[..] {
            let boxes = collect_line_boxes(&text.chars, &stream.src[i..i + qlen]);
            if !boxes.is_empty() {
                matches.push(Match { boxes });
            }
            i += qlen;
        } else {
            i += 1;
        }
    }
    matches
}

fn normalize_query(query: &str, case_sensitive: bool) -> Vec<char> {
    let mut out = Vec::with_capacity(query.len());
    let mut pending_space = false;

    for ch in query.chars() {
        if ch.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        push_folded(&mut out, ch, case_sensitive, None, &mut Vec::new());
    }
    out
}

fn normalize_page_text(text: &PageText, case_sensitive: bool) -> NormStream {
    let mut chars = Vec::with_capacity(text.chars.len());
    let mut src = Vec::with_capacity(text.chars.len());
    let mut pending_space = false;

    for (idx, tc) in text.chars.iter().enumerate() {
        if tc.ch.is_whitespace() {
            if !chars.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if pending_space {
            chars.push(' ');
            src.push(None);
            pending_space = false;
        }
        push_folded(&mut chars, tc.ch, case_sensitive, Some(idx), &mut src);
    }
    NormStream { chars, src }
}

fn push_folded(
    out: &mut Vec<char>,
    ch: char,
    case_sensitive: bool,
    src_idx: Option<usize>,
    src_out: &mut Vec<Option<usize>>,
) {
    if case_sensitive {
        out.push(ch);
        if src_idx.is_some() {
            src_out.push(src_idx);
        }
        return;
    }
    for lc in ch.to_lowercase() {
        out.push(lc);
        if src_idx.is_some() {
            src_out.push(src_idx);
        }
    }
}

fn collect_line_boxes(all_chars: &[TextChar], matched_src: &[Option<usize>]) -> Vec<TextBox> {
    let mut boxes: Vec<TextBox> = Vec::new();
    let mut cur_line: Option<usize> = None;

    for &opt_idx in matched_src {
        let Some(idx) = opt_idx else { continue };
        let tc = all_chars[idx];
        if cur_line == Some(tc.line) {
            if let Some(last) = boxes.last_mut() {
                *last = union_box(*last, tc.box_pts);
            }
        } else {
            cur_line = Some(tc.line);
            boxes.push(tc.box_pts);
        }
    }
    boxes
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
    use super::find_matches;
    use crate::document::{PageText, TextBox, TextChar};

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
                        x: 10.0 + col as f32 * 8.0,
                        y: 20.0 + line_idx as f32 * 14.0,
                        width: 8.0,
                        height: 12.0,
                    },
                });
            }
        }
        PageText { chars }
    }

    #[test]
    fn matches_case_insensitive_and_sensitive() {
        let page = make_page(&["Hello World hello"]);
        assert_eq!(find_matches(&page, "hello", false).len(), 2);
        let sens = find_matches(&page, "hello", true);
        assert_eq!(sens.len(), 1);
        assert_eq!(sens[0].boxes.len(), 1);
        assert_eq!(sens[0].boxes[0].x, 10.0 + 12.0 * 8.0);
    }

    #[test]
    fn matches_across_line_break_with_one_box_per_line() {
        let page = make_page(&["Say hello", "world today"]);
        let m = find_matches(&page, "hello   world", false);
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].boxes.len(), 2);
        assert_eq!(m[0].boxes[0], TextBox { x: 42.0, y: 20.0, width: 40.0, height: 12.0 });
        assert_eq!(m[0].boxes[1], TextBox { x: 10.0, y: 34.0, width: 40.0, height: 12.0 });
    }

    #[test]
    fn ignores_empty_query_and_missing_words() {
        let page = make_page(&["alpha beta"]);
        assert!(find_matches(&page, "", false).is_empty());
        assert!(find_matches(&page, "   \n ", false).is_empty());
        assert!(find_matches(&page, "gamma", false).is_empty());
    }
}
