use crate::annot::{AnnotKind, Color};
use crate::icons;
use crate::text::TextRenderer;

pub const ICON_LETTERS: [char; 4] = ['G', 'O', 'O', 'D'];

const TOOLBAR_HEIGHT_PX: f64 = 32.0;
const FONT_SIZE_PX: f64 = 13.0;

const BAR_BG: u32 = 0x0026_2626;
const BAR_BORDER: u32 = 0x001A_1A1A;
const ICON_ENABLED: u32 = 0x00E6_E6E6;
const ICON_DISABLED: u32 = 0x0060_6060;
const TEXT_COLOR: u32 = 0x00E6_E6E6;
const TEXT_DISABLED: u32 = 0x0070_7070;
const BOX_BG: u32 = 0x001A_1A1A;
const BOX_BORDER: u32 = 0x0048_4848;
const BOX_FOCUS_BORDER: u32 = 0x006A_9EFF;
const BOX_SELECT_BG: u32 = 0x002B_579A;
const BTN_ACTIVE_BG: u32 = 0x0038_3838;
const BTN_ACTIVE_BORDER: u32 = 0x006A_9EFF;
const HOVER_BG: u32 = 0x0035_3535;
const CARET_COLOR: u32 = 0x00FFFFFF;

/// Simple integer rectangle in physical pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RectPx {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl RectPx {
    pub const ZERO: Self = Self { x: 0, y: 0, w: 0, h: 0 };

    pub fn contains(&self, px: f64, py: f64) -> bool {
        self.w > 0
            && self.h > 0
            && px >= self.x as f64
            && py >= self.y as f64
            && px < (self.x + self.w) as f64
            && py < (self.y + self.h) as f64
    }
}

/// Logical collapsible toolbar group ordered left-to-right after the main menu button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverflowGroup {
    PrevNext,
    PageJump,
    Zoom,
    Marker,
    Pen,
    Find,
    Rotate,
    Print,
}

/// Positions of all toolbar items, computed independently from drawing.
pub struct ToolbarLayout {
    pub bar: RectPx,
    pub menu_btn: RectPx,
    pub prev_btn: RectPx,
    pub next_btn: RectPx,
    pub page_label: RectPx,
    pub page_box: RectPx,
    pub of_label: RectPx,
    pub zoom_btn: RectPx,
    pub marker_btn: RectPx,
    pub marker_drop_btn: RectPx,
    pub pen_btn: RectPx,
    pub pen_drop_btn: RectPx,
    pub find_btn: RectPx,
    pub web_search_btn: RectPx,
    pub rotate_left_btn: RectPx,
    pub rotate_btn: RectPx,
    pub print_btn: RectPx,
    pub overflow_btn: Option<RectPx>,
    pub overflow_groups: Vec<OverflowGroup>,
}

/// Result of clicking on the toolbar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolbarHit {
    Menu,
    PrevPage,
    NextPage,
    PageBox,
    ZoomMenu,
    Marker,
    MarkerDrop,
    Pen,
    PenDrop,
    Find,
    WebSearch,
    RotateLeft,
    Rotate,
    Print,
    Overflow,
    Background,
    None,
}

/// Editable page-number box state (no animations or blinking).
#[derive(Default)]
pub struct PageBoxState {
    pub focused: bool,
    pub selected_all: bool,
    pub text: String,
}

impl PageBoxState {
    pub fn focus(&mut self, current_page_1based: usize) {
        self.focused = true;
        self.selected_all = true;
        self.text = current_page_1based.to_string();
    }

    pub fn cancel(&mut self) {
        self.focused = false;
        self.selected_all = false;
        self.text.clear();
    }

    pub fn push_digit(&mut self, ch: char) -> bool {
        if !self.focused || !ch.is_ascii_digit() {
            return false;
        }
        if self.selected_all {
            self.text.clear();
            self.selected_all = false;
        }
        if self.text.len() < 8 {
            self.text.push(ch);
            return true;
        }
        false
    }

    pub fn backspace(&mut self) -> bool {
        if !self.focused {
            return false;
        }
        if self.selected_all {
            self.text.clear();
            self.selected_all = false;
            return true;
        }
        self.text.pop().is_some()
    }

    /// Parse entered digits, clamp to `1..=total_pages`, and return a 0-based page index.
    pub fn submit(&mut self, total_pages: usize) -> Option<usize> {
        let raw = std::mem::take(&mut self.text);
        self.focused = false;
        self.selected_all = false;
        if total_pages == 0 || raw.is_empty() {
            return None;
        }
        let parsed = raw.parse::<usize>().unwrap_or(total_pages);
        let clamped = parsed.clamp(1, total_pages);
        Some(clamped - 1)
    }
}

