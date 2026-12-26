use winit::event::KeyEvent;
use winit::keyboard::{Key, NamedKey};

use crate::text::TextRenderer;
use crate::textinput::{clipboard_get_text, clipboard_set_text, is_ascii_char};
use crate::toolbar::RectPx;
use crate::toolpanel;

const FONT_SIZE_PX: f32 = 13.0;
const LINE_GAP_PX: f64 = 18.0;
const PAD_PX: f64 = 6.0;

const BOX_BG: u32 = 0x001C_1C1C;
const BOX_BORDER: u32 = 0x004A_4A4A;
const BOX_FOCUS_BORDER: u32 = 0x006A_9EFF;
const BOX_SELECT_BG: u32 = 0x002B_579A;
const TEXT_COLOR: u32 = 0x00EC_ECEC;
const CARET_COLOR: u32 = 0x00FF_FFFF;

/// One wrapped visual line slice `[start..end)` into `TextArea::text`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VisualLine {
    pub start: usize,
    pub end: usize,
}

/// Reusable multi-line Unicode text editor/viewer widget with word wrap and selection.
#[derive(Clone, Default)]
pub struct TextArea {
    pub text: String,
    pub caret: usize,
    pub sel_anchor: Option<usize>,
    pub scroll_y: i32,
    pub focused: bool,
    pub read_only: bool,
    dragging: bool,
    preferred_x: Option<i32>,
}

impl TextArea {
    pub fn with_text(text: String, read_only: bool) -> Self {
        let clean = normalize_newlines(&text);
        let end = clean.len();
        Self {
            text: clean,
            caret: end,
            sel_anchor: None,
            scroll_y: 0,
            focused: true,
            read_only,
            dragging: false,
            preferred_x: None,
        }
    }

    pub fn selection_range(&self) -> Option<(usize, usize)> {
        let a = self.sel_anchor?;
        (a != self.caret).then(|| (a.min(self.caret), a.max(self.caret)))
    }

    pub fn selected_text(&self) -> Option<&str> {
        let (a, b) = self.selection_range()?;
        Some(&self.text[a..b])
    }

    /// Handle a key press event; returns `(text_changed, redraw)`.
    pub fn handle_key(
        &mut self,
        event: &KeyEvent,
        ctrl: bool,
        shift: bool,
        rect: RectPx,
        scale: f64,
        mut tr: Option<&mut TextRenderer>,
    ) -> (bool, bool) {
        if !self.focused {
            return (false, false);
        }
        if ctrl {
            return self.handle_ctrl_key(event, rect, scale, tr);
        }
        let max_w = inner_width(rect, scale);
        let px = FONT_SIZE_PX * scale as f32;
        let res = match &event.logical_key {
            Key::Named(NamedKey::ArrowLeft) => self.move_horiz(false, shift),
            Key::Named(NamedKey::ArrowRight) => self.move_horiz(true, shift),
            Key::Named(NamedKey::ArrowUp) => self.move_vert(-1, shift, max_w, |s| measure_opt(&mut tr, s, px)),
            Key::Named(NamedKey::ArrowDown) => self.move_vert(1, shift, max_w, |s| measure_opt(&mut tr, s, px)),
            Key::Named(NamedKey::Home) => self.move_home_end(false, shift, max_w, |s| measure_opt(&mut tr, s, px)),
            Key::Named(NamedKey::End) => self.move_home_end(true, shift, max_w, |s| measure_opt(&mut tr, s, px)),
            Key::Named(NamedKey::Backspace) => self.backspace(),
            Key::Named(NamedKey::Delete) => self.delete_forward(),
            Key::Named(NamedKey::Enter) => self.insert_str("\n"),
            _ => self.insert_event_text(event),
        };
        if res.1 {
            self.ensure_caret_visible(rect, scale, tr);
        }
        res
    }

    /// Handle left mouse press inside `rect`; starts drag selection and places caret.
    pub fn on_mouse_down(
        &mut self,
        cx: f64,
        cy: f64,
        rect: RectPx,
        scale: f64,
        mut tr: Option<&mut TextRenderer>,
    ) {
        self.focused = true;
        self.dragging = true;
        self.preferred_x = None;
        let pos = self.hit_pos(cx, cy, rect, scale, &mut tr);
        self.caret = pos;
        self.sel_anchor = Some(pos);
    }

