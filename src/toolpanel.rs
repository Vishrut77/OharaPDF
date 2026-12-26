use crate::annot::{AnnotKind, Color};
use crate::ink::{self, MAX_PEN_THICKNESS, MIN_PEN_THICKNESS};
use crate::text::TextRenderer;
use crate::toolbar::{self, RectPx};

pub const ACCENT_COLOR: u32 = 0x006A_9EFF;
const PANEL_BG: u32 = 0x0024_2424;
const PANEL_BORDER: u32 = 0x0048_4848;
const SURFACE_ALT: u32 = 0x002F_2F2F;
const HOVER_BG: u32 = 0x0036_475E;
const TEXT_MAIN: u32 = 0x00EC_ECEC;
const TEXT_MUTED: u32 = 0x00B0_B0B0;
const SEP_COLOR: u32 = 0x003D_3D3D;
const TRACK_BG: u32 = 0x0017_1717;
const KNOB_COLOR: u32 = 0x00F4_F4F4;
const PREVIEW_BG: u32 = 0x00F4_F4F4;
const PREVIEW_INK: u32 = 0x001E_1E1E;

pub const MARKER_TOOLS: [(AnnotKind, &str); 4] = [
    (AnnotKind::Highlight, "Highlight"),
    (AnnotKind::Underline, "Underline"),
    (AnnotKind::StrikeOut, "Strike"),
    (AnnotKind::Squiggly, "Wavy"),
];

pub const THICKNESS_PRESETS: [f32; 5] = [1.0, 2.0, 4.0, 8.0, 14.0];

/// Original 8x4 palette: row 1 neutrals, row 2 vivid, row 3 medium, row 4 pastel.
pub const PALETTE_32: [Color; 32] = [
    // Row 1: neutrals (black -> white)
    Color::rgb(20, 20, 20),
    Color::rgb(52, 52, 52),
    Color::rgb(88, 88, 88),
    Color::rgb(126, 126, 126),
    Color::rgb(164, 164, 164),
    Color::rgb(200, 200, 200),
    Color::rgb(232, 232, 232),
    Color::rgb(255, 255, 255),
    // Row 2: vivid
    Color::rgb(255, 224, 51),
    Color::rgb(255, 122, 26),
    Color::rgb(230, 57, 70),
    Color::rgb(214, 51, 132),
    Color::rgb(124, 58, 237),
    Color::rgb(37, 99, 235),
    Color::rgb(8, 145, 178),
    Color::rgb(22, 163, 74),
    // Row 3: medium
    Color::rgb(214, 162, 36),
    Color::rgb(194, 94, 40),
    Color::rgb(176, 58, 58),
    Color::rgb(156, 60, 114),
    Color::rgb(91, 70, 168),
    Color::rgb(59, 110, 181),
    Color::rgb(38, 130, 142),
    Color::rgb(59, 133, 80),
    // Row 4: pastel
    Color::rgb(255, 242, 166),
    Color::rgb(255, 212, 179),
    Color::rgb(255, 194, 205),
    Color::rgb(226, 204, 255),
    Color::rgb(194, 216, 255),
    Color::rgb(188, 235, 242),
    Color::rgb(191, 240, 206),
    Color::rgb(236, 224, 198),
];

/// Which toolbar tool opened the shared floating panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelKind {
    Marker,
    Pen,
}

/// Snapshot passed to `ToolPanelState` for layout, hit testing, and drawing.
#[derive(Clone, Copy)]
pub struct PanelView<'a> {
    pub kind: PanelKind,
    pub tool: AnnotKind,
    pub color: Color,
    pub tool_colors: [Color; 4],
    pub thickness: f32,
    pub mark_text_only: bool,
    pub recent: &'a [Color],
}

/// Interactive result returned on a panel mouse press.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PanelHit {
    Outside,
    Inside,
    SelectTool(AnnotKind),
    Color(Color),
    CustomColor,
    Thickness(f32),
    ToggleMarkTextOnly,
}

#[derive(Clone, Copy)]
struct PanelLayout {
    panel: RectPx,
    title: RectPx,
    tabs: Option<[RectPx; 4]>,
    recent_label: RectPx,
    recent: [RectPx; 6],
    grid: [RectPx; 32],
    custom_btn: RectPx,
    thick_label: Option<RectPx>,
    track: Option<RectPx>,
    presets: Option<[RectPx; 5]>,
    preview: RectPx,
    toggle_row: Option<RectPx>,
    toggle_box: Option<RectPx>,
}

/// Shared dark rounded popup panel state for Marker and Pen controls.
#[derive(Default)]
pub struct ToolPanelState {
    open: Option<PanelKind>,
    anchor: (i32, i32),
    dragging_slider: bool,
    hover_tab: Option<usize>,
    hover_recent: Option<usize>,
    hover_swatch: Option<usize>,
    hover_custom: bool,
    hover_preset: Option<usize>,
    hover_toggle: bool,
}

