use winit::event::{KeyEvent, MouseButton};
use winit::keyboard::{Key, NamedKey};

use crate::annot::{
    self, AnnotKind, AnnotState, Annotation, Color, NoteSnapshot, DEFAULT_NOTE_COLOR,
    DEFAULT_NOTE_SIZE_PT, DEFAULT_TEXTBOX_FILL, DEFAULT_TEXTBOX_FONT_PT, DEFAULT_TEXTBOX_TEXT,
    MAX_NOTE_SIZE_PT, MIN_NOTE_SIZE_PT, NOTE_SIZE_PRESETS,
};
use crate::icons;
use crate::text::TextRenderer;
use crate::textarea::{self, TextArea};
use crate::textinput::TextInput;
use crate::toolbar::RectPx;
use crate::toolpanel::{self, ACCENT_COLOR};

const PANEL_BG: u32 = 0x0024_2424;
const PANEL_BORDER: u32 = 0x0048_4848;
const SURFACE_ALT: u32 = 0x002F_2F2F;
const ACTIVE_BG: u32 = 0x002B_579A;
const HOVER_BG: u32 = 0x0036_475E;
const DANGER_HOVER: u32 = 0x006B_2929;
const TEXT_MAIN: u32 = 0x00EC_ECEC;
const TEXT_MUTED: u32 = 0x0090_9090;
const TEXT_DIMMED: u32 = 0x0060_6060;
const DIM_BORDER: u32 = 0x0038_3838;
const DIM_ACTIVE_BORDER: u32 = 0x004A_5F82;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorTarget {
    NoteOrFill,
    Text,
}