    /// Update active drag selection when mouse moves; returns true if redraw needed.
    pub fn on_mouse_move(
        &mut self,
        cx: f64,
        cy: f64,
        rect: RectPx,
        scale: f64,
        mut tr: Option<&mut TextRenderer>,
    ) -> bool {
        if !self.dragging {
            return false;
        }
        let pos = self.hit_pos(cx, cy, rect, scale, &mut tr);
        let changed = pos != self.caret;
        self.caret = pos;
        self.ensure_caret_visible(rect, scale, tr);
        changed
    }

    pub fn on_mouse_up(&mut self) {
        self.dragging = false;
        if self.sel_anchor == Some(self.caret) {
            self.sel_anchor = None;
        }
    }

    pub fn on_wheel(
        &mut self,
        delta_lines: f64,
        rect: RectPx,
        scale: f64,
        mut tr: Option<&mut TextRenderer>,
    ) -> bool {
        let lines = self.compute_lines(rect, scale, &mut tr);
        let line_h = line_height_px(scale);
        let inner_h = inner_height(rect, scale);
        let total_h = (lines.len() as u32) * line_h;
        let max_scroll = total_h.saturating_sub(inner_h) as i32;
        let step = (delta_lines * line_h as f64 * 2.0).round() as i32;
        let next = (self.scroll_y - step).clamp(0, max_scroll);
        if next == self.scroll_y {
            return false;
        }
        self.scroll_y = next;
        true
    }

    /// Draw background, wrapped lines, selection highlights, solid caret, and scrollbar.
    pub fn draw(
        &mut self,
        buf: &mut [u32],
        win_w: u32,
        win_h: u32,
        scale: f64,
        r: RectPx,
        mut tr: Option<&mut TextRenderer>,
    ) {
        let border = if self.focused && !self.read_only { BOX_FOCUS_BORDER } else { BOX_BORDER };
        fill_rect(buf, win_w, win_h, r.x, r.y, r.w, r.h, border);
        if r.w > 2 && r.h > 2 {
            fill_rect(buf, win_w, win_h, r.x + 1, r.y + 1, r.w - 2, r.h - 2, BOX_BG);
        }
        let pad = (PAD_PX * scale).round() as u32;
        if r.w <= pad * 2 + 4 || r.h <= pad * 2 + 4 {
            return;
        }
        let lines = self.compute_lines(r, scale, &mut tr);
        let line_h = line_height_px(scale);
        let inner = RectPx { x: r.x + pad, y: r.y + pad, w: inner_width(r, scale), h: inner_height(r, scale) };
        let max_s = ((lines.len() as u32) * line_h).saturating_sub(inner.h) as i32;
        self.scroll_y = self.scroll_y.clamp(0, max_s);

        let px = FONT_SIZE_PX * scale as f32;
        let sel = self.selection_range();
        let (caret_line, caret_x_px) = caret_visual_coords(&self.text, &lines, self.caret, |s| measure_opt(&mut tr, s, px));
        let Some(renderer) = tr else { return };

        for (i, line) in lines.iter().enumerate() {
            let ly = inner.y as i32 + i as i32 * line_h as i32 - self.scroll_y;
            if ly + (line_h as i32) <= inner.y as i32 || ly >= (inner.y + inner.h) as i32 {
                continue;
            }
            if ly < inner.y as i32 || ly + line_h as i32 > (inner.y + inner.h) as i32 {
                continue;
            }
            if let Some((sa, sb)) = sel {
                draw_line_sel(buf, win_w, win_h, renderer, &self.text, *line, sa, sb, inner.x, ly as u32, line_h, px);
            }
            let slice = &self.text[line.start..line.end];
            if !slice.is_empty() {
                renderer.draw_text_in_rect(buf, win_w, win_h, inner.x as i32, ly, inner.w, line_h, slice, px, TEXT_COLOR, false, false);
            }
        }
        if self.focused && !self.read_only {
            let cy = inner.y as i32 + caret_line as i32 * line_h as i32 - self.scroll_y;
            if cy >= inner.y as i32 && cy + line_h as i32 <= (inner.y + inner.h) as i32 {
                let cw = (1.5 * scale).round().max(1.0) as u32;
                let cx = inner.x + caret_x_px.min(inner.w);
                fill_rect(buf, win_w, win_h, cx, cy as u32 + 1, cw, line_h.saturating_sub(2), CARET_COLOR);
            }
        }
        if max_s > 0 {
            draw_scrollbar(buf, win_w, win_h, scale, r, self.scroll_y, (lines.len() as u32) * line_h, inner.h);
        }
    }