/// What the toolbar needs to draw on a single frame.
pub struct ToolbarInfo {
    pub has_doc: bool,
    pub can_text: bool,
    pub find_open: bool,
    pub page_1based: usize,
    pub page_right_1based: Option<usize>,
    pub total_pages: usize,
    pub zoom_percent: u32,
    pub can_prev: bool,
    pub can_next: bool,
    pub can_annotate: bool,
    pub marker_mode: bool,
    pub marker_tool: AnnotKind,
    pub marker_color: Color,
    pub pen_mode: bool,
    pub pen_color: Color,
    pub overflow_active: bool,
    pub hover: Option<ToolbarHit>,
}

pub fn bar_height(scale: f64) -> u32 {
    (TOOLBAR_HEIGHT_PX * scale).round().max(1.0) as u32
}

struct GroupSpec {
    kind: OverflowGroup,
    pre_gap: u32,
    width: u32,
}

pub fn compute_layout(y_top: u32, win_w: u32, scale: f64) -> ToolbarLayout {
    let h = bar_height(scale);
    let pad = (8.0 * scale).round() as u32;
    let gap = (4.0 * scale).round() as u32;
    let group_gap = (14.0 * scale).round() as u32;
    let tool_gap = (8.0 * scale).round() as u32;
    let drop_gap = (2.0 * scale).round() as u32;
    let btn_w = (26.0 * scale).round() as u32;
    let btn_h = (22.0 * scale).round() as u32;
    let btn_y = y_top + h.saturating_sub(btn_h) / 2;

    let page_lw = (34.0 * scale).round() as u32;
    let box_w = (48.0 * scale).round() as u32;
    let of_w = (54.0 * scale).round() as u32;
    let zoom_w = (62.0 * scale).round() as u32;
    let drop_w = (14.0 * scale).round() as u32;

    let menu_w = btn_w.min(win_w.saturating_sub(pad));
    let menu_btn = RectPx { x: pad.min(win_w), y: btn_y, w: menu_w, h: btn_h };
    let start_x = menu_btn.x + menu_btn.w;

    let specs = [
        GroupSpec { kind: OverflowGroup::PrevNext, pre_gap: group_gap / 2, width: btn_w * 2 + gap },
        GroupSpec { kind: OverflowGroup::PageJump, pre_gap: group_gap / 2, width: page_lw + gap + box_w + gap + of_w },
        GroupSpec { kind: OverflowGroup::Zoom, pre_gap: group_gap, width: zoom_w },
        GroupSpec { kind: OverflowGroup::Marker, pre_gap: group_gap, width: btn_w + drop_gap + drop_w },
        GroupSpec { kind: OverflowGroup::Pen, pre_gap: tool_gap, width: btn_w + drop_gap + drop_w },
        GroupSpec { kind: OverflowGroup::Find, pre_gap: tool_gap, width: btn_w * 2 + gap },
        GroupSpec { kind: OverflowGroup::Rotate, pre_gap: tool_gap, width: btn_w * 2 + gap },
        GroupSpec { kind: OverflowGroup::Print, pre_gap: tool_gap, width: btn_w },
    ];

    let full_end = specs.iter().fold(start_x, |acc, s| acc + s.pre_gap + s.width);
    let visible_n = if full_end + pad <= win_w {
        specs.len()
    } else {
        let mut keep = 0usize;
        let mut cur = start_x;
        for (i, s) in specs.iter().enumerate() {
            let next_end = cur + s.pre_gap + s.width;
            if next_end + tool_gap + btn_w + pad <= win_w {
                cur = next_end;
                keep = i + 1;
            } else {
                break;
            }
        }
        keep
    };

    let mut out = ToolbarLayout {
        bar: RectPx { x: 0, y: y_top, w: win_w, h },
        menu_btn,
        prev_btn: RectPx::ZERO,
        next_btn: RectPx::ZERO,
        page_label: RectPx::ZERO,
        page_box: RectPx::ZERO,
        of_label: RectPx::ZERO,
        zoom_btn: RectPx::ZERO,
        marker_btn: RectPx::ZERO,
        marker_drop_btn: RectPx::ZERO,
        pen_btn: RectPx::ZERO,
        pen_drop_btn: RectPx::ZERO,
        find_btn: RectPx::ZERO,
        web_search_btn: RectPx::ZERO,
        rotate_left_btn: RectPx::ZERO,
        rotate_btn: RectPx::ZERO,
        print_btn: RectPx::ZERO,
        overflow_btn: None,
        overflow_groups: Vec::new(),
    };

    let mut x = start_x;
    for s in &specs[..visible_n] {
        x += s.pre_gap;
        match s.kind {
            OverflowGroup::PrevNext => {
                out.prev_btn = RectPx { x, y: btn_y, w: btn_w, h: btn_h };
                out.next_btn = RectPx { x: x + btn_w + gap, y: btn_y, w: btn_w, h: btn_h };
            }
            OverflowGroup::PageJump => {
                out.page_label = RectPx { x, y: btn_y, w: page_lw, h: btn_h };
                out.page_box = RectPx { x: x + page_lw + gap, y: btn_y, w: box_w, h: btn_h };
                out.of_label = RectPx { x: x + page_lw + gap + box_w + gap, y: btn_y, w: of_w, h: btn_h };
            }
            OverflowGroup::Zoom => {
                out.zoom_btn = RectPx { x, y: btn_y, w: zoom_w, h: btn_h };
            }
            OverflowGroup::Marker => {
                out.marker_btn = RectPx { x, y: btn_y, w: btn_w, h: btn_h };
                out.marker_drop_btn = RectPx { x: x + btn_w + drop_gap, y: btn_y, w: drop_w, h: btn_h };
            }
            OverflowGroup::Pen => {
                out.pen_btn = RectPx { x, y: btn_y, w: btn_w, h: btn_h };
                out.pen_drop_btn = RectPx { x: x + btn_w + drop_gap, y: btn_y, w: drop_w, h: btn_h };
            }
            OverflowGroup::Find => {
                out.find_btn = RectPx { x, y: btn_y, w: btn_w, h: btn_h };
                out.web_search_btn = RectPx { x: x + btn_w + gap, y: btn_y, w: btn_w, h: btn_h };
            }
            OverflowGroup::Rotate => {
                out.rotate_left_btn = RectPx { x, y: btn_y, w: btn_w, h: btn_h };
                out.rotate_btn = RectPx { x: x + btn_w + gap, y: btn_y, w: btn_w, h: btn_h };
            }
            OverflowGroup::Print => out.print_btn = RectPx { x, y: btn_y, w: btn_w, h: btn_h },
        }
        x += s.width;
    }

    if visible_n < specs.len() {
        out.overflow_groups = specs[visible_n..].iter().map(|s| s.kind).collect();
        let ov_x = (x + tool_gap).min(win_w.saturating_sub(btn_w + 2));
        let ov_w = btn_w.min(win_w.saturating_sub(ov_x));
        if ov_w > 4 {
            out.overflow_btn = Some(RectPx { x: ov_x, y: btn_y, w: ov_w, h: btn_h });
        }
    }
    out
}

