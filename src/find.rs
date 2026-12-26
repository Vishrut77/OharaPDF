use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::document::{TextBox, rotate_point};
use crate::textinput::TextInput;

/// One document match located on `page` with one page-point box per spanned line.
#[derive(Clone, Debug, PartialEq)]
pub struct DocMatch {
    pub page: usize,
    pub boxes: Vec<TextBox>,
}

/// Current lifecycle state of a tab's active search.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchStatus {
    Idle,
    Searching,
    Done { any_text: bool },
}

/// Background-search and match-navigation state owned by one open tab.
#[derive(Clone)]
pub struct TabFindState {
    pub input: TextInput,
    pub case_sensitive: bool,
    pub matches: Vec<DocMatch>,
    pub current: Option<usize>,
    pub status: SearchStatus,
    pub search_id: u64,
    pub cancel: Option<Arc<AtomicBool>>,
}

impl Default for TabFindState {
    fn default() -> Self {
        Self {
            input: TextInput::default(),
            case_sensitive: false,
            matches: Vec::new(),
            current: None,
            status: SearchStatus::Idle,
            search_id: 0,
            cancel: None,
        }
    }
}

impl TabFindState {
    /// Cancel any running search worker immediately.
    pub fn cancel_search(&mut self) {
        if let Some(flag) = self.cancel.take() {
            flag.store(true, Ordering::Relaxed);
        }
    }

    /// Clear previous results, start a new search generation, and return its cancel token.
    pub fn begin_search(&mut self) -> (u64, Arc<AtomicBool>) {
        self.cancel_search();
        self.matches.clear();
        self.current = None;
        self.search_id = self.search_id.wrapping_add(1);
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = Some(Arc::clone(&cancel));
        self.status = if self.input.text.trim().is_empty() {
            SearchStatus::Idle
        } else {
            SearchStatus::Searching
        };
        (self.search_id, cancel)
    }

    /// Reset results when query is cleared or empty.
    pub fn clear_results(&mut self) {
        self.cancel_search();
        self.matches.clear();
        self.current = None;
        self.status = SearchStatus::Idle;
    }

    /// Insert matches from one page while preserving ascending page order and keeping
    /// `current` pinned to its match. Returns `true` if the very first match just arrived.
    pub fn push_page_matches(&mut self, page: usize, page_boxes: Vec<Vec<TextBox>>) -> bool {
        if page_boxes.is_empty() {
            return false;
        }
        let had_none = self.current.is_none();
        let insert_at = self.matches.partition_point(|m| m.page <= page);
        let count = page_boxes.len();
        let new_items = page_boxes.into_iter().map(|boxes| DocMatch { page, boxes });
        self.matches.splice(insert_at..insert_at, new_items);

        if had_none {
            self.current = Some(insert_at);
            return true;
        }
        if let Some(cur) = self.current.as_mut() {
            if insert_at <= *cur {
                *cur += count;
            }
        }
        false
    }

    pub fn finish_search(&mut self, any_text: bool) {
        self.cancel = None;
        self.status = SearchStatus::Done { any_text };
    }

    /// Advance to the next match in page order, wrapping around at the end.
    pub fn step_next(&mut self) -> Option<usize> {
        let len = self.matches.len();
        if len == 0 {
            return None;
        }
        let next = match self.current {
            Some(cur) => (cur + 1) % len,
            None => 0,
        };
        self.current = Some(next);
        Some(next)
    }

    /// Move to the previous match in page order, wrapping around at the beginning.
    pub fn step_prev(&mut self) -> Option<usize> {
        let len = self.matches.len();
        if len == 0 {
            return None;
        }
        let prev = match self.current {
            Some(0) | None => len - 1,
            Some(cur) => cur - 1,
        };
        self.current = Some(prev);
        Some(prev)
    }

    pub fn current_match(&self) -> Option<&DocMatch> {
        self.current.and_then(|idx| self.matches.get(idx))
    }