    pub fn insert_str(&mut self, raw: &str) -> (bool, bool) {
        if self.read_only {
            return (false, false);
        }
        let clean = normalize_newlines(raw);
        let clean: String = clean.chars().filter(|&c| c == '\n' || !c.is_control()).collect();
        if clean.is_empty() {
            return (false, false);
        }
        self.delete_selection();
        let pos = self.caret.min(self.text.len());
        self.text.insert_str(pos, &clean);
        self.caret = pos + clean.len();
        self.preferred_x = None;
        (true, true)
    }

    fn handle_ctrl_key(
        &mut self,
        event: &KeyEvent,
        rect: RectPx,
        scale: f64,
        tr: Option<&mut TextRenderer>,
    ) -> (bool, bool) {
        if is_ascii_char(&event.logical_key, 'a') {
            self.sel_anchor = Some(0);
            self.caret = self.text.len();
            self.preferred_x = None;
            return (false, true);
        }
        if is_ascii_char(&event.logical_key, 'c') {
            if let Some(s) = self.selected_text() {
                clipboard_set_text(s);
            }
            return (false, false);
        }
        if is_ascii_char(&event.logical_key, 'x') {
            if self.read_only {
                return (false, false);
            }
            if let Some(s) = self.selected_text() {
                let copy = s.to_string();
                clipboard_set_text(&copy);
                self.delete_selection();
                self.ensure_caret_visible(rect, scale, tr);
                return (true, true);
            }
            return (false, false);
        }
        if is_ascii_char(&event.logical_key, 'v') && !self.read_only {
            if let Some(pasted) = clipboard_get_text() {
                let res = self.insert_str(&pasted);
                if res.1 {
                    self.ensure_caret_visible(rect, scale, tr);
                }
                return res;
            }
        }
        (false, false)
    }

    fn move_horiz(&mut self, right: bool, shift: bool) -> (bool, bool) {
        let old = self.caret;
        if !shift {
            if let Some((a, b)) = self.selection_range() {
                self.caret = if right { b } else { a };
                self.sel_anchor = None;
                self.preferred_x = None;
                return (false, true);
            }
        } else if self.sel_anchor.is_none() {
            self.sel_anchor = Some(old);
        }
        self.caret = if right { next_char(&self.text, self.caret) } else { prev_char(&self.text, self.caret) };
        if !shift {
            self.sel_anchor = None;
        }
        self.preferred_x = None;
        (false, self.caret != old || shift)
    }

    fn move_vert<F: FnMut(&str) -> u32>(
        &mut self,
        delta: isize,
        shift: bool,
        max_w: u32,
        mut measure: F,
    ) -> (bool, bool) {
        let old = self.caret;
        if shift && self.sel_anchor.is_none() {
            self.sel_anchor = Some(old);
        } else if !shift {
            self.sel_anchor = None;
        }
        let lines = wrap_lines(&self.text, max_w, &mut measure);
        if lines.is_empty() {
            return (false, false);
        }
        let (li, cx) = caret_visual_coords(&self.text, &lines, self.caret, &mut measure);
        let pref = self.preferred_x.unwrap_or(cx as i32);
        self.preferred_x = Some(pref);
        let next_li = (li as isize + delta).clamp(0, lines.len() as isize - 1) as usize;
        if next_li == li && delta < 0 {
            self.caret = 0;
        } else if next_li == li && delta > 0 {
            self.caret = self.text.len();
        } else {
            self.caret = nearest_boundary_in_line(&self.text, lines[next_li], pref, &mut measure);
        }
        (false, self.caret != old || !shift)
    }