pub fn hit_test(layout: &ToolbarLayout, x: f64, y: f64) -> ToolbarHit {
    if !layout.bar.contains(x, y) {
        return ToolbarHit::None;
    }
    if layout.menu_btn.contains(x, y) {
        ToolbarHit::Menu
    } else if layout.prev_btn.contains(x, y) {
        ToolbarHit::PrevPage
    } else if layout.next_btn.contains(x, y) {
        ToolbarHit::NextPage
    } else if layout.page_box.contains(x, y) {
        ToolbarHit::PageBox
    } else if layout.zoom_btn.contains(x, y) {
        ToolbarHit::ZoomMenu
    } else if layout.marker_btn.contains(x, y) {
        ToolbarHit::Marker
    } else if layout.marker_drop_btn.contains(x, y) {
        ToolbarHit::MarkerDrop
    } else if layout.pen_btn.contains(x, y) {
        ToolbarHit::Pen
    } else if layout.pen_drop_btn.contains(x, y) {
        ToolbarHit::PenDrop
    } else if layout.find_btn.contains(x, y) {
        ToolbarHit::Find
    } else if layout.web_search_btn.contains(x, y) {
        ToolbarHit::WebSearch
    } else if layout.rotate_left_btn.contains(x, y) {
        ToolbarHit::RotateLeft
    } else if layout.rotate_btn.contains(x, y) {
        ToolbarHit::Rotate
    } else if layout.print_btn.contains(x, y) {
        ToolbarHit::Print
    } else if layout.overflow_btn.is_some_and(|r| r.contains(x, y)) {
        ToolbarHit::Overflow
    } else {
        ToolbarHit::Background
    }
}

