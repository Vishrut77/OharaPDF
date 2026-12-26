use crate::find::TabFindState;
use crate::icons;
use crate::text::TextRenderer;
use crate::toolbar::RectPx;

const BAR_HEIGHT_PX: f64 = 32.0;
const FONT_SIZE_PX: f32 = 13.0;

const BAR_BG: u32 = 0x002A2A2A;
const BAR_BORDER: u32 = 0x001A1A1A;
const ICON_ENABLED: u32 = 0x00E0E0E0;
const ICON_DISABLED: u32 = 0x00606060;
const TEXT_COLOR: u32 = 0x00E0E0E0;
const MUTED_TEXT: u32 = 0x00B0B0B0;
const BTN_BG: u32 = 0x001C1C1C;
const BTN_BORDER: u32 = 0x004A4A4A;
const BTN_ON_BG: u32 = 0x002B579A;
const BTN_ON_BORDER: u32 = 0x006A9EFF;
const HOVER_BG: u32 = 0x00383E4A;

/// Screen pixel rectangles of all controls in the find bar.
pub struct FindBarLayout {
    pub bar: RectPx,
    pub label: RectPx,
    pub input: RectPx,
    pub prev_btn: RectPx,
    pub next_btn: RectPx,
    pub counter: RectPx,
    pub case_btn: RectPx,
    pub close_btn: RectPx,
}

/// Hit-test target in the find bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FindBarHit {
    Input,
    Prev,
    Next,
    CaseToggle,
    Close,
    Background,
    None,
}

pub fn bar_height(scale: f64) -> u32 {
    (BAR_HEIGHT_PX * scale).round().max(1.0) as u32
}

pub fn compute_layout(y_top: u32, win_w: u32, scale: f64) -> FindBarLayout {
    let h = bar_height(scale);
    let pad = (8.0 * scale).round() as u32;
    let gap = (4.0 * scale).round() as u32;
    let group_gap = (10.0 * scale).round() as u32;
    let btn_w = (26.0 * scale).round() as u32;
    let btn_h = (22.0 * scale).round() as u32;
    let btn_y = y_top + h.saturating_sub(btn_h) / 2;

    let mut x = pad;
    let label_w = (32.0 * scale).round() as u32;
    let label = RectPx { x, y: btn_y, w: label_w, h: btn_h };
    x += label_w + gap;

    let close_w = btn_w;
    let case_w = (30.0 * scale).round() as u32;
    let counter_w = (190.0 * scale).round() as u32;
    let fixed_right = btn_w * 2 + gap * 2 + group_gap * 2 + counter_w + case_w + close_w + pad;
    let avail = win_w.saturating_sub(x + fixed_right);
    let input_w = avail.clamp((90.0 * scale).round() as u32, (240.0 * scale).round() as u32);
    let input = RectPx { x, y: btn_y, w: input_w, h: btn_h };
    x += input_w + group_gap;

    let prev_btn = RectPx { x, y: btn_y, w: btn_w, h: btn_h };
    x += btn_w + gap;
    let next_btn = RectPx { x, y: btn_y, w: btn_w, h: btn_h };
    x += btn_w + group_gap;

    let counter = RectPx { x, y: btn_y, w: counter_w, h: btn_h };
    x += counter_w + group_gap;

    let case_btn = RectPx { x, y: btn_y, w: case_w, h: btn_h };
    x += case_w + gap;
    let close_btn = RectPx { x, y: btn_y, w: close_w, h: btn_h };

    FindBarLayout {
        bar: RectPx { x: 0, y: y_top, w: win_w, h },
        label,
        input,
        prev_btn,
        next_btn,
        counter,
        case_btn,
        close_btn,
    }
}

pub fn hit_test(layout: &FindBarLayout, x: f64, y: f64) -> FindBarHit {
    if !layout.bar.contains(x, y) {
        return FindBarHit::None;
    }
    if layout.input.contains(x, y) {
        FindBarHit::Input
    } else if layout.prev_btn.contains(x, y) {
        FindBarHit::Prev
    } else if layout.next_btn.contains(x, y) {
        FindBarHit::Next
    } else if layout.case_btn.contains(x, y) {
        FindBarHit::CaseToggle
    } else if layout.close_btn.contains(x, y) {
        FindBarHit::Close
    } else {
        FindBarHit::Background
    }
}

