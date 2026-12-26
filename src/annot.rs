use std::collections::{BTreeSet, VecDeque};

use crate::annot_read::LoadedAnnot;
use crate::document::{self, PageText, TextBox};
use crate::ink;
use crate::selection::{self, TextSelection};

pub const MAX_UNDO_HISTORY: usize = 100;
pub const NOTE_ICON_PX: f64 = 22.0;
pub const DEFAULT_NOTE_COLOR: Color = Color::rgb(255, 235, 59);
pub const DEFAULT_NOTE_SIZE_PT: f32 = 20.0;
pub const MIN_NOTE_SIZE_PT: f32 = 10.0;
pub const MAX_NOTE_SIZE_PT: f32 = 300.0;
pub const NOTE_SIZE_PRESETS: [f32; 4] = [14.0, 20.0, 28.0, 40.0];
pub const MIN_TEXTBOX_W_PT: f32 = 40.0;
pub const MIN_TEXTBOX_H_PT: f32 = 24.0;
pub const DEFAULT_TEXTBOX_SIZE_PT: (f32, f32) = (200.0, 60.0);
pub const DEFAULT_TEXTBOX_FONT_PT: f32 = 11.0;
pub const TEXTBOX_PADDING_PT: f32 = 4.0;
pub const DEFAULT_TEXTBOX_FILL: Color = Color::rgb(255, 249, 196);
pub const DEFAULT_TEXTBOX_TEXT: Color = Color::rgb(0, 0, 0);

/// Clamp a note side length in PDF points to `[10.0, 300.0]`.
pub fn clamp_note_size_pt(size_pt: f32) -> f32 {
    if size_pt.is_finite() {
        size_pt.clamp(MIN_NOTE_SIZE_PT, MAX_NOTE_SIZE_PT)
    } else {
        DEFAULT_NOTE_SIZE_PT
    }
}

/// Return the exact preset index (`0..4`) if `size_pt` matches a preset.
pub fn exact_note_size_preset(size_pt: f32) -> Option<usize> {
    NOTE_SIZE_PRESETS.iter().position(|&p| (p - size_pt).abs() < 0.01)
}

/// Return the nearest preset index (`0..4`) in `NOTE_SIZE_PRESETS` for UI display.
#[allow(dead_code)]
pub fn nearest_note_size_preset(size_pt: f32) -> usize {
    let mut best_i = 1usize;
    let mut best_d = f32::MAX;
    for (i, &preset) in NOTE_SIZE_PRESETS.iter().enumerate() {
        let d = (preset - size_pt).abs();
        if d < best_d {
            best_d = d;
            best_i = i;
        }
    }
    best_i
}

/// Screen pixel size for a note icon of `size_pt` at `ui_scale` (20 pt = 22 px * scale).
pub fn note_icon_px_for_size(size_pt: f32, ui_scale: f64) -> u32 {
    let s = clamp_note_size_pt(size_pt) as f64;
    let px = s * (NOTE_ICON_PX / DEFAULT_NOTE_SIZE_PT as f64) * ui_scale;
    px.round().max(8.0) as u32
}

/// Supported annotation types.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnnotKind {
    Highlight,
    Underline,
    StrikeOut,
    Squiggly,
    Ink,
    Note,
    TextBox,
}

impl AnnotKind {
    pub fn is_note_like(self) -> bool {
        matches!(self, Self::Note | Self::TextBox)
    }

    pub fn idx(self) -> usize {
        match self {
            Self::Highlight => 0,
            Self::Underline => 1,
            Self::StrikeOut => 2,
            Self::Squiggly => 3,
            Self::Ink => 4,
            Self::Note => 5,
            Self::TextBox => 6,
        }
    }
}

/// RGB annotation color stored independently of Windows COLORREF ordering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Color {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    pub fn to_rgb_u32(self) -> u32 {
        ((self.r as u32) << 16) | ((self.g as u32) << 8) | (self.b as u32)
    }

    pub fn to_pdf_rgb(self) -> (f64, f64, f64) {
        (self.r as f64 / 255.0, self.g as f64 / 255.0, self.b as f64 / 255.0)
    }

    pub fn to_colorref(self) -> u32 {
        (self.r as u32) | ((self.g as u32) << 8) | ((self.b as u32) << 16)
    }

    pub fn from_colorref(cr: u32) -> Self {
        Self {
            r: (cr & 0xFF) as u8,
            g: ((cr >> 8) & 0xFF) as u8,
            b: ((cr >> 16) & 0xFF) as u8,
        }
    }
}

/// Twelve preset swatches offered in the annotation color popup.
pub const PRESET_COLORS: [(&str, Color); 12] = [
    ("Yellow", Color::rgb(255, 235, 59)),
    ("Gold", Color::rgb(255, 193, 7)),
    ("Orange", Color::rgb(255, 152, 0)),
    ("Coral", Color::rgb(255, 112, 67)),
    ("Red", Color::rgb(239, 68, 68)),
    ("Pink", Color::rgb(236, 72, 153)),
    ("Magenta", Color::rgb(192, 38, 211)),
    ("Purple", Color::rgb(147, 51, 234)),
    ("Blue", Color::rgb(59, 130, 246)),
    ("Cyan", Color::rgb(6, 182, 212)),
    ("Teal", Color::rgb(20, 184, 166)),
    ("Green", Color::rgb(34, 197, 94)),
];

pub const MARKER_HIGHLIGHTER_WIDTH_PT: f32 = 14.0;
pub const MARKER_LINE_WIDTH_PT: f32 = 1.0;

/// Tracks per-tool remembered colors, pen thickness, shared recent colors, and mark-text mode.
#[derive(Clone, Debug)]
pub struct ToolColors {
    per_tool: [Color; 7],
    pen_thickness: f32,
    note_size: f32,
    recent_colors: Vec<Color>,
    mark_text_only: bool,
}

impl Default for ToolColors {
    fn default() -> Self {
        Self {
            per_tool: [
                Color::rgb(255, 224, 51), // Highlight: warm yellow
                Color::rgb(37, 99, 235),  // Underline: cobalt blue
                Color::rgb(230, 57, 70),  // StrikeOut: crimson red
                Color::rgb(230, 57, 70),  // Squiggly: crimson red
                ink::DEFAULT_PEN_COLOR,   // Pen: near-black
                DEFAULT_NOTE_COLOR,       // Note: sticky yellow
                DEFAULT_TEXTBOX_FILL,     // TextBox: soft yellow
            ],
            pen_thickness: ink::DEFAULT_PEN_THICKNESS,
            note_size: DEFAULT_NOTE_SIZE_PT,
            recent_colors: Vec::new(),
            mark_text_only: true,
        }
    }
}

impl ToolColors {
    pub fn color_of(&self, kind: AnnotKind) -> Color {
        self.per_tool[kind.idx()]
    }

    pub fn set_color_of(&mut self, kind: AnnotKind, color: Color) {
        self.per_tool[kind.idx()] = color;
        self.record_recent(color);
    }

    pub fn thickness_of(&self, kind: AnnotKind) -> f32 {
        match kind {
            AnnotKind::Highlight => MARKER_HIGHLIGHTER_WIDTH_PT,
            AnnotKind::Underline | AnnotKind::StrikeOut | AnnotKind::Squiggly | AnnotKind::Note | AnnotKind::TextBox => {
                MARKER_LINE_WIDTH_PT
            }
            AnnotKind::Ink => self.pen_thickness,
        }
    }

    pub fn set_thickness_of(&mut self, kind: AnnotKind, thickness: f32) {
        if kind == AnnotKind::Ink {
            self.pen_thickness = thickness.clamp(ink::MIN_PEN_THICKNESS, ink::MAX_PEN_THICKNESS);
        }
    }

    pub fn note_size(&self) -> f32 {
        self.note_size
    }

    pub fn set_note_size(&mut self, size_pt: f32) {
        self.note_size = clamp_note_size_pt(size_pt);
    }

    pub fn recent(&self) -> &[Color] {
        &self.recent_colors
    }

    pub fn record_recent(&mut self, color: Color) {
        self.recent_colors.retain(|&c| c != color);
        self.recent_colors.insert(0, color);
        self.recent_colors.truncate(6);
    }

    pub fn mark_text_only(&self) -> bool {
        self.mark_text_only
    }

    pub fn set_mark_text_only(&mut self, val: bool) {
        self.mark_text_only = val;
    }

    /// Resolve and record the color used when creating an annotation with `kind`.
    pub fn take_for_tool(&mut self, kind: AnnotKind) -> Color {
        let color = self.per_tool[kind.idx()];
        self.record_recent(color);
        color
    }
}

/// Lifecycle state of an annotation in memory relative to the PDF file on disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnnotState {
    New,
    Unchanged,
    Modified,
    Deleted,
}