    fn move_home_end<F: FnMut(&str) -> u32>(
        &mut self,
        to_end: bool,
        shift: bool,
        max_w: u32,
        mut measure: F,
    ) -> (bool, bool) {
        let old = self.caret;
        if shift && self.sel_anchor.is_none() {
            self.sel_anchor = Some(old);
        } else if !shift {
            self.sel_anchor = None;
        }
        let lines = wrap_lines(&self.text, max_w, &mut measure);
        let (li, _) = caret_visual_coords(&self.text, &lines, self.caret, &mut measure);
        if let Some(line) = lines.get(li) {
            self.caret = if to_end { line.end } else { line.start };
        }
        self.preferred_x = None;
        (false, self.caret != old || !shift)
    }

    fn backspace(&mut self) -> (bool, bool) {
        if self.read_only {
            return (false, false);
        }
        if self.delete_selection() {
            return (true, true);
        }
        if self.caret == 0 {
            return (false, false);
        }
        let prev = prev_char(&self.text, self.caret);
        self.text.drain(prev..self.caret);
        self.caret = prev;
        self.preferred_x = None;
        (true, true)
    }

    fn delete_forward(&mut self) -> (bool, bool) {
        if self.read_only {
            return (false, false);
        }
        if self.delete_selection() {
            return (true, true);
        }
        if self.caret >= self.text.len() {
            return (false, false);
        }
        let next = next_char(&self.text, self.caret);
        self.text.drain(self.caret..next);
        self.preferred_x = None;
        (true, true)
    }

    fn delete_selection(&mut self) -> bool {
        let Some((a, b)) = self.selection_range() else {
            self.sel_anchor = None;
            return false;
        };
        self.text.drain(a..b);
        self.caret = a;
        self.sel_anchor = None;
        true
    }

    fn insert_event_text(&mut self, event: &KeyEvent) -> (bool, bool) {
        let Some(raw) = event.text.as_ref() else { return (false, false) };
        self.insert_str(raw)
    }

    fn hit_pos(&self, cx: f64, cy: f64, rect: RectPx, scale: f64, tr: &mut Option<&mut TextRenderer>) -> usize {
        let pad = (PAD_PX * scale).round() as i32;
        let line_h = line_height_px(scale) as i32;
        let inner_x = rect.x as i32 + pad;
        let inner_y = rect.y as i32 + pad;
        let lines = self.compute_lines(rect, scale, tr);
        if lines.is_empty() {
            return 0;
        }
        let rel_y = cy as i32 - inner_y + self.scroll_y;
        let li = (rel_y.div_euclid(line_h)).clamp(0, lines.len() as i32 - 1) as usize;
        let px = FONT_SIZE_PX * scale as f32;
        nearest_boundary_in_line(&self.text, lines[li], cx as i32 - inner_x, &mut |s| measure_opt(tr, s, px))
    }

    fn compute_lines(&self, rect: RectPx, scale: f64, tr: &mut Option<&mut TextRenderer>) -> Vec<VisualLine> {
        let max_w = inner_width(rect, scale);
        let px = FONT_SIZE_PX * scale as f32;
        wrap_lines(&self.text, max_w, &mut |s| measure_opt(tr, s, px))
    }

    fn ensure_caret_visible(&mut self, rect: RectPx, scale: f64, mut tr: Option<&mut TextRenderer>) {
        let lines = self.compute_lines(rect, scale, &mut tr);
        let px = FONT_SIZE_PX * scale as f32;
        let (li, _) = caret_visual_coords(&self.text, &lines, self.caret, |s| measure_opt(&mut tr, s, px));
        let line_h = line_height_px(scale) as i32;
        let inner_h = inner_height(rect, scale) as i32;
        let top = li as i32 * line_h;
        if top < self.scroll_y {
            self.scroll_y = top;
        } else if top + line_h > self.scroll_y + inner_h {
            self.scroll_y = (top + line_h - inner_h).max(0);
        }
    }
}