impl ToolPanelState {
    pub fn open_kind(&self) -> Option<PanelKind> {
        self.open
    }

    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    pub fn hovered_tool_tab(&self, win_w: u32, win_h: u32, scale: f64, view: PanelView<'_>) -> Option<(AnnotKind, RectPx)> {
        if self.open != Some(view.kind) || view.kind != PanelKind::Marker {
            return None;
        }
        let idx = self.hover_tab?;
        let l = compute_layout(self.anchor, win_w, win_h, scale, view);
        let tabs = l.tabs?;
        Some((MARKER_TOOLS[idx].0, tabs[idx]))
    }

    #[cfg(test)]
    pub fn is_dragging_slider(&self) -> bool {
        self.dragging_slider
    }

    pub fn open_at(&mut self, kind: PanelKind, x: i32, y: i32) {
        self.open = Some(kind);
        self.anchor = (x, y);
        self.clear_transient();
    }

    pub fn close(&mut self) {
        self.open = None;
        self.clear_transient();
    }

    pub fn on_mouse_up(&mut self) {
        self.dragging_slider = false;
    }

    pub fn clear_hover(&mut self) -> bool {
        let had = self.hover_tab.is_some()
            || self.hover_recent.is_some()
            || self.hover_swatch.is_some()
            || self.hover_custom
            || self.hover_preset.is_some()
            || self.hover_toggle;
        self.hover_tab = None;
        self.hover_recent = None;
        self.hover_swatch = None;
        self.hover_custom = false;
        self.hover_preset = None;
        self.hover_toggle = false;
        had
    }

    fn clear_transient(&mut self) {
        self.dragging_slider = false;
        self.hover_tab = None;
        self.hover_recent = None;
        self.hover_swatch = None;
        self.hover_custom = false;
        self.hover_preset = None;
        self.hover_toggle = false;
    }

    pub fn on_mouse_down(
        &mut self,
        mx: f64,
        my: f64,
        win_w: u32,
        win_h: u32,
        scale: f64,
        view: PanelView<'_>,
    ) -> PanelHit {
        if self.open != Some(view.kind) {
            return PanelHit::Outside;
        }
        let l = compute_layout(self.anchor, win_w, win_h, scale, view);
        if !l.panel.contains(mx, my) {
            return PanelHit::Outside;
        }
        if let Some(tabs) = &l.tabs {
            for (i, r) in tabs.iter().enumerate() {
                if r.contains(mx, my) {
                    return PanelHit::SelectTool(MARKER_TOOLS[i].0);
                }
            }
        }
        for (i, r) in l.recent.iter().enumerate() {
            if r.contains(mx, my) {
                if let Some(&col) = view.recent.get(i) {
                    return PanelHit::Color(col);
                }
                return PanelHit::Inside;
            }
        }
        for (i, r) in l.grid.iter().enumerate() {
            if r.contains(mx, my) {
                return PanelHit::Color(PALETTE_32[i]);
            }
        }
        if l.custom_btn.contains(mx, my) {
            return PanelHit::CustomColor;
        }
        if let Some(presets) = l.presets {
            for (i, r) in presets.iter().enumerate() {
                if r.contains(mx, my) {
                    return PanelHit::Thickness(THICKNESS_PRESETS[i]);
                }
            }
        }
        if let Some(track) = l.track {
            if expanded_rect(track, (6.0 * scale).round() as u32).contains(mx, my) {
                self.dragging_slider = true;
                return PanelHit::Thickness(thickness_from_x(track, mx));
            }
        }
        if l.toggle_row.is_some_and(|r| r.contains(mx, my)) {
            return PanelHit::ToggleMarkTextOnly;
        }
        PanelHit::Inside
    }

