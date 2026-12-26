use winit::event::{KeyEvent, MouseButton};
use winit::keyboard::{Key, NamedKey};

use crate::icons;
use crate::pdf_extract;
use crate::text::TextRenderer;
use crate::textinput::TextInput;
use crate::toolbar::RectPx;
use crate::toolpanel::{self, ACCENT_COLOR};

const PANEL_BG: u32 = 0x0024_2424;
const PANEL_BORDER: u32 = 0x0048_4848;
const SURFACE_ALT: u32 = 0x002F_2F2F;
const HOVER_BG: u32 = 0x0036_475E;
const ACTIVE_BG: u32 = 0x002B_579A;
const TEXT_MAIN: u32 = 0x00EC_ECEC;
const TEXT_MUTED: u32 = 0x0090_9090;
const TEXT_ERR: u32 = 0x00F2_7474;
const TEXT_WARN: u32 = 0x00F2_B866;
const SEP_COLOR: u32 = 0x003A_3A3A;

/// Event emitted from `ExtractPanel` back to `ViewerApp`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExtractPanelEvent {
    Handled,
    Redraw,
    Closed,
    Outside,
    Submit {
        pages: Vec<usize>,
        range_text: String,
        include_marks: bool,
        open_after: bool,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HoverItem {
    Close,
    MarksCheck,
    OpenCheck,
    PrimaryBtn,
    CancelBtn,
}

struct PanelRects {
    panel: RectPx,
    close_btn: RectPx,
    label_rect: RectPx,
    input: RectPx,
    hint_rect: RectPx,
    error_rect: RectPx,
    marks_row: RectPx,
    marks_box: RectPx,
    open_row: RectPx,
    open_box: RectPx,
    sep_y: u32,
    warn_rect: Option<RectPx>,
    primary_btn: RectPx,
    cancel_btn: RectPx,
}

/// Centered dark modal panel for configuring page extraction.
pub struct ExtractPanel {
    pub pages_input: TextInput,
    pub include_marks: bool,
    pub open_after: bool,
    total_pages: usize,
    has_unsaved: bool,
    confirm_unsaved: bool,
    error_msg: Option<String>,
    hover: Option<HoverItem>,
}

impl ExtractPanel {
    pub fn new(current_page: usize, total_pages: usize, has_unsaved: bool) -> Self {
        let mut pages_input = TextInput::default();
        pages_input.text = (current_page + 1).to_string();
        pages_input.focus_select_all();
        Self {
            pages_input,
            include_marks: true,
            open_after: true,
            total_pages,
            has_unsaved,
            confirm_unsaved: false,
            error_msg: None,
            hover: None,
        }
    }

    pub fn clear_hover(&mut self) -> bool {
        self.hover.take().is_some()
    }

    pub fn on_key(&mut self, event: &KeyEvent, ctrl: bool, shift: bool, alt: bool) -> ExtractPanelEvent {
        if !ctrl && !shift && !alt {
            match event.logical_key {
                Key::Named(NamedKey::Escape) => {
                    if self.confirm_unsaved {
                        self.confirm_unsaved = false;
                        return ExtractPanelEvent::Redraw;
                    }
                    return ExtractPanelEvent::Closed;
                }
                Key::Named(NamedKey::Enter) => return self.try_submit(),
                _ => {}
            }
        }
        if self.confirm_unsaved {
            return ExtractPanelEvent::Handled;
        }
        let res = self.pages_input.handle_key(event, ctrl);
        if res.text_changed {
            self.confirm_unsaved = false;
            self.error_msg = None;
        }
        if res.redraw { ExtractPanelEvent::Redraw } else { ExtractPanelEvent::Handled }
    }

    pub fn on_mouse_down(
        &mut self,
        button: MouseButton,
        cx: f64,
        cy: f64,
        win_w: u32,
        win_h: u32,
        scale: f64,
        text: Option<&mut TextRenderer>,
    ) -> ExtractPanelEvent {
        let r = compute_rects(self, win_w, win_h, scale);
        if !r.panel.contains(cx, cy) {
            return ExtractPanelEvent::Outside;
        }
        if button != MouseButton::Left {
            return ExtractPanelEvent::Handled;
        }
        if r.close_btn.contains(cx, cy) {
            return ExtractPanelEvent::Closed;
        }
        if r.cancel_btn.contains(cx, cy) {
            if self.confirm_unsaved {
                self.confirm_unsaved = false;
                return ExtractPanelEvent::Redraw;
            }
            return ExtractPanelEvent::Closed;
        }
        if r.primary_btn.contains(cx, cy) {
            return self.try_submit();
        }
        if self.confirm_unsaved {
            return ExtractPanelEvent::Handled;
        }
        if r.input.contains(cx, cy) {
            self.pages_input.click(cx, r.input, scale, text);
            return ExtractPanelEvent::Redraw;
        }
        if r.marks_row.contains(cx, cy) {
            self.include_marks = !self.include_marks;
            return ExtractPanelEvent::Redraw;
        }
        if r.open_row.contains(cx, cy) {
            self.open_after = !self.open_after;
            return ExtractPanelEvent::Redraw;
        }
        ExtractPanelEvent::Handled
    }

    pub fn on_mouse_move(&mut self, cx: f64, cy: f64, win_w: u32, win_h: u32, scale: f64) -> bool {
        let r = compute_rects(self, win_w, win_h, scale);
        let next = if r.close_btn.contains(cx, cy) {
            Some(HoverItem::Close)
        } else if r.primary_btn.contains(cx, cy) {
            Some(HoverItem::PrimaryBtn)
        } else if r.cancel_btn.contains(cx, cy) {
            Some(HoverItem::CancelBtn)
        } else if !self.confirm_unsaved && r.marks_row.contains(cx, cy) {
            Some(HoverItem::MarksCheck)
        } else if !self.confirm_unsaved && r.open_row.contains(cx, cy) {
            Some(HoverItem::OpenCheck)
        } else {
            None
        };
        let changed = next != self.hover;
        self.hover = next;
        changed
    }

    pub fn draw(&mut self, buf: &mut [u32], win_w: u32, win_h: u32, scale: f64, mut text: Option<&mut TextRenderer>) {
        let r = compute_rects(self, win_w, win_h, scale);
        toolpanel::fill_rounded_rect_border(buf, win_w, win_h, r.panel, (6.0 * scale) as f32, PANEL_BG, PANEL_BORDER);
        let pad = (16.0 * scale).round() as u32;

        if let Some(tr) = text.as_deref_mut() {
            tr.draw_bold_left_in_rect(buf, win_w, win_h, (r.panel.x + pad) as i32, (r.panel.y + 4) as i32, r.panel.w.saturating_sub(pad * 2 + r.close_btn.w), (34.0 * scale).round() as u32, "Extract pages", (15.0 * scale) as f32, TEXT_MAIN);
            tr.draw_text_in_rect(buf, win_w, win_h, r.label_rect.x as i32, r.label_rect.y as i32, r.label_rect.w, r.label_rect.h, "Pages", (13.0 * scale) as f32, TEXT_MAIN, false, false);
            tr.draw_text_in_rect(buf, win_w, win_h, r.hint_rect.x as i32, r.hint_rect.y as i32, r.hint_rect.w, r.hint_rect.h, "for example 1-3, 7, 10-12", (11.5 * scale) as f32, TEXT_MUTED, false, false);
            if let Some(err) = &self.error_msg {
                tr.draw_text_in_rect(buf, win_w, win_h, r.error_rect.x as i32, r.error_rect.y as i32, r.error_rect.w, r.error_rect.h, err, (11.5 * scale) as f32, TEXT_ERR, false, true);
            }
        }
        let close_bg = if self.hover == Some(HoverItem::Close) { HOVER_BG } else { PANEL_BG };
        icons::fill_aa_rounded_rect(buf, win_w, win_h, r.close_btn, (4.0 * scale) as f32, close_bg);
        icons::draw_aa_close_x(buf, win_w, win_h, r.close_btn, scale, TEXT_MAIN);

        self.pages_input.draw(buf, win_w, win_h, scale, r.input, text.as_deref_mut());
        draw_checkbox(buf, win_w, win_h, scale, r.marks_row, r.marks_box, self.include_marks, "Include marks and notes", self.hover == Some(HoverItem::MarksCheck), text.as_deref_mut());
        draw_checkbox(buf, win_w, win_h, scale, r.open_row, r.open_box, self.open_after, "Open the new file", self.hover == Some(HoverItem::OpenCheck), text.as_deref_mut());
        fill_rect(buf, win_w, win_h, r.panel.x + 1, r.sep_y, r.panel.w.saturating_sub(2), 1, SEP_COLOR);
        self.draw_footer(buf, win_w, win_h, scale, &r, text);
    }

    fn draw_footer(&self, buf: &mut [u32], win_w: u32, win_h: u32, scale: f64, r: &PanelRects, mut text: Option<&mut TextRenderer>) {
        if let Some(wr) = r.warn_rect {
            if let Some(tr) = text.as_deref_mut() {
                tr.draw_text_in_rect(buf, win_w, win_h, wr.x as i32, wr.y as i32, wr.w, wr.h, "This file has unsaved marks. They will not be included.", (12.0 * scale) as f32, TEXT_WARN, false, true);
                let y2 = wr.y + (18.0 * scale).round() as u32;
                tr.draw_text_in_rect(buf, win_w, win_h, wr.x as i32, y2 as i32, wr.w, wr.h, "Extract anyway?", (12.0 * scale) as f32, TEXT_WARN, false, false);
            }
        }
        let rad = (4.0 * scale) as f32;
        let px = (12.5 * scale) as f32;
        let p_label = if self.confirm_unsaved { "Extract anyway" } else { "Extract" };
        let p_bg = if self.hover == Some(HoverItem::PrimaryBtn) { ACTIVE_BG } else { HOVER_BG };
        toolpanel::fill_rounded_rect_border(buf, win_w, win_h, r.primary_btn, rad, p_bg, ACCENT_COLOR);
        if let Some(tr) = text.as_deref_mut() {
            tr.draw_text_in_rect(buf, win_w, win_h, r.primary_btn.x as i32, r.primary_btn.y as i32, r.primary_btn.w, r.primary_btn.h, p_label, px, TEXT_MAIN, true, false);
        }
        let c_bg = if self.hover == Some(HoverItem::CancelBtn) { HOVER_BG } else { SURFACE_ALT };
        toolpanel::fill_rounded_rect_border(buf, win_w, win_h, r.cancel_btn, rad, c_bg, PANEL_BORDER);
        if let Some(tr) = text {
            tr.draw_text_in_rect(buf, win_w, win_h, r.cancel_btn.x as i32, r.cancel_btn.y as i32, r.cancel_btn.w, r.cancel_btn.h, "Cancel", px, TEXT_MAIN, true, false);
        }
    }

    fn try_submit(&mut self) -> ExtractPanelEvent {
        match pdf_extract::parse_page_range(&self.pages_input.text, self.total_pages) {
            Ok(pages) => {
                self.error_msg = None;
                if self.has_unsaved && !self.confirm_unsaved {
                    self.confirm_unsaved = true;
                    return ExtractPanelEvent::Redraw;
                }
                ExtractPanelEvent::Submit {
                    pages,
                    range_text: self.pages_input.text.trim().to_string(),
                    include_marks: self.include_marks,
                    open_after: self.open_after,
                }
            }
            Err(err) => {
                self.confirm_unsaved = false;
                self.error_msg = Some(err);
                ExtractPanelEvent::Redraw
            }
        }
    }
}

fn compute_rects(panel: &ExtractPanel, win_w: u32, win_h: u32, scale: f64) -> PanelRects {
    let s = |v: f64| (v * scale).round() as u32;
    let pw = s(420.0).min(win_w.saturating_sub(24)).max(280);
    let warn_extra = if panel.confirm_unsaved { s(44.0) } else { 0 };
    let err_extra = if panel.error_msg.is_some() { s(20.0) } else { 0 };
    let ph = s(222.0) + warn_extra + err_extra;
    let px = (win_w.saturating_sub(pw)) / 2;
    let py = (win_h.saturating_sub(ph)) / 2;
    let pad = s(16.0);
    let inner_w = pw.saturating_sub(pad * 2);

    let close_btn = RectPx { x: px + pw - s(36.0), y: py + s(8.0), w: s(24.0), h: s(24.0) };
    let label_rect = RectPx { x: px + pad, y: py + s(44.0), w: s(52.0), h: s(28.0) };
    let input = RectPx { x: label_rect.x + s(56.0), y: label_rect.y, w: inner_w.saturating_sub(s(56.0)), h: s(28.0) };
    let hint_rect = RectPx { x: input.x, y: input.y + input.h + s(4.0), w: input.w, h: s(18.0) };
    let error_rect = RectPx { x: input.x, y: hint_rect.y + hint_rect.h + s(2.0), w: input.w, h: s(18.0) };

    let chk_y0 = if panel.error_msg.is_some() { error_rect.y + error_rect.h + s(6.0) } else { hint_rect.y + hint_rect.h + s(8.0) };
    let row_h = s(24.0);
    let marks_row = RectPx { x: px + pad, y: chk_y0, w: inner_w, h: row_h };
    let marks_box = RectPx { x: marks_row.x, y: marks_row.y + s(4.0), w: s(16.0), h: s(16.0) };
    let open_row = RectPx { x: px + pad, y: chk_y0 + s(28.0), w: inner_w, h: row_h };
    let open_box = RectPx { x: open_row.x, y: open_row.y + s(4.0), w: s(16.0), h: s(16.0) };
    let sep_y = open_row.y + row_h + s(10.0);

    let warn_rect = panel.confirm_unsaved.then_some(RectPx {
        x: px + pad,
        y: sep_y + s(8.0),
        w: inner_w,
        h: s(38.0),
    });
    let btn_y = py + ph - s(40.0);
    let btn_h = s(28.0);
    let p_w = if panel.confirm_unsaved { s(118.0) } else { s(84.0) };
    let c_w = s(78.0);
    let cancel_btn = RectPx { x: px + pw - pad - c_w, y: btn_y, w: c_w, h: btn_h };
    let primary_btn = RectPx { x: cancel_btn.x.saturating_sub(s(8.0) + p_w), y: btn_y, w: p_w, h: btn_h };

    PanelRects {
        panel: RectPx { x: px, y: py, w: pw, h: ph },
        close_btn,
        label_rect,
        input,
        hint_rect,
        error_rect,
        marks_row,
        marks_box,
        open_row,
        open_box,
        sep_y,
        warn_rect,
        primary_btn,
        cancel_btn,
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_checkbox(
    buf: &mut [u32],
    win_w: u32,
    win_h: u32,
    scale: f64,
    row: RectPx,
    bx: RectPx,
    checked: bool,
    label: &str,
    hovered: bool,
    text: Option<&mut TextRenderer>,
) {
    if hovered {
        toolpanel::fill_rounded_rect(buf, win_w, win_h, row, (4.0 * scale) as f32, HOVER_BG);
    }
    let fill = if checked { ACCENT_COLOR } else { SURFACE_ALT };
    let border = if checked || hovered { ACCENT_COLOR } else { PANEL_BORDER };
    toolpanel::fill_rounded_rect_border(buf, win_w, win_h, bx, (3.0 * scale) as f32, fill, border);
    if checked {
        icons::draw_aa_checkmark(buf, win_w, win_h, bx, scale, 0x0010_1820);
    }
    if let Some(tr) = text {
        let tx = (bx.x + bx.w + (8.0 * scale).round() as u32) as i32;
        tr.draw_text_in_rect(buf, win_w, win_h, tx, row.y as i32, row.w, row.h, label, (12.8 * scale) as f32, TEXT_MAIN, false, false);
    }
}

fn fill_rect(buf: &mut [u32], win_w: u32, win_h: u32, x: u32, y: u32, w: u32, h: u32, col: u32) {
    let x1 = (x + w).min(win_w);
    let y1 = (y + h).min(win_h);
    for row in y..y1 {
        let base = row as usize * win_w as usize;
        buf[base + x as usize..base + x1 as usize].fill(col);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panel_validates_pages_and_handles_unsaved_confirm() {
        let mut p = ExtractPanel::new(2, 10, true);
        assert_eq!(p.pages_input.text, "3");
        assert!(p.include_marks);
        assert!(p.open_after);

        p.pages_input.text = "99".to_string();
        assert_eq!(p.try_submit(), ExtractPanelEvent::Redraw);
        assert!(p.error_msg.is_some());
        assert!(!p.confirm_unsaved);

        p.pages_input.text = "1, 4-5".to_string();
        assert_eq!(p.try_submit(), ExtractPanelEvent::Redraw);
        assert!(p.error_msg.is_none());
        assert!(p.confirm_unsaved);

        match p.try_submit() {
            ExtractPanelEvent::Submit { pages, range_text, include_marks, open_after } => {
                assert_eq!(pages, vec![0, 3, 4]);
                assert_eq!(range_text, "1, 4-5");
                assert!(include_marks);
                assert!(open_after);
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }
}