/// One in-memory markup or ink annotation on a single page.
#[derive(Clone, Debug, PartialEq)]
pub struct Annotation {
    pub id: u64,
    pub pdf_ref: Option<(u32, u16)>,
    pub state: AnnotState,
    pub page: usize,
    pub kind: AnnotKind,
    pub quads: Vec<TextBox>,
    pub strokes: Vec<Vec<(f32, f32)>>,
    pub thickness: f32,
    pub color: Color,
    pub is_highlighter: bool,
    pub note_pos: (f32, f32),
    pub note_size: f32,
    pub note_text: String,
    pub note_date: String,
    pub box_size: (f32, f32),
    pub text_color: Color,
    pub no_fill: bool,
    pub no_border: bool,
    pub font_size: f32,
}

impl Annotation {
    pub fn is_saved(&self) -> bool {
        self.pdf_ref.is_some() || self.state != AnnotState::New
    }

    pub fn is_empty(&self) -> bool {
        match self.kind {
            AnnotKind::Ink => self.strokes.iter().all(|s| s.is_empty()),
            AnnotKind::Note | AnnotKind::TextBox => false,
            _ => self.quads.is_empty(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CornerHandle {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextBoxHit {
    None,
    Body,
    Corner(CornerHandle),
}

/// Hit-test a text box rectangle `(x, y, w, h)` in page points with `handle_tol` in points.
pub fn hit_test_textbox(
    pos: (f32, f32),
    box_size: (f32, f32),
    pt: (f32, f32),
    handle_tol: f32,
    allow_resize: bool,
) -> TextBoxHit {
    let (x0, y0) = pos;
    let (x1, y1) = (x0 + box_size.0, y0 + box_size.1);
    if allow_resize {
        let corners = [
            (CornerHandle::TopLeft, x0, y0),
            (CornerHandle::TopRight, x1, y0),
            (CornerHandle::BottomLeft, x0, y1),
            (CornerHandle::BottomRight, x1, y1),
        ];
        for (h, cx, cy) in corners {
            if (pt.0 - cx).abs() <= handle_tol && (pt.1 - cy).abs() <= handle_tol {
                return TextBoxHit::Corner(h);
            }
        }
    }
    if pt.0 >= x0 && pt.0 <= x1 && pt.1 >= y0 && pt.1 <= y1 {
        TextBoxHit::Body
    } else {
        TextBoxHit::None
    }
}

/// Resize a text box by dragging `corner` to `pt`, enforcing minimum 40 x 24 pt.
pub fn resize_textbox(
    pos: (f32, f32),
    box_size: (f32, f32),
    corner: CornerHandle,
    pt: (f32, f32),
) -> ((f32, f32), (f32, f32)) {
    let (x0, y0) = pos;
    let (x1, y1) = (x0 + box_size.0, y0 + box_size.1);
    let (nx0, ny0, nx1, ny1) = match corner {
        CornerHandle::TopLeft => (pt.0.min(x1 - MIN_TEXTBOX_W_PT), pt.1.min(y1 - MIN_TEXTBOX_H_PT), x1, y1),
        CornerHandle::TopRight => (x0, pt.1.min(y1 - MIN_TEXTBOX_H_PT), pt.0.max(x0 + MIN_TEXTBOX_W_PT), y1),
        CornerHandle::BottomLeft => (pt.0.min(x1 - MIN_TEXTBOX_W_PT), y0, x1, pt.1.max(y0 + MIN_TEXTBOX_H_PT)),
        CornerHandle::BottomRight => (x0, y0, pt.0.max(x0 + MIN_TEXTBOX_W_PT), pt.1.max(y0 + MIN_TEXTBOX_H_PT)),
    };
    ((nx0, ny0), ((nx1 - nx0).max(MIN_TEXTBOX_W_PT), (ny1 - ny0).max(MIN_TEXTBOX_H_PT)))
}

/// Convert an annotation between `Note` and `TextBox`, keeping text and position and resetting colors/size to the new kind's defaults.
#[allow(dead_code)]
pub fn convert_note_kind(a: &mut Annotation, to: AnnotKind) {
    if a.kind == to || !to.is_note_like() {
        return;
    }
    a.kind = to;
    if to == AnnotKind::Note {
        a.color = DEFAULT_NOTE_COLOR;
        a.note_size = DEFAULT_NOTE_SIZE_PT;
    } else {
        a.color = DEFAULT_TEXTBOX_FILL;
        a.text_color = DEFAULT_TEXTBOX_TEXT;
        a.no_fill = false;
        a.no_border = false;
        a.font_size = DEFAULT_TEXTBOX_FONT_PT;
        a.box_size = DEFAULT_TEXTBOX_SIZE_PT;
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct NoteSnapshot {
    pub kind: AnnotKind,
    pub note_text: String,
    pub color: Color,
    pub note_size: f32,
    pub box_size: (f32, f32),
    pub text_color: Color,
    pub no_fill: bool,
    pub no_border: bool,
    pub font_size: f32,
    pub state: AnnotState,
}

impl NoteSnapshot {
    pub fn from_annot(a: &Annotation) -> Self {
        Self {
            kind: a.kind,
            note_text: a.note_text.clone(),
            color: a.color,
            note_size: a.note_size,
            box_size: a.box_size,
            text_color: a.text_color,
            no_fill: a.no_fill,
            no_border: a.no_border,
            font_size: a.font_size,
            state: a.state,
        }
    }

    pub fn apply_to(&self, a: &mut Annotation) {
        a.kind = self.kind;
        a.note_text = self.note_text.clone();
        a.color = self.color;
        a.note_size = self.note_size;
        a.box_size = self.box_size;
        a.text_color = self.text_color;
        a.no_fill = self.no_fill;
        a.no_border = self.no_border;
        a.font_size = self.font_size;
        a.state = self.state;
    }
}

#[derive(Clone, Debug)]
enum UndoEntry {
    Create(Annotation),
    CreateBatch(Vec<Annotation>),
    DeleteNew { index: usize, annot: Annotation },
    SetState { id: u64, old: AnnotState, new: AnnotState },
    Recolor { id: u64, old: Color, new: Color, old_state: AnnotState, new_state: AnnotState },
    #[allow(dead_code)]
    EditNote {
        id: u64,
        old_text: String,
        new_text: String,
        old_color: Color,
        new_color: Color,
        old_size: f32,
        new_size: f32,
        old_state: AnnotState,
        new_state: AnnotState,
    },
    MoveNote {
        id: u64,
        old_pos: (f32, f32),
        new_pos: (f32, f32),
        old_state: AnnotState,
        new_state: AnnotState,
    },
    EditNoteSnapshot {
        id: u64,
        old: NoteSnapshot,
        new: NoteSnapshot,
    },
    ResizeBox {
        id: u64,
        old_pos: (f32, f32),
        old_box: (f32, f32),
        new_pos: (f32, f32),
        new_box: (f32, f32),
        old_state: AnnotState,
        new_state: AnnotState,
    },
}

/// Per-tab annotation list plus bounded undo/redo history and dirty tracking.
#[derive(Clone, Debug)]
pub struct TabAnnotations {
    items: Vec<Annotation>,
    loaded_pages: BTreeSet<usize>,
    undo_stack: VecDeque<UndoEntry>,
    redo_stack: VecDeque<UndoEntry>,
    clean_offset: Option<i32>,
    next_id: u64,
    revision: u64,
}

impl Default for TabAnnotations {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            loaded_pages: BTreeSet::new(),
            undo_stack: VecDeque::new(),
            redo_stack: VecDeque::new(),
            clean_offset: Some(0),
            next_id: 1,
            revision: 0,
        }
    }
}

impl TabAnnotations {
    pub fn items(&self) -> &[Annotation] {
        &self.items
    }

    pub fn items_mut(&mut self) -> &mut [Annotation] {
        &mut self.items
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn is_dirty(&self) -> bool {
        self.clean_offset != Some(0)
    }

    pub fn needs_page_load(&self, page: usize) -> bool {
        !self.loaded_pages.contains(&page)
    }

    /// Record PDF-loaded annotations for `page` without marking the tab dirty.
    pub fn insert_loaded_for_page<I>(&mut self, page: usize, loaded: I)
    where
        I: IntoIterator<Item = LoadedAnnot>,
    {
        if !self.loaded_pages.insert(page) {
            return;
        }
        for item in loaded {
            let empty = match item.kind {
                AnnotKind::Ink => item.strokes.iter().all(|s| s.is_empty()),
                AnnotKind::Note => false,
                _ => item.quads.is_empty(),
            };
            if empty {
                continue;
            }
            let id = self.next_id;
            self.next_id += 1;
            self.items.push(Annotation {
                id,
                pdf_ref: item.pdf_ref,
                state: AnnotState::Unchanged,
                page,
                kind: item.kind,
                quads: item.quads,
                strokes: item.strokes,
                thickness: item.thickness,
                color: item.color,
                is_highlighter: item.is_highlighter,
                note_pos: item.note_pos,
                note_size: item.note_size,
                note_text: item.note_text,
                note_date: item.note_date,
                box_size: item.box_size,
                text_color: item.text_color,
                no_fill: item.no_fill,
                no_border: item.no_border,
                font_size: item.font_size,
            });
        }
    }

    /// Object references `(obj_num, gen_num)` of all loaded markups on `page` for hayro to skip.
    pub fn skip_refs_for_page(&self, page: usize) -> Vec<(u32, i32)> {
        self.items
            .iter()
            .filter(|a| a.page == page && a.state != AnnotState::New)
            .filter_map(|a| a.pdf_ref.map(|(num, g)| (num, g as i32)))
            .collect()
    }

    /// Clear annotations, loaded page cache, and undo/redo history after saving.
    pub fn clear_all(&mut self) {
        self.items.clear();
        self.loaded_pages.clear();
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.clean_offset = Some(0);
        self.revision = self.revision.wrapping_add(1);
    }

    /// Merge crash-recovered annotations into memory and mark the tab dirty.
    pub fn apply_recovered_items(&mut self, recovered: Vec<Annotation>) {
        if recovered.is_empty() {
            return;
        }
        for mut rec in recovered {
            if let Some(pref) = rec.pdf_ref {
                if let Some(existing) = self.items.iter_mut().find(|a| a.pdf_ref == Some(pref)) {
                    existing.state = rec.state;
                    existing.color = rec.color;
                    existing.note_pos = rec.note_pos;
                    existing.note_size = rec.note_size;
                    existing.note_text = rec.note_text;
                    existing.note_date = rec.note_date;
                    continue;
                }
            }
            rec.id = self.next_id;
            self.next_id += 1;
            rec.state = AnnotState::New;
            rec.pdf_ref = None;
            self.items.push(rec);
        }
        self.clean_offset = None;
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn get(&self, id: u64) -> Option<&Annotation> {
        self.items.iter().find(|a| a.id == id && a.state != AnnotState::Deleted)
    }

    /// Add one annotation per page covered by `page_quads` with thickness `1.0`.
    #[cfg(test)]
    pub fn create_from_pages(
        &mut self,
        kind: AnnotKind,
        color: Color,
        page_quads: Vec<(usize, Vec<TextBox>)>,
    ) -> Vec<u64> {
        self.create_from_pages_with_thickness(kind, color, 1.0, page_quads)
    }

    /// Add one annotation per page covered by `page_quads` as one undo step when creating from selection.
    pub fn create_from_pages_with_thickness(
        &mut self,
        kind: AnnotKind,
        color: Color,
        thickness: f32,
        page_quads: Vec<(usize, Vec<TextBox>)>,
    ) -> Vec<u64> {
        let mut created = Vec::with_capacity(page_quads.len());
        let mut created_ids = Vec::with_capacity(page_quads.len());
        for (page, quads) in page_quads {
            if quads.is_empty() {
                continue;
            }
            // Replace color in place if an annotation of the same kind already overlaps this text.
            if let Some(existing) = self.items.iter_mut().find(|a| {
                a.state != AnnotState::Deleted
                    && a.page == page
                    && a.kind == kind
                    && quads_overlap(&a.quads, &quads)
            }) {
                existing.color = color;
                existing.thickness = thickness;
                if existing.state != AnnotState::New {
                    existing.state = AnnotState::Modified;
                }
                created_ids.push(existing.id);
                continue;
            }
            let id = self.next_id;
            self.next_id += 1;
            let annot = Annotation {
                id,
                pdf_ref: None,
                state: AnnotState::New,
                page,
                kind,
                quads,
                strokes: Vec::new(),
                thickness,
                color,
                is_highlighter: false,
                note_pos: (0.0, 0.0),
                note_size: DEFAULT_NOTE_SIZE_PT,
                note_text: String::new(),
                note_date: String::new(),
                box_size: DEFAULT_TEXTBOX_SIZE_PT,
                text_color: DEFAULT_TEXTBOX_TEXT,
                no_fill: false,
                no_border: false,
                font_size: DEFAULT_TEXTBOX_FONT_PT,
            };
            self.items.push(annot.clone());
            created.push(annot);
            created_ids.push(id);
        }
        if created.len() == 1 {
            if let Some(one) = created.into_iter().next() {
                self.push_undo(UndoEntry::Create(one));
            }
        } else if !created.is_empty() {
            self.push_undo(UndoEntry::CreateBatch(created));
        }
        created_ids
    }

    /// Add one pen Ink annotation per page touched during a single drag.
    #[cfg(test)]
    pub fn create_ink_from_pages(
        &mut self,
        color: Color,
        thickness: f32,
        page_strokes: Vec<(usize, Vec<Vec<(f32, f32)>>)>,
    ) -> Vec<u64> {
        self.create_ink_from_pages_ext(color, thickness, false, page_strokes)
    }

    /// Add one Ink (pen or freehand highlighter) annotation per page touched as a single undo step.
    pub fn create_ink_from_pages_ext(
        &mut self,
        color: Color,
        thickness: f32,
        is_highlighter: bool,
        page_strokes: Vec<(usize, Vec<Vec<(f32, f32)>>)>,
    ) -> Vec<u64> {
        let mut created = Vec::with_capacity(page_strokes.len());
        let mut ids = Vec::with_capacity(page_strokes.len());
        for (page, strokes) in page_strokes {
            let non_empty: Vec<Vec<(f32, f32)>> =
                strokes.into_iter().filter(|s| !s.is_empty()).collect();
            if non_empty.is_empty() {
                continue;
            }
            let id = self.next_id;
            self.next_id += 1;
            let annot = Annotation {
                id,
                pdf_ref: None,
                state: AnnotState::New,
                page,
                kind: AnnotKind::Ink,
                quads: Vec::new(),
                strokes: non_empty,
                thickness,
                color,
                is_highlighter,
                note_pos: (0.0, 0.0),
                note_size: DEFAULT_NOTE_SIZE_PT,
                note_text: String::new(),
                note_date: String::new(),
                box_size: DEFAULT_TEXTBOX_SIZE_PT,
                text_color: DEFAULT_TEXTBOX_TEXT,
                no_fill: false,
                no_border: false,
                font_size: DEFAULT_TEXTBOX_FONT_PT,
            };
            self.items.push(annot.clone());
            created.push(annot);
            ids.push(id);
        }
        if created.len() == 1 {
            if let Some(one) = created.into_iter().next() {
                self.push_undo(UndoEntry::Create(one));
            }
        } else if !created.is_empty() {
            self.push_undo(UndoEntry::CreateBatch(created));
        }
        ids
    }

    /// Insert a new draft sticky note without recording undo until its editor closes.
    pub fn begin_new_note(
        &mut self,
        page: usize,
        note_pos: (f32, f32),
        note_size: f32,
        color: Color,
        note_date: String,
    ) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.items.push(Annotation {
            id,
            pdf_ref: None,
            state: AnnotState::New,
            page,
            kind: AnnotKind::Note,
            quads: Vec::new(),
            strokes: Vec::new(),
            thickness: 1.0,
            color,
            is_highlighter: false,
            note_pos,
            note_size: clamp_note_size_pt(note_size),
            note_text: String::new(),
            note_date,
            box_size: DEFAULT_TEXTBOX_SIZE_PT,
            text_color: DEFAULT_TEXTBOX_TEXT,
            no_fill: false,
            no_border: false,
            font_size: DEFAULT_TEXTBOX_FONT_PT,
        });
        id
    }

    /// Insert a new draft text box without recording undo until its editor closes.
    pub fn begin_new_textbox(
        &mut self,
        page: usize,
        note_pos: (f32, f32),
        fill_color: Color,
        text_color: Color,
        font_size: f32,
        note_date: String,
    ) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.items.push(Annotation {
            id,
            pdf_ref: None,
            state: AnnotState::New,
            page,
            kind: AnnotKind::TextBox,
            quads: Vec::new(),
            strokes: Vec::new(),
            thickness: 1.0,
            color: fill_color,
            is_highlighter: false,
            note_pos,
            note_size: DEFAULT_NOTE_SIZE_PT,
            note_text: String::new(),
            note_date,
            box_size: DEFAULT_TEXTBOX_SIZE_PT,
            text_color,
            no_fill: false,
            no_border: false,
            font_size: font_size.clamp(6.0, 72.0),
        });
        id
    }

    /// Remove an uncommitted draft note cleanly with no undo entry.
    pub fn discard_new_draft(&mut self, id: u64) -> bool {
        if let Some(pos) = self.items.iter().position(|a| a.id == id && a.state == AnnotState::New) {
            self.items.remove(pos);
            return true;
        }
        false
    }

    /// Update a note's text, color, and size live while its editor is open.
    pub fn set_note_fields_live(&mut self, id: u64, text: &str, color: Color, size_pt: f32) -> bool {
        let Some(a) = self.items.iter_mut().find(|a| a.id == id && a.state != AnnotState::Deleted) else {
            return false;
        };
        let clamped = clamp_note_size_pt(size_pt);
        if a.note_text == text && a.color == color && (a.note_size - clamped).abs() < 0.01 {
            return false;
        }
        a.note_text.clear();
        a.note_text.push_str(text);
        a.color = color;
        a.note_size = clamped;
        self.revision = self.revision.wrapping_add(1);
        true
    }

    /// Finalize one note editing session as a single undo step (or discard empty new draft).
    #[allow(dead_code)]
    pub fn finish_note_edit(
        &mut self,
        id: u64,
        is_new_draft: bool,
        old_text: String,
        old_color: Color,
        old_size: f32,
        old_state: AnnotState,
    ) {
        let Some(pos) = self.items.iter().position(|a| a.id == id && a.state != AnnotState::Deleted) else {
            return;
        };
        if is_new_draft {
            if self.items[pos].note_text.trim().is_empty() {
                self.items.remove(pos);
            } else {
                let final_annot = self.items[pos].clone();
                self.push_undo(UndoEntry::Create(final_annot));
            }
            return;
        }
        let changed = self.items[pos].note_text != old_text
            || self.items[pos].color != old_color
            || (self.items[pos].note_size - old_size).abs() > 0.01;
        if !changed {
            self.items[pos].state = old_state;
            return;
        }
        let new_state = if old_state == AnnotState::Unchanged { AnnotState::Modified } else { old_state };
        self.items[pos].state = new_state;
        let new_text = self.items[pos].note_text.clone();
        let new_color = self.items[pos].color;
        let new_size = self.items[pos].note_size;
        self.push_undo(UndoEntry::EditNote {
            id,
            old_text,
            new_text,
            old_color,
            new_color,
            old_size,
            new_size,
            old_state,
            new_state,
        });
    }

    /// Move an editable note live during drag without recording undo until drag ends.
    pub fn move_note_live(&mut self, id: u64, pos: (f32, f32)) -> bool {
        let Some(a) = self.items.iter_mut().find(|a| a.id == id && a.state != AnnotState::Deleted) else {
            return false;
        };
        if (a.note_pos.0 - pos.0).abs() < 0.01 && (a.note_pos.1 - pos.1).abs() < 0.01 {
            return false;
        }
        a.note_pos = pos;
        self.revision = self.revision.wrapping_add(1);
        true
    }

    /// Commit a completed note drag as one undo step.
    pub fn commit_note_move(&mut self, id: u64, old_pos: (f32, f32), allow_saved: bool) -> bool {
        let Some(a) = self.items.iter_mut().find(|a| {
            a.id == id && a.state != AnnotState::Deleted && (allow_saved || !a.is_saved())
        }) else {
            return false;
        };
        if (a.note_pos.0 - old_pos.0).abs() < 0.01 && (a.note_pos.1 - old_pos.1).abs() < 0.01 {
            return false;
        }
        let old_state = a.state;
        let new_state = if old_state == AnnotState::Unchanged { AnnotState::Modified } else { old_state };
        let new_pos = a.note_pos;
        a.state = new_state;
        self.push_undo(UndoEntry::MoveNote { id, old_pos, new_pos, old_state, new_state });
        true
    }

    /// Finalize one note or text box editing session as a single undo step (or discard empty new draft).
    pub fn finish_note_snapshot_edit(&mut self, id: u64, is_new_draft: bool, old: NoteSnapshot) {
        let Some(pos) = self.items.iter().position(|a| a.id == id && a.state != AnnotState::Deleted) else {
            return;
        };
        if is_new_draft {
            if self.items[pos].note_text.trim().is_empty() {
                self.items.remove(pos);
            } else {
                let final_annot = self.items[pos].clone();
                self.push_undo(UndoEntry::Create(final_annot));
            }
            return;
        }
        let mut cur = NoteSnapshot::from_annot(&self.items[pos]);
        if cur == old {
            self.items[pos].state = old.state;
            return;
        }
        let new_state = if old.state == AnnotState::Unchanged { AnnotState::Modified } else { old.state };
        self.items[pos].state = new_state;
        cur.state = new_state;
        self.push_undo(UndoEntry::EditNoteSnapshot { id, old, new: cur });
    }

    /// Resize a text box live during drag without recording undo until drag ends.
    pub fn resize_textbox_live(&mut self, id: u64, pos: (f32, f32), box_size: (f32, f32)) -> bool {
        let Some(a) = self.items.iter_mut().find(|a| a.id == id && a.state != AnnotState::Deleted) else {
            return false;
        };
        let clamped = (box_size.0.max(MIN_TEXTBOX_W_PT), box_size.1.max(MIN_TEXTBOX_H_PT));
        if (a.note_pos.0 - pos.0).abs() < 0.01
            && (a.note_pos.1 - pos.1).abs() < 0.01
            && (a.box_size.0 - clamped.0).abs() < 0.01
            && (a.box_size.1 - clamped.1).abs() < 0.01
        {
            return false;
        }
        a.note_pos = pos;
        a.box_size = clamped;
        self.revision = self.revision.wrapping_add(1);
        true
    }

    /// Commit a completed text box resize as one undo step.
    pub fn commit_textbox_resize(
        &mut self,
        id: u64,
        old_pos: (f32, f32),
        old_box: (f32, f32),
        allow_saved: bool,
    ) -> bool {
        let Some(a) = self.items.iter_mut().find(|a| {
            a.id == id && a.state != AnnotState::Deleted && (allow_saved || !a.is_saved())
        }) else {
            return false;
        };
        if (a.note_pos.0 - old_pos.0).abs() < 0.01
            && (a.note_pos.1 - old_pos.1).abs() < 0.01
            && (a.box_size.0 - old_box.0).abs() < 0.01
            && (a.box_size.1 - old_box.1).abs() < 0.01
        {
            return false;
        }
        let old_state = a.state;
        let new_state = if old_state == AnnotState::Unchanged { AnnotState::Modified } else { old_state };
        let new_pos = a.note_pos;
        let new_box = a.box_size;
        a.state = new_state;
        self.push_undo(UndoEntry::ResizeBox {
            id,
            old_pos,
            old_box,
            new_pos,
            new_box,
            old_state,
            new_state,
        });
        true
    }

    /// Delete annotation `id` (removes New items, marks PDF-loaded items Deleted).
    #[cfg(test)]
    pub fn delete(&mut self, id: u64) -> bool {
        self.delete_editable(id, true)
    }

    /// Delete annotation `id` if editable under `allow_saved`.
    pub fn delete_editable(&mut self, id: u64, allow_saved: bool) -> bool {
        let Some(pos) = self.items.iter().position(|a| {
            a.id == id && a.state != AnnotState::Deleted && (allow_saved || !a.is_saved())
        }) else {
            return false;
        };
        if self.items[pos].state == AnnotState::New {
            let annot = self.items.remove(pos);
            self.push_undo(UndoEntry::DeleteNew { index: pos, annot });
        } else {
            let old = self.items[pos].state;
            self.items[pos].state = AnnotState::Deleted;
            self.push_undo(UndoEntry::SetState { id, old, new: AnnotState::Deleted });
        }
        true
    }

    /// Change color of annotation `id`. Returns true if changed.
    #[cfg(test)]
    pub fn recolor(&mut self, id: u64, new_color: Color) -> bool {
        self.recolor_editable(id, new_color, true)
    }

    /// Change color of annotation `id` if editable under `allow_saved`.
    pub fn recolor_editable(&mut self, id: u64, new_color: Color, allow_saved: bool) -> bool {
        let Some(annot) = self.items.iter_mut().find(|a| {
            a.id == id && a.state != AnnotState::Deleted && (allow_saved || !a.is_saved())
        }) else {
            return false;
        };
        if annot.color == new_color {
            return false;
        }
        let old = annot.color;
        let old_state = annot.state;
        let new_state = if old_state == AnnotState::Unchanged { AnnotState::Modified } else { old_state };
        annot.color = new_color;
        annot.state = new_state;
        self.push_undo(UndoEntry::Recolor { id, old, new: new_color, old_state, new_state });
        true
    }

    /// Undo the latest annotation change. Returns affected annotation id if any.
    #[cfg(test)]
    pub fn undo(&mut self) -> Option<u64> {
        self.undo_editable(true)
    }

    /// Undo the latest annotation change permitted under `allow_saved`.
    pub fn undo_editable(&mut self, allow_saved: bool) -> Option<u64> {
        let idx = if allow_saved {
            self.undo_stack.len().checked_sub(1)?
        } else {
            self.undo_stack
                .iter()
                .rposition(|e| !entry_touches_saved(&self.items, e))?
        };
        let entry = self.undo_stack.remove(idx)?;
        let affected = self.apply_inverse(&entry);
        push_capped(&mut self.redo_stack, entry);
        self.clean_offset = self.clean_offset.map(|d| d - 1);
        self.revision = self.revision.wrapping_add(1);
        Some(affected)
    }

    /// Redo the last undone annotation change. Returns affected annotation id if any.
    #[cfg(test)]
    pub fn redo(&mut self) -> Option<u64> {
        self.redo_editable(true)
    }

    /// Redo the last undone annotation change permitted under `allow_saved`.
    pub fn redo_editable(&mut self, allow_saved: bool) -> Option<u64> {
        let idx = if allow_saved {
            self.redo_stack.len().checked_sub(1)?
        } else {
            self.redo_stack
                .iter()
                .rposition(|e| !entry_touches_saved(&self.items, e))?
        };
        let entry = self.redo_stack.remove(idx)?;
        let affected = self.apply_forward(&entry);
        push_capped(&mut self.undo_stack, entry);
        self.clean_offset = self.clean_offset.map(|d| d + 1);
        self.revision = self.revision.wrapping_add(1);
        Some(affected)
    }

    fn push_undo(&mut self, entry: UndoEntry) {
        self.redo_stack.clear();
        if self.clean_offset.is_some_and(|d| d < 0) {
            self.clean_offset = None;
        } else {
            self.clean_offset = self.clean_offset.map(|d| d + 1);
        }
        push_capped(&mut self.undo_stack, entry);
        if self.clean_offset.is_some_and(|d| d > MAX_UNDO_HISTORY as i32) {
            self.clean_offset = None;
        }
        self.revision = self.revision.wrapping_add(1);
    }

    fn apply_inverse(&mut self, entry: &UndoEntry) -> u64 {
        match entry {
            UndoEntry::Create(a) => {
                if let Some(pos) = self.items.iter().position(|x| x.id == a.id) {
                    self.items.remove(pos);
                }
                a.id
            }
            UndoEntry::CreateBatch(list) => {
                for a in list {
                    if let Some(pos) = self.items.iter().position(|x| x.id == a.id) {
                        self.items.remove(pos);
                    }
                }
                list.last().map_or(0, |a| a.id)
            }
            UndoEntry::DeleteNew { index, annot } => {
                let idx = (*index).min(self.items.len());
                self.items.insert(idx, annot.clone());
                annot.id
            }
            UndoEntry::SetState { id, old, .. } => {
                if let Some(a) = self.items.iter_mut().find(|x| x.id == *id) {
                    a.state = *old;
                }
                *id
            }
            UndoEntry::Recolor { id, old, old_state, .. } => {
                if let Some(a) = self.items.iter_mut().find(|x| x.id == *id) {
                    a.color = *old;
                    a.state = *old_state;
                }
                *id
            }
            UndoEntry::EditNote { id, old_text, old_color, old_size, old_state, .. } => {
                if let Some(a) = self.items.iter_mut().find(|x| x.id == *id) {
                    a.note_text = old_text.clone();
                    a.color = *old_color;
                    a.note_size = *old_size;
                    a.state = *old_state;
                }
                *id
            }
            UndoEntry::MoveNote { id, old_pos, old_state, .. } => {
                if let Some(a) = self.items.iter_mut().find(|x| x.id == *id) {
                    a.note_pos = *old_pos;
                    a.state = *old_state;
                }
                *id
            }
            UndoEntry::EditNoteSnapshot { id, old, .. } => {
                if let Some(a) = self.items.iter_mut().find(|x| x.id == *id) {
                    old.apply_to(a);
                }
                *id
            }
            UndoEntry::ResizeBox { id, old_pos, old_box, old_state, .. } => {
                if let Some(a) = self.items.iter_mut().find(|x| x.id == *id) {
                    a.note_pos = *old_pos;
                    a.box_size = *old_box;
                    a.state = *old_state;
                }
                *id
            }
        }
    }

    fn apply_forward(&mut self, entry: &UndoEntry) -> u64 {
        match entry {
            UndoEntry::Create(a) => {
                self.items.push(a.clone());
                a.id
            }
            UndoEntry::CreateBatch(list) => {
                for a in list {
                    self.items.push(a.clone());
                }
                list.last().map_or(0, |a| a.id)
            }
            UndoEntry::DeleteNew { annot, .. } => {
                if let Some(pos) = self.items.iter().position(|x| x.id == annot.id) {
                    self.items.remove(pos);
                }
                annot.id
            }
            UndoEntry::SetState { id, new, .. } => {
                if let Some(a) = self.items.iter_mut().find(|x| x.id == *id) {
                    a.state = *new;
                }
                *id
            }
            UndoEntry::Recolor { id, new, new_state, .. } => {
                if let Some(a) = self.items.iter_mut().find(|x| x.id == *id) {
                    a.color = *new;
                    a.state = *new_state;
                }
                *id
            }
            UndoEntry::EditNote { id, new_text, new_color, new_size, new_state, .. } => {
                if let Some(a) = self.items.iter_mut().find(|x| x.id == *id) {
                    a.note_text = new_text.clone();
                    a.color = *new_color;
                    a.note_size = *new_size;
                    a.state = *new_state;
                }
                *id
            }
            UndoEntry::MoveNote { id, new_pos, new_state, .. } => {
                if let Some(a) = self.items.iter_mut().find(|x| x.id == *id) {
                    a.note_pos = *new_pos;
                    a.state = *new_state;
                }
                *id
            }
            UndoEntry::EditNoteSnapshot { id, new, .. } => {
                if let Some(a) = self.items.iter_mut().find(|x| x.id == *id) {
                    new.apply_to(a);
                }
                *id
            }
            UndoEntry::ResizeBox { id, new_pos, new_box, new_state, .. } => {
                if let Some(a) = self.items.iter_mut().find(|x| x.id == *id) {
                    a.note_pos = *new_pos;
                    a.box_size = *new_box;
                    a.state = *new_state;
                }
                *id
            }
        }
    }
}

fn entry_touches_saved(items: &[Annotation], entry: &UndoEntry) -> bool {
    match entry {
        UndoEntry::Create(_) | UndoEntry::CreateBatch(_) | UndoEntry::DeleteNew { .. } => false,
        UndoEntry::SetState { id, .. }
        | UndoEntry::Recolor { id, .. }
        | UndoEntry::EditNote { id, .. }
        | UndoEntry::MoveNote { id, .. }
        | UndoEntry::EditNoteSnapshot { id, .. }
        | UndoEntry::ResizeBox { id, .. } => {
            items.iter().find(|a| a.id == *id).is_some_and(Annotation::is_saved)
        }
    }
}

fn push_capped(deque: &mut VecDeque<UndoEntry>, entry: UndoEntry) {
    if deque.len() >= MAX_UNDO_HISTORY {
        deque.pop_front();
    }
    deque.push_back(entry);
}

/// Convert `sel` over `page_texts` into `(page, quads)` pairs using selection boxes.
pub fn quads_from_selection<'a, F>(mut page_text: F, sel: TextSelection) -> Vec<(usize, Vec<TextBox>)>
where
    F: FnMut(usize) -> Option<&'a PageText>,
{
    let (start, end) = sel.ordered();
    let mut out = Vec::with_capacity(end.page.saturating_sub(start.page) + 1);
    for page in start.page..=end.page {
        let Some(pt) = page_text(page) else { continue };
        let quads = selection::selection_boxes(pt, page, sel);
        if !quads.is_empty() {
            out.push((page, quads));
        }
    }
    out
}

/// Hit-test annotations on `page` at unrotated page point `(px, py)` at scale 1.0.
#[cfg(test)]
pub fn hit_test(annots: &[Annotation], page: usize, px: f32, py: f32) -> Option<u64> {
    hit_test_editable(annots, page, px, py, 1.0, true)
}

/// Hit-test annotations on `page`, skipping saved marks unless `allow_saved` is true.
pub fn hit_test_editable(
    annots: &[Annotation],
    page: usize,
    px: f32,
    py: f32,
    scale: f32,
    allow_saved: bool,
) -> Option<u64> {
    const PAD: f32 = 1.5;
    annots.iter().rev().find_map(|a| {
        if a.page != page || a.state == AnnotState::Deleted || (!allow_saved && a.is_saved()) {
            return None;
        }
        let hit = match a.kind {
            AnnotKind::Ink => ink::hit_test_ink(&a.strokes, a.thickness, px, py, scale),
            AnnotKind::Note => {
                let sz = (note_icon_px_for_size(a.note_size, 1.0) as f32 / scale.max(0.1)).max(4.0);
                px >= a.note_pos.0 - PAD
                    && px <= a.note_pos.0 + sz + PAD
                    && py >= a.note_pos.1 - PAD
                    && py <= a.note_pos.1 + sz + PAD
            }
            _ => a.quads.iter().any(|q| {
                px >= q.x - PAD
                    && px <= q.x + q.width + PAD
                    && py >= q.y - PAD
                    && py <= q.y + q.height + PAD
            }),
        };
        hit.then_some(a.id)
    })
}

/// Screen pixel box `(ax, ay, icon_px)` of an upright fixed-size sticky note icon.
#[allow(clippy::too_many_arguments)]
pub fn note_icon_screen_box(
    page_x: i32,
    page_y: i32,
    bw: f32,
    bh: f32,
    rotation: u16,
    pdf_scale: f32,
    ui_scale: f64,
    note_pos: (f32, f32),
    note_size: f32,
) -> (i32, i32, u32) {
    let (rx, ry) = document::rotate_point(bw as f64, bh as f64, note_pos.0 as f64, note_pos.1 as f64, rotation);
    let ax = page_x + (rx * pdf_scale as f64).round() as i32;
    let ay = page_y + (ry * pdf_scale as f64).round() as i32;
    let icon_px = note_icon_px_for_size(note_size, ui_scale);
    (ax, ay, icon_px)
}

/// Pure press-handling decision when clicking on note `hit_id` (optionally after closing an open editor).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotePressDecision {
    pub can_move: bool,
    pub suppress_open: bool,
}

/// Pure outcome when releasing the mouse button after pressing a note icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoteReleaseOutcome {
    CommitMove,
    OpenEditor,
    KeepClosed,
}

/// Decide drag eligibility and whether release should open the editor for `hit_id`.
pub fn decide_note_press(
    hit_id: u64,
    just_closed_editor_id: Option<u64>,
    is_saved: bool,
    edit_saved_marks: bool,
) -> NotePressDecision {
    let can_move = !is_saved || edit_saved_marks;
    let suppress_open = just_closed_editor_id == Some(hit_id);
    NotePressDecision { can_move, suppress_open }
}

/// Decide release behavior after pressing a note icon.
pub fn decide_note_release(moved: bool, decision: NotePressDecision) -> NoteReleaseOutcome {
    if moved {
        if decision.can_move { NoteReleaseOutcome::CommitMove } else { NoteReleaseOutcome::KeepClosed }
    } else if decision.suppress_open {
        NoteReleaseOutcome::KeepClosed
    } else {
        NoteReleaseOutcome::OpenEditor
    }
}

/// Return `true` when screen coordinates `(mx, my)` fall inside a note icon box.
pub fn note_icon_contains(ax: i32, ay: i32, icon_px: u32, mx: f64, my: f64) -> bool {
    let pad = 2.0;
    mx >= ax as f64 - pad
        && mx <= (ax + icon_px as i32) as f64 + pad
        && my >= ay as f64 - pad
        && my <= (ay + icon_px as i32) as f64 + pad
}

/// Generate zigzag vertex offsets along a span `[0..length]` with amplitude `amp` and half-period `step`.
pub fn squiggle_vertices(length: i32, amp: i32, step: i32) -> Vec<(i32, i32)> {
    if length <= 0 {
        return Vec::new();
    }
    let step = step.max(1);
    let mut pts = Vec::with_capacity((length / step) as usize + 3);
    pts.push((0, 0));
    let mut x = step;
    let mut sign = -1i32;
    while x < length {
        pts.push((x, sign * amp));
        sign = -sign;
        x += step;
    }
    let rem = length - (x - step);
    let last_x = length;
    let prev_y = pts.last().map_or(0, |p| p.1);
    let target_y = if step > 0 {
        (sign * amp * rem) / step
    } else {
        0
    };
    if last_x > pts.last().map_or(0, |p| p.0) || target_y != prev_y {
        pts.push((last_x, target_y));
    }
    pts
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::TextChar;
    use crate::selection::TextPos;

    fn sample_page() -> PageText {
        let mk = |ch, x, y, line| TextChar {
            ch,
            box_pts: TextBox { x, y, width: 10.0, height: 12.0 },
            line,
        };
        PageText {
            chars: vec![
                mk('H', 10.0, 20.0, 0),
                mk('i', 20.0, 20.0, 0),
                TextChar { ch: '\n', box_pts: TextBox { x: 30.0, y: 20.0, width: 0.0, height: 12.0 }, line: 0 },
                mk('O', 10.0, 40.0, 1),
                mk('k', 20.0, 40.0, 1),
            ],
        }
    }

    #[test]
    fn quads_from_selection_splits_across_lines_and_pages() {
        let p0 = sample_page();
        let p1 = sample_page();
        let sel = TextSelection {
            anchor: TextPos { page: 0, char_idx: 0 },
            active: TextPos { page: 1, char_idx: 1 },
        };
        let pages = quads_from_selection(|p| [Some(&p0), Some(&p1)].get(p).copied().flatten(), sel);
        assert_eq!(pages.len(), 2);
        assert_eq!(pages[0].0, 0);
        assert_eq!(pages[0].1.len(), 2);
        assert_eq!(pages[1].0, 1);
        assert_eq!(pages[1].1.len(), 1);
    }

    #[test]
    fn undo_redo_create_delete_recolor_and_cap_100() {
        let mut store = TabAnnotations::default();
        assert!(!store.is_dirty());

        let q = vec![TextBox { x: 10.0, y: 10.0, width: 40.0, height: 12.0 }];
        let yellow = Color::rgb(255, 235, 59);
        let blue = Color::rgb(59, 130, 246);
        let ids = store.create_from_pages(AnnotKind::Highlight, yellow, vec![(0, q)]);
        let id = ids[0];
        assert!(store.is_dirty());
        assert_eq!(store.items().len(), 1);

        assert!(store.recolor(id, blue));
        assert_eq!(store.get(id).map(|a| a.color), Some(blue));

        assert!(store.delete(id));
        assert!(store.items().is_empty());

        store.undo(); // undo delete
        assert_eq!(store.items().len(), 1);
        store.undo(); // undo recolor
        assert_eq!(store.get(id).map(|a| a.color), Some(yellow));
        store.undo(); // undo create -> back to clean
        assert!(store.items().is_empty());
        assert!(!store.is_dirty());

        store.redo(); // redo create
        assert_eq!(store.items().len(), 1);
        assert!(store.is_dirty());

        // Cap at 100 undo steps.
        let mut store2 = TabAnnotations::default();
        for i in 0..120 {
            let box_i = vec![TextBox { x: i as f32, y: 0.0, width: 10.0, height: 10.0 }];
            store2.create_from_pages(AnnotKind::Underline, blue, vec![(0, box_i)]);
        }
        let mut undone = 0;
        while store2.undo().is_some() {
            undone += 1;
        }
        assert_eq!(undone, MAX_UNDO_HISTORY);
        assert_eq!(store2.items().len(), 20);
        assert!(store2.is_dirty());
    }

    #[test]
    fn loaded_annotations_track_modified_deleted_and_undo_cleanly() {
        let mut store = TabAnnotations::default();
        let q = vec![TextBox { x: 10.0, y: 10.0, width: 40.0, height: 12.0 }];
        store.insert_loaded_for_page(0, vec![LoadedAnnot {
            pdf_ref: Some((12, 0)),
            page: 0,
            kind: AnnotKind::Highlight,
            quads: q,
            strokes: Vec::new(),
            thickness: 1.0,
            color: PRESET_COLORS[0].1,
            is_highlighter: false,
            note_pos: (0.0, 0.0),
            note_size: DEFAULT_NOTE_SIZE_PT,
            note_text: String::new(),
            note_date: String::new(),
            box_size: DEFAULT_TEXTBOX_SIZE_PT,
            text_color: DEFAULT_TEXTBOX_TEXT,
            no_fill: false,
            no_border: false,
            font_size: DEFAULT_TEXTBOX_FONT_PT,
        }]);
        assert!(!store.needs_page_load(0));
        assert!(!store.is_dirty());
        assert_eq!(store.skip_refs_for_page(0), vec![(12, 0)]);

        let id = store.items()[0].id;
        assert!(store.recolor(id, PRESET_COLORS[8].1));
        assert_eq!(store.get(id).map(|a| a.state), Some(AnnotState::Modified));
        assert!(store.is_dirty());

        assert!(store.delete(id));
        assert!(store.get(id).is_none());
        assert_eq!(store.items()[0].state, AnnotState::Deleted);
        // Deleted loaded annot still skipped by hayro until saved.
        assert_eq!(store.skip_refs_for_page(0), vec![(12, 0)]);

        store.undo(); // back to Modified
        assert_eq!(store.get(id).map(|a| a.state), Some(AnnotState::Modified));
        store.undo(); // back to Unchanged & clean
        assert_eq!(store.get(id).map(|a| a.state), Some(AnnotState::Unchanged));
        assert!(!store.is_dirty());
    }

    #[test]
    fn hit_test_prefers_latest_annotation_on_page() {
        let mut store = TabAnnotations::default();
        let q = TextBox { x: 10.0, y: 20.0, width: 50.0, height: 14.0 };
        let id1 = store.create_from_pages(AnnotKind::Highlight, PRESET_COLORS[0].1, vec![(0, vec![q])])[0];
        let id2 = store.create_from_pages(AnnotKind::Underline, PRESET_COLORS[8].1, vec![(0, vec![q])])[0];

        assert_eq!(hit_test(store.items(), 0, 25.0, 27.0), Some(id2));
        assert_eq!(hit_test(store.items(), 1, 25.0, 27.0), None);
        assert_eq!(hit_test(store.items(), 0, 100.0, 100.0), None);
        assert!(store.delete(id2));
        assert_eq!(hit_test(store.items(), 0, 25.0, 27.0), Some(id1));
    }

    #[test]
    fn ink_multi_page_drag_is_single_undo_step() {
        let mut store = TabAnnotations::default();
        let ids = store.create_ink_from_pages(
            Color::rgb(20, 20, 20),
            3.0,
            vec![(0, vec![vec![(10.0, 10.0), (20.0, 20.0)]]), (1, vec![vec![(5.0, 5.0)]])],
        );
        assert_eq!(ids.len(), 2);
        assert_eq!(store.items().len(), 2);
        assert!(store.is_dirty());
        assert!(store.undo().is_some());
        assert!(store.items().is_empty());
        assert!(!store.is_dirty());
        assert!(store.redo().is_some());
        assert_eq!(store.items().len(), 2);
    }

    #[test]
    fn recent_colors_dedupes_caps_six_and_defaults_match_spec() {
        let mut tools = ToolColors::default();
        assert!(tools.mark_text_only());
        assert_eq!(tools.thickness_of(AnnotKind::Highlight), MARKER_HIGHLIGHTER_WIDTH_PT);
        assert_eq!(tools.thickness_of(AnnotKind::Underline), MARKER_LINE_WIDTH_PT);
        assert_eq!(tools.thickness_of(AnnotKind::StrikeOut), MARKER_LINE_WIDTH_PT);
        assert_eq!(tools.thickness_of(AnnotKind::Squiggly), MARKER_LINE_WIDTH_PT);
        assert_eq!(tools.thickness_of(AnnotKind::Ink), 2.0);
        // Marker widths are fixed constants; only Ink thickness can be adjusted.
        tools.set_thickness_of(AnnotKind::Highlight, 6.0);
        tools.set_thickness_of(AnnotKind::Underline, 4.0);
        tools.set_thickness_of(AnnotKind::Ink, 5.5);
        assert_eq!(tools.thickness_of(AnnotKind::Highlight), MARKER_HIGHLIGHTER_WIDTH_PT);
        assert_eq!(tools.thickness_of(AnnotKind::Underline), MARKER_LINE_WIDTH_PT);
        assert_eq!(tools.thickness_of(AnnotKind::Ink), 5.5);
        for i in 0..8u8 {
            tools.record_recent(Color::rgb(i * 20, 50, 100));
        }
        assert_eq!(tools.recent().len(), 6);
        assert_eq!(tools.recent()[0], Color::rgb(140, 50, 100));
        // Re-recording an older color moves it cleanly to front.
        tools.record_recent(Color::rgb(60, 50, 100));
        assert_eq!(tools.recent().len(), 6);
        assert_eq!(tools.recent()[0], Color::rgb(60, 50, 100));
    }

    #[test]
    fn squiggle_vertices_alternates_up_and_down() {
        let pts = squiggle_vertices(12, 2, 3);
        assert_eq!(pts[0], (0, 0));
        assert_eq!(pts[1], (3, -2));
        assert_eq!(pts[2], (6, 2));
        assert_eq!(pts[3], (9, -2));
        assert_eq!(pts.last().copied(), Some((12, 2)));
        assert!(squiggle_vertices(0, 2, 3).is_empty());
    }

    #[test]
    fn saved_marks_are_locked_unless_edit_toggle_enabled() {
        let mut store = TabAnnotations::default();
        let q = TextBox { x: 10.0, y: 20.0, width: 40.0, height: 12.0 };
        let new_id = store.create_from_pages(AnnotKind::Highlight, Color::rgb(255, 224, 51), vec![(0, vec![q])])[0];
        // New mark is selectable & editable even with Edit saved marks OFF.
        assert_eq!(hit_test_editable(store.items(), 0, 20.0, 25.0, 1.0, false), Some(new_id));

        // Simulate Save + reload from file (clear_all + insert_loaded_for_page).
        store.clear_all();
        store.insert_loaded_for_page(0, vec![LoadedAnnot {
            pdf_ref: Some((99, 0)),
            page: 0,
            kind: AnnotKind::Highlight,
            quads: vec![q],
            strokes: Vec::new(),
            thickness: 1.0,
            color: Color::rgb(255, 224, 51),
            is_highlighter: false,
            note_pos: (0.0, 0.0),
            note_size: DEFAULT_NOTE_SIZE_PT,
            note_text: String::new(),
            note_date: String::new(),
            box_size: DEFAULT_TEXTBOX_SIZE_PT,
            text_color: DEFAULT_TEXTBOX_TEXT,
            no_fill: false,
            no_border: false,
            font_size: DEFAULT_TEXTBOX_FONT_PT,
        }]);
        let saved_id = store.items()[0].id;
        assert!(store.items()[0].is_saved());
        // Locked when allow_saved=false: hit-test, delete, recolor all ignore it.
        assert_eq!(hit_test_editable(store.items(), 0, 20.0, 25.0, 1.0, false), None);
        assert!(!store.delete_editable(saved_id, false));
        assert!(!store.recolor_editable(saved_id, Color::rgb(59, 130, 246), false));

        // Draw a new mark on top of the locked mark: hit-test selects only the new mark.
        let top_new = store.create_from_pages(AnnotKind::Underline, Color::rgb(37, 99, 235), vec![(0, vec![q])])[0];
        assert_eq!(hit_test_editable(store.items(), 0, 20.0, 25.0, 1.0, false), Some(top_new));

        // Turn Edit saved marks ON: saved mark becomes selectable, recolorable, undoable, deletable.
        assert!(store.recolor_editable(saved_id, Color::rgb(59, 130, 246), true));
        assert_eq!(hit_test_editable(store.items(), 0, 20.0, 25.0, 1.0, true), Some(top_new));
        // Turning Edit saved marks OFF prevents Ctrl+Z / Ctrl+Y from touching the saved mark's edit.
        assert_eq!(store.undo_editable(false), Some(top_new)); // undoes new mark first
        assert_eq!(store.undo_editable(false), None); // saved mark undo skipped while locked!
        assert_eq!(store.undo_editable(true), Some(saved_id)); // undoes saved mark when unlocked
        assert_eq!(store.redo_editable(false), Some(top_new)); // redoes new mark cleanly
        assert_eq!(store.redo_editable(false), None); // saved mark redo skipped while locked!
        assert!(store.delete_editable(saved_id, true));
    }

    #[test]
    fn sticky_note_draft_edit_move_lock_and_icon_hit_test() {
        let mut store = TabAnnotations::default();
        // Empty new draft is discarded with zero undo steps.
        let draft = store.begin_new_note(0, (50.0, 60.0), DEFAULT_NOTE_SIZE_PT, DEFAULT_NOTE_COLOR, "D:20261206120000Z".to_string());
        store.set_note_fields_live(draft, "   ", DEFAULT_NOTE_COLOR, DEFAULT_NOTE_SIZE_PT);
        store.finish_note_edit(draft, true, String::new(), DEFAULT_NOTE_COLOR, DEFAULT_NOTE_SIZE_PT, AnnotState::New);
        assert!(store.items().is_empty());
        assert!(!store.is_dirty());

        // Non-empty draft creates one undo step with final text, color, and size.
        let id = store.begin_new_note(0, (50.0, 60.0), DEFAULT_NOTE_SIZE_PT, DEFAULT_NOTE_COLOR, "D:20261206120000Z".to_string());
        let blue = PRESET_COLORS[8].1;
        store.set_note_fields_live(id, "Note body", blue, 28.0);
        store.finish_note_edit(id, true, String::new(), DEFAULT_NOTE_COLOR, DEFAULT_NOTE_SIZE_PT, AnnotState::New);
        assert!(store.is_dirty());
        assert_eq!(store.get(id).map(|a| a.note_size), Some(28.0));
        assert_eq!(hit_test_editable(store.items(), 0, 58.0, 68.0, 1.0, false), Some(id));

        // Editing size alone creates one EditNote undo step.
        store.set_note_fields_live(id, "Note body", blue, 40.0);
        store.finish_note_edit(id, false, "Note body".to_string(), blue, 28.0, AnnotState::New);
        assert_eq!(store.get(id).map(|a| a.note_size), Some(40.0));
        assert_eq!(store.undo_editable(false), Some(id));
        assert_eq!(store.get(id).map(|a| a.note_size), Some(28.0));

        // Drag move on New note succeeds and records one undo step.
        assert!(store.move_note_live(id, (120.0, 140.0)));
        assert!(store.commit_note_move(id, (50.0, 60.0), false));
        assert_eq!(store.get(id).map(|a| a.note_pos), Some((120.0, 140.0)));
        assert_eq!(store.undo_editable(false), Some(id));
        assert_eq!(store.get(id).map(|a| a.note_pos), Some((50.0, 60.0)));

        // Reload as saved note: locked against move/delete/hit_test unless allow_saved is true.
        store.clear_all();
        store.insert_loaded_for_page(0, vec![LoadedAnnot {
            pdf_ref: Some((44, 0)),
            page: 0,
            kind: AnnotKind::Note,
            quads: Vec::new(),
            strokes: Vec::new(),
            thickness: 1.0,
            color: DEFAULT_NOTE_COLOR,
            is_highlighter: false,
            note_pos: (100.0, 200.0),
            note_size: 28.0,
            note_text: "Saved".to_string(),
            note_date: String::new(),
            box_size: DEFAULT_TEXTBOX_SIZE_PT,
            text_color: DEFAULT_TEXTBOX_TEXT,
            no_fill: false,
            no_border: false,
            font_size: DEFAULT_TEXTBOX_FONT_PT,
        }]);
        let sid = store.items()[0].id;
        assert_eq!(hit_test_editable(store.items(), 0, 105.0, 205.0, 1.0, false), None);
        assert!(!store.commit_note_move(sid, (100.0, 200.0), false));
        assert_eq!(hit_test_editable(store.items(), 0, 105.0, 205.0, 1.0, true), Some(sid));

        // Upright fixed-size screen icon hit test under rotation, zoom, and preset sizes.
        for rot in [0u16, 90, 180, 270] {
            let (ax, ay, sz) = note_icon_screen_box(10, 20, 600.0, 800.0, rot, 2.0, 1.5, (100.0, 200.0), 20.0);
            assert_eq!(sz, 33);
            assert!(note_icon_contains(ax, ay, sz, ax as f64 + 10.0, ay as f64 + 10.0));
            assert!(!note_icon_contains(ax, ay, sz, ax as f64 - 5.0, ay as f64 - 5.0));
        }
        assert_eq!(note_icon_px_for_size(14.0, 1.0), 15);
        assert_eq!(note_icon_px_for_size(20.0, 1.0), 22);
        assert_eq!(note_icon_px_for_size(28.0, 1.0), 31);
        assert_eq!(note_icon_px_for_size(40.0, 1.0), 44);
        assert_eq!(nearest_note_size_preset(15.0), 0);
        assert_eq!(nearest_note_size_preset(23.0), 1);
        assert_eq!(nearest_note_size_preset(31.0), 2);
        assert_eq!(nearest_note_size_preset(55.0), 3);
    }

    #[test]
    fn press_decisions_handle_open_editor_drag_click_and_locking() {
        // Dragging editable note whose editor is open starts drag immediately on first press.
        let d_same_edit = decide_note_press(10, Some(10), false, false);
        assert!(d_same_edit.can_move);
        assert_eq!(decide_note_release(true, d_same_edit), NoteReleaseOutcome::CommitMove);
        // Pressing & releasing without movement on the note whose editor was open keeps it closed.
        assert_eq!(decide_note_release(false, d_same_edit), NoteReleaseOutcome::KeepClosed);

        // Clicking a different note's icon closes the open editor and opens the other note.
        let d_other = decide_note_press(20, Some(10), false, false);
        assert_eq!(decide_note_release(false, d_other), NoteReleaseOutcome::OpenEditor);

        // Locked saved note cannot drag (when Edit saved marks is OFF); pressing open note closes only.
        let d_locked = decide_note_press(30, Some(30), true, false);
        assert!(!d_locked.can_move);
        assert_eq!(decide_note_release(true, d_locked), NoteReleaseOutcome::KeepClosed);
        assert_eq!(decide_note_release(false, d_locked), NoteReleaseOutcome::KeepClosed);

        // With Edit saved marks ON, saved note CAN drag from first press.
        let d_unlocked = decide_note_press(30, Some(30), true, true);
        assert!(d_unlocked.can_move);
        assert_eq!(decide_note_release(true, d_unlocked), NoteReleaseOutcome::CommitMove);
    }

    #[test]
    fn textbox_hit_test_resize_clamp_and_kind_conversion_work() {
        assert_eq!(clamp_note_size_pt(5.0), 10.0);
        assert_eq!(clamp_note_size_pt(500.0), 300.0);
        assert_eq!(exact_note_size_preset(20.0), Some(1));
        assert_eq!(exact_note_size_preset(25.0), None);

        // TextBox hit testing: corners, body, outside.
        assert_eq!(
            hit_test_textbox((100.0, 100.0), (120.0, 60.0), (102.0, 102.0), 6.0, true),
            TextBoxHit::Corner(CornerHandle::TopLeft)
        );
        assert_eq!(
            hit_test_textbox((100.0, 100.0), (120.0, 60.0), (218.0, 158.0), 6.0, true),
            TextBoxHit::Corner(CornerHandle::BottomRight)
        );
        assert_eq!(
            hit_test_textbox((100.0, 100.0), (120.0, 60.0), (150.0, 130.0), 6.0, true),
            TextBoxHit::Body
        );
        assert_eq!(
            hit_test_textbox((100.0, 100.0), (120.0, 60.0), (50.0, 50.0), 6.0, true),
            TextBoxHit::None
        );
        // Locked (allow_resize = false) treats corner as Body.
        assert_eq!(
            hit_test_textbox((100.0, 100.0), (120.0, 60.0), (101.0, 101.0), 6.0, false),
            TextBoxHit::Body
        );

        // Resize enforces minimum 40 x 24 pt.
        let (npos, nsz) = resize_textbox((100.0, 100.0), (120.0, 60.0), CornerHandle::BottomRight, (110.0, 105.0));
        assert_eq!(npos, (100.0, 100.0));
        assert_eq!(nsz, (MIN_TEXTBOX_W_PT, MIN_TEXTBOX_H_PT));

        // Kind switch keeps text and resets colors/size to the new kind's defaults, with undo.
        let mut store = TabAnnotations::default();
        let id = store.begin_new_note(0, (50.0, 60.0), 28.0, DEFAULT_NOTE_COLOR, "D:20261214".to_string());
        store.set_note_fields_live(id, "Keep me", DEFAULT_NOTE_COLOR, 28.0);
        store.finish_note_edit(id, true, String::new(), DEFAULT_NOTE_COLOR, 28.0, AnnotState::New);

        let old = NoteSnapshot::from_annot(store.get(id).unwrap());
        if let Some(a) = store.items_mut().iter_mut().find(|a| a.id == id) {
            convert_note_kind(a, AnnotKind::TextBox);
        }
        store.finish_note_snapshot_edit(id, false, old);
        assert_eq!(store.get(id).unwrap().kind, AnnotKind::TextBox);
        assert_eq!(store.get(id).unwrap().note_text, "Keep me");
        assert_eq!(store.get(id).unwrap().color, DEFAULT_TEXTBOX_FILL);
        assert_eq!(store.undo_editable(false), Some(id));
        assert_eq!(store.get(id).unwrap().kind, AnnotKind::Note);
    }
}

/// Return true if two sets of text quads share any meaningful overlapping area.
fn quads_overlap(a: &[TextBox], b: &[TextBox]) -> bool {
    for qa in a {
        for qb in b {
            let ix0 = qa.x.max(qb.x);
            let iy0 = qa.y.max(qb.y);
            let ix1 = (qa.x + qa.width).min(qb.x + qb.width);
            let iy1 = (qa.y + qa.height).min(qb.y + qb.height);
            if ix1 > ix0 && iy1 > iy0 {
                let ia = (ix1 - ix0) * (iy1 - iy0);
                let min_a = (qa.width * qa.height).min(qb.width * qb.height).max(1.0);
                if ia / min_a >= 0.35 {
                    return true;
                }
            }
        }
    }
    false
}
