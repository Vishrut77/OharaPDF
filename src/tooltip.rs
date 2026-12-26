use crate::annot::AnnotKind;
use crate::keys::{self, Action, KeyDesc};
use crate::text::TextRenderer;
use crate::toolbar::{RectPx, ToolbarHit, ToolbarLayout};

const FONT_PX: f64 = 11.5;
const BG_COLOR: u32 = 0x001D_1D1D;
const BORDER_COLOR: u32 = 0x0052_5252;
const TEXT_COLOR: u32 = 0x00EC_ECEC;

/// Hover target identifying what tooltip text and anchor box to display.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TooltipTarget {
    pub anchor: RectPx,
    pub label: String,
    pub action: Option<Action>,
    pub rotate_pair: bool,
}

impl TooltipTarget {
    pub fn static_item(anchor: RectPx, label: &'static str, action: Option<Action>) -> Self {
        Self { anchor, label: label.to_string(), action, rotate_pair: false }
    }

    pub fn rotate_item(anchor: RectPx) -> Self {
        Self { anchor, label: String::new(), action: None, rotate_pair: true }
    }

    pub fn text(anchor: RectPx, label: String) -> Self {
        Self { anchor, label, action: None, rotate_pair: false }
    }
}

/// Format tooltip text with optional shortcut from the active keys table.
pub fn format_label(keys: &[(KeyDesc, Action)], label: &str, action: Option<Action>) -> String {
    match action.and_then(|a| keys::shortcut_text(keys, a)) {
        Some(sc) => format!("{label} ({sc})"),
        None => label.to_string(),
    }
}

fn format_target_label(keys: &[(KeyDesc, Action)], target: &TooltipTarget) -> String {
    if target.rotate_pair {
        let rr = keys::shortcut_text(keys, Action::RotateRight);
        let rl = keys::shortcut_text(keys, Action::RotateLeft);
        return match (rr, rl) {
            (Some(r), Some(l)) => format!("Rotate right ({r}). Shift+click: rotate left ({l})"),
            (Some(r), None) => format!("Rotate right ({r}). Shift+click: rotate left"),
            (None, Some(l)) => format!("Rotate right. Shift+click: rotate left ({l})"),
            (None, None) => "Rotate right. Shift+click: rotate left".to_string(),
        };
    }
    format_label(keys, &target.label, target.action)
}

/// Resolve a tooltip target for a toolbar button hit.
pub fn from_toolbar(layout: &ToolbarLayout, hit: ToolbarHit) -> Option<TooltipTarget> {
    match hit {
        ToolbarHit::Menu => Some(TooltipTarget::static_item(layout.menu_btn, "Menu", None)),
        ToolbarHit::PrevPage => Some(TooltipTarget::static_item(layout.prev_btn, "Previous page", Some(Action::PrevPage))),
        ToolbarHit::NextPage => Some(TooltipTarget::static_item(layout.next_btn, "Next page", Some(Action::NextPage))),
        ToolbarHit::ZoomMenu => Some(TooltipTarget::static_item(layout.zoom_btn, "Zoom", None)),
        ToolbarHit::Marker => Some(TooltipTarget::static_item(layout.marker_btn, "Marker", Some(Action::ToggleMarker))),
        ToolbarHit::MarkerDrop => Some(TooltipTarget::static_item(layout.marker_drop_btn, "Marker options", None)),
        ToolbarHit::Pen => Some(TooltipTarget::static_item(layout.pen_btn, "Pen", Some(Action::TogglePen))),
        ToolbarHit::PenDrop => Some(TooltipTarget::static_item(layout.pen_drop_btn, "Pen options", None)),
        ToolbarHit::Find => Some(TooltipTarget::static_item(layout.find_btn, "Find", Some(Action::Find))),
        ToolbarHit::WebSearch => Some(TooltipTarget::static_item(layout.web_search_btn, "Search in browser", Some(Action::SearchInBrowser))),
        ToolbarHit::RotateLeft => Some(TooltipTarget::static_item(layout.rotate_left_btn, "Rotate left", Some(Action::RotateLeft))),
        ToolbarHit::Rotate => Some(TooltipTarget::rotate_item(layout.rotate_btn)),
        ToolbarHit::Print => Some(TooltipTarget::static_item(layout.print_btn, "Print", Some(Action::Print))),
        ToolbarHit::Overflow => layout.overflow_btn.map(|r| TooltipTarget::static_item(r, "More tools", None)),
        ToolbarHit::PageBox | ToolbarHit::Background | ToolbarHit::None => None,
    }
}