#[allow(clippy::too_many_arguments)]
pub fn draw(
    buf: &mut [u32],
    win_w: u32,
    win_h: u32,
    scale: f64,
    layout: &ToolbarLayout,
    info: &ToolbarInfo,
    page_box: &PageBoxState,
    mut text: Option<&mut TextRenderer>,
) {
    let bar_h = layout.bar.h.min(win_h.saturating_sub(layout.bar.y));
    if bar_h == 0 {
        return;
    }
    let light = crate::tabbar::is_light_ui();
    let bar_bg = if light { 0x00FF_FFFF } else { BAR_BG };
    let bar_border = if light { 0x00D5_D9E0 } else { BAR_BORDER };
    let icon_en = if light { 0x001F_2329 } else { ICON_ENABLED };
    let hover_bg = if light { 0x00E8_EAEE } else { HOVER_BG };
    fill_rect(buf, win_w, win_h, 0, layout.bar.y, win_w, bar_h.saturating_sub(1), bar_bg);
    fill_rect(buf, win_w, win_h, 0, layout.bar.y + bar_h - 1, win_w, 1, bar_border);

    let prev_c = if info.can_prev { icon_en } else { ICON_DISABLED };
    let next_c = if info.can_next { icon_en } else { ICON_DISABLED };
    let zoom_c = if info.has_doc { icon_en } else { ICON_DISABLED };
    let rad = (5.0 * scale) as f32;

    if info.hover == Some(ToolbarHit::Menu) {
        icons::fill_aa_rounded_rect(buf, win_w, win_h, layout.menu_btn, rad, hover_bg);
    }
    icons::draw_aa_folder(buf, win_w, win_h, layout.menu_btn, scale, icon_en);
    if layout.prev_btn.w > 0 {
        if info.can_prev && info.hover == Some(ToolbarHit::PrevPage) {
            icons::fill_aa_rounded_rect(buf, win_w, win_h, layout.prev_btn, rad, hover_bg);
        }
        if info.can_next && info.hover == Some(ToolbarHit::NextPage) {
            icons::fill_aa_rounded_rect(buf, win_w, win_h, layout.next_btn, rad, hover_bg);
        }
        draw_nav_triangle(buf, win_w, win_h, layout.prev_btn, scale, true, prev_c);
        draw_nav_triangle(buf, win_w, win_h, layout.next_btn, scale, false, next_c);
    }
    if layout.page_box.w > 0 {
        draw_page_box_bg(buf, win_w, win_h, layout.page_box, info, page_box);
    }
    if layout.zoom_btn.w > 0 {
        if info.has_doc && info.hover == Some(ToolbarHit::ZoomMenu) {
            icons::fill_aa_rounded_rect(buf, win_w, win_h, layout.zoom_btn, rad, HOVER_BG);
        }
        draw_zoom_arrow(buf, win_w, win_h, layout.zoom_btn, scale, zoom_c);
    }
    if layout.marker_btn.w > 0 {
        draw_marker_controls(buf, win_w, win_h, layout, scale, info, text.as_deref_mut());
    }
    if layout.pen_btn.w > 0 {
        draw_pen_controls(buf, win_w, win_h, layout, scale, info);
    }
    if layout.find_btn.w > 0 {
        let find_en = info.has_doc && info.can_text;
        if find_en && info.find_open {
            draw_active_btn_bg(buf, win_w, win_h, layout.find_btn, scale);
        } else if find_en && info.hover == Some(ToolbarHit::Find) {
            icons::fill_aa_rounded_rect(buf, win_w, win_h, layout.find_btn, rad, hover_bg);
        }
        icons::draw_aa_search(buf, win_w, win_h, layout.find_btn, scale, if find_en { icon_en } else { ICON_DISABLED });
    }
    if layout.web_search_btn.w > 0 {
        let ws_en = info.has_doc && info.can_text;
        if ws_en && info.hover == Some(ToolbarHit::WebSearch) {
            icons::fill_aa_rounded_rect(buf, win_w, win_h, layout.web_search_btn, rad, hover_bg);
        }
        icons::draw_aa_web_search(
            buf,
            win_w,
            win_h,
            layout.web_search_btn,
            scale,
            if ws_en { icon_en } else { ICON_DISABLED },
        );
    }
    if layout.rotate_left_btn.w > 0 {
        if info.has_doc && info.hover == Some(ToolbarHit::RotateLeft) {
            icons::fill_aa_rounded_rect(buf, win_w, win_h, layout.rotate_left_btn, rad, hover_bg);
        }
        icons::draw_aa_rotate_left(buf, win_w, win_h, layout.rotate_left_btn, scale, if info.has_doc { icon_en } else { ICON_DISABLED });
    }
    if layout.rotate_btn.w > 0 {
        if info.has_doc && info.hover == Some(ToolbarHit::Rotate) {
            icons::fill_aa_rounded_rect(buf, win_w, win_h, layout.rotate_btn, rad, hover_bg);
        }
        icons::draw_aa_rotate(buf, win_w, win_h, layout.rotate_btn, scale, if info.has_doc { icon_en } else { ICON_DISABLED });
    }
    if layout.print_btn.w > 0 {
        if info.has_doc && info.hover == Some(ToolbarHit::Print) {
            icons::fill_aa_rounded_rect(buf, win_w, win_h, layout.print_btn, rad, hover_bg);
        }
        icons::draw_aa_printer(buf, win_w, win_h, layout.print_btn, scale, if info.has_doc { icon_en } else { ICON_DISABLED });
    }
    if let Some(ov) = layout.overflow_btn {
        if info.overflow_active {
            draw_active_btn_bg(buf, win_w, win_h, ov, scale);
        } else if info.hover == Some(ToolbarHit::Overflow) {
            icons::fill_aa_rounded_rect(buf, win_w, win_h, ov, rad, hover_bg);
        }
        icons::draw_aa_dots(buf, win_w, win_h, ov, scale, icon_en);
    }

    let Some(tr) = text.as_deref_mut() else { return };
    let px = (FONT_SIZE_PX * scale) as f32;
    let label_c = if info.has_doc { if light { 0x001F_2329 } else { TEXT_COLOR } } else { TEXT_DISABLED };
    if layout.page_box.w > 0 {
        draw_text_rect(tr, buf, win_w, win_h, layout.page_label, "Page", px, label_c, false);
        let of_str = if info.has_doc { format!("/ {}", info.total_pages) } else { "/ 0".to_string() };
        draw_text_rect(tr, buf, win_w, win_h, layout.of_label, &of_str, px, label_c, false);
        draw_page_box_text(tr, buf, win_w, win_h, scale, layout.page_box, info, page_box);
    }
    if layout.zoom_btn.w > 0 {
        let zoom_str = if info.has_doc { format!("{}%", info.zoom_percent) } else { "--%".to_string() };
        let arrow_w = (16.0 * scale).round() as u32;
        let zoom_text_r = RectPx {
            x: layout.zoom_btn.x,
            y: layout.zoom_btn.y,
            w: layout.zoom_btn.w.saturating_sub(arrow_w),
            h: layout.zoom_btn.h,
        };
        draw_text_rect(tr, buf, win_w, win_h, zoom_text_r, &zoom_str, px, label_c, true);
    }
}