    pub fn on_mouse_move(
        &mut self,
        mx: f64,
        my: f64,
        win_w: u32,
        win_h: u32,
        scale: f64,
        view: PanelView<'_>,
    ) -> (bool, Option<f32>) {
        if self.open != Some(view.kind) {
            return (false, None);
        }
        let l = compute_layout(self.anchor, win_w, win_h, scale, view);
        if self.dragging_slider {
            if let Some(track) = l.track {
                return (true, Some(thickness_from_x(track, mx)));
            }
            self.dragging_slider = false;
        }
        let ht = l.tabs.and_then(|ts| ts.iter().position(|r| r.contains(mx, my)));
        let hr = l.recent.iter().position(|r| r.contains(mx, my)).filter(|&i| i < view.recent.len());
        let hs = l.grid.iter().position(|r| r.contains(mx, my));
        let hc = l.custom_btn.contains(mx, my);
        let hp = l.presets.and_then(|ps| ps.iter().position(|r| r.contains(mx, my)));
        let hg = l.toggle_row.is_some_and(|r| r.contains(mx, my));
        let changed = ht != self.hover_tab
            || hr != self.hover_recent
            || hs != self.hover_swatch
            || hc != self.hover_custom
            || hp != self.hover_preset
            || hg != self.hover_toggle;
        self.hover_tab = ht;
        self.hover_recent = hr;
        self.hover_swatch = hs;
        self.hover_custom = hc;
        self.hover_preset = hp;
        self.hover_toggle = hg;
        (changed, None)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &self,
        buf: &mut [u32],
        win_w: u32,
        win_h: u32,
        scale: f64,
        view: PanelView<'_>,
        mut text: Option<&mut TextRenderer>,
    ) {
        if self.open != Some(view.kind) {
            return;
        }
        let l = compute_layout(self.anchor, win_w, win_h, scale, view);
        let r_panel = (6.0 * scale) as f32;
        fill_rounded_rect_border(buf, win_w, win_h, l.panel, r_panel, PANEL_BG, PANEL_BORDER);

        let title_str = if view.kind == PanelKind::Marker { "Marker" } else { "Pen" };
        if let Some(tr) = text.as_deref_mut() {
            tr.draw_text_in_rect(buf, win_w, win_h, l.title.x as i32, l.title.y as i32, l.title.w, l.title.h, title_str, (13.0 * scale) as f32, TEXT_MAIN, false, false);
        }

        if let Some(tabs) = &l.tabs {
            draw_tool_tabs(buf, win_w, win_h, scale, tabs, view.tool, view.tool_colors, self.hover_tab, text.as_deref_mut());
        }

        draw_recent_section(buf, win_w, win_h, scale, &l, view.color, view.recent, self.hover_recent, text.as_deref_mut());
        draw_palette_section(buf, win_w, win_h, scale, &l, view.color, self.hover_swatch, self.hover_custom, text.as_deref_mut());
        if view.kind == PanelKind::Pen {
            draw_thickness_section(buf, win_w, win_h, scale, &l, view.thickness, self.hover_preset, text.as_deref_mut());
        }
        draw_preview_box(buf, win_w, win_h, scale, l.preview, view, text.as_deref_mut());

        if let (Some(row), Some(chk)) = (l.toggle_row, l.toggle_box) {
            draw_mark_text_toggle(buf, win_w, win_h, scale, row, chk, view.mark_text_only, self.hover_toggle, text.as_deref_mut());
        }
    }
}