/// Word-wrap `text` into byte slices within `max_w` pixels using `measure`.
pub fn wrap_lines<F: FnMut(&str) -> u32>(text: &str, max_w: u32, measure: &mut F) -> Vec<VisualLine> {
    let max_w = max_w.max(16);
    let mut out = Vec::new();
    let mut para_start = 0usize;
    for part in text.split('\n') {
        let para_end = para_start + part.len();
        wrap_paragraph(text, para_start, para_end, max_w, measure, &mut out);
        para_start = para_end + 1;
    }
    if out.is_empty() {
        out.push(VisualLine { start: 0, end: 0 });
    }
    out
}

fn wrap_paragraph<F: FnMut(&str) -> u32>(
    text: &str,
    start: usize,
    end: usize,
    max_w: u32,
    measure: &mut F,
    out: &mut Vec<VisualLine>,
) {
    if start >= end {
        out.push(VisualLine { start, end: start });
        return;
    }
    let mut cur_start = start;
    while cur_start < end {
        let mut fit_end = cur_start;
        let mut last_space_end = None;
        for (rel_idx, ch) in text[cur_start..end].char_indices() {
            let next = cur_start + rel_idx + ch.len_utf8();
            if ch.is_whitespace() {
                last_space_end = Some(next);
            }
            let vis = text[cur_start..next].trim_end_matches(|c: char| c.is_whitespace());
            if !vis.is_empty() && measure(vis) > max_w {
                if let Some(sp) = last_space_end.filter(|&sp| sp > cur_start) {
                    fit_end = sp;
                } else if fit_end == cur_start {
                    fit_end = next;
                }
                break;
            }
            fit_end = next;
        }
        out.push(VisualLine { start: cur_start, end: fit_end });
        cur_start = fit_end;
    }
}

fn caret_visual_coords<F: FnMut(&str) -> u32>(
    text: &str,
    lines: &[VisualLine],
    caret: usize,
    mut measure: F,
) -> (usize, u32) {
    let idx = lines
        .iter()
        .rposition(|l| caret >= l.start && caret <= l.end)
        .unwrap_or(0);
    let line = lines.get(idx).copied().unwrap_or(VisualLine { start: 0, end: 0 });
    let prefix = &text[line.start..caret.clamp(line.start, line.end)];
    (idx, measure(prefix))
}

fn nearest_boundary_in_line<F: FnMut(&str) -> u32>(
    text: &str,
    line: VisualLine,
    target_x: i32,
    measure: &mut F,
) -> usize {
    if target_x <= 0 || line.start >= line.end {
        return line.start;
    }
    let mut best = line.start;
    let mut best_dist = target_x.abs();
    for (rel, ch) in text[line.start..line.end].char_indices() {
        let pos = line.start + rel + ch.len_utf8();
        let w = measure(&text[line.start..pos]) as i32;
        let dist = (w - target_x).abs();
        if dist <= best_dist {
            best_dist = dist;
            best = pos;
        }
    }
    best
}

fn measure_opt(tr: &mut Option<&mut TextRenderer>, s: &str, px: f32) -> u32 {
    if s.is_empty() {
        return 0;
    }
    match tr.as_deref_mut() {
        Some(r) => r.measure_text(s, px).0,
        None => (s.chars().count() as f32 * px * 0.54).round() as u32,
    }
}

fn inner_width(r: RectPx, scale: f64) -> u32 {
    let pad = (PAD_PX * scale).round() as u32;
    r.w.saturating_sub(pad * 2 + (8.0 * scale).round() as u32).max(16)
}

fn inner_height(r: RectPx, scale: f64) -> u32 {
    let pad = (PAD_PX * scale).round() as u32;
    r.h.saturating_sub(pad * 2).max(16)
}

pub fn line_height_px(scale: f64) -> u32 {
    (LINE_GAP_PX * scale).round().max(14.0) as u32
}

fn normalize_newlines(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\r', "\n")
}

fn prev_char(s: &str, idx: usize) -> usize {
    s[..idx.min(s.len())].char_indices().next_back().map_or(0, |(i, _)| i)
}

fn next_char(s: &str, idx: usize) -> usize {
    let i = idx.min(s.len());
    s[i..].chars().next().map_or(s.len(), |c| i + c.len_utf8())
}