/// Resolve a tooltip target for a Marker tool mini-tab icon.
pub fn from_tool_kind(kind: AnnotKind, anchor: RectPx) -> Option<TooltipTarget> {
    match kind {
        AnnotKind::Highlight => Some(TooltipTarget::static_item(anchor, "Highlight", Some(Action::AnnotateHighlight))),
        AnnotKind::Underline => Some(TooltipTarget::static_item(anchor, "Underline", Some(Action::AnnotateUnderline))),
        AnnotKind::StrikeOut => Some(TooltipTarget::static_item(anchor, "Strike", Some(Action::AnnotateStrikeOut))),
        AnnotKind::Squiggly => Some(TooltipTarget::static_item(anchor, "Wavy", Some(Action::AnnotateSquiggly))),
        AnnotKind::Ink | AnnotKind::Note | AnnotKind::TextBox => None,
    }
}

/// Resolve a tooltip showing up to the first 80 characters of a sticky note.
pub fn from_note(anchor: RectPx, note_text: &str) -> TooltipTarget {
    let trimmed = note_text.trim();
    if trimmed.is_empty() {
        return TooltipTarget::text(anchor, "(empty note)".to_string());
    }
    let preview: String = trimmed.chars().take(80).collect();
    let label = if trimmed.chars().count() > 80 { format!("{preview}...") } else { preview };
    TooltipTarget::text(anchor, label)
}

/// Compute clamped tooltip box placement near `anchor` inside `(win_w, win_h)`.
#[cfg(test)]
pub fn compute_box(anchor: RectPx, text_w: u32, win_w: u32, win_h: u32, scale: f64) -> Option<RectPx> {
    compute_box_lines(anchor, text_w, 1, win_w, win_h, scale)
}

fn compute_box_lines(anchor: RectPx, text_w: u32, lines: usize, win_w: u32, win_h: u32, scale: f64) -> Option<RectPx> {
    if win_w < 16 || win_h < 16 {
        return None;
    }
    let pad_x = (7.0 * scale).round().max(4.0) as u32;
    let pad_y = (3.0 * scale).round().max(2.0) as u32;
    let gap = (4.0 * scale).round().max(2.0) as u32;
    let line_h = (16.0 * scale).round().max(14.0) as u32;
    let single_h = (21.0 * scale).round().max(16.0) as u32;
    let w = (text_w + pad_x * 2).min(win_w.saturating_sub(8));
    let h = if lines <= 1 { single_h } else { line_h * lines as u32 + pad_y * 2 };

    let center_x = anchor.x as i32 + anchor.w as i32 / 2;
    let x = (center_x - w as i32 / 2).clamp(4, (win_w.saturating_sub(w + 4)) as i32) as u32;
    let below = anchor.y + anchor.h + gap;
    let y = if below + h + 4 <= win_h {
        below
    } else {
        anchor.y.saturating_sub(h + gap).max(4)
    };
    Some(RectPx { x, y, w, h })
}