fn compute_layout(anchor: (i32, i32), win_w: u32, win_h: u32, scale: f64, view: PanelView<'_>) -> PanelLayout {
    let s = |v: f64| (v * scale).round().max(1.0) as u32;
    let pad = s(9.0);
    let sw = s(20.0).max(14);
    let gap = s(4.0);
    let inner_w = 8 * sw + 7 * gap;
    let panel_w = inner_w + 2 * pad;

    let mut y_rel = pad;
    let title = RectPx { x: pad, y: y_rel, w: inner_w, h: s(18.0) };
    y_rel += s(22.0);

    let tabs_rel = (view.kind == PanelKind::Marker).then(|| {
        let tw = (inner_w - 3 * gap) / 4;
        let th = s(30.0);
        let arr = [0, 1, 2, 3].map(|i| RectPx { x: pad + i as u32 * (tw + gap), y: y_rel, w: tw, h: th });
        y_rel += th + s(8.0);
        arr
    });

    let recent_label = RectPx { x: pad, y: y_rel, w: inner_w, h: s(15.0) };
    y_rel += s(17.0);
    let r_gap = s(5.0);
    let recent_rel = [0, 1, 2, 3, 4, 5].map(|i| RectPx { x: pad + i as u32 * (sw + r_gap), y: y_rel, w: sw, h: sw });
    y_rel += sw + s(8.0);

    let mut grid_rel = [RectPx { x: 0, y: 0, w: sw, h: sw }; 32];
    for (idx, slot) in grid_rel.iter_mut().enumerate() {
        let row = (idx / 8) as u32;
        let col = (idx % 8) as u32;
        *slot = RectPx { x: pad + col * (sw + gap), y: y_rel + row * (sw + gap), w: sw, h: sw };
    }
    y_rel += 4 * sw + 3 * gap + s(6.0);
    let custom_rel = RectPx { x: pad, y: y_rel, w: inner_w, h: s(23.0) };
    y_rel += s(23.0) + s(9.0);

    let (thick_label_rel, track_rel, presets_rel) = if view.kind == PanelKind::Pen {
        let lbl = RectPx { x: pad, y: y_rel, w: inner_w, h: s(16.0) };
        y_rel += s(18.0);
        let trk = RectPx { x: pad, y: y_rel, w: inner_w, h: s(14.0) };
        y_rel += s(16.0);
        let pw = (inner_w - 4 * gap) / 5;
        let ph = s(22.0);
        let ps = [0, 1, 2, 3, 4].map(|i| RectPx { x: pad + i as u32 * (pw + gap), y: y_rel, w: pw, h: ph });
        y_rel += ph + s(8.0);
        (Some(lbl), Some(trk), Some(ps))
    } else {
        (None, None, None)
    };

    let prev_h = s(36.0);
    let preview_rel = RectPx { x: pad, y: y_rel, w: inner_w, h: prev_h };
    y_rel += prev_h;

    let (toggle_row_rel, toggle_box_rel) = if view.kind == PanelKind::Marker && view.tool == AnnotKind::Highlight {
        y_rel += s(8.0);
        let rh = s(22.0);
        let box_sz = s(15.0);
        let r = RectPx { x: pad, y: y_rel, w: inner_w, h: rh };
        let b = RectPx { x: pad, y: y_rel + (rh.saturating_sub(box_sz)) / 2, w: box_sz, h: box_sz };
        y_rel += rh;
        (Some(r), Some(b))
    } else {
        (None, None)
    };
    let panel_h = y_rel + pad;

    let px = anchor.0.clamp(0, win_w.saturating_sub(panel_w) as i32) as u32;
    let py = anchor.1.clamp(0, win_h.saturating_sub(panel_h) as i32) as u32;
    let shift = |r: RectPx| RectPx { x: px + r.x, y: py + r.y, w: r.w, h: r.h };

    PanelLayout {
        panel: RectPx { x: px, y: py, w: panel_w, h: panel_h },
        title: shift(title),
        tabs: tabs_rel.map(|ts| ts.map(shift)),
        recent_label: shift(recent_label),
        recent: recent_rel.map(shift),
        grid: grid_rel.map(shift),
        custom_btn: shift(custom_rel),
        thick_label: thick_label_rel.map(shift),
        track: track_rel.map(shift),
        presets: presets_rel.map(|ps| ps.map(shift)),
        preview: shift(preview_rel),
        toggle_row: toggle_row_rel.map(shift),
        toggle_box: toggle_box_rel.map(shift),
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_tool_tabs(
    buf: &mut [u32],
    win_w: u32,
    win_h: u32,
    scale: f64,
    tabs: &[RectPx; 4],
    active: AnnotKind,
    tool_colors: [Color; 4],
    hover: Option<usize>,
    mut text: Option<&mut TextRenderer>,
) {
    let rad = (5.0 * scale) as f32;
    let bar_h = (2.5 * scale).round().max(2.0) as u32;
    for (i, &r) in tabs.iter().enumerate() {
        let (kind, _) = MARKER_TOOLS[i];
        let is_act = kind == active;
        let bg = if is_act { SURFACE_ALT } else if hover == Some(i) { HOVER_BG } else { 0x0029_2929 };
        let border = if is_act { PANEL_BORDER } else { SEP_COLOR };
        fill_rounded_rect_border(buf, win_w, win_h, r, rad, bg, border);
        let icon_r = RectPx { x: r.x, y: r.y + 1, w: r.w, h: r.h.saturating_sub(bar_h + 2) };
        toolbar::draw_letter_tool_icon(buf, win_w, win_h, scale, icon_r, kind, tool_colors[i].to_rgb_u32(), 0x00FF_FFFF, text.as_deref_mut());
        if is_act {
            fill_rect(buf, win_w, win_h, r.x + 4, r.y + r.h.saturating_sub(bar_h + 1), r.w.saturating_sub(8), bar_h, ACCENT_COLOR);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_recent_section(
    buf: &mut [u32],
    win_w: u32,
    win_h: u32,
    scale: f64,
    l: &PanelLayout,
    active: Color,
    recent: &[Color],
    hover: Option<usize>,
    text: Option<&mut TextRenderer>,
) {
    if let Some(tr) = text {
        tr.draw_text_in_rect(buf, win_w, win_h, l.recent_label.x as i32, l.recent_label.y as i32, l.recent_label.w, l.recent_label.h, "Recent", (11.5 * scale) as f32, TEXT_MUTED, false, false);
    }
    let rad = (5.0 * scale) as f32;
    for (i, &r) in l.recent.iter().enumerate() {
        if let Some(&col) = recent.get(i) {
            draw_swatch_tile(buf, win_w, win_h, scale, r, rad, col, col == active, hover == Some(i));
        } else {
            stroke_rounded_rect_ring(buf, win_w, win_h, r, rad, 1.0, SEP_COLOR);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_palette_section(
    buf: &mut [u32],
    win_w: u32,
    win_h: u32,
    scale: f64,
    l: &PanelLayout,
    active: Color,
    hover_swatch: Option<usize>,
    hover_custom: bool,
    text: Option<&mut TextRenderer>,
) {
    let rad = (5.0 * scale) as f32;
    for (i, &r) in l.grid.iter().enumerate() {
        let col = PALETTE_32[i];
        draw_swatch_tile(buf, win_w, win_h, scale, r, rad, col, col == active, hover_swatch == Some(i));
    }
    let bg = if hover_custom { HOVER_BG } else { SURFACE_ALT };
    fill_rounded_rect_border(buf, win_w, win_h, l.custom_btn, rad, bg, PANEL_BORDER);
    if let Some(tr) = text {
        tr.draw_text_in_rect(buf, win_w, win_h, l.custom_btn.x as i32, l.custom_btn.y as i32, l.custom_btn.w, l.custom_btn.h, "+ Custom", (12.0 * scale) as f32, TEXT_MAIN, true, false);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_swatch_tile(
    buf: &mut [u32],
    win_w: u32,
    win_h: u32,
    scale: f64,
    r: RectPx,
    rad: f32,
    col: Color,
    selected: bool,
    hovered: bool,
) {
    let fill = col.to_rgb_u32();
    let outer = if selected { ACCENT_COLOR } else if hovered { 0x00A8_C6FA } else { PANEL_BORDER };
    fill_rounded_rect_border(buf, win_w, win_h, r, rad, fill, outer);
    if selected && r.w > 6 && r.h > 6 {
        let inset = (2.0 * scale).round().max(2.0) as u32;
        let inner_r = RectPx {
            x: r.x + inset,
            y: r.y + inset,
            w: r.w - inset * 2,
            h: r.h - inset * 2,
        };
        stroke_rounded_rect_ring(buf, win_w, win_h, inner_r, (rad - 1.5).max(1.0), (2.0 * scale).max(1.5) as f32, 0x00FF_FFFF);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_thickness_section(
    buf: &mut [u32],
    win_w: u32,
    win_h: u32,
    scale: f64,
    l: &PanelLayout,
    thickness: f32,
    hover_preset: Option<usize>,
    text: Option<&mut TextRenderer>,
) {
    let (Some(thick_label), Some(track), Some(presets)) = (l.thick_label, l.track, l.presets) else {
        return;
    };
    if let Some(tr) = text {
        let px = (12.0 * scale) as f32;
        tr.draw_text_in_rect(buf, win_w, win_h, thick_label.x as i32, thick_label.y as i32, thick_label.w, thick_label.h, "Thickness", px, TEXT_MAIN, false, false);
        let val = format!("{thickness:.1} pt");
        let (vw, _) = tr.measure_text(&val, px);
        let vx = (thick_label.x + thick_label.w).saturating_sub(vw);
        tr.draw_text_in_rect(buf, win_w, win_h, vx as i32, thick_label.y as i32, vw + 2, thick_label.h, &val, px, TEXT_MUTED, false, false);
    }

    let line_h = (4.0 * scale).round().max(2.0) as u32;
    let line_y = track.y + track.h.saturating_sub(line_h) / 2;
    fill_rect(buf, win_w, win_h, track.x, line_y, track.w, line_h, TRACK_BG);
    let t = slider_fraction(thickness);
    let fill_w = (t * track.w as f32).round() as u32;
    fill_rect(buf, win_w, win_h, track.x, line_y, fill_w, line_h, ACCENT_COLOR);

    let knob_r = (5.5 * scale).max(4.0) as f32;
    let kx = track.x as f32 + t * track.w.saturating_sub(1) as f32;
    let ky = track.y as f32 + track.h as f32 * 0.5;
    draw_aa_disc(buf, win_w, win_h, kx, ky, knob_r, KNOB_COLOR);

    let rad = (4.0 * scale) as f32;
    let dot_rads = [1.8, 2.8, 4.0, 5.2, 6.5];
    for (i, &pr) in presets.iter().enumerate() {
        let active = (thickness - THICKNESS_PRESETS[i]).abs() < 0.26;
        let bg = if hover_preset == Some(i) { HOVER_BG } else { SURFACE_ALT };
        let border = if active { ACCENT_COLOR } else { PANEL_BORDER };
        fill_rounded_rect_border(buf, win_w, win_h, pr, rad, bg, border);
        let dc = if active { 0x00FF_FFFF } else { TEXT_MAIN };
        draw_aa_disc(buf, win_w, win_h, pr.x as f32 + pr.w as f32 * 0.5, pr.y as f32 + pr.h as f32 * 0.5, (dot_rads[i] * scale as f32).max(1.2), dc);
    }
}

fn draw_preview_box(
    buf: &mut [u32],
    win_w: u32,
    win_h: u32,
    scale: f64,
    r: RectPx,
    view: PanelView<'_>,
    mut text: Option<&mut TextRenderer>,
) {
    fill_rounded_rect_border(buf, win_w, win_h, r, (5.0 * scale) as f32, PREVIEW_BG, PANEL_BORDER);
    if r.w <= 6 || r.h <= 6 {
        return;
    }
    let pad_pt = 12.0f32;
    let rw_pt = (r.w as f32 / scale as f32).max(1.0);
    let rh_pt = (r.h as f32 / scale as f32).max(1.0);
    let col_u32 = view.color.to_rgb_u32();
    if view.kind == PanelKind::Pen {
        let pts = vec![vec![
            (pad_pt, rh_pt * 0.68),
            (rw_pt * 0.35, rh_pt * 0.26),
            (rw_pt * 0.65, rh_pt * 0.74),
            ((rw_pt - pad_pt).max(pad_pt), rh_pt * 0.32),
        ]];
        ink::draw_ink_strokes(buf, win_w, win_h, r.x as i32, r.y as i32, rw_pt, rh_pt, 0, scale as f32, &pts, view.thickness, view.color, false);
        return;
    }
    if view.tool == AnnotKind::Highlight {
        if let Some(tr) = text.as_deref_mut() {
            tr.draw_text_in_rect(buf, win_w, win_h, r.x as i32, r.y as i32, r.w, r.h, "Sample text", (13.0 * scale) as f32, PREVIEW_INK, true, false);
        }
        let bar = vec![vec![(pad_pt, rh_pt * 0.5), ((rw_pt - pad_pt).max(pad_pt), rh_pt * 0.5)]];
        let clamped_w = (view.thickness).min((rh_pt - 4.0).max(2.0));
        ink::draw_ink_strokes(buf, win_w, win_h, r.x as i32, r.y as i32, rw_pt, rh_pt, 0, scale as f32, &bar, clamped_w, view.color, true);
        return;
    }
    if let Some(tr) = text.as_deref_mut() {
        tr.draw_text_in_rect(buf, win_w, win_h, r.x as i32, r.y as i32, r.w, r.h, "Sample", (14.0 * scale) as f32, PREVIEW_INK, true, false);
    }
    let w_px = (view.thickness * scale as f32).round().max(1.0).min(8.0) as i32;
    let x0 = r.x as i32 + (r.w as f32 * 0.30) as i32;
    let x1 = r.x as i32 + (r.w as f32 * 0.70) as i32;
    let y = match view.tool {
        AnnotKind::Underline => r.y as i32 + (r.h as f32 * 0.74) as i32,
        AnnotKind::StrikeOut => r.y as i32 + (r.h as f32 * 0.50) as i32,
        _ => r.y as i32 + (r.h as f32 * 0.76) as i32,
    };
    if view.tool == AnnotKind::Squiggly {
        let amp = (1.6 * scale).round().max(1.0) as i32;
        let step = (3.5 * scale).round().max(2.0) as i32;
        for pair in ink_wavy_pts(x0, y, x1 - x0, amp, step).windows(2) {
            draw_thin_seg(buf, win_w, win_h, pair[0].0, pair[0].1, pair[1].0, pair[1].1, w_px, col_u32);
        }
    } else {
        draw_thin_seg(buf, win_w, win_h, x0, y, x1, y, w_px, col_u32);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_mark_text_toggle(
    buf: &mut [u32],
    win_w: u32,
    win_h: u32,
    scale: f64,
    row: RectPx,
    chk: RectPx,
    checked: bool,
    hover: bool,
    text: Option<&mut TextRenderer>,
) {
    let rad = (3.0 * scale) as f32;
    let (bg, border) = if checked {
        (ACCENT_COLOR, ACCENT_COLOR)
    } else {
        (TRACK_BG, if hover { TEXT_MAIN } else { PANEL_BORDER })
    };
    fill_rounded_rect_border(buf, win_w, win_h, chk, rad, bg, border);
    if checked {
        let x0 = chk.x as i32 + (chk.w as f32 * 0.22) as i32;
        let y0 = chk.y as i32 + (chk.h as f32 * 0.54) as i32;
        let xm = chk.x as i32 + (chk.w as f32 * 0.43) as i32;
        let ym = chk.y as i32 + (chk.h as f32 * 0.76) as i32;
        let x1 = chk.x as i32 + (chk.w as f32 * 0.80) as i32;
        let y1 = chk.y as i32 + (chk.h as f32 * 0.26) as i32;
        let t = (1.8 * scale).round().max(1.0) as i32;
        draw_thin_seg(buf, win_w, win_h, x0, y0, xm, ym, t, 0x00FF_FFFF);
        draw_thin_seg(buf, win_w, win_h, xm, ym, x1, y1, t, 0x00FF_FFFF);
    }
    if let Some(tr) = text {
        let tx = chk.x + chk.w + (8.0 * scale).round() as u32;
        let tw = (row.x + row.w).saturating_sub(tx);
        tr.draw_text_in_rect(buf, win_w, win_h, tx as i32, row.y as i32, tw, row.h, "Mark text only", (12.0 * scale) as f32, TEXT_MAIN, false, false);
    }
}

pub fn slider_fraction(thickness: f32) -> f32 {
    ((thickness - MIN_PEN_THICKNESS) / (MAX_PEN_THICKNESS - MIN_PEN_THICKNESS)).clamp(0.0, 1.0)
}

pub fn thickness_from_x(track: RectPx, mx: f64) -> f32 {
    let w = track.w.max(1) as f64;
    let t = ((mx - track.x as f64) / w).clamp(0.0, 1.0) as f32;
    let raw = MIN_PEN_THICKNESS + t * (MAX_PEN_THICKNESS - MIN_PEN_THICKNESS);
    (raw * 2.0).round() * 0.5
}

pub fn fill_rounded_rect_border(buf: &mut [u32], win_w: u32, win_h: u32, r: RectPx, rad: f32, fill: u32, border: u32) {
    fill_rounded_rect(buf, win_w, win_h, r, rad, border);
    if r.w > 2 && r.h > 2 {
        let inner = RectPx { x: r.x + 1, y: r.y + 1, w: r.w - 2, h: r.h - 2 };
        fill_rounded_rect(buf, win_w, win_h, inner, (rad - 1.0).max(0.0), fill);
    }
}

pub fn fill_rounded_rect(buf: &mut [u32], win_w: u32, win_h: u32, r: RectPx, rad: f32, col: u32) {
    let x1 = (r.x + r.w).min(win_w);
    let y1 = (r.y + r.h).min(win_h);
    let rad = rad.min(r.w as f32 * 0.5).min(r.h as f32 * 0.5).max(0.0);
    for py in r.y..y1 {
        for px in r.x..x1 {
            let sd = rounded_box_sd(px as f32 + 0.5, py as f32 + 0.5, r, rad);
            let a = (0.5 - sd).clamp(0.0, 1.0);
            if a >= 0.999 {
                buf[py as usize * win_w as usize + px as usize] = col;
            } else if a > 0.0 {
                blend_pixel(buf, win_w, px, py, col, a);
            }
        }
    }
}

fn stroke_rounded_rect_ring(buf: &mut [u32], win_w: u32, win_h: u32, r: RectPx, rad: f32, thick: f32, col: u32) {
    let x1 = (r.x + r.w).min(win_w);
    let y1 = (r.y + r.h).min(win_h);
    let rad = rad.min(r.w as f32 * 0.5).min(r.h as f32 * 0.5).max(0.0);
    for py in r.y..y1 {
        for px in r.x..x1 {
            let sd = rounded_box_sd(px as f32 + 0.5, py as f32 + 0.5, r, rad);
            if sd <= 0.5 && sd >= -thick - 0.5 {
                let outer_a = (0.5 - sd).clamp(0.0, 1.0);
                let inner_a = (sd + thick + 0.5).clamp(0.0, 1.0);
                let a = outer_a.min(inner_a);
                if a > 0.0 {
                    blend_pixel(buf, win_w, px, py, col, a);
                }
            }
        }
    }
}

fn rounded_box_sd(px: f32, py: f32, r: RectPx, rad: f32) -> f32 {
    let cx = r.x as f32 + r.w as f32 * 0.5;
    let cy = r.y as f32 + r.h as f32 * 0.5;
    let hx = r.w as f32 * 0.5 - rad;
    let hy = r.h as f32 * 0.5 - rad;
    let qx = (px - cx).abs() - hx;
    let qy = (py - cy).abs() - hy;
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - rad
}

fn ink_wavy_pts(x0: i32, cy: i32, w: i32, amp: i32, step: i32) -> Vec<(i32, i32)> {
    let mut pts = vec![(x0, cy)];
    let mut x = step;
    let mut s = -1;
    while x < w {
        pts.push((x0 + x, cy + s * amp));
        s = -s;
        x += step;
    }
    pts.push((x0 + w, cy + s * amp));
    pts
}

fn draw_thin_seg(buf: &mut [u32], win_w: u32, win_h: u32, x0: i32, y0: i32, x1: i32, y1: i32, thick: i32, col: u32) {
    let steps = (x1 - x0).abs().max((y1 - y0).abs()).max(1);
    let r0 = -(thick / 2);
    let r1 = r0 + thick;
    for i in 0..=steps {
        let px = x0 + (x1 - x0) * i / steps;
        let py = y0 + (y1 - y0) * i / steps;
        for dy in r0..r1 {
            for dx in r0..r1 {
                let xx = px + dx;
                let yy = py + dy;
                if xx >= 0 && (xx as u32) < win_w && yy >= 0 && (yy as u32) < win_h {
                    buf[yy as usize * win_w as usize + xx as usize] = col;
                }
            }
        }
    }
}

fn draw_aa_disc(buf: &mut [u32], win_w: u32, win_h: u32, cx: f32, cy: f32, rad: f32, col: u32) {
    let x0 = (cx - rad - 1.0).floor().max(0.0) as u32;
    let x1 = (cx + rad + 1.0).ceil().min(win_w as f32 - 1.0) as u32;
    let y0 = (cy - rad - 1.0).floor().max(0.0) as u32;
    let y1 = (cy + rad + 1.0).ceil().min(win_h as f32 - 1.0) as u32;
    for py in y0..=y1 {
        for px in x0..=x1 {
            let d = (px as f32 + 0.5 - cx).hypot(py as f32 + 0.5 - cy);
            let alpha = (rad + 0.5 - d).clamp(0.0, 1.0);
            if alpha > 0.0 {
                blend_pixel(buf, win_w, px, py, col, alpha);
            }
        }
    }
}

fn blend_pixel(buf: &mut [u32], win_w: u32, x: u32, y: u32, col: u32, alpha: f32) {
    let idx = y as usize * win_w as usize + x as usize;
    let Some(dst) = buf.get_mut(idx) else { return };
    let sr = ((col >> 16) & 0xFF) as f32;
    let sg = ((col >> 8) & 0xFF) as f32;
    let sb = (col & 0xFF) as f32;
    let dr = ((*dst >> 16) & 0xFF) as f32;
    let dg = ((*dst >> 8) & 0xFF) as f32;
    let db = (*dst & 0xFF) as f32;
    let inv = 1.0 - alpha;
    let r = (dr * inv + sr * alpha).round() as u32;
    let g = (dg * inv + sg * alpha).round() as u32;
    let b = (db * inv + sb * alpha).round() as u32;
    *dst = (r << 16) | (g << 8) | b;
}

fn expanded_rect(r: RectPx, pad: u32) -> RectPx {
    RectPx { x: r.x.saturating_sub(pad), y: r.y.saturating_sub(pad), w: r.w + 2 * pad, h: r.h + 2 * pad }
}

fn fill_rect(buf: &mut [u32], win_w: u32, win_h: u32, x: u32, y: u32, w: u32, h: u32, color: u32) {
    let x1 = (x + w).min(win_w);
    let y1 = (y + h).min(win_h);
    for row in y..y1 {
        let start = row as usize * win_w as usize + x as usize;
        let end = row as usize * win_w as usize + x1 as usize;
        if start < end && end <= buf.len() {
            buf[start..end].fill(color);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_rows_cover_neutrals_vivid_medium_and_pastel() {
        assert_eq!(PALETTE_32[0], Color::rgb(20, 20, 20));
        assert_eq!(PALETTE_32[7], Color::rgb(255, 255, 255));
        for col in 0..7 {
            assert!(PALETTE_32[col].r < PALETTE_32[col + 1].r);
        }
    }

    #[test]
    fn marker_and_pen_panels_handle_tabs_colors_presets_slider_and_toggle() {
        let recent = vec![Color::rgb(255, 224, 51), Color::rgb(20, 20, 20)];
        let view = PanelView {
            kind: PanelKind::Marker,
            tool: AnnotKind::Highlight,
            color: PALETTE_32[8],
            tool_colors: [PALETTE_32[8], PALETTE_32[13], PALETTE_32[10], PALETTE_32[10]],
            thickness: 14.0,
            mark_text_only: true,
            recent: &recent,
        };
        let mut panel = ToolPanelState::default();
        panel.open_at(PanelKind::Marker, 200, 64);
        let l = compute_layout((200, 64), 1200, 900, 1.0, view);

        let tab_wavy = l.tabs.unwrap()[3];
        assert_eq!(
            panel.on_mouse_down(tab_wavy.x as f64 + 4.0, tab_wavy.y as f64 + 4.0, 1200, 900, 1.0, view),
            PanelHit::SelectTool(AnnotKind::Squiggly)
        );
        let r0 = l.recent[1];
        assert_eq!(
            panel.on_mouse_down(r0.x as f64 + 4.0, r0.y as f64 + 4.0, 1200, 900, 1.0, view),
            PanelHit::Color(recent[1])
        );
        let g9 = l.grid[9];
        assert_eq!(
            panel.on_mouse_down(g9.x as f64 + 4.0, g9.y as f64 + 4.0, 1200, 900, 1.0, view),
            PanelHit::Color(PALETTE_32[9])
        );
        assert_eq!(
            panel.on_mouse_down(l.custom_btn.x as f64 + 4.0, l.custom_btn.y as f64 + 4.0, 1200, 900, 1.0, view),
            PanelHit::CustomColor
        );
        // Marker panel has no thickness slider or presets.
        assert!(l.track.is_none());
        assert!(l.presets.is_none());
        let t_row = l.toggle_row.unwrap();
        assert_eq!(
            panel.on_mouse_down(t_row.x as f64 + 4.0, t_row.y as f64 + 4.0, 1200, 900, 1.0, view),
            PanelHit::ToggleMarkTextOnly
        );

        // Pen panel keeps its thickness slider and presets and is taller below custom_btn than Marker.
        let pen_view = PanelView {
            kind: PanelKind::Pen,
            tool: AnnotKind::Ink,
            color: PALETTE_32[0],
            tool_colors: [PALETTE_32[8], PALETTE_32[13], PALETTE_32[10], PALETTE_32[10]],
            thickness: 2.0,
            mark_text_only: true,
            recent: &recent,
        };
        panel.open_at(PanelKind::Pen, 200, 64);
        let lp = compute_layout((200, 64), 1200, 900, 1.0, pen_view);
        assert!(l.preview.y - l.custom_btn.y < lp.preview.y - lp.custom_btn.y);
        let presets = lp.presets.unwrap();
        assert_eq!(
            panel.on_mouse_down(presets[2].x as f64 + 4.0, presets[2].y as f64 + 4.0, 1200, 900, 1.0, pen_view),
            PanelHit::Thickness(THICKNESS_PRESETS[2])
        );
        let track = lp.track.unwrap();
        let hit_slider = panel.on_mouse_down(track.x as f64, track.y as f64 + 3.0, 1200, 900, 1.0, pen_view);
        assert_eq!(hit_slider, PanelHit::Thickness(MIN_PEN_THICKNESS));
        assert!(panel.is_dragging_slider());
        let (_, dragged) = panel.on_mouse_move((track.x + track.w) as f64 + 10.0, track.y as f64, 1200, 900, 1.0, pen_view);
        assert_eq!(dragged, Some(MAX_PEN_THICKNESS));
        panel.on_mouse_up();
        assert!(!panel.is_dragging_slider());
    }
}