fn draw_page_box_bg(
    buf: &mut [u32],
    win_w: u32,
    win_h: u32,
    r: RectPx,
    info: &ToolbarInfo,
    state: &PageBoxState,
) {
    let border = if state.focused && info.has_doc { BOX_FOCUS_BORDER } else { BOX_BORDER };
    fill_rect(buf, win_w, win_h, r.x, r.y, r.w, r.h, border);
    if r.w > 2 && r.h > 2 {
        let box_bg = if crate::tabbar::is_light_ui() { 0x00F3_F4F6 } else { BOX_BG };
        fill_rect(buf, win_w, win_h, r.x + 1, r.y + 1, r.w - 2, r.h - 2, box_bg);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_page_box_text(
    tr: &mut TextRenderer,
    buf: &mut [u32],
    win_w: u32,
    win_h: u32,
    scale: f64,
    r: RectPx,
    info: &ToolbarInfo,
    state: &PageBoxState,
) {
    if !info.has_doc || r.w <= 4 || r.h <= 4 {
        return;
    }
    let px = (FONT_SIZE_PX * scale) as f32;
    let inner_x = r.x + 4;
    let inner_w = r.w.saturating_sub(8);
    let content = if state.focused {
        state.text.clone()
    } else if let Some(right) = info.page_right_1based {
        let pair_str = format!("{}-{}", info.page_1based, right);
        if tr.measure_text(&pair_str, px).0 <= inner_w {
            pair_str
        } else {
            info.page_1based.to_string()
        }
    } else {
        info.page_1based.to_string()
    };

    let (tw, _) = tr.measure_text(&content, px);
    let clamped_tw = tw.min(inner_w);

    if state.focused && state.selected_all && clamped_tw > 0 {
        fill_rect(buf, win_w, win_h, inner_x, r.y + 3, clamped_tw, r.h - 6, BOX_SELECT_BG);
    }
    let text_rect = RectPx { x: inner_x, y: r.y + 1, w: inner_w, h: r.h - 2 };
    let txt_c = if crate::tabbar::is_light_ui() { 0x001F_2329 } else { TEXT_COLOR };
    draw_text_rect(tr, buf, win_w, win_h, text_rect, &content, px, txt_c, false);

    if state.focused {
        let caret_x = (inner_x + clamped_tw).min(r.x + r.w - 3);
        let caret_w = (1.5 * scale).round().max(1.0) as u32;
        fill_rect(buf, win_w, win_h, caret_x, r.y + 4, caret_w, r.h - 8, CARET_COLOR);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_text_rect(
    tr: &mut TextRenderer,
    buf: &mut [u32],
    win_w: u32,
    win_h: u32,
    r: RectPx,
    s: &str,
    px: f32,
    color: u32,
    center: bool,
) {
    tr.draw_text_in_rect(buf, win_w, win_h, r.x as i32, r.y as i32, r.w, r.h, s, px, color, center, false);
}

fn draw_nav_triangle(buf: &mut [u32], win_w: u32, win_h: u32, r: RectPx, scale: f64, left: bool, color: u32) {
    let cx = r.x as f32 + r.w as f32 * 0.5;
    let cy = r.y as f32 + r.h as f32 * 0.5;
    let hh = (4.6 * scale as f32).max(3.0);
    let hw = (4.6 * scale as f32).max(3.0) * 0.55;
    let (p0, p1, p2) = if left {
        ((cx - hw, cy), (cx + hw, cy - hh), (cx + hw, cy + hh))
    } else {
        ((cx + hw, cy), (cx - hw, cy - hh), (cx - hw, cy + hh))
    };
    icons::draw_aa_triangle(buf, win_w, win_h, None, p0, p1, p2, color);
}

fn draw_zoom_arrow(buf: &mut [u32], win_w: u32, win_h: u32, r: RectPx, scale: f64, color: u32) {
    let cx = (r.x + r.w) as f32 - (8.0 * scale as f32);
    let cy = r.y as f32 + r.h as f32 * 0.5;
    draw_down_triangle(buf, win_w, win_h, cx, cy, scale, color);
}

fn draw_down_triangle(buf: &mut [u32], win_w: u32, win_h: u32, cx: f32, cy: f32, scale: f64, color: u32) {
    let hw = (3.4 * scale as f32).max(2.2);
    let hh = (2.1 * scale as f32).max(1.5);
    icons::draw_aa_triangle(
        buf,
        win_w,
        win_h,
        None,
        (cx - hw, cy - hh),
        (cx + hw, cy - hh),
        (cx, cy + hh),
        color,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_marker_controls(
    buf: &mut [u32],
    win_w: u32,
    win_h: u32,
    layout: &ToolbarLayout,
    scale: f64,
    info: &ToolbarInfo,
    text: Option<&mut TextRenderer>,
) {
    let r = layout.marker_btn;
    let enabled = info.has_doc && info.can_annotate;
    let rad = (5.0 * scale) as f32;
    let light = crate::tabbar::is_light_ui();
    let hover_bg = if light { 0x00E8_EAEE } else { HOVER_BG };
    let icon_en = if light { 0x001F_2329 } else { ICON_ENABLED };
    if enabled && info.marker_mode {
        draw_active_btn_bg(buf, win_w, win_h, r, scale);
    } else if enabled && info.hover == Some(ToolbarHit::Marker) {
        icons::fill_aa_rounded_rect(buf, win_w, win_h, r, rad, hover_bg);
    }
    let body_c = if enabled { icon_en } else { ICON_DISABLED };
    let letter_c = if enabled { 0x00FF_FFFF } else { ICON_DISABLED };
    let effect_c = if enabled { info.marker_color.to_rgb_u32() } else { ICON_DISABLED };
    draw_letter_tool_icon(buf, win_w, win_h, scale, r, info.marker_tool, effect_c, letter_c, text);
    let d = layout.marker_drop_btn;
    if enabled && info.hover == Some(ToolbarHit::MarkerDrop) {
        icons::fill_aa_rounded_rect(buf, win_w, win_h, d, rad, hover_bg);
    }
    draw_down_triangle(buf, win_w, win_h, d.x as f32 + d.w as f32 * 0.5, d.y as f32 + d.h as f32 * 0.5, scale, body_c);
}

fn draw_pen_controls(buf: &mut [u32], win_w: u32, win_h: u32, layout: &ToolbarLayout, scale: f64, info: &ToolbarInfo) {
    let r = layout.pen_btn;
    let enabled = info.has_doc && info.can_annotate;
    let rad = (5.0 * scale) as f32;
    let light = crate::tabbar::is_light_ui();
    let hover_bg = if light { 0x00E8_EAEE } else { HOVER_BG };
    let icon_en = if light { 0x001F_2329 } else { ICON_ENABLED };
    if enabled && info.pen_mode {
        draw_active_btn_bg(buf, win_w, win_h, r, scale);
    } else if enabled && info.hover == Some(ToolbarHit::Pen) {
        icons::fill_aa_rounded_rect(buf, win_w, win_h, r, rad, hover_bg);
    }
    let body_c = if enabled { icon_en } else { ICON_DISABLED };
    let tip_c = if enabled { info.pen_color.to_rgb_u32() } else { ICON_DISABLED };
    icons::draw_aa_pen(buf, win_w, win_h, r, scale, body_c, tip_c);
    let d = layout.pen_drop_btn;
    if enabled && info.hover == Some(ToolbarHit::PenDrop) {
        icons::fill_aa_rounded_rect(buf, win_w, win_h, d, rad, hover_bg);
    }
    draw_down_triangle(buf, win_w, win_h, d.x as f32 + d.w as f32 * 0.5, d.y as f32 + d.h as f32 * 0.5, scale, body_c);
}

fn draw_active_btn_bg(buf: &mut [u32], win_w: u32, win_h: u32, r: RectPx, scale: f64) {
    let light = crate::tabbar::is_light_ui();
    let bg = if light { 0x00E6_EEFF } else { BTN_ACTIVE_BG };
    let brd = if light { 0x0025_63EB } else { BTN_ACTIVE_BORDER };
    icons::fill_aa_rounded_rect_border(buf, win_w, win_h, r, (4.0 * scale) as f32, bg, brd);
}

/// Draw a bold letter from `ICON_LETTERS` with its fixed-size mark effect centered in `r`.
#[allow(clippy::too_many_arguments)]
pub fn draw_letter_tool_icon(
    buf: &mut [u32],
    win_w: u32,
    win_h: u32,
    scale: f64,
    r: RectPx,
    tool: AnnotKind,
    effect_c: u32,
    letter_c: u32,
    text: Option<&mut TextRenderer>,
) {
    let mut ch_buf = [0u8; 4];
    let letter = ICON_LETTERS[tool.idx().min(3)].encode_utf8(&mut ch_buf);
    let font_px = (13.5 * scale) as f32;
    let cx = r.x + r.w / 2;
    let cy = r.y + r.h / 2;
    let lift = match tool {
        AnnotKind::Underline | AnnotKind::Squiggly => (1.5 * scale).round() as u32,
        _ => 0,
    };
    let box_h = (16.0 * scale).round().max(10.0) as u32;
    let letter_y = cy.saturating_sub(box_h / 2 + lift);

    if tool == AnnotKind::Highlight {
        let bw = (17.0 * scale).round().max(10.0) as u32;
        let bh = (15.0 * scale).round().max(10.0) as u32;
        let bx = cx.saturating_sub(bw / 2);
        let by = cy.saturating_sub(bh / 2);
        blend_rect_alpha(buf, win_w, win_h, bx, by, bw, bh, effect_c, 0.55);
    }
    if let Some(tr) = text {
        tr.draw_bold_in_rect(buf, win_w, win_h, r.x as i32, letter_y as i32, r.w, box_h, letter, font_px, letter_c);
    }
    let mark_w = (14.0 * scale as f32).max(9.0);
    let line_t = (1.8 * scale as f32).max(1.2);
    let lx = cx as f32 - mark_w * 0.5;
    match tool {
        AnnotKind::Underline => {
            let ly = cy as f32 + 5.2 * scale as f32;
            icons::fill_aa_rect(buf, win_w, win_h, lx, ly, mark_w, line_t, effect_c);
        }
        AnnotKind::StrikeOut => {
            let ly = cy as f32 - line_t * 0.5;
            icons::fill_aa_rect(buf, win_w, win_h, lx, ly, mark_w, line_t, effect_c);
        }
        AnnotKind::Squiggly => {
            let amp = (1.3 * scale as f32).max(1.0);
            let step = (2.8 * scale as f32).max(2.0);
            let wy = cy as f32 + 6.0 * scale as f32;
            let st = (1.4 * scale as f32).max(1.0);
            icons::draw_aa_wavy_line(buf, win_w, win_h, lx, wy, mark_w, amp, step, st, effect_c);
        }
        AnnotKind::Highlight | AnnotKind::Ink | AnnotKind::Note | AnnotKind::TextBox => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn blend_rect_alpha(buf: &mut [u32], win_w: u32, win_h: u32, x: u32, y: u32, w: u32, h: u32, col: u32, alpha: f32) {
    let x1 = (x + w).min(win_w);
    let y1 = (y + h).min(win_h);
    let sr = ((col >> 16) & 0xFF) as f32;
    let sg = ((col >> 8) & 0xFF) as f32;
    let sb = (col & 0xFF) as f32;
    let inv = 1.0 - alpha;
    for row in y..y1 {
        let start = row as usize * win_w as usize + x as usize;
        let end = row as usize * win_w as usize + x1 as usize;
        if start >= end || end > buf.len() {
            continue;
        }
        for px in &mut buf[start..end] {
            let dr = ((*px >> 16) & 0xFF) as f32;
            let dg = ((*px >> 8) & 0xFF) as f32;
            let db = (*px & 0xFF) as f32;
            let r = (dr * inv + sr * alpha).round() as u32;
            let g = (dg * inv + sg * alpha).round() as u32;
            let b = (db * inv + sb * alpha).round() as u32;
            *px = (r << 16) | (g << 8) | b;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn good_letter_icons_render_at_100_and_150_scale() {
        assert_eq!(ICON_LETTERS, ['G', 'O', 'O', 'D']);
        let mut tr = TextRenderer::load();
        for scale in [1.0, 1.5] {
            let mut buf = vec![0x0029_2929u32; 220 * 60];
            let l = compute_layout(0, 1200, scale);
            assert!(l.marker_btn.x + l.marker_btn.w < l.marker_drop_btn.x);
            assert!(l.pen_btn.x > l.marker_drop_btn.x + l.marker_drop_btn.w);
            assert!(l.find_btn.x > l.pen_drop_btn.x + l.pen_drop_btn.w);
            assert!(l.rotate_btn.x > l.find_btn.x + l.find_btn.w);
            assert!(l.print_btn.x > l.rotate_btn.x + l.rotate_btn.w);
            for (i, kind) in [AnnotKind::Highlight, AnnotKind::Underline, AnnotKind::StrikeOut, AnnotKind::Squiggly].into_iter().enumerate() {
                let r = RectPx { x: 8 + i as u32 * 45, y: 8, w: (40.0 * scale) as u32, h: (26.0 * scale) as u32 };
                draw_letter_tool_icon(&mut buf, 220, 60, scale, r, kind, 0x00FF_E033, 0x00FF_FFFF, tr.as_mut().ok());
            }
            assert!(buf.iter().any(|&p| p != 0x0029_2929));
        }
    }

    #[test]
    fn responsive_overflow_layout_never_overlaps_and_drops_right_to_left() {
        for scale in [1.0, 1.25, 1.5, 2.0] {
            for win_w in [240u32, 500, 800, 1200] {
                let l = compute_layout(0, win_w, scale);
                let mut rects = vec![
                    l.menu_btn, l.prev_btn, l.next_btn, l.page_label, l.page_box, l.of_label,
                    l.zoom_btn, l.marker_btn, l.marker_drop_btn, l.pen_btn, l.pen_drop_btn,
                    l.find_btn, l.rotate_btn, l.print_btn,
                ];
                if let Some(ov) = l.overflow_btn {
                    rects.push(ov);
                }
                let visible: Vec<RectPx> = rects.into_iter().filter(|r| r.w > 0 && r.h > 0).collect();
                for r in &visible {
                    assert!(r.x + r.w <= win_w, "width {win_w} scale {scale}: rect {r:?} overflows");
                }
                for w in visible.windows(2) {
                    assert!(w[0].x + w[0].w <= w[1].x, "width {win_w} scale {scale}: overlap {:?} {:?}", w[0], w[1]);
                }
            }
        }
        let full = compute_layout(0, 1200, 1.0);
        assert!(full.overflow_btn.is_none());
        assert!(full.overflow_groups.is_empty());

        let narrow_100 = compute_layout(0, 500, 1.0);
        assert!(narrow_100.overflow_btn.is_some());
        assert!(narrow_100.overflow_groups.contains(&OverflowGroup::Print));
        assert!(narrow_100.overflow_groups.contains(&OverflowGroup::Rotate));

        let mid_150 = compute_layout(0, 800, 1.5);
        assert!(mid_150.overflow_btn.is_some());
        assert!(mid_150.overflow_groups.contains(&OverflowGroup::Print));
    }

    #[test]
    fn hover_highlights_only_enabled_buttons_and_print_icon_stays_transparent() {
        let w = 1200u32;
        let h = bar_height(1.0);
        let l = compute_layout(0, w, 1.0);
        let pb = PageBoxState::default();

        // Disabled Print button must NOT render HOVER_BG.
        let mut buf_dis = vec![0u32; (w * h) as usize];
        let info_dis = ToolbarInfo {
            has_doc: false,
            can_text: false,
            find_open: false,
            page_1based: 0,
            page_right_1based: None,
            total_pages: 0,
            zoom_percent: 100,
            can_prev: false,
            can_next: false,
            can_annotate: false,
            marker_mode: false,
            marker_tool: AnnotKind::Highlight,
            marker_color: Color::rgb(255, 224, 51),
            pen_mode: false,
            pen_color: Color::rgb(230, 57, 70),
            overflow_active: false,
            hover: Some(ToolbarHit::Print),
        };
        draw(&mut buf_dis, w, h, 1.0, &l, &info_dis, &pb, None);
        let corner_idx = (l.print_btn.y + 2) as usize * w as usize + (l.print_btn.x + 2) as usize;
        let body_idx = (l.print_btn.y + l.print_btn.h / 2 - 2) as usize * w as usize + (l.print_btn.x + l.print_btn.w / 2) as usize;
        assert_eq!(buf_dis[corner_idx], BAR_BG);
        assert_eq!(buf_dis[body_idx], BAR_BG);

        // Enabled Print button hovered renders HOVER_BG inside the transparent printer body.
        let mut buf_en = vec![0u32; (w * h) as usize];
        let info_en = ToolbarInfo { has_doc: true, ..info_dis };
        draw(&mut buf_en, w, h, 1.0, &l, &info_en, &pb, None);
        assert_eq!(buf_en[corner_idx], HOVER_BG);
        assert_eq!(buf_en[body_idx], HOVER_BG);
    }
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