/// Draw the tooltip overlay cleanly into `buf`.
pub fn draw(
    buf: &mut [u32],
    win_w: u32,
    win_h: u32,
    scale: f64,
    keys: &[(KeyDesc, Action)],
    target: &TooltipTarget,
    text: Option<&mut TextRenderer>,
) {
    let Some(tr) = text else { return };
    let msg = format_target_label(keys, target);
    let px = (FONT_PX * scale) as f32;
    let lines: Vec<&str> = msg.lines().collect();
    if lines.is_empty() {
        return;
    }
    let max_w = lines.iter().map(|l| tr.measure_text(l, px).0).max().unwrap_or(0);
    let Some(r) = compute_box_lines(target.anchor, max_w, lines.len(), win_w, win_h, scale) else { return };

    crate::toolpanel::fill_rounded_rect_border(buf, win_w, win_h, r, (6.0 * scale) as f32, BG_COLOR, BORDER_COLOR);
    if lines.len() == 1 {
        tr.draw_text_in_rect(buf, win_w, win_h, r.x as i32, r.y as i32, r.w, r.h, lines[0], px, TEXT_COLOR, true, false);
        return;
    }
    let pad_x = (7.0 * scale).round().max(4.0) as u32;
    let pad_y = (3.0 * scale).round().max(2.0) as u32;
    let line_h = (16.0 * scale).round().max(14.0) as u32;
    let tw = r.w.saturating_sub(pad_x * 2);
    for (idx, line) in lines.iter().enumerate() {
        let ly = r.y + pad_y + idx as u32 * line_h;
        tr.draw_text_in_rect(buf, win_w, win_h, (r.x + pad_x) as i32, ly as i32, tw, line_h, line, px, TEXT_COLOR, false, false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_tooltip_labels_from_keys_table() {
        let table = keys::default_table();
        assert_eq!(format_label(&table, "Marker", Some(Action::ToggleMarker)), "Marker (M)");
        assert_eq!(format_label(&table, "Pen", Some(Action::TogglePen)), "Pen (D)");
        assert_eq!(format_label(&table, "Underline", Some(Action::AnnotateUnderline)), "Underline (Ctrl+U)");
        assert_eq!(format_label(&table, "Wavy", Some(Action::AnnotateSquiggly)), "Wavy (Ctrl+Shift+U)");
        assert_eq!(format_label(&table, "Zoom", None), "Zoom");
    }

    #[test]
    fn clamps_tooltip_box_inside_window_edges() {
        let anchor = RectPx { x: 2, y: 10, w: 20, h: 20 };
        let b = compute_box(anchor, 80, 400, 300, 1.0).unwrap();
        assert!(b.x >= 4 && b.x + b.w <= 396);
        assert!(b.y == 34);

        let low = RectPx { x: 380, y: 280, w: 20, h: 18 };
        let b2 = compute_box(low, 80, 400, 300, 1.0).unwrap();
        assert!(b2.x + b2.w <= 396);
        assert!(b2.y < low.y);
    }

    #[test]
    fn draws_tooltip_pixels_into_buffer() {
        let keys = keys::default_table();
        let mut tr = TextRenderer::load();
        let mut buf = vec![0x0050_5050u32; 400 * 120];
        let target = TooltipTarget::static_item(
            RectPx { x: 40, y: 10, w: 26, h: 22 },
            "Marker",
            Some(Action::ToggleMarker),
        );
        draw(&mut buf, 400, 120, 1.0, &keys, &target, tr.as_mut().ok());
        assert!(buf.contains(&BG_COLOR));
        assert!(buf.contains(&BORDER_COLOR));
    }

    #[test]
    fn resolves_toolbar_tooltips() {
        let tl = crate::toolbar::compute_layout(30, 1200, 1.0);
        let tip_m = from_toolbar(&tl, ToolbarHit::Marker).unwrap();
        assert_eq!(tip_m.label, "Marker");
        assert_eq!(tip_m.action, Some(Action::ToggleMarker));
        let tip_z = from_toolbar(&tl, ToolbarHit::ZoomMenu).unwrap();
        assert_eq!(tip_z.label, "Zoom");
        assert_eq!(tip_z.action, None);
        let tip_rot = from_toolbar(&tl, ToolbarHit::Rotate).unwrap();
        assert_eq!(
            format_target_label(&keys::default_table(), &tip_rot),
            "Rotate right (R). Shift+click: rotate left (L)"
        );
        assert_eq!(
            format_label(&keys::default_table(), &from_toolbar(&tl, ToolbarHit::Find).unwrap().label, Some(Action::Find)),
            "Find (Ctrl+F)"
        );
        assert_eq!(
            format_label(&keys::default_table(), &from_toolbar(&tl, ToolbarHit::Print).unwrap().label, Some(Action::Print)),
            "Print (Ctrl+P)"
        );
        assert!(from_toolbar(&tl, ToolbarHit::Background).is_none());
    }
}