    /// Format counter text for the find bar (`3 / 17`, `searching...`, `Not found`, etc.).
    pub fn counter_text(&self) -> String {
        match self.status {
            SearchStatus::Idle => String::new(),
            SearchStatus::Searching => {
                if self.matches.is_empty() {
                    "searching...".to_string()
                } else {
                    format!("searching... {}", self.matches.len())
                }
            }
            SearchStatus::Done { any_text } => {
                if self.matches.is_empty() {
                    if any_text {
                        "Not found".to_string()
                    } else {
                        "No text in this PDF (scanned?)".to_string()
                    }
                } else {
                    let cur = self.current.unwrap_or(0) + 1;
                    format!("{cur} / {}", self.matches.len())
                }
            }
        }
    }
}

/// Convert an unrotated page-point box into zoomed, rotated page pixel coordinates `(x, y, w, h)`.
pub fn rotated_match_rect(
    base_w: f32,
    base_h: f32,
    box_pts: TextBox,
    rotation: u16,
    scale: f32,
) -> (i32, i32, u32, u32) {
    let (x0, y0) = rotate_point(base_w as f64, base_h as f64, box_pts.x as f64, box_pts.y as f64, rotation);
    let (x1, y1) = rotate_point(
        base_w as f64,
        base_h as f64,
        (box_pts.x + box_pts.width) as f64,
        (box_pts.y + box_pts.height) as f64,
        rotation,
    );
    let rx = x0.min(x1) * scale as f64;
    let ry = y0.min(y1) * scale as f64;
    let rw = (x1 - x0).abs() * scale as f64;
    let rh = (y1 - y0).abs() * scale as f64;
    (rx.round() as i32, ry.round() as i32, rw.round().max(1.0) as u32, rh.round().max(1.0) as u32)
}

#[cfg(test)]
mod tests {
    use super::{SearchStatus, TabFindState, rotated_match_rect};
    use crate::document::TextBox;

    fn tb(x: f32, y: f32) -> TextBox {
        TextBox { x, y, width: 20.0, height: 10.0 }
    }

    #[test]
    fn keeps_page_order_when_wrapped_pages_arrive_later() {
        let mut st = TabFindState::default();
        assert!(st.push_page_matches(5, vec![vec![tb(10.0, 20.0)], vec![tb(30.0, 40.0)]]));
        assert_eq!(st.current, Some(0));
        assert!(!st.push_page_matches(0, vec![vec![tb(5.0, 5.0)]]));
        assert!(!st.push_page_matches(2, vec![vec![tb(8.0, 8.0)]]));

        // Current match stays pinned on page 5 even after pages 0 and 2 were inserted before it.
        assert_eq!(st.current, Some(2));
        assert_eq!(st.current_match().map(|m| m.page), Some(5));
        let pages: Vec<usize> = st.matches.iter().map(|m| m.page).collect();
        assert_eq!(pages, vec![0, 2, 5, 5]);
    }

    #[test]
    fn next_and_prev_wrap_in_page_order() {
        let mut st = TabFindState::default();
        st.push_page_matches(1, vec![vec![tb(0.0, 0.0)]]);
        st.push_page_matches(3, vec![vec![tb(0.0, 0.0)], vec![tb(10.0, 0.0)]]);
        st.finish_search(true);

        assert_eq!(st.counter_text(), "1 / 3");
        assert_eq!(st.step_next(), Some(1));
        assert_eq!(st.step_next(), Some(2));
        assert_eq!(st.step_next(), Some(0));
        assert_eq!(st.step_prev(), Some(2));
        assert_eq!(st.step_prev(), Some(1));
        assert_eq!(st.counter_text(), "2 / 3");
    }

    #[test]
    fn scanned_and_not_found_messages_and_rotation_transform() {
        let mut st = TabFindState::default();
        st.finish_search(false);
        assert_eq!(st.counter_text(), "No text in this PDF (scanned?)");
        st.status = SearchStatus::Done { any_text: true };
        assert_eq!(st.counter_text(), "Not found");

        // Box at top-left (10, 20, w=30, h=10) inside (100, 200) rotated 90 deg CW at scale 2.0.
        let r90 = rotated_match_rect(100.0, 200.0, TextBox { x: 10.0, y: 20.0, width: 30.0, height: 10.0 }, 90, 2.0);
        assert_eq!(r90, (340, 20, 20, 60));
    }
}