/// Event returned from `NoteEditor` interactions to `ViewerApp`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum NoteEditorEvent {
    Handled,
    Redraw,
    TextChanged,
    SizeChanged(f32),
    KindChanged(AnnotKind),
    TextBoxChanged,
    Close,
    Outside,
    OpenColorPicker(RectPx),
    Delete,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HoverItem {
    SwitchNote,
    SwitchBox,
    ColorBtn,
    TextColorBtn,
    NoFillCheck,
    NoBorderCheck,
    SizeBtn(usize),
    DeleteBtn,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FocusedInput {
    Area,
    SizeBox,
    FontBox,
}

struct EditorLayout {
    panel: RectPx,
    title: RectPx,
    date: RectPx,
    switch_note: RectPx,
    switch_box: RectPx,
    area: RectPx,
    color_btn: Option<RectPx>,
    text_color_btn: Option<RectPx>,
    size_label: RectPx,
    size_btns: [RectPx; 4],
    size_input: RectPx,
    size_slider: RectPx,
    no_fill_check: RectPx,
    no_border_check: RectPx,
    font_input: RectPx,
    preview_box: RectPx,
    delete_btn: Option<RectPx>,
}

fn rects_overlap_with_gap(a: RectPx, b: RectPx, gap: u32) -> bool {
    let ax1 = a.x.saturating_add(a.w).saturating_add(gap);
    let ay1 = a.y.saturating_add(a.h).saturating_add(gap);
    let bx1 = b.x.saturating_add(b.w).saturating_add(gap);
    let by1 = b.y.saturating_add(b.h).saturating_add(gap);
    a.x < bx1 && b.x < ax1 && a.y < by1 && b.y < ay1
}

fn overlap_area(a: RectPx, b: RectPx) -> u64 {
    let ox = a.x.saturating_add(a.w).min(b.x.saturating_add(b.w)).saturating_sub(a.x.max(b.x)) as u64;
    let oy = a.y.saturating_add(a.h).min(b.y.saturating_add(b.h)).saturating_sub(a.y.max(b.y)) as u64;
    ox * oy
}

/// Place `(pw, ph)` next to `anchor` (right, left, below, above) without overlapping `anchor`.
pub fn place_panel_non_overlapping(
    anchor: RectPx,
    pw: u32,
    ph: u32,
    top_off: u32,
    win_w: u32,
    win_h: u32,
    gap: u32,
) -> (u32, u32) {
    let min_x = 8u32;
    let max_x = win_w.saturating_sub(pw + 8).max(min_x);
    let min_y = top_off + 4;
    let max_y = win_h.saturating_sub(ph + 8).max(min_y);

    let mut candidates: Vec<(u32, u32)> = Vec::with_capacity(4);
    if anchor.x + anchor.w + gap + pw + 8 <= win_w {
        candidates.push((anchor.x + anchor.w + gap, anchor.y.clamp(min_y, max_y)));
    }
    if anchor.x >= pw + gap + min_x {
        candidates.push((anchor.x - pw - gap, anchor.y.clamp(min_y, max_y)));
    }
    if anchor.y + anchor.h + gap + ph + 8 <= win_h {
        candidates.push((anchor.x.clamp(min_x, max_x), anchor.y + anchor.h + gap));
    }
    if anchor.y >= ph + gap + min_y {
        candidates.push((anchor.x.clamp(min_x, max_x), anchor.y - ph - gap));
    }
    for &(cx, cy) in &candidates {
        let r = RectPx { x: cx, y: cy, w: pw, h: ph };
        if !rects_overlap_with_gap(r, anchor, 0) {
            return (cx, cy);
        }
    }
    // Fallback: pick the clamped corner with minimum overlap against `anchor`.
    let fallbacks = [
        (max_x, min_y),
        (min_x, min_y),
        (max_x, max_y),
        (min_x, max_y),
    ];
    fallbacks
        .into_iter()
        .min_by_key(|&(fx, fy)| overlap_area(RectPx { x: fx, y: fy, w: pw, h: ph }, anchor))
        .unwrap_or((max_x, min_y))
}

/// Pure slider [0..1] <-> icon size [10..300] pt mapping.
pub fn size_from_slider_t(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    (MIN_NOTE_SIZE_PT + t * (MAX_NOTE_SIZE_PT - MIN_NOTE_SIZE_PT)).round()
}

pub fn slider_t_from_size(size_pt: f32) -> f32 {
    let s = annot::clamp_note_size_pt(size_pt);
    ((s - MIN_NOTE_SIZE_PT) / (MAX_NOTE_SIZE_PT - MIN_NOTE_SIZE_PT)).clamp(0.0, 1.0)
}

/// Parse a whole-number size in `[10, 300]` or font size in `[6, 72]`.
pub fn parse_clamped_int(raw: &str, min: f32, max: f32) -> Option<f32> {
    let v: i32 = raw.trim().parse().ok()?;
    let f = v as f32;
    if f >= min && f <= max { Some(f) } else { None }
}

/// Self-drawn floating editor popup anchored beside a sticky note icon or text box.
pub struct NoteEditor {
    pub annot_id: u64,
    pub is_new_draft: bool,
    pub old_snapshot: NoteSnapshot,
    pub kind: AnnotKind,
    pub color: Color,
    pub note_size: f32,
    pub text_color: Color,
    pub no_fill: bool,
    pub no_border: bool,
    pub font_size: f32,
    pub color_target: ColorTarget,
    pub date_label: String,
    pub area: TextArea,
    size_input: TextInput,
    font_input: TextInput,
    focused: FocusedInput,
    dragging_slider: bool,
    hover: Option<HoverItem>,
    panel_pos: Option<(u32, u32)>,
}

impl NoteEditor {
    pub fn from_annot(a: &Annotation, is_new_draft: bool, read_only: bool) -> Self {
        let mut size_input = TextInput::default();
        size_input.text = format!("{}", a.note_size.round() as i32);
        size_input.caret = size_input.text.len();
        let mut font_input = TextInput::default();
        font_input.text = format!("{}", a.font_size.round() as i32);
        font_input.caret = font_input.text.len();
        Self {
            annot_id: a.id,
            is_new_draft,
            old_snapshot: NoteSnapshot::from_annot(a),
            kind: a.kind,
            color: a.color,
            note_size: a.note_size,
            text_color: a.text_color,
            no_fill: a.no_fill,
            no_border: a.no_border,
            font_size: a.font_size,
            color_target: ColorTarget::NoteOrFill,
            date_label: format_note_date(&a.note_date),
            area: TextArea::with_text(a.note_text.clone(), read_only),
            size_input,
            font_input,
            focused: FocusedInput::Area,
            dragging_slider: false,
            hover: None,
            panel_pos: None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new(
        annot_id: u64,
        is_new_draft: bool,
        text: &str,
        color: Color,
        note_size: f32,
        state: AnnotState,
        raw_date: &str,
        read_only: bool,
    ) -> Self {
        let dummy = Annotation {
            id: annot_id,
            pdf_ref: None,
            state,
            page: 0,
            kind: AnnotKind::Note,
            quads: Vec::new(),
            strokes: Vec::new(),
            thickness: 1.0,
            color,
            is_highlighter: false,
            note_pos: (0.0, 0.0),
            note_size,
            note_text: text.to_string(),
            note_date: raw_date.to_string(),
            box_size: annot::DEFAULT_TEXTBOX_SIZE_PT,
            text_color: DEFAULT_TEXTBOX_TEXT,
            no_fill: false,
            no_border: false,
            font_size: DEFAULT_TEXTBOX_FONT_PT,
        };
        Self::from_annot(&dummy, is_new_draft, read_only)
    }

    pub fn clear_hover(&mut self) -> bool {
        self.hover.take().is_some()
    }

    pub fn set_note_size(&mut self, size_pt: f32) {
        self.note_size = annot::clamp_note_size_pt(size_pt);
        self.size_input.text = format!("{}", self.note_size.round() as i32);
        self.size_input.caret = self.size_input.text.len();
    }

    fn commit_number_inputs(&mut self) -> NoteEditorEvent {
        if self.focused == FocusedInput::SizeBox {
            if let Some(v) = parse_clamped_int(&self.size_input.text, MIN_NOTE_SIZE_PT, MAX_NOTE_SIZE_PT) {
                self.note_size = v;
                return NoteEditorEvent::SizeChanged(v);
            }
            self.size_input.text = format!("{}", self.note_size.round() as i32);
            self.size_input.caret = self.size_input.text.len();
        } else if self.focused == FocusedInput::FontBox {
            if let Some(v) = parse_clamped_int(&self.font_input.text, 6.0, 72.0) {
                self.font_size = v;
                return NoteEditorEvent::TextBoxChanged;
            }
            self.font_input.text = format!("{}", self.font_size.round() as i32);
            self.font_input.caret = self.font_input.text.len();
        }
        NoteEditorEvent::Handled
    }

    #[allow(clippy::too_many_arguments)]
    pub fn on_key(
        &mut self,
        event: &KeyEvent,
        ctrl: bool,
        shift: bool,
        alt: bool,
        anchor: RectPx,
        top_off: u32,
        win_w: u32,
        win_h: u32,
        scale: f64,
        tr: Option<&mut TextRenderer>,
    ) -> NoteEditorEvent {
        if !ctrl && !shift && !alt && matches!(event.logical_key, Key::Named(NamedKey::Escape)) {
            return NoteEditorEvent::Close;
        }
        if ctrl && !alt && matches!(event.logical_key, Key::Named(NamedKey::Enter)) {
            return NoteEditorEvent::Close;
        }
        if !self.area.read_only && self.focused != FocusedInput::Area {
            if matches!(event.logical_key, Key::Named(NamedKey::Enter)) {
                let ev = self.commit_number_inputs();
                self.focused = FocusedInput::Area;
                self.size_input.focused = false;
                self.font_input.focused = false;
                return ev;
            }
            let inp = if self.focused == FocusedInput::SizeBox {
                &mut self.size_input
            } else {
                &mut self.font_input
            };
            let res = inp.handle_key(event, ctrl);
            if res.text_changed {
                if self.focused == FocusedInput::SizeBox {
                    if let Some(v) = parse_clamped_int(&self.size_input.text, MIN_NOTE_SIZE_PT, MAX_NOTE_SIZE_PT) {
                        self.note_size = v;
                        return NoteEditorEvent::SizeChanged(v);
                    }
                } else if let Some(v) = parse_clamped_int(&self.font_input.text, 6.0, 72.0) {
                    self.font_size = v;
                    return NoteEditorEvent::TextBoxChanged;
                }
                return NoteEditorEvent::Redraw;
            }
            if res.redraw {
                return NoteEditorEvent::Redraw;
            }
            return NoteEditorEvent::Handled;
        }
        let l = self.layout_for(anchor, top_off, win_w, win_h, scale);
        let (changed, redraw) = self.area.handle_key(event, ctrl, shift, l.area, scale, tr);
        if changed {
            NoteEditorEvent::TextChanged
        } else if redraw {
            NoteEditorEvent::Redraw
        } else {
            NoteEditorEvent::Handled
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn on_mouse_down(
        &mut self,
        button: MouseButton,
        cx: f64,
        cy: f64,
        anchor: RectPx,
        top_off: u32,
        win_w: u32,
        win_h: u32,
        scale: f64,
        tr: Option<&mut TextRenderer>,
    ) -> NoteEditorEvent {
        let l = self.layout_for(anchor, top_off, win_w, win_h, scale);
        if !l.panel.contains(cx, cy) {
            let _ = self.commit_number_inputs();
            return NoteEditorEvent::Outside;
        }
        if button != MouseButton::Left {
            return NoteEditorEvent::Handled;
        }
        if self.focused != FocusedInput::Area {
            let _ = self.commit_number_inputs();
        }
        self.focused = FocusedInput::Area;
        self.size_input.focused = false;
        self.font_input.focused = false;

        if !self.area.read_only {
            if l.switch_note.contains(cx, cy) && self.kind != AnnotKind::Note {
                self.kind = AnnotKind::Note;
                self.color = DEFAULT_NOTE_COLOR;
                self.set_note_size(DEFAULT_NOTE_SIZE_PT);
                return NoteEditorEvent::KindChanged(AnnotKind::Note);
            }
            if l.switch_box.contains(cx, cy) && self.kind != AnnotKind::TextBox {
                self.kind = AnnotKind::TextBox;
                self.color = DEFAULT_TEXTBOX_FILL;
                self.text_color = DEFAULT_TEXTBOX_TEXT;
                self.no_fill = false;
                self.no_border = false;
                self.font_size = DEFAULT_TEXTBOX_FONT_PT;
                self.font_input.text = "11".to_string();
                self.font_input.caret = 2;
                return NoteEditorEvent::KindChanged(AnnotKind::TextBox);
            }
            if self.kind == AnnotKind::Note {
                for (idx, r) in l.size_btns.iter().enumerate() {
                    if r.contains(cx, cy) {
                        let next = NOTE_SIZE_PRESETS[idx];
                        self.set_note_size(next);
                        return NoteEditorEvent::SizeChanged(next);
                    }
                }
                if l.size_input.contains(cx, cy) {
                    self.focused = FocusedInput::SizeBox;
                    self.size_input.focused = true;
                    return NoteEditorEvent::Redraw;
                }
                if l.size_slider.contains(cx, cy) {
                    self.dragging_slider = true;
                    let t = ((cx - l.size_slider.x as f64) / l.size_slider.w.max(1) as f64) as f32;
                    let next = size_from_slider_t(t);
                    self.set_note_size(next);
                    return NoteEditorEvent::SizeChanged(next);
                }
            } else {
                if l.no_fill_check.contains(cx, cy) {
                    self.no_fill = !self.no_fill;
                    return NoteEditorEvent::TextBoxChanged;
                }
                if l.no_border_check.contains(cx, cy) {
                    self.no_border = !self.no_border;
                    return NoteEditorEvent::TextBoxChanged;
                }
                if l.font_input.contains(cx, cy) {
                    self.focused = FocusedInput::FontBox;
                    self.font_input.focused = true;
                    return NoteEditorEvent::Redraw;
                }
                if let Some(tb) = l.text_color_btn.filter(|r| r.contains(cx, cy)) {
                    self.color_target = ColorTarget::Text;
                    return NoteEditorEvent::OpenColorPicker(tb);
                }
            }
        }
        if let Some(cb) = l.color_btn.filter(|r| r.contains(cx, cy)) {
            self.color_target = ColorTarget::NoteOrFill;
            return NoteEditorEvent::OpenColorPicker(cb);
        }
        if l.delete_btn.is_some_and(|r| r.contains(cx, cy)) {
            return NoteEditorEvent::Delete;
        }
        if l.area.contains(cx, cy) {
            self.area.on_mouse_down(cx, cy, l.area, scale, tr);
            return NoteEditorEvent::Redraw;
        }
        NoteEditorEvent::Handled
    }

    #[allow(clippy::too_many_arguments)]
    pub fn on_mouse_move(
        &mut self,
        cx: f64,
        cy: f64,
        anchor: RectPx,
        top_off: u32,
        win_w: u32,
        win_h: u32,
        scale: f64,
        tr: Option<&mut TextRenderer>,
    ) -> (bool, Option<f32>) {
        let l = self.layout_for(anchor, top_off, win_w, win_h, scale);
        if self.dragging_slider && self.kind == AnnotKind::Note && !self.area.read_only {
            let t = ((cx - l.size_slider.x as f64) / l.size_slider.w.max(1) as f64) as f32;
            let next = size_from_slider_t(t);
            self.set_note_size(next);
            return (true, Some(next));
        }
        let drag_redraw = self.area.on_mouse_move(cx, cy, l.area, scale, tr);
        let next_hover = if !self.area.read_only && l.switch_note.contains(cx, cy) {
            Some(HoverItem::SwitchNote)
        } else if !self.area.read_only && l.switch_box.contains(cx, cy) {
            Some(HoverItem::SwitchBox)
        } else if l.color_btn.is_some_and(|r| r.contains(cx, cy)) {
            Some(HoverItem::ColorBtn)
        } else if l.text_color_btn.is_some_and(|r| r.contains(cx, cy)) {
            Some(HoverItem::TextColorBtn)
        } else if !self.area.read_only && self.kind == AnnotKind::TextBox && l.no_fill_check.contains(cx, cy) {
            Some(HoverItem::NoFillCheck)
        } else if !self.area.read_only && self.kind == AnnotKind::TextBox && l.no_border_check.contains(cx, cy) {
            Some(HoverItem::NoBorderCheck)
        } else if !self.area.read_only && self.kind == AnnotKind::Note && l.size_btns.iter().any(|r| r.contains(cx, cy)) {
            l.size_btns.iter().position(|r| r.contains(cx, cy)).map(HoverItem::SizeBtn)
        } else if l.delete_btn.is_some_and(|r| r.contains(cx, cy)) {
            Some(HoverItem::DeleteBtn)
        } else {
            None
        };
        let hov_changed = next_hover != self.hover;
        self.hover = next_hover;
        (drag_redraw || hov_changed, None)
    }

    pub fn on_mouse_up(&mut self) {
        self.dragging_slider = false;
        self.area.on_mouse_up();
    }

    #[allow(clippy::too_many_arguments)]
    pub fn on_wheel(
        &mut self,
        delta_lines: f64,
        cx: f64,
        cy: f64,
        anchor: RectPx,
        top_off: u32,
        win_w: u32,
        win_h: u32,
        scale: f64,
        tr: Option<&mut TextRenderer>,
    ) -> bool {
        let l = self.layout_for(anchor, top_off, win_w, win_h, scale);
        if !l.panel.contains(cx, cy) {
            return false;
        }
        self.area.on_wheel(delta_lines, l.area, scale, tr)
    }

    pub fn contains(&self, cx: f64, cy: f64, anchor: RectPx, top_off: u32, win_w: u32, win_h: u32, scale: f64) -> bool {
        compute_layout(self.kind, self.area.read_only, anchor, top_off, win_w, win_h, scale, self.panel_pos, self.dragging_slider)
            .panel
            .contains(cx, cy)
    }

    fn layout_for(&mut self, anchor: RectPx, top_off: u32, win_w: u32, win_h: u32, scale: f64) -> EditorLayout {
        let l = compute_layout(self.kind, self.area.read_only, anchor, top_off, win_w, win_h, scale, self.panel_pos, self.dragging_slider);
        self.panel_pos = Some((l.panel.x, l.panel.y));
        l
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        buf: &mut [u32],
        win_w: u32,
        win_h: u32,
        scale: f64,
        anchor: RectPx,
        top_off: u32,
        mut tr: Option<&mut TextRenderer>,
    ) {
        let l = self.layout_for(anchor, top_off, win_w, win_h, scale);
        toolpanel::fill_rounded_rect_border(buf, win_w, win_h, l.panel, (6.0 * scale) as f32, PANEL_BG, PANEL_BORDER);
        if let Some(r) = tr.as_deref_mut() {
            let title = if self.kind == AnnotKind::Note { "Note" } else { "Text box" };
            r.draw_bold_left_in_rect(buf, win_w, win_h, l.title.x as i32, l.title.y as i32, l.title.w, l.title.h, title, (13.5 * scale) as f32, TEXT_MAIN);
            let meta = if self.area.read_only {
                if self.date_label.is_empty() { "Read-only".to_string() } else { format!("Read-only • {}", self.date_label) }
            } else {
                self.date_label.clone()
            };
            if !meta.is_empty() {
                let (mw, _) = r.measure_text(&meta, (11.0 * scale) as f32);
                let mx = (l.date.x + l.date.w).saturating_sub(mw);
                r.draw_text_in_rect(buf, win_w, win_h, mx as i32, l.date.y as i32, mw + 2, l.date.h, &meta, (11.0 * scale) as f32, TEXT_MUTED, false, false);
            }
        }
        draw_kind_switch(buf, win_w, win_h, scale, &l, self.kind, self.area.read_only, self.hover, tr.as_deref_mut());
        self.area.draw(buf, win_w, win_h, scale, l.area, tr.as_deref_mut());
        draw_footer(self, buf, win_w, win_h, scale, &l, tr);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_kind_switch(
    buf: &mut [u32],
    win_w: u32,
    win_h: u32,
    scale: f64,
    l: &EditorLayout,
    kind: AnnotKind,
    read_only: bool,
    hover: Option<HoverItem>,
    mut tr: Option<&mut TextRenderer>,
) {
    let rad = (4.0 * scale) as f32;
    let px = (11.0 * scale) as f32;
    for (r, is_active, is_hov, label) in [
        (l.switch_note, kind == AnnotKind::Note, hover == Some(HoverItem::SwitchNote), "Icon note"),
        (l.switch_box, kind == AnnotKind::TextBox, hover == Some(HoverItem::SwitchBox), "Text box"),
    ] {
        let (bg, border, tc) = if read_only {
            (PANEL_BG, if is_active { DIM_ACTIVE_BORDER } else { DIM_BORDER }, TEXT_DIMMED)
        } else if is_active {
            (ACTIVE_BG, ACCENT_COLOR, TEXT_MAIN)
        } else if is_hov {
            (HOVER_BG, PANEL_BORDER, TEXT_MAIN)
        } else {
            (SURFACE_ALT, PANEL_BORDER, TEXT_MUTED)
        };
        toolpanel::fill_rounded_rect_border(buf, win_w, win_h, r, rad, bg, border);
        if let Some(ren) = tr.as_deref_mut() {
            ren.draw_text_in_rect(buf, win_w, win_h, r.x as i32, r.y as i32, r.w, r.h, label, px, tc, true, false);
        }
    }
}

fn draw_footer(
    ed: &NoteEditor,
    buf: &mut [u32],
    win_w: u32,
    win_h: u32,
    scale: f64,
    l: &EditorLayout,
    mut tr: Option<&mut TextRenderer>,
) {
    let rad = (4.0 * scale) as f32;
    let px = (11.5 * scale) as f32;
    let ro = ed.area.read_only;
    if let Some(cb) = l.color_btn {
        let bg = if ed.hover == Some(HoverItem::ColorBtn) { HOVER_BG } else { SURFACE_ALT };
        let lbl = if ed.kind == AnnotKind::Note { "Color" } else { "Fill" };
        draw_color_btn(buf, win_w, win_h, scale, cb, rad, bg, ed.color, lbl, px, tr.as_deref_mut());
    }
    if ed.kind == AnnotKind::Note {
        draw_size_buttons(buf, win_w, win_h, scale, l, ed.note_size, ro, ed.hover, tr.as_deref_mut());
        draw_size_slider_and_box(buf, win_w, win_h, scale, l, ed.note_size, &ed.size_input, ro, tr.as_deref_mut());
    } else {
        if let Some(tb) = l.text_color_btn {
            let bg = if ed.hover == Some(HoverItem::TextColorBtn) { HOVER_BG } else { SURFACE_ALT };
            draw_color_btn(buf, win_w, win_h, scale, tb, rad, bg, ed.text_color, "Text", px, tr.as_deref_mut());
        }
        draw_checkbox(buf, win_w, win_h, scale, l.no_fill_check, ed.no_fill, "No fill", ed.hover == Some(HoverItem::NoFillCheck), ro, tr.as_deref_mut());
        draw_checkbox(buf, win_w, win_h, scale, l.no_border_check, ed.no_border, "No border", ed.hover == Some(HoverItem::NoBorderCheck), ro, tr.as_deref_mut());
        draw_number_box(buf, win_w, win_h, scale, l.font_input, &ed.font_input, "pt", ro, tr.as_deref_mut());
        draw_textbox_preview(buf, win_w, win_h, scale, l.preview_box, ed, tr.as_deref_mut());
    }
    if let Some(db) = l.delete_btn {
        let bg = if ed.hover == Some(HoverItem::DeleteBtn) { DANGER_HOVER } else { SURFACE_ALT };
        toolpanel::fill_rounded_rect_border(buf, win_w, win_h, db, rad, bg, PANEL_BORDER);
        if let Some(r) = tr {
            r.draw_text_in_rect(buf, win_w, win_h, db.x as i32, db.y as i32, db.w, db.h, "Delete", px, TEXT_MAIN, true, false);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_color_btn(
    buf: &mut [u32], win_w: u32, win_h: u32, scale: f64, r: RectPx, rad: f32,
    bg: u32, color: Color, label: &str, px: f32, tr: Option<&mut TextRenderer>,
) {
    toolpanel::fill_rounded_rect_border(buf, win_w, win_h, r, rad, bg, PANEL_BORDER);
    let sw = (11.0 * scale).round().max(9.0) as u32;
    let sx = r.x + (6.0 * scale).round() as u32;
    let sy = r.y + r.h.saturating_sub(sw) / 2;
    toolpanel::fill_rounded_rect_border(buf, win_w, win_h, RectPx { x: sx, y: sy, w: sw, h: sw }, 2.0, color.to_rgb_u32(), PANEL_BORDER);
    if let Some(ren) = tr {
        let tx = sx + sw + (5.0 * scale).round() as u32;
        ren.draw_text_in_rect(buf, win_w, win_h, tx as i32, r.y as i32, (r.x + r.w).saturating_sub(tx + 3), r.h, label, px, TEXT_MAIN, false, false);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_size_buttons(
    buf: &mut [u32], win_w: u32, win_h: u32, scale: f64, l: &EditorLayout,
    note_size: f32, read_only: bool, hover: Option<HoverItem>, tr: Option<&mut TextRenderer>,
) {
    let rad = (4.0 * scale) as f32;
    let label_col = if read_only { TEXT_DIMMED } else { TEXT_MUTED };
    if let Some(r) = tr {
        r.draw_text_in_rect(buf, win_w, win_h, l.size_label.x as i32, l.size_label.y as i32, l.size_label.w, l.size_label.h, "Size", (11.5 * scale) as f32, label_col, false, false);
    }
    let active_idx = annot::exact_note_size_preset(note_size);
    let inner_sides = [5.0, 8.0, 11.0, 14.0];
    for (i, &sr) in l.size_btns.iter().enumerate() {
        let active = active_idx == Some(i);
        let hovered = !read_only && hover == Some(HoverItem::SizeBtn(i));
        let (bg, border, glyph) = if read_only {
            (PANEL_BG, if active { DIM_ACTIVE_BORDER } else { DIM_BORDER }, TEXT_DIMMED)
        } else if active {
            (ACTIVE_BG, ACCENT_COLOR, TEXT_MAIN)
        } else if hovered {
            (HOVER_BG, PANEL_BORDER, TEXT_MAIN)
        } else {
            (SURFACE_ALT, PANEL_BORDER, TEXT_MUTED)
        };
        toolpanel::fill_rounded_rect_border(buf, win_w, win_h, sr, rad, bg, border);
        let side = ((inner_sides[i] * scale).round() as u32).clamp(4, sr.w.saturating_sub(4));
        let gx = sr.x + sr.w.saturating_sub(side) / 2;
        let gy = sr.y + sr.h.saturating_sub(side) / 2;
        toolpanel::fill_rounded_rect(buf, win_w, win_h, RectPx { x: gx, y: gy, w: side, h: side }, 1.5, glyph);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_size_slider_and_box(
    buf: &mut [u32], win_w: u32, win_h: u32, scale: f64, l: &EditorLayout,
    note_size: f32, size_input: &TextInput, read_only: bool, mut tr: Option<&mut TextRenderer>,
) {
    let lh = (4.0 * scale).round().max(2.0) as u32;
    let ly = l.size_slider.y + l.size_slider.h.saturating_sub(lh) / 2;
    toolpanel::fill_rounded_rect(buf, win_w, win_h, RectPx { x: l.size_slider.x, y: ly, w: l.size_slider.w, h: lh }, 2.0, SURFACE_ALT);
    let t = slider_t_from_size(note_size);
    let fill_w = (l.size_slider.w as f32 * t).round() as u32;
    if fill_w > 0 {
        toolpanel::fill_rounded_rect(buf, win_w, win_h, RectPx { x: l.size_slider.x, y: ly, w: fill_w, h: lh }, 2.0, if read_only { DIM_ACTIVE_BORDER } else { ACCENT_COLOR });
    }
    let knob_r = (6.0 * scale as f32).max(4.0);
    let kx = (l.size_slider.x as f32 + fill_w as f32).clamp(
        l.size_slider.x as f32 + knob_r,
        (l.size_slider.x + l.size_slider.w) as f32 - knob_r,
    );
    let ky = l.size_slider.y as f32 + l.size_slider.h as f32 * 0.5;
    icons::draw_aa_disc(buf, win_w, win_h, kx, ky, knob_r, if read_only { TEXT_DIMMED } else { TEXT_MAIN });
    draw_number_box(buf, win_w, win_h, scale, l.size_input, size_input, "pt", read_only, tr.as_deref_mut());
}

#[allow(clippy::too_many_arguments)]
fn draw_number_box(
    buf: &mut [u32], win_w: u32, win_h: u32, scale: f64, r: RectPx,
    input: &TextInput, unit: &str, read_only: bool, tr: Option<&mut TextRenderer>,
) {
    let border = if input.focused && !read_only { ACCENT_COLOR } else { PANEL_BORDER };
    toolpanel::fill_rounded_rect_border(buf, win_w, win_h, r, (3.0 * scale) as f32, SURFACE_ALT, border);
    if let Some(ren) = tr {
        let lbl = format!("{} {}", input.text, unit);
        ren.draw_text_in_rect(buf, win_w, win_h, r.x as i32 + 4, r.y as i32, r.w.saturating_sub(8), r.h, &lbl, (11.0 * scale) as f32, if read_only { TEXT_DIMMED } else { TEXT_MAIN }, false, false);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_checkbox(
    buf: &mut [u32], win_w: u32, win_h: u32, scale: f64, r: RectPx,
    checked: bool, label: &str, hovered: bool, read_only: bool, tr: Option<&mut TextRenderer>,
) {
    let box_sz = (12.0 * scale).round().max(10.0) as u32;
    let bx = r.x;
    let by = r.y + r.h.saturating_sub(box_sz) / 2;
    let box_rect = RectPx { x: bx, y: by, w: box_sz, h: box_sz };
    let bg = if checked { ACTIVE_BG } else if hovered && !read_only { HOVER_BG } else { SURFACE_ALT };
    let border = if checked { ACCENT_COLOR } else { PANEL_BORDER };
    toolpanel::fill_rounded_rect_border(buf, win_w, win_h, box_rect, 2.0, bg, border);
    if checked {
        icons::draw_aa_checkmark(buf, win_w, win_h, box_rect, scale, if read_only { TEXT_DIMMED } else { 0x00FF_FFFF });
    }
    if let Some(ren) = tr {
        let tx = bx + box_sz + (5.0 * scale).round() as u32;
        ren.draw_text_in_rect(buf, win_w, win_h, tx as i32, r.y as i32, (r.x + r.w).saturating_sub(tx), r.h, label, (11.0 * scale) as f32, if read_only { TEXT_DIMMED } else { TEXT_MAIN }, false, false);
    }
}

fn draw_textbox_preview(
    buf: &mut [u32], win_w: u32, win_h: u32, scale: f64, r: RectPx,
    ed: &NoteEditor, tr: Option<&mut TextRenderer>,
) {
    let fill = if ed.no_fill { 0x00FF_FFFF } else { ed.color.to_rgb_u32() };
    let border = if ed.no_border {
        fill
    } else {
        Color::rgb(ed.color.r / 2, ed.color.g / 2, ed.color.b / 2).to_rgb_u32()
    };
    toolpanel::fill_rounded_rect_border(buf, win_w, win_h, r, 2.0, fill, border);
    if let Some(ren) = tr {
        ren.draw_text_in_rect(buf, win_w, win_h, r.x as i32 + 4, r.y as i32, r.w.saturating_sub(8), r.h, "Aa", (11.0 * scale) as f32, ed.text_color.to_rgb_u32(), false, false);
    }
}

fn compute_layout(
    kind: AnnotKind,
    read_only: bool,
    anchor: RectPx,
    top_off: u32,
    win_w: u32,
    win_h: u32,
    scale: f64,
    saved_pos: Option<(u32, u32)>,
    freeze_pos: bool,
) -> EditorLayout {
    let s = |v: f64| (v * scale).round() as u32;
    let pad = s(10.0);
    let hdr_h = s(22.0);
    let sw_h = s(24.0);
    let line_h = textarea::line_height_px(scale);
    let area_h = line_h * 7 + s(10.0);
    let foot_h = s(64.0);
    let pw = s(280.0).min(win_w.saturating_sub(16)).max(180);
    let ph = (pad * 2 + hdr_h + sw_h + s(12.0) + area_h + foot_h)
        .min(win_h.saturating_sub(top_off + 12).max(160));

    let gap = s(24.0);
    let min_x = 8u32;
    let max_x = win_w.saturating_sub(pw + 8).max(min_x);
    let min_y = top_off + 4;
    let max_y = win_h.saturating_sub(ph + 8).max(min_y);
    let (px, py) = if let Some((sx, sy)) = saved_pos {
        let cx = sx.clamp(min_x, max_x);
        let cy = sy.clamp(min_y, max_y);
        let r = RectPx { x: cx, y: cy, w: pw, h: ph };
        if (freeze_pos && !rects_overlap_with_gap(r, anchor, 0)) || !rects_overlap_with_gap(r, anchor, gap) {
            (cx, cy)
        } else {
            place_panel_non_overlapping(anchor, pw, ph, top_off, win_w, win_h, gap)
        }
    } else {
        place_panel_non_overlapping(anchor, pw, ph, top_off, win_w, win_h, gap)
    };

    let panel = RectPx { x: px, y: py, w: pw, h: ph };
    let title = RectPx { x: px + pad, y: py + pad, w: s(74.0), h: hdr_h };
    let date_x = title.x + title.w;
    let date = RectPx { x: date_x, y: py + pad, w: (px + pw - pad).saturating_sub(date_x), h: hdr_h };
    let sw_y = py + pad + hdr_h + s(4.0);
    let sw_w = (pw - pad * 2 - s(6.0)) / 2;
    let switch_note = RectPx { x: px + pad, y: sw_y, w: sw_w, h: sw_h };
    let switch_box = RectPx { x: px + pad + sw_w + s(6.0), y: sw_y, w: sw_w, h: sw_h };

    let area_y = sw_y + sw_h + s(6.0);
    let area_bot = (py + ph - pad - foot_h).max(area_y + 32);
    let area = RectPx { x: px + pad, y: area_y, w: pw - pad * 2, h: area_bot - area_y };

    let bh = s(24.0);
    let row1_y = py + ph - pad - bh * 2 - s(6.0);
    let row2_y = py + ph - pad - bh;
    let (color_btn, text_color_btn, delete_btn, sx_start) = if read_only {
        (None, None, None, px + pad)
    } else {
        let cw = s(58.0);
        let dw = s(52.0);
        let cb = RectPx { x: px + pad, y: row1_y, w: cw, h: bh };
        let tb = (kind == AnnotKind::TextBox).then(|| RectPx { x: cb.x + cb.w + s(6.0), y: row1_y, w: cw, h: bh });
        let db = RectPx { x: px + pw - pad - dw, y: row1_y, w: dw, h: bh };
        (Some(cb), tb, Some(db), cb.x + cb.w + s(8.0))
    };

    let lbl_w = s(24.0);
    let btn_sz = s(20.0);
    let btn_gap = s(3.0);
    let btn_y = row1_y + bh.saturating_sub(btn_sz) / 2;
    let size_label = RectPx { x: sx_start, y: row1_y, w: lbl_w, h: bh };
    let bx0 = sx_start + lbl_w + s(2.0);
    let size_btns = [0, 1, 2, 3].map(|i| RectPx {
        x: bx0 + i as u32 * (btn_sz + btn_gap),
        y: btn_y,
        w: btn_sz,
        h: btn_sz,
    });
    let box_w = s(54.0);
    let size_input = RectPx { x: px + pw - pad - box_w, y: row2_y, w: box_w, h: bh };
    let size_slider = RectPx { x: px + pad, y: row2_y, w: (pw - pad * 2).saturating_sub(box_w + s(8.0)), h: bh };
    let no_fill_check = RectPx { x: px + pad, y: row2_y, w: s(64.0), h: bh };
    let no_border_check = RectPx { x: no_fill_check.x + no_fill_check.w + s(4.0), y: row2_y, w: s(76.0), h: bh };
    let font_input = RectPx { x: no_border_check.x + no_border_check.w + s(4.0), y: row2_y, w: s(48.0), h: bh };
    let preview_box = RectPx { x: px + pw - pad - s(36.0), y: row2_y, w: s(36.0), h: bh };

    EditorLayout {
        panel, title, date, switch_note, switch_box, area,
        color_btn, text_color_btn, size_label, size_btns,
        size_input, size_slider, no_fill_check, no_border_check,
        font_input, preview_box, delete_btn,
    }
}

/// Format a PDF date `D:YYYYMMDDHHmmSSZ` into compact `YYYY-MM-DD HH:MM`.
pub fn format_note_date(raw: &str) -> String {
    let digits: String = raw.strip_prefix("D:").unwrap_or(raw).chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.len() >= 12 {
        return format!("{}-{}-{} {}:{}", &digits[0..4], &digits[4..6], &digits[6..8], &digits[8..10], &digits[10..12]);
    }
    if digits.len() >= 8 {
        return format!("{}-{}-{}", &digits[0..4], &digits[4..6], &digits[6..8]);
    }
    raw.chars().take(16).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_pdf_dates_and_clamps_editor_inside_window() {
        assert_eq!(format_note_date("D:20261206235611Z"), "2026-12-06 23:56");
        assert_eq!(format_note_date("D:20261206"), "2026-12-06");
        let l = compute_layout(AnnotKind::Note, false, RectPx { x: 1890, y: 950, w: 22, h: 22 }, 60, 1920, 1009, 1.0, None, false);
        assert!(l.panel.x + l.panel.w <= 1912);
        assert!(l.panel.y + l.panel.h <= 1001);
        assert!(l.color_btn.is_some() && l.delete_btn.is_some());

        let ro = compute_layout(AnnotKind::Note, true, RectPx { x: 100, y: 120, w: 22, h: 22 }, 60, 1920, 1009, 1.0, None, false);
        assert!(ro.color_btn.is_none() && ro.delete_btn.is_none());

        let mut ed_ro = NoteEditor::new(1, false, "Saved", Color::rgb(255, 235, 59), 28.0, AnnotState::Unchanged, "", true);
        let btn_pt = (ro.size_btns[0].x as f64 + 4.0, ro.size_btns[0].y as f64 + 4.0);
        assert_eq!(
            ed_ro.on_mouse_down(MouseButton::Left, btn_pt.0, btn_pt.1, RectPx { x: 100, y: 120, w: 22, h: 22 }, 60, 1920, 1009, 1.0, None),
            NoteEditorEvent::Handled
        );
        assert_eq!(ed_ro.note_size, 28.0);

        let mut ed = NoteEditor::new(2, false, "Edit", Color::rgb(255, 235, 59), 20.0, AnnotState::New, "", false);
        let l_ed = compute_layout(AnnotKind::Note, false, RectPx { x: 100, y: 120, w: 22, h: 22 }, 60, 1920, 1009, 1.0, None, false);
        let click_large = (l_ed.size_btns[2].x as f64 + 4.0, l_ed.size_btns[2].y as f64 + 4.0);
        assert_eq!(
            ed.on_mouse_down(MouseButton::Left, click_large.0, click_large.1, RectPx { x: 100, y: 120, w: 22, h: 22 }, 60, 1920, 1009, 1.0, None),
            NoteEditorEvent::SizeChanged(28.0)
        );
        assert_eq!(ed.note_size, 28.0);
    }

    #[test]
    fn size_slider_mapping_and_int_parsing_work() {
        assert_eq!(size_from_slider_t(0.0), 10.0);
        assert_eq!(size_from_slider_t(1.0), 300.0);
        assert_eq!(slider_t_from_size(10.0), 0.0);
        assert_eq!(slider_t_from_size(300.0), 1.0);
        assert_eq!(parse_clamped_int("150", 10.0, 300.0), Some(150.0));
        assert_eq!(parse_clamped_int("9", 10.0, 300.0), None);
        assert_eq!(parse_clamped_int("abc", 10.0, 300.0), None);
    }

    #[test]
    fn large_icon_never_overlaps_editor_and_keeps_position_stable() {
        let small = RectPx { x: 500, y: 200, w: 22, h: 22 };
        let l1 = compute_layout(AnnotKind::Note, false, small, 60, 1200, 800, 1.0, None, false);
        assert!(!rects_overlap_with_gap(l1.panel, small, 20));

        // Growing to 200px wide stays to the right without moving the panel if still clear.
        let med = RectPx { x: 200, y: 200, w: 200, h: 200 };
        let l2 = compute_layout(AnnotKind::Note, false, med, 60, 1200, 800, 1.0, Some((l1.panel.x, l1.panel.y)), false);
        assert_eq!((l2.panel.x, l2.panel.y), (l1.panel.x, l1.panel.y));

        // While dragging slider (freeze_pos=true), panel position never jumps even if anchor grows.
        let huge_overlap = RectPx { x: 400, y: 200, w: 330, h: 330 };
        let l_pushed = compute_layout(AnnotKind::Note, false, huge_overlap, 60, 1200, 800, 1.0, Some((l1.panel.x, l1.panel.y)), true);
        assert!(!rects_overlap_with_gap(l_pushed.panel, huge_overlap, 0));

        // Huge 330px icon at center-right cannot fit right, so places cleanly left/below/above with >= 24px gap.
        let huge = RectPx { x: 750, y: 200, w: 330, h: 330 };
        let l3 = compute_layout(AnnotKind::Note, false, huge, 60, 1200, 800, 1.0, None, false);
        assert!(!rects_overlap_with_gap(l3.panel, huge, 20));
    }

    #[test]
    fn checkbox_draws_checkmark_when_checked() {
        let r = RectPx { x: 10, y: 10, w: 80, h: 24 };
        let mut buf_off = vec![PANEL_BG; 120 * 50];
        let mut buf_on = vec![PANEL_BG; 120 * 50];
        draw_checkbox(&mut buf_off, 120, 50, 1.0, r, false, "No fill", false, false, None);
        draw_checkbox(&mut buf_on, 120, 50, 1.0, r, true, "No fill", false, false, None);
        assert!(!buf_off.contains(&0x00FF_FFFF));
        assert!(buf_on.contains(&0x00FF_FFFF));
    }
}