#[allow(clippy::too_many_arguments)]
fn draw_line_sel(
    buf: &mut [u32],
    win_w: u32,
    win_h: u32,
    tr: &mut TextRenderer,
    text: &str,
    line: VisualLine,
    sa: usize,
    sb: usize,
    x0: u32,
    y0: u32,
    lh: u32,
    px: f32,
) {
    let a = sa.max(line.start);
    let b = sb.min(line.end);
    if a >= b {
        return;
    }
    let sx0 = x0 + tr.measure_text(&text[line.start..a], px).0;
    let sx1 = x0 + tr.measure_text(&text[line.start..b], px).0;
    let w = sx1.saturating_sub(sx0).max(2);
    fill_rect(buf, win_w, win_h, sx0, y0, w, lh, BOX_SELECT_BG);
}

fn draw_scrollbar(
    buf: &mut [u32],
    win_w: u32,
    win_h: u32,
    scale: f64,
    r: RectPx,
    scroll_y: i32,
    total_h: u32,
    inner_h: u32,
) {
    let bw = (4.0 * scale).round().max(3.0) as u32;
    let pad = (3.0 * scale).round() as u32;
    let bx = (r.x + r.w).saturating_sub(bw + pad);
    let by = r.y + pad;
    let track_h = r.h.saturating_sub(pad * 2).max(8);
    let thumb_h = ((inner_h as f32 * track_h as f32 / total_h.max(1) as f32).round() as u32).max(16).min(track_h);
    let max_s = total_h.saturating_sub(inner_h).max(1) as f32;
    let frac = (scroll_y.max(0) as f32 / max_s).clamp(0.0, 1.0);
    let ty = by + (frac * (track_h - thumb_h) as f32).round() as u32;
    toolpanel::fill_rounded_rect(buf, win_w, win_h, RectPx { x: bx, y: ty, w: bw, h: thumb_h }, 2.0, 0x0058_5858);
}

fn fill_rect(buf: &mut [u32], win_w: u32, win_h: u32, x: u32, y: u32, w: u32, h: u32, col: u32) {
    let x1 = (x + w).min(win_w);
    let y1 = (y + h).min(win_h);
    for py in y..y1 {
        let row = py as usize * win_w as usize;
        for px in x..x1 {
            buf[row + px as usize] = col;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_wrap_handles_ascii_hindi_gujarati_and_long_words() {
        let text = "Hello world from Rust\nनमस्ते दुनिया\nગુજરાતી_લાંબો_શબ્દ_123";
        // Fixed 10px per char, max_w=75px (7 chars fit per visual line).
        let lines = wrap_lines(text, 75, &mut |s| s.chars().count() as u32 * 10);
        assert!(lines.len() >= 5);
        for l in &lines {
            assert!(text.is_char_boundary(l.start));
            assert!(text.is_char_boundary(l.end));
            assert!(l.start <= l.end);
        }
    }

    #[test]
    fn caret_movement_selection_and_editing_work() {
        let rect = RectPx { x: 0, y: 0, w: 200, h: 120 };
        let mut ta = TextArea::with_text("abc def\nghi".to_string(), false);
        assert_eq!(ta.caret, 11);

        // Move up keeps preferred X cleanly and updates caret on char boundary.
        let (_, redraw) = ta.move_vert(-1, false, 180, |s| s.chars().count() as u32 * 8);
        assert!(redraw);
        assert!(ta.caret <= 7);

        // Shift+Right extends selection; insert replaces selection cleanly.
        let (_, _) = ta.move_horiz(false, true);
        assert!(ta.selection_range().is_some());
        let (changed, _) = ta.insert_str("नमस्ते");
        assert!(changed);
        assert!(ta.text.contains("नमस्ते"));
        assert!(ta.selection_range().is_none());

        // Read-only mode blocks edits while keeping selection & navigation working.
        ta.read_only = true;
        assert_eq!(ta.insert_str("blocked"), (false, false));
        assert_eq!(ta.backspace(), (false, false));
        assert_eq!(ta.delete_forward(), (false, false));
        let (c_home, _) = ta.move_home_end(false, false, 180, |s| s.chars().count() as u32 * 8);
        assert!(c_home == false);
        let (_, r_end) = ta.move_home_end(true, true, 180, |s| s.chars().count() as u32 * 8);
        assert!(r_end);
        assert!(ta.selected_text().is_some());
        let _ = rect;
    }
}