#[allow(clippy::too_many_arguments)]
pub fn draw(
    buf: &mut [u32],
    win_w: u32,
    win_h: u32,
    scale: f64,
    layout: &FindBarLayout,
    find: &mut TabFindState,
    hover: Option<FindBarHit>,
    mut text: Option<&mut TextRenderer>,
) {
    let bar_h = layout.bar.h.min(win_h.saturating_sub(layout.bar.y));
    if bar_h == 0 {
        return;
    }
    fill_rect(buf, win_w, win_h, 0, layout.bar.y, win_w, bar_h.saturating_sub(1), BAR_BG);
    fill_rect(buf, win_w, win_h, 0, layout.bar.y + bar_h - 1, win_w, 1, BAR_BORDER);

    let has_matches = !find.matches.is_empty();
    let nav_color = if has_matches { ICON_ENABLED } else { ICON_DISABLED };
    let rad = (4.0 * scale) as f32;
    if has_matches && hover == Some(FindBarHit::Prev) {
        icons::fill_aa_rounded_rect(buf, win_w, win_h, layout.prev_btn, rad, HOVER_BG);
    }
    if has_matches && hover == Some(FindBarHit::Next) {
        icons::fill_aa_rounded_rect(buf, win_w, win_h, layout.next_btn, rad, HOVER_BG);
    }
    draw_nav_triangle(buf, win_w, win_h, layout.prev_btn, scale, true, nav_color);
    draw_nav_triangle(buf, win_w, win_h, layout.next_btn, scale, false, nav_color);
    draw_case_box(buf, win_w, win_h, scale, layout.case_btn, find.case_sensitive, hover == Some(FindBarHit::CaseToggle));
    if hover == Some(FindBarHit::Close) {
        icons::fill_aa_rounded_rect(buf, win_w, win_h, layout.close_btn, rad, HOVER_BG);
    }
    icons::draw_aa_close_x(buf, win_w, win_h, layout.close_btn, scale, ICON_ENABLED);

    find.input.draw(buf, win_w, win_h, scale, layout.input, text.as_deref_mut());

    let Some(tr) = text.as_deref_mut() else { return };
    let px = FONT_SIZE_PX * scale as f32;
    tr.draw_text_in_rect(buf, win_w, win_h, layout.label.x as i32, layout.label.y as i32, layout.label.w, layout.label.h, "Find", px, TEXT_COLOR, false, false);
    let status = find.counter_text();
    if !status.is_empty() {
        tr.draw_text_in_rect(buf, win_w, win_h, layout.counter.x as i32, layout.counter.y as i32, layout.counter.w, layout.counter.h, &status, px, MUTED_TEXT, false, true);
    }
    tr.draw_text_in_rect(buf, win_w, win_h, layout.case_btn.x as i32, layout.case_btn.y as i32, layout.case_btn.w, layout.case_btn.h, "Aa", px, TEXT_COLOR, true, false);
}

fn draw_case_box(buf: &mut [u32], win_w: u32, win_h: u32, scale: f64, r: RectPx, active: bool, hovered: bool) {
    let border = if active { BTN_ON_BORDER } else if hovered { 0x006A_7A92 } else { BTN_BORDER };
    let bg = if active { BTN_ON_BG } else if hovered { HOVER_BG } else { BTN_BG };
    icons::fill_aa_rounded_rect_border(buf, win_w, win_h, r, (3.0 * scale) as f32, bg, border);
}

fn draw_nav_triangle(buf: &mut [u32], win_w: u32, win_h: u32, r: RectPx, scale: f64, left: bool, color: u32) {
    let cx = r.x as f32 + r.w as f32 * 0.5;
    let cy = r.y as f32 + r.h as f32 * 0.5;
    let hh = (4.6 * scale as f32).max(3.0);
    let hw = hh * 0.55;
    let (p0, p1, p2) = if left {
        ((cx - hw, cy), (cx + hw, cy - hh), (cx + hw, cy + hh))
    } else {
        ((cx + hw, cy), (cx - hw, cy - hh), (cx - hw, cy + hh))
    };
    icons::draw_aa_triangle(buf, win_w, win_h, None, p0, p1, p2, color);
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
    use crate::find::DocMatch;

    #[test]
    fn hover_skips_disabled_prev_next_and_highlights_enabled_buttons() {
        let w = 800u32;
        let h = bar_height(1.0);
        let l = compute_layout(0, w, 1.0);
        let mut find = TabFindState::default();

        // No matches: Prev hover must NOT render HOVER_BG.
        let mut buf_empty = vec![0u32; (w * h) as usize];
        draw(&mut buf_empty, w, h, 1.0, &l, &mut find, Some(FindBarHit::Prev), None);
        let prev_corner = (l.prev_btn.y + 1) as usize * w as usize + (l.prev_btn.x + 2) as usize;
        assert_eq!(buf_empty[prev_corner], BAR_BG);

        // Close hover always highlights.
        let mut buf_close = vec![0u32; (w * h) as usize];
        draw(&mut buf_close, w, h, 1.0, &l, &mut find, Some(FindBarHit::Close), None);
        let close_corner = (l.close_btn.y + 1) as usize * w as usize + (l.close_btn.x + 2) as usize;
        assert_eq!(buf_close[close_corner], HOVER_BG);

        // With matches: Prev hover highlights.
        find.matches.push(DocMatch { page: 0, boxes: Vec::new() });
        let mut buf_match = vec![0u32; (w * h) as usize];
        draw(&mut buf_match, w, h, 1.0, &l, &mut find, Some(FindBarHit::Prev), None);
        assert_eq!(buf_match[prev_corner], HOVER_BG);
    }
}
