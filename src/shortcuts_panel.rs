use winit::event::{KeyEvent, MouseButton};
use winit::keyboard::{Key, NamedKey};

use crate::icons;
use crate::keymap::{self, CaptureKey};
use crate::keys::{ACTION_INFOS, Action, ActionGroup, KeyDesc, KeyPattern, action_info, default_table};
use crate::text::TextRenderer;
use crate::textinput::TextInput;
use crate::toolbar::RectPx;
use crate::toolpanel::{self, ACCENT_COLOR};

const PANEL_BG: u32 = 0x0024_2424;
const PANEL_BORDER: u32 = 0x0048_4848;
const SURFACE_ALT: u32 = 0x002F_2F2F;
const HOVER_BG: u32 = 0x0036_475E;
const ACTIVE_BG: u32 = 0x002B_579A;
const DANGER_BG: u32 = 0x007A_2E2E;
const DANGER_BORDER: u32 = 0x00D1_6363;
const HEADER_BG: u32 = 0x0020_2020;
const TEXT_MAIN: u32 = 0x00EC_ECEC;
const TEXT_MUTED: u32 = 0x0090_9090;
const TEXT_WARN: u32 = 0x00F2_B866;
const SEP_COLOR: u32 = 0x003A_3A3A;

/// Result returned to `ViewerApp` from a Shortcuts panel interaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelEvent {
    Handled,
    Redraw,
    Changed,
    Closed,
    Outside,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CaptureTarget {
    Edit(Action, usize),
    Add(Action),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PendingConflict {
    SetShortcut { target: Action, slot: Option<usize>, key: KeyDesc, other: Action },
    ResetAction { target: Action, other: Action },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HoverTarget {
    Close,
    Chip(Action, usize),
    Add(Action),
    RowReset(Action),
    ReplaceBtn,
    CancelBtn,
    ResetAll,
}

struct RowRects {
    action: Action,
    row: RectPx,
    chips: Vec<RectPx>,
    add_btn: Option<RectPx>,
    reset_btn: Option<RectPx>,
}

struct PanelGeometry {
    panel: RectPx,
    close_btn: RectPx,
    search_box: RectPx,
    list_area: RectPx,
    footer: RectPx,
    reset_all_btn: RectPx,
    replace_btn: Option<RectPx>,
    cancel_btn: Option<RectPx>,
    headers: Vec<(&'static str, RectPx)>,
    rows: Vec<RowRects>,
    total_list_h: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct GeometryKey {
    search_text: String,
    win_w: u32,
    win_h: u32,
    scale_bits: u64,
    scroll_bits: u32,
    capture: Option<CaptureTarget>,
    conflict: Option<PendingConflict>,
    confirm_reset_all: bool,
    bindings_generation: u64,
    has_text_renderer: bool,
}

struct CachedGeometry {
    key: GeometryKey,
    geom: PanelGeometry,
}

/// Modal dark overlay panel for viewing, searching, and editing keyboard shortcuts.
pub struct ShortcutsPanel {
    pub search: TextInput,
    scroll_px: f32,
    capture: Option<CaptureTarget>,
    conflict: Option<PendingConflict>,
    status_msg: Option<String>,
    confirm_reset_all: bool,
    hover: Option<HoverTarget>,
    bindings_generation: u64,
    cached_geom: Option<CachedGeometry>,
}

impl ShortcutsPanel {
    pub fn new() -> Self {
        let mut search = TextInput::default();
        search.focus_select_all();
        Self {
            search,
            scroll_px: 0.0,
            capture: None,
            conflict: None,
            status_msg: None,
            confirm_reset_all: false,
            hover: None,
            bindings_generation: 0,
            cached_geom: None,
        }
    }

    fn geometry_key(&self, win_w: u32, win_h: u32, scale: f64, has_text_renderer: bool) -> GeometryKey {
        GeometryKey {
            search_text: self.search.text.clone(),
            win_w,
            win_h,
            scale_bits: scale.to_bits(),
            scroll_bits: self.scroll_px.to_bits(),
            capture: self.capture,
            conflict: self.conflict,
            confirm_reset_all: self.confirm_reset_all,
            bindings_generation: self.bindings_generation,
            has_text_renderer,
        }
    }

    fn take_or_build_geometry(
        &mut self,
        win_w: u32,
        win_h: u32,
        scale: f64,
        bindings: &[(KeyDesc, Action)],
        text: Option<&mut TextRenderer>,
    ) -> CachedGeometry {
        let has_tr = text.is_some();
        if let Some(cached) = self.cached_geom.take() {
            let matches = cached.key.win_w == win_w
                && cached.key.win_h == win_h
                && cached.key.scale_bits == scale.to_bits()
                && cached.key.scroll_bits == self.scroll_px.to_bits()
                && cached.key.capture == self.capture
                && cached.key.conflict == self.conflict
                && cached.key.confirm_reset_all == self.confirm_reset_all
                && cached.key.bindings_generation == self.bindings_generation
                && (cached.key.has_text_renderer || !has_tr)
                && cached.key.search_text == self.search.text;
            if matches {
                return cached;
            }
        }
        let key = self.geometry_key(win_w, win_h, scale, has_tr);
        let geom = compute_geometry(self, win_w, win_h, scale, bindings, text);
        CachedGeometry { key, geom }
    }


    pub fn clear_hover(&mut self) -> bool {
        self.hover.take().is_some()
    }

    /// Handle a key press while the Shortcuts panel is open.
    pub fn on_key(
        &mut self,
        event: &KeyEvent,
        ctrl: bool,
        shift: bool,
        alt: bool,
        bindings: &mut Vec<(KeyDesc, Action)>,
    ) -> PanelEvent {
        if let Some(cap) = self.capture {
            return self.handle_capture_key(cap, event, ctrl, shift, alt, bindings);
        }
        if let Some(conf) = self.conflict {
            return self.handle_conflict_key(conf, event, ctrl, shift, alt, bindings);
        }
        if !ctrl && !shift && !alt && matches!(event.logical_key, Key::Named(NamedKey::Escape)) {
            return PanelEvent::Closed;
        }
        if self.search.focused {
            let res = self.search.handle_key(event, ctrl);
            if res.text_changed {
                self.scroll_px = 0.0;
                self.confirm_reset_all = false;
            }
            return if res.redraw { PanelEvent::Redraw } else { PanelEvent::Handled };
        }
        PanelEvent::Handled
    }

    /// Handle mouse wheel scrolling inside the Shortcuts panel.
    pub fn on_wheel(
        &mut self,
        delta_lines: f64,
        win_w: u32,
        win_h: u32,
        scale: f64,
        bindings: &[(KeyDesc, Action)],
    ) -> bool {
        let cached = self.take_or_build_geometry(win_w, win_h, scale, bindings, None);
        let max_s = cached.geom.total_list_h.saturating_sub(cached.geom.list_area.h) as f32;
        self.cached_geom = Some(cached);
        if max_s <= 0.0 {
            return false;
        }
        let step = (delta_lines as f32) * (34.0 * scale as f32);
        let next = (self.scroll_px - step).clamp(0.0, max_s);
        if (next - self.scroll_px).abs() < 0.5 {
            return false;
        }
        self.scroll_px = next;
        true
    }

    /// Update hover state on cursor move inside the Shortcuts panel.
    pub fn on_mouse_move(
        &mut self,
        cx: f64,
        cy: f64,
        win_w: u32,
        win_h: u32,
        scale: f64,
        bindings: &[(KeyDesc, Action)],
        text: Option<&mut TextRenderer>,
    ) -> bool {
        let cached = self.take_or_build_geometry(win_w, win_h, scale, bindings, text);
        let next = hit_test_hover(&cached.geom, cx, cy);
        self.cached_geom = Some(cached);
        if next != self.hover {
            self.hover = next;
            return true;
        }
        false
    }

    /// Handle left or right mouse press inside the Shortcuts panel.
    #[allow(clippy::too_many_arguments)]
    pub fn on_mouse_down(
        &mut self,
        button: MouseButton,
        ctrl: bool,
        shift: bool,
        alt: bool,
        cx: f64,
        cy: f64,
        win_w: u32,
        win_h: u32,
        scale: f64,
        bindings: &mut Vec<(KeyDesc, Action)>,
        mut text: Option<&mut TextRenderer>,
    ) -> PanelEvent {
        let cached = self.take_or_build_geometry(win_w, win_h, scale, bindings, text.as_deref_mut());
        let ev = self.on_mouse_down_with_geom(&cached.geom, button, ctrl, shift, alt, cx, cy, scale, bindings, text);
        self.cached_geom = Some(cached);
        ev
    }

    #[allow(clippy::too_many_arguments)]
    fn on_mouse_down_with_geom(
        &mut self,
        g: &PanelGeometry,
        button: MouseButton,
        ctrl: bool,
        shift: bool,
        alt: bool,
        cx: f64,
        cy: f64,
        scale: f64,
        bindings: &mut Vec<(KeyDesc, Action)>,
        text: Option<&mut TextRenderer>,
    ) -> PanelEvent {
        if !g.panel.contains(cx, cy) {
            return PanelEvent::Outside;
        }
        if let Some(cap) = self.capture {
            if let Some(mb) = keymap::mouse_button_from_winit(button) {
                let kd = KeyDesc::new(KeyPattern::Mouse(mb), ctrl, shift, alt);
                return self.apply_captured_key(cap, kd, bindings);
            }
            if button == MouseButton::Left || button == MouseButton::Right {
                self.capture = None;
                self.status_msg = Some("Left and right mouse buttons cannot be bound.".to_string());
                return PanelEvent::Redraw;
            }
        }
        if button == MouseButton::Right {
            return self.handle_right_click(g, cx, cy, bindings);
        }
        if button != MouseButton::Left {
            return PanelEvent::Handled;
        }
        if g.close_btn.contains(cx, cy) {
            return PanelEvent::Closed;
        }
        if g.search_box.contains(cx, cy) {
            self.capture = None;
            self.conflict = None;
            self.confirm_reset_all = false;
            self.search.click(cx, g.search_box, scale, text);
            return PanelEvent::Redraw;
        }
        self.search.blur();
        self.handle_left_body_click(g, cx, cy, bindings)
    }

    /// Draw the modal Shortcuts panel centered inside `(win_w, win_h)`.
    pub fn draw(
        &mut self,
        buf: &mut [u32],
        win_w: u32,
        win_h: u32,
        scale: f64,
        bindings: &[(KeyDesc, Action)],
        mut text: Option<&mut TextRenderer>,
    ) {
        let mut cached = self.take_or_build_geometry(win_w, win_h, scale, bindings, text.as_deref_mut());
        let max_s = cached.geom.total_list_h.saturating_sub(cached.geom.list_area.h) as f32;
        let clamped = self.scroll_px.clamp(0.0, max_s);
        if (clamped - self.scroll_px).abs() > f32::EPSILON {
            self.scroll_px = clamped;
            self.cached_geom = None;
            cached = self.take_or_build_geometry(win_w, win_h, scale, bindings, text.as_deref_mut());
        }

        let g = &cached.geom;
        let rad = (6.0 * scale) as f32;
        toolpanel::fill_rounded_rect_border(buf, win_w, win_h, g.panel, rad, PANEL_BG, PANEL_BORDER);
        self.draw_list_contents(buf, win_w, win_h, scale, g, bindings, text.as_deref_mut());
        self.draw_header(buf, win_w, win_h, scale, g, text.as_deref_mut());
        self.draw_footer(buf, win_w, win_h, scale, bindings, g, text);
        if max_s > 0.0 {
            draw_scrollbar(buf, win_w, win_h, scale, g.list_area, self.scroll_px, g.total_list_h);
        }
        self.cached_geom = Some(cached);
    }

    fn handle_capture_key(
        &mut self,
        cap: CaptureTarget,
        event: &KeyEvent,
        ctrl: bool,
        shift: bool,
        alt: bool,
        bindings: &mut Vec<(KeyDesc, Action)>,
    ) -> PanelEvent {
        let existing = matches!(cap, CaptureTarget::Edit(..));
        match keymap::key_from_event(event, ctrl, shift, alt, existing) {
            CaptureKey::ModifierOnly => PanelEvent::Handled,
            CaptureKey::Cancel => {
                self.capture = None;
                self.status_msg = None;
                PanelEvent::Redraw
            }
            CaptureKey::RemoveCurrent => {
                if let CaptureTarget::Edit(act, idx) = cap {
                    keymap::remove_shortcut(bindings, act, idx);
                    self.bindings_generation += 1;
                }
                self.capture = None;
                self.status_msg = None;
                PanelEvent::Changed
            }
            CaptureKey::Unsupported => {
                self.status_msg = Some("Key not supported for shortcuts.".to_string());
                PanelEvent::Redraw
            }
            CaptureKey::Key(kd) => self.apply_captured_key(cap, kd, bindings),
        }
    }

    fn apply_captured_key(
        &mut self,
        cap: CaptureTarget,
        kd: KeyDesc,
        bindings: &mut Vec<(KeyDesc, Action)>,
    ) -> PanelEvent {
        if let Some(msg) = keymap::is_reserved(kd) {
            self.status_msg = Some(msg.to_string());
            return PanelEvent::Redraw;
        }
        let (target, slot) = match cap {
            CaptureTarget::Edit(act, idx) => (act, Some(idx)),
            CaptureTarget::Add(act) => (act, None),
        };
        if let Some(other) = keymap::find_conflict(bindings, kd, target) {
            self.capture = None;
            self.status_msg = None;
            self.conflict = Some(PendingConflict::SetShortcut { target, slot, key: kd, other });
            return PanelEvent::Redraw;
        }
        keymap::set_shortcut(bindings, target, slot, kd, None);
        self.bindings_generation += 1;
        self.capture = None;
        self.status_msg = None;
        PanelEvent::Changed
    }

    fn handle_conflict_key(
        &mut self,
        conf: PendingConflict,
        event: &KeyEvent,
        ctrl: bool,
        shift: bool,
        alt: bool,
        bindings: &mut Vec<(KeyDesc, Action)>,
    ) -> PanelEvent {
        if !ctrl && !shift && !alt && matches!(event.logical_key, Key::Named(NamedKey::Escape)) {
            self.conflict = None;
            return PanelEvent::Redraw;
        }
        if !ctrl && !shift && !alt && matches!(event.logical_key, Key::Named(NamedKey::Enter)) {
            return self.confirm_conflict(conf, bindings);
        }
        PanelEvent::Handled
    }

    fn confirm_conflict(
        &mut self,
        conf: PendingConflict,
        bindings: &mut Vec<(KeyDesc, Action)>,
    ) -> PanelEvent {
        match conf {
            PendingConflict::SetShortcut { target, slot, key, other } => {
                keymap::set_shortcut(bindings, target, slot, key, Some(other));
            }
            PendingConflict::ResetAction { target, .. } => {
                keymap::reset_action(bindings, target, true);
            }
        }
        self.bindings_generation += 1;
        self.conflict = None;
        self.status_msg = None;
        PanelEvent::Changed
    }

    fn handle_right_click(
        &mut self,
        g: &PanelGeometry,
        cx: f64,
        cy: f64,
        bindings: &mut Vec<(KeyDesc, Action)>,
    ) -> PanelEvent {
        if !g.list_area.contains(cx, cy) {
            return PanelEvent::Handled;
        }
        for row in &g.rows {
            for (idx, r) in row.chips.iter().enumerate() {
                if r.contains(cx, cy) {
                    self.capture = None;
                    self.conflict = None;
                    self.confirm_reset_all = false;
                    self.status_msg = None;
                    keymap::remove_shortcut(bindings, row.action, idx);
                    self.bindings_generation += 1;
                    return PanelEvent::Changed;
                }
            }
        }
        PanelEvent::Handled
    }

    fn handle_left_body_click(
        &mut self,
        g: &PanelGeometry,
        cx: f64,
        cy: f64,
        bindings: &mut Vec<(KeyDesc, Action)>,
    ) -> PanelEvent {
        if let (Some(btn), Some(conf)) = (g.replace_btn, self.conflict) {
            if btn.contains(cx, cy) {
                return self.confirm_conflict(conf, bindings);
            }
        }
        if let Some(btn) = g.cancel_btn {
            if btn.contains(cx, cy) {
                self.conflict = None;
                return PanelEvent::Redraw;
            }
        }
        if g.reset_all_btn.contains(cx, cy) {
            return self.handle_reset_all_click(bindings);
        }
        self.confirm_reset_all = false;
        if !g.list_area.contains(cx, cy) {
            self.capture = None;
            return PanelEvent::Redraw;
        }
        self.handle_row_click(g, cx, cy, bindings)
    }

    fn handle_reset_all_click(&mut self, bindings: &mut Vec<(KeyDesc, Action)>) -> PanelEvent {
        let defs = default_table();
        if !any_differs(bindings) {
            self.confirm_reset_all = false;
            return PanelEvent::Handled;
        }
        self.capture = None;
        self.conflict = None;
        if self.confirm_reset_all {
            *bindings = defs;
            self.bindings_generation += 1;
            self.confirm_reset_all = false;
            self.status_msg = None;
            return PanelEvent::Changed;
        }
        self.confirm_reset_all = true;
        PanelEvent::Redraw
    }

    fn handle_row_click(
        &mut self,
        g: &PanelGeometry,
        cx: f64,
        cy: f64,
        bindings: &mut Vec<(KeyDesc, Action)>,
    ) -> PanelEvent {
        for row in &g.rows {
            if !row.row.contains(cx, cy) {
                continue;
            }
            for (idx, chip) in row.chips.iter().enumerate() {
                if chip.contains(cx, cy) {
                    self.capture = Some(CaptureTarget::Edit(row.action, idx));
                    self.conflict = None;
                    self.status_msg = None;
                    return PanelEvent::Redraw;
                }
            }
            if row.add_btn.is_some_and(|r| r.contains(cx, cy)) {
                self.capture = Some(CaptureTarget::Add(row.action));
                self.conflict = None;
                self.status_msg = None;
                return PanelEvent::Redraw;
            }
            if row.reset_btn.is_some_and(|r| r.contains(cx, cy)) {
                self.capture = None;
                if let Some((_, other)) = keymap::first_reset_conflict(bindings, row.action) {
                    self.conflict = Some(PendingConflict::ResetAction { target: row.action, other });
                    return PanelEvent::Redraw;
                }
                keymap::reset_action(bindings, row.action, false);
                self.bindings_generation += 1;
                return PanelEvent::Changed;
            }
        }
        self.capture = None;
        PanelEvent::Redraw
    }

    fn draw_header(
        &mut self,
        buf: &mut [u32],
        win_w: u32,
        win_h: u32,
        scale: f64,
        g: &PanelGeometry,
        mut text: Option<&mut TextRenderer>,
    ) {
        let top_h = g.list_area.y.saturating_sub(g.panel.y + 1);
        let inset_top = RectPx { x: g.panel.x + 1, y: g.panel.y + 1, w: g.panel.w - 2, h: top_h };
        toolpanel::fill_rounded_rect(buf, win_w, win_h, inset_top, (5.0 * scale) as f32, PANEL_BG);
        let seam_h = ((6.0 * scale).round() as u32).min(top_h);
        fill_rect(buf, win_w, win_h, inset_top.x, g.list_area.y - seam_h, inset_top.w, seam_h, PANEL_BG);
        fill_rect(buf, win_w, win_h, inset_top.x, g.list_area.y - 1, inset_top.w, 1, SEP_COLOR);

        let pad = (16.0 * scale).round() as u32;
        let hdr_h = (38.0 * scale).round() as u32;
        if let Some(tr) = text.as_deref_mut() {
            tr.draw_bold_left_in_rect(buf, win_w, win_h, (g.panel.x + pad) as i32, (g.panel.y + 4) as i32, g.panel.w.saturating_sub(pad * 2 + g.close_btn.w), hdr_h, "Keyboard shortcuts", (15.0 * scale) as f32, TEXT_MAIN);
        }
        let close_bg = if self.hover == Some(HoverTarget::Close) { HOVER_BG } else { PANEL_BG };
        icons::fill_aa_rounded_rect(buf, win_w, win_h, g.close_btn, (4.0 * scale) as f32, close_bg);
        icons::draw_aa_close_x(buf, win_w, win_h, g.close_btn, scale, TEXT_MAIN);

        self.search.draw(buf, win_w, win_h, scale, g.search_box, text.as_deref_mut());
        if self.search.text.is_empty() {
            if let Some(tr) = text {
                let p = (6.0 * scale).round() as i32;
                let off = if self.search.focused { (4.0 * scale).round() as i32 } else { 0 };
                tr.draw_text_in_rect(buf, win_w, win_h, g.search_box.x as i32 + p + off, g.search_box.y as i32, g.search_box.w.saturating_sub((p + off) as u32 + 4), g.search_box.h, "Search actions...", (12.5 * scale) as f32, TEXT_MUTED, false, false);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_list_contents(
        &self,
        buf: &mut [u32],
        win_w: u32,
        win_h: u32,
        scale: f64,
        g: &PanelGeometry,
        bindings: &[(KeyDesc, Action)],
        mut text: Option<&mut TextRenderer>,
    ) {
        let la = g.list_area;
        for (title, hr) in &g.headers {
            if hr.y + hr.h <= la.y || hr.y >= la.y + la.h {
                continue;
            }
            fill_rect(buf, win_w, win_h, hr.x, hr.y, hr.w, hr.h, HEADER_BG);
            if let Some(tr) = text.as_deref_mut() {
                tr.draw_bold_left_in_rect(buf, win_w, win_h, hr.x as i32 + (8.0 * scale) as i32, hr.y as i32, hr.w.saturating_sub(16), hr.h, title, (11.5 * scale) as f32, ACCENT_COLOR);
            }
        }
        if g.headers.is_empty() {
            if let Some(tr) = text.as_deref_mut() {
                tr.draw_text_in_rect(buf, win_w, win_h, la.x as i32, la.y as i32 + (20.0 * scale) as i32, la.w, (24.0 * scale) as u32, "No matching shortcuts", (13.0 * scale) as f32, TEXT_MUTED, true, false);
            }
            return;
        }
        for row in &g.rows {
            if row.row.y + row.row.h <= la.y || row.row.y >= la.y + la.h {
                continue;
            }
            self.draw_action_row(buf, win_w, win_h, scale, bindings, row, text.as_deref_mut());
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_action_row(
        &self,
        buf: &mut [u32],
        win_w: u32,
        win_h: u32,
        scale: f64,
        bindings: &[(KeyDesc, Action)],
        row: &RowRects,
        mut text: Option<&mut TextRenderer>,
    ) {
        let keys = keymap::shortcuts_for(bindings, row.action);
        let label_w = (176.0 * scale).round() as u32;
        if let Some(tr) = text.as_deref_mut() {
            tr.draw_text_in_rect(buf, win_w, win_h, row.row.x as i32 + (8.0 * scale) as i32, row.row.y as i32, label_w, row.row.h, action_info(row.action).label, (12.5 * scale) as f32, TEXT_MAIN, false, true);
        }
        let chip_rad = (4.0 * scale) as f32;
        let chip_px = (11.5 * scale) as f32;
        let chips_x = row.row.x + label_w + (10.0 * scale).round() as u32;
        if keys.is_empty() && self.capture != Some(CaptureTarget::Add(row.action)) {
            if let Some(tr) = text.as_deref_mut() {
                tr.draw_text_in_rect(buf, win_w, win_h, chips_x as i32, row.row.y as i32, (40.0 * scale) as u32, row.row.h, "none", chip_px, TEXT_MUTED, false, false);
            }
        }
        for (i, &r) in row.chips.iter().enumerate() {
            let editing = self.capture == Some(CaptureTarget::Edit(row.action, i));
            let hovered = self.hover == Some(HoverTarget::Chip(row.action, i));
            let bg = if editing { ACTIVE_BG } else if hovered { HOVER_BG } else { SURFACE_ALT };
            let border = if editing { ACCENT_COLOR } else if hovered { 0x008A_B4FF } else { PANEL_BORDER };
            toolpanel::fill_rounded_rect_border(buf, win_w, win_h, r, chip_rad, bg, border);
            let txt = if editing { "Press the new shortcut...".to_string() } else { keymap::format_chip(keys[i]) };
            if let Some(tr) = text.as_deref_mut() {
                tr.draw_text_in_rect(buf, win_w, win_h, r.x as i32, r.y as i32, r.w, r.h, &txt, chip_px, TEXT_MAIN, true, false);
            }
        }
        if let Some(ar) = row.add_btn {
            let adding = self.capture == Some(CaptureTarget::Add(row.action));
            let hovered = self.hover == Some(HoverTarget::Add(row.action));
            let bg = if adding { ACTIVE_BG } else if hovered { HOVER_BG } else { SURFACE_ALT };
            let border = if adding { ACCENT_COLOR } else { PANEL_BORDER };
            toolpanel::fill_rounded_rect_border(buf, win_w, win_h, ar, chip_rad, bg, border);
            let txt = if adding { "Press the new shortcut..." } else { "+" };
            let tc = if adding { TEXT_MAIN } else { TEXT_MUTED };
            if let Some(tr) = text.as_deref_mut() {
                tr.draw_text_in_rect(buf, win_w, win_h, ar.x as i32, ar.y as i32, ar.w, ar.h, txt, chip_px, tc, true, false);
            }
        }
        if let Some(rr) = row.reset_btn {
            let tc = if self.hover == Some(HoverTarget::RowReset(row.action)) { TEXT_MAIN } else { ACCENT_COLOR };
            if let Some(tr) = text {
                tr.draw_text_in_rect(buf, win_w, win_h, rr.x as i32, rr.y as i32, rr.w, rr.h, "Reset", (11.5 * scale) as f32, tc, true, false);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_footer(
        &self,
        buf: &mut [u32],
        win_w: u32,
        win_h: u32,
        scale: f64,
        bindings: &[(KeyDesc, Action)],
        g: &PanelGeometry,
        mut text: Option<&mut TextRenderer>,
    ) {
        let inset_bot = RectPx { x: g.panel.x + 1, y: g.footer.y, w: g.panel.w - 2, h: (g.panel.y + g.panel.h - 1).saturating_sub(g.footer.y) };
        toolpanel::fill_rounded_rect(buf, win_w, win_h, inset_bot, (5.0 * scale) as f32, PANEL_BG);
        let seam_h = ((6.0 * scale).round() as u32).min(inset_bot.h);
        fill_rect(buf, win_w, win_h, inset_bot.x, g.footer.y, inset_bot.w, seam_h, PANEL_BG);
        fill_rect(buf, win_w, win_h, inset_bot.x, g.footer.y, inset_bot.w, 1, SEP_COLOR);

        let rad = (4.0 * scale) as f32;
        let px = (12.0 * scale) as f32;
        self.draw_footer_message(buf, win_w, win_h, scale, g, text.as_deref_mut());

        let dirty = any_differs(bindings);
        let (bg, border, tc, label) = if self.confirm_reset_all {
            (DANGER_BG, DANGER_BORDER, TEXT_MAIN, "Confirm reset?")
        } else if !dirty {
            (PANEL_BG, PANEL_BORDER, TEXT_MUTED, "Reset all")
        } else if self.hover == Some(HoverTarget::ResetAll) {
            (HOVER_BG, ACCENT_COLOR, TEXT_MAIN, "Reset all")
        } else {
            (SURFACE_ALT, PANEL_BORDER, TEXT_MAIN, "Reset all")
        };
        toolpanel::fill_rounded_rect_border(buf, win_w, win_h, g.reset_all_btn, rad, bg, border);
        if let Some(tr) = text {
            tr.draw_text_in_rect(buf, win_w, win_h, g.reset_all_btn.x as i32, g.reset_all_btn.y as i32, g.reset_all_btn.w, g.reset_all_btn.h, label, px, tc, true, false);
        }
    }

    fn draw_footer_message(
        &self,
        buf: &mut [u32],
        win_w: u32,
        win_h: u32,
        scale: f64,
        g: &PanelGeometry,
        mut text: Option<&mut TextRenderer>,
    ) {
        let msg_x = g.footer.x + (16.0 * scale).round() as u32;
        let px = (11.8 * scale) as f32;
        if let Some(conf) = self.conflict {
            let other = match conf {
                PendingConflict::SetShortcut { other, .. } | PendingConflict::ResetAction { other, .. } => other,
            };
            let msg = format!("Already used by {}. Replace?", action_info(other).label);
            let msg_w = g.replace_btn.map_or(200, |r| r.x.saturating_sub(msg_x + 6));
            if let Some(tr) = text.as_deref_mut() {
                tr.draw_text_in_rect(buf, win_w, win_h, msg_x as i32, g.footer.y as i32 + 2, msg_w, g.footer.h - 2, &msg, px, TEXT_WARN, false, true);
            }
            let rad = (4.0 * scale) as f32;
            if let Some(rb) = g.replace_btn {
                let bg = if self.hover == Some(HoverTarget::ReplaceBtn) { ACTIVE_BG } else { HOVER_BG };
                toolpanel::fill_rounded_rect_border(buf, win_w, win_h, rb, rad, bg, ACCENT_COLOR);
                if let Some(tr) = text.as_deref_mut() {
                    tr.draw_text_in_rect(buf, win_w, win_h, rb.x as i32, rb.y as i32, rb.w, rb.h, "Replace", px, TEXT_MAIN, true, false);
                }
            }
            if let Some(cb) = g.cancel_btn {
                let bg = if self.hover == Some(HoverTarget::CancelBtn) { HOVER_BG } else { SURFACE_ALT };
                toolpanel::fill_rounded_rect_border(buf, win_w, win_h, cb, rad, bg, PANEL_BORDER);
                if let Some(tr) = text {
                    tr.draw_text_in_rect(buf, win_w, win_h, cb.x as i32, cb.y as i32, cb.w, cb.h, "Cancel", px, TEXT_MAIN, true, false);
                }
            }
            return;
        }
        let msg_w = g.reset_all_btn.x.saturating_sub(msg_x + 8);
        let (msg, col) = match &self.status_msg {
            Some(err) => (err.as_str(), TEXT_WARN),
            None => ("Click shortcut to edit, right-click to remove", TEXT_MUTED),
        };
        if let Some(tr) = text {
            tr.draw_text_in_rect(buf, win_w, win_h, msg_x as i32, g.footer.y as i32 + 2, msg_w, g.footer.h - 2, msg, px, col, false, true);
        }
    }
}

/// Filter `ACTION_INFOS` by substring match on action label, omitting empty groups.
pub fn filtered_items(query: &str) -> Vec<(ActionGroup, Vec<Action>)> {
    let q = query.trim().to_ascii_lowercase();
    let mut out = Vec::new();
    for &grp in &ActionGroup::ALL {
        let acts: Vec<Action> = ACTION_INFOS
            .iter()
            .filter(|i| i.group == grp && (q.is_empty() || i.label.to_ascii_lowercase().contains(&q)))
            .map(|i| i.action)
            .collect();
        if !acts.is_empty() {
            out.push((grp, acts));
        }
    }
    out
}

fn any_differs(bindings: &[(KeyDesc, Action)]) -> bool {
    ACTION_INFOS.iter().any(|i| keymap::action_differs(bindings, i.action))
}

fn compute_geometry(
    panel_state: &ShortcutsPanel,
    win_w: u32,
    win_h: u32,
    scale: f64,
    bindings: &[(KeyDesc, Action)],
    mut text: Option<&mut TextRenderer>,
) -> PanelGeometry {
    let pw = ((560.0 * scale).round() as u32).min(win_w.saturating_sub(24)).max(280);
    let ph = ((win_h as f64 * 0.70).round() as u32).min(win_h.saturating_sub(24)).max(240);
    let px = win_w.saturating_sub(pw) / 2;
    let py = win_h.saturating_sub(ph) / 2;
    let pad = (16.0 * scale).round() as u32;
    let close_sz = (24.0 * scale).round() as u32;
    let close_btn = RectPx { x: px + pw - pad - close_sz, y: py + (9.0 * scale).round() as u32, w: close_sz, h: close_sz };
    let search_h = (28.0 * scale).round() as u32;
    let search_box = RectPx { x: px + pad, y: py + (42.0 * scale).round() as u32, w: pw - pad * 2, h: search_h };
    let foot_h = (42.0 * scale).round() as u32;
    let list_y = search_box.y + search_box.h + (10.0 * scale).round() as u32;
    let footer_y = (py + ph).saturating_sub(foot_h);
    let list_h = footer_y.saturating_sub(list_y).max(40);
    let list_area = RectPx { x: px + pad, y: list_y, w: pw - pad * 2 - (10.0 * scale).round() as u32, h: list_h };
    let footer = RectPx { x: px, y: footer_y, w: pw, h: foot_h };

    let btn_h = (26.0 * scale).round() as u32;
    let btn_y = footer_y + (foot_h.saturating_sub(btn_h)) / 2;
    let reset_w = if panel_state.confirm_reset_all { (112.0 * scale).round() as u32 } else { (84.0 * scale).round() as u32 };
    let reset_all_btn = RectPx { x: px + pw - pad - reset_w, y: btn_y, w: reset_w, h: btn_h };
    let (replace_btn, cancel_btn) = conflict_buttons(panel_state.conflict.is_some(), reset_all_btn, scale);

    let (headers, rows, total_list_h) = layout_list_rows(panel_state, list_area, scale, bindings, text.as_deref_mut());
    PanelGeometry {
        panel: RectPx { x: px, y: py, w: pw, h: ph },
        close_btn,
        search_box,
        list_area,
        footer,
        reset_all_btn,
        replace_btn,
        cancel_btn,
        headers,
        rows,
        total_list_h,
    }
}

fn conflict_buttons(active: bool, reset_btn: RectPx, scale: f64) -> (Option<RectPx>, Option<RectPx>) {
    if !active {
        return (None, None);
    }
    let gap = (6.0 * scale).round() as u32;
    let cw = (58.0 * scale).round() as u32;
    let rw = (64.0 * scale).round() as u32;
    let cb = RectPx { x: reset_btn.x.saturating_sub(gap + cw), y: reset_btn.y, w: cw, h: reset_btn.h };
    let rb = RectPx { x: cb.x.saturating_sub(gap + rw), y: reset_btn.y, w: rw, h: reset_btn.h };
    (Some(rb), Some(cb))
}

fn layout_list_rows(
    panel_state: &ShortcutsPanel,
    area: RectPx,
    scale: f64,
    bindings: &[(KeyDesc, Action)],
    mut text: Option<&mut TextRenderer>,
) -> (Vec<(&'static str, RectPx)>, Vec<RowRects>, u32) {
    let groups = filtered_items(&panel_state.search.text);
    let hdr_h = (24.0 * scale).round() as u32;
    let row_h = (32.0 * scale).round() as u32;
    let scroll = panel_state.scroll_px.round() as i32;
    let mut y_off: i32 = 0;
    let mut headers = Vec::with_capacity(groups.len());
    let mut rows = Vec::new();
    for (grp, acts) in groups {
        let ry = area.y as i32 + y_off - scroll;
        if ry >= 0 {
            headers.push((grp.label(), RectPx { x: area.x, y: ry as u32, w: area.w, h: hdr_h }));
        }
        y_off += hdr_h as i32 + (2.0 * scale).round() as i32;
        for action in acts {
            let ry = area.y as i32 + y_off - scroll;
            if ry >= 0 {
                rows.push(layout_one_row(
                    panel_state,
                    action,
                    RectPx { x: area.x, y: ry as u32, w: area.w, h: row_h },
                    scale,
                    bindings,
                    text.as_deref_mut(),
                ));
            }
            y_off += row_h as i32;
        }
    }
    (headers, rows, y_off.max(0) as u32)
}

fn layout_one_row(
    panel_state: &ShortcutsPanel,
    action: Action,
    row: RectPx,
    scale: f64,
    bindings: &[(KeyDesc, Action)],
    mut text: Option<&mut TextRenderer>,
) -> RowRects {
    let keys = keymap::shortcuts_for(bindings, action);
    let differs = keymap::action_differs(bindings, action);
    let chip_h = (22.0 * scale).round() as u32;
    let chip_y = row.y + (row.h.saturating_sub(chip_h)) / 2;
    let chip_pad = (14.0 * scale).round() as u32;
    let gap = (6.0 * scale).round() as u32;
    let reset_w = (44.0 * scale).round() as u32;
    let right_limit = if differs { row.x + row.w - reset_w - gap } else { row.x + row.w };
    let label_w = (176.0 * scale).round() as u32;
    let mut cx = row.x + label_w + (10.0 * scale).round() as u32;
    if keys.is_empty() && panel_state.capture != Some(CaptureTarget::Add(action)) {
        cx += (38.0 * scale).round() as u32;
    }

    let mut chips = Vec::with_capacity(keys.len());
    let px = (11.5 * scale) as f32;
    for (i, &kd) in keys.iter().enumerate() {
        let label = if panel_state.capture == Some(CaptureTarget::Edit(action, i)) {
            "Press the new shortcut...".to_string()
        } else {
            keymap::format_chip(kd)
        };
        let cw = measure_text(&mut text, &label, px) + chip_pad;
        let w = cw.min(right_limit.saturating_sub(cx));
        chips.push(RectPx { x: cx, y: chip_y, w: w.max(20), h: chip_h });
        cx += w + gap;
    }

    let add_label = if panel_state.capture == Some(CaptureTarget::Add(action)) {
        "Press the new shortcut..."
    } else {
        "+"
    };
    let add_w = (measure_text(&mut text, add_label, px) + (12.0 * scale).round() as u32).max((22.0 * scale).round() as u32);
    let add_btn = (cx + 12 <= right_limit).then_some(RectPx {
        x: cx,
        y: chip_y,
        w: add_w.min(right_limit.saturating_sub(cx)),
        h: chip_h,
    });
    let reset_btn = differs.then_some(RectPx { x: row.x + row.w - reset_w, y: chip_y, w: reset_w, h: chip_h });
    RowRects { action, row, chips, add_btn, reset_btn }
}

fn measure_text(text: &mut Option<&mut TextRenderer>, s: &str, px: f32) -> u32 {
    match text.as_deref_mut() {
        Some(tr) => tr.measure_text(s, px).0,
        None => (s.chars().count() as f32 * px * 0.56).round() as u32,
    }
}

fn hit_test_hover(g: &PanelGeometry, cx: f64, cy: f64) -> Option<HoverTarget> {
    if !g.panel.contains(cx, cy) {
        return None;
    }
    if g.close_btn.contains(cx, cy) {
        return Some(HoverTarget::Close);
    }
    if g.replace_btn.is_some_and(|r| r.contains(cx, cy)) {
        return Some(HoverTarget::ReplaceBtn);
    }
    if g.cancel_btn.is_some_and(|r| r.contains(cx, cy)) {
        return Some(HoverTarget::CancelBtn);
    }
    if g.reset_all_btn.contains(cx, cy) {
        return Some(HoverTarget::ResetAll);
    }
    if !g.list_area.contains(cx, cy) {
        return None;
    }
    for row in &g.rows {
        for (i, r) in row.chips.iter().enumerate() {
            if r.contains(cx, cy) {
                return Some(HoverTarget::Chip(row.action, i));
            }
        }
        if row.add_btn.is_some_and(|r| r.contains(cx, cy)) {
            return Some(HoverTarget::Add(row.action));
        }
        if row.reset_btn.is_some_and(|r| r.contains(cx, cy)) {
            return Some(HoverTarget::RowReset(row.action));
        }
    }
    None
}

fn draw_scrollbar(
    buf: &mut [u32],
    win_w: u32,
    win_h: u32,
    scale: f64,
    la: RectPx,
    scroll_px: f32,
    total_h: u32,
) {
    if total_h <= la.h || la.h < 20 {
        return;
    }
    let bar_w = (5.0 * scale).round().max(3.0) as u32;
    let bar_x = la.x + la.w + (3.0 * scale).round() as u32;
    fill_rect(buf, win_w, win_h, bar_x, la.y, bar_w, la.h, 0x001D_1D1D);
    let thumb_h = ((la.h as f32 * la.h as f32 / total_h as f32).round() as u32).max((24.0 * scale) as u32).min(la.h);
    let max_s = (total_h - la.h) as f32;
    let frac = if max_s > 0.0 { scroll_px / max_s } else { 0.0 };
    let thumb_y = la.y + (frac * (la.h - thumb_h) as f32).round() as u32;
    toolpanel::fill_rounded_rect(buf, win_w, win_h, RectPx { x: bar_x, y: thumb_y, w: bar_w, h: thumb_h }, 2.0, 0x0058_5858);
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
    use crate::keys::KeyPattern;

    #[test]
    fn filter_by_action_name_hides_empty_groups() {
        let all = filtered_items("");
        assert_eq!(all.len(), 8);
        let rot = filtered_items("rotate");
        assert_eq!(rot.len(), 1);
        assert_eq!(rot[0].0, ActionGroup::View);
        assert_eq!(rot[0].1, vec![Action::RotateLeft, Action::RotateRight]);
        assert!(filtered_items("no_such_command_xyz").is_empty());
    }

    #[test]
    fn panel_reset_all_and_capture_state_work() {
        let mut panel = ShortcutsPanel::new();
        let mut bindings = default_table();
        let new_key = KeyDesc::new(KeyPattern::Char('k'), true, false, false);

        // Capture a conflicting shortcut (Ctrl+S -> OpenFile conflicts with Save).
        panel.capture = Some(CaptureTarget::Edit(Action::OpenFile, 0));
        let ctrl_s = KeyDesc::new(KeyPattern::Char('s'), true, false, false);
        assert_eq!(panel.apply_captured_key(CaptureTarget::Edit(Action::OpenFile, 0), ctrl_s, &mut bindings), PanelEvent::Redraw);
        assert!(matches!(panel.conflict, Some(PendingConflict::SetShortcut { target: Action::OpenFile, other: Action::Save, .. })));

        // Confirm conflict replace removes it from Save.
        if let Some(conf) = panel.conflict {
            assert_eq!(panel.confirm_conflict(conf, &mut bindings), PanelEvent::Changed);
        }
        assert_eq!(keymap::shortcuts_for(&bindings, Action::OpenFile), vec![ctrl_s]);
        assert!(keymap::shortcuts_for(&bindings, Action::Save).is_empty());

        // Set non-conflicting key then Reset all with two-click confirmation.
        assert_eq!(panel.apply_captured_key(CaptureTarget::Add(Action::Save), new_key, &mut bindings), PanelEvent::Changed);
        assert_eq!(keymap::shortcuts_for(&bindings, Action::Save), vec![new_key]);
        assert_eq!(panel.handle_reset_all_click(&mut bindings), PanelEvent::Redraw);
        assert!(panel.confirm_reset_all);
        assert_eq!(panel.handle_reset_all_click(&mut bindings), PanelEvent::Changed);
        assert_eq!(bindings, default_table());
    }

    #[test]
    fn geometry_cache_hits_on_hover_and_invalidates_on_state_changes() {
        let mut panel = ShortcutsPanel::new();
        let mut bindings = default_table();
        let mut buf = vec![0u32; 1280 * 800];

        panel.draw(&mut buf, 1280, 800, 1.0, &bindings, None);
        let k0 = panel.cached_geom.as_ref().unwrap().key.clone();

        // Repeated mouse moves with unchanged layout inputs reuse cached geometry.
        let _ = panel.on_mouse_move(640.0, 200.0, 1280, 800, 1.0, &bindings, None);
        let k1 = panel.cached_geom.as_ref().unwrap().key.clone();
        assert_eq!(k0, k1);

        // Scroll invalidates key.
        assert!(panel.on_wheel(-2.0, 1280, 800, 1.0, &bindings));
        panel.draw(&mut buf, 1280, 800, 1.0, &bindings, None);
        let k2 = panel.cached_geom.as_ref().unwrap().key.clone();
        assert_ne!(k1, k2);

        // Search invalidates key.
        panel.search.set_text("zoom");
        panel.draw(&mut buf, 1280, 800, 1.0, &bindings, None);
        let k3 = panel.cached_geom.as_ref().unwrap().key.clone();
        assert_ne!(k2, k3);
        assert!(!panel.cached_geom.as_ref().unwrap().geom.rows.is_empty());

        // Bindings mutation bumps generation and invalidates key.
        let gen_before = panel.bindings_generation;
        let new_key = KeyDesc::new(KeyPattern::Char('j'), true, true, false);
        assert_eq!(panel.apply_captured_key(CaptureTarget::Add(Action::ZoomIn), new_key, &mut bindings), PanelEvent::Changed);
        assert_eq!(panel.bindings_generation, gen_before + 1);
        panel.draw(&mut buf, 1280, 800, 1.0, &bindings, None);
        let k4 = panel.cached_geom.as_ref().unwrap().key.clone();
        assert_ne!(k3, k4);
    }
}
