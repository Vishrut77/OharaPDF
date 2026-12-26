use crate::icons;
use crate::tabs::Tab;
use crate::text::TextRenderer;
use crate::toolbar::RectPx;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

static UI_LIGHT: AtomicBool = AtomicBool::new(false);

/// Return `true` when the user selected the light UI chrome theme.
pub fn is_light_ui() -> bool {
    UI_LIGHT.load(Ordering::Relaxed)
}

/// Switch the UI chrome theme between dark (`false`) and light (`true`).
pub fn set_light_ui(light: bool) {
    UI_LIGHT.store(light, Ordering::Relaxed);
}

const BAR_HEIGHT_PX: f64 = 30.0;
const MAX_TAB_WIDTH_PX: f64 = 200.0;
const FONT_SIZE_PX: f64 = 13.0;
const LOGO_SLOT_PX: f64 = 30.0;
const MENU_BTN_PX: f64 = 30.0;
const WIN_BTN_WIDTH_PX: f64 = 46.0;

const BAR_BG: u32 = 0x001F_1F1F;
const TAB_INACTIVE_BG: u32 = 0x0033_3333;
const TAB_HOVER_BG: u32 = 0x003E_3E3E;
const TAB_ACTIVE_BG: u32 = 0x0026_2626;
const TAB_BORDER: u32 = 0x001B_1B1B;
const CLOSE_HOVER_BG: u32 = 0x004C_4C4C;
const WIN_BTN_HOVER_BG: u32 = 0x003A_3A3A;
const WIN_CLOSE_HOVER_BG: u32 = 0x00C4_2B1C;
const TEXT_ACTIVE: u32 = 0x00FF_FFFF;
const TEXT_INACTIVE: u32 = 0x00C2_C2C2;
const TEXT_CLOSE: u32 = 0x00A8_A8A8;

/// Result of clicking on the merged title + tab bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabHit {
    Menu,
    Tab(usize),
    Close(usize),
    Minimize,
    Maximize,
    CloseWin,
    Drag,
    None,
}

/// Hover state for the merged title + tab bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct TabHover {
    pub tab: Option<usize>,
    pub close: Option<usize>,
    pub ctrl: Option<TabHit>,
}

/// Height of the tab bar in physical pixels.
pub fn bar_height(scale: f64) -> u32 {
    (BAR_HEIGHT_PX * scale).round().max(1.0) as u32
}

/// X and width of the hamburger menu button inside the tab bar.
pub fn menu_btn_rect(scale: f64) -> RectPx {
    let x = logo_slot_w(scale);
    let w = menu_btn_w(scale);
    let h = bar_height(scale);
    RectPx { x, y: 0, w, h }
}

fn logo_slot_w(scale: f64) -> u32 {
    (LOGO_SLOT_PX * scale).round().max(16.0) as u32
}

fn menu_btn_w(scale: f64) -> u32 {
    (MENU_BTN_PX * scale).round().max(16.0) as u32
}

fn win_btn_w(scale: f64) -> u32 {
    (WIN_BTN_WIDTH_PX * scale).round().max(24.0) as u32
}

fn tabs_bounds(win_w: u32, scale: f64) -> (u32, u32) {
    let start = logo_slot_w(scale) + menu_btn_w(scale);
    let right_reserved = win_btn_w(scale) * 3;
    let end = win_w.saturating_sub(right_reserved).max(start);
    (start, end)
}

/// Draw the merged title + tab bar strip at the top of the pixel buffer.
#[allow(clippy::too_many_arguments)]
pub fn draw(
    buf: &mut [u32],
    win_w: u32,
    win_h: u32,
    scale: f64,
    tabs: &[Tab],
    active: usize,
    hover: TabHover,
    text: Option<&mut TextRenderer>,
) {
    let bar_h = bar_height(scale).min(win_h);
    if bar_h == 0 || win_w == 0 {
        return;
    }
    let light = is_light_ui();
    let bar_bg = if light { 0x00E6_E8EC } else { BAR_BG };
    let tab_inactive_bg = if light { 0x00EE_F0F3 } else { TAB_INACTIVE_BG };
    let tab_hover_bg = if light { 0x00E0_E3E8 } else { TAB_HOVER_BG };
    let tab_active_bg = if light { 0x00FF_FFFF } else { TAB_ACTIVE_BG };
    let tab_border = if light { 0x00D0_D4DC } else { TAB_BORDER };
    let win_btn_hover_bg = if light { 0x00D8_DCE3 } else { WIN_BTN_HOVER_BG };
    let win_close_hover_bg = if light { 0x00E8_1123 } else { WIN_CLOSE_HOVER_BG };
    let text_active = if light { 0x001F_2329 } else { TEXT_ACTIVE };
    let text_inactive = if light { 0x005A_606A } else { TEXT_INACTIVE };
    fill_rect(buf, win_w, 0, 0, win_w, bar_h, bar_bg);

    // 1. OharaPDF logo on the far left.
    let logo_w = logo_slot_w(scale).min(win_w);
    draw_logo(buf, win_w, bar_h, logo_w, scale);

    // 2. Hamburger menu button beside the logo.
    let menu_x = logo_slot_w(scale);
    let menu_w = menu_btn_w(scale);
    if menu_x < win_w {
        let mw = menu_w.min(win_w - menu_x);
        if hover.ctrl == Some(TabHit::Menu) {
            fill_rect(buf, win_w, menu_x, 0, mw, bar_h, win_btn_hover_bg);
        }
        let icon_sz = (18.0 * scale).round().min(mw as f64).min(bar_h as f64).max(10.0) as u32;
        let icon_rect = RectPx {
            x: menu_x + mw.saturating_sub(icon_sz) / 2,
            y: bar_h.saturating_sub(icon_sz) / 2,
            w: icon_sz,
            h: icon_sz,
        };
        let fg = if hover.ctrl == Some(TabHit::Menu) { text_active } else { text_inactive };
        icons::draw_aa_hamburger(buf, win_w, bar_h, icon_rect, scale, fg);
    }

    // 3. Tabs in the middle.
    let (tabs_x0, tabs_x1) = tabs_bounds(win_w, scale);
    let tabs_avail = tabs_x1.saturating_sub(tabs_x0);
    if !tabs.is_empty() && tabs_avail > 0 {
        let tab_w = compute_tab_width(tabs_avail, tabs.len(), scale);
        let mut text = text;
        for (i, tab) in tabs.iter().enumerate() {
            let tx = tabs_x0 + i as u32 * tab_w;
            if tx >= tabs_x1 {
                break;
            }
            let w = tab_w.min(tabs_x1 - tx);
            let bg = if i == active {
                tab_active_bg
            } else if hover.tab == Some(i) {
                tab_hover_bg
            } else {
                tab_inactive_bg
            };
            fill_rect(buf, win_w, tx, 0, w.saturating_sub(1), bar_h, bg);
            fill_rect(buf, win_w, tx + w.saturating_sub(1), 0, 1, bar_h, tab_border);

            draw_tab_contents(
                buf,
                win_w,
                bar_h,
                tx,
                w,
                scale,
                tab,
                i == active,
                hover.close == Some(i),
                text.as_deref_mut(),
            );
        }
    }

    // 4. Right-side window controls: Minimize (-), Maximize ([ ]), Close (x).
    let bw = win_btn_w(scale);
    let btns = [
        (TabHit::Minimize, win_w.saturating_sub(bw * 3)),
        (TabHit::Maximize, win_w.saturating_sub(bw * 2)),
        (TabHit::CloseWin, win_w.saturating_sub(bw)),
    ];
    for (kind, bx) in btns {
        if bx >= win_w {
            continue;
        }
        let w = bw.min(win_w - bx);
        let is_hovered = hover.ctrl == Some(kind);
        if is_hovered {
            let hbg = if kind == TabHit::CloseWin { win_close_hover_bg } else { win_btn_hover_bg };
            fill_rect(buf, win_w, bx, 0, w, bar_h, hbg);
        }
        let fg = if is_hovered {
            if kind == TabHit::CloseWin { 0x00FF_FFFF } else { text_active }
        } else {
            text_inactive
        };
        let cx = bx + w / 2;
        let cy = bar_h / 2;
        let glyph = (10.0 * scale).round().max(8.0) as u32;
        let half = glyph / 2;
        match kind {
            TabHit::Minimize => {
                fill_rect(buf, win_w, cx.saturating_sub(half), cy, glyph, 1, fg);
            }
            TabHit::Maximize => {
                let x0 = cx.saturating_sub(half);
                let y0 = cy.saturating_sub(half);
                fill_rect(buf, win_w, x0, y0, glyph, 1, fg);
                fill_rect(buf, win_w, x0, y0 + glyph.saturating_sub(1), glyph, 1, fg);
                fill_rect(buf, win_w, x0, y0, 1, glyph, fg);
                fill_rect(buf, win_w, x0 + glyph.saturating_sub(1), y0, 1, glyph, fg);
            }
            TabHit::CloseWin => {
                let r = RectPx {
                    x: cx.saturating_sub(half + 2),
                    y: cy.saturating_sub(half + 2),
                    w: glyph + 4,
                    h: glyph + 4,
                };
                icons::draw_aa_close_x(buf, win_w, bar_h, r, scale, fg);
            }
            _ => {}
        }
    }
}

/// Determine what was hit at (x, y) in the merged title + tab bar.
pub fn hit_test(x: f64, y: f64, win_w: u32, scale: f64, tab_count: usize) -> TabHit {
    let bar_h = bar_height(scale) as f64;
    if x < 0.0 || y < 0.0 || y >= bar_h || x >= win_w as f64 {
        return TabHit::None;
    }
    let ux = x as u32;

    // Window controls on the right.
    let bw = win_btn_w(scale);
    if ux >= win_w.saturating_sub(bw) {
        return TabHit::CloseWin;
    }
    if ux >= win_w.saturating_sub(bw * 2) {
        return TabHit::Maximize;
    }
    if ux >= win_w.saturating_sub(bw * 3) {
        return TabHit::Minimize;
    }

    // Logo & hamburger menu on the left.
    let logo_w = logo_slot_w(scale);
    let menu_x1 = logo_w + menu_btn_w(scale);
    if ux < logo_w {
        return TabHit::Drag;
    }
    if ux < menu_x1 {
        return TabHit::Menu;
    }

    // Tabs in the middle.
    let (tabs_x0, tabs_x1) = tabs_bounds(win_w, scale);
    let tabs_avail = tabs_x1.saturating_sub(tabs_x0);
    if tab_count == 0 || tabs_avail == 0 || ux < tabs_x0 {
        return TabHit::Drag;
    }
    let tab_w = compute_tab_width(tabs_avail, tab_count, scale);
    if tab_w == 0 {
        return TabHit::Drag;
    }
    let rel_x = ux - tabs_x0;
    let idx = rel_x / tab_w;
    if idx as usize >= tab_count {
        return TabHit::Drag;
    }
    let tab_end = (idx + 1) * tab_w;
    let close_w = close_zone_width(scale).min(tab_w / 2);
    if rel_x >= tab_end.saturating_sub(close_w) {
        TabHit::Close(idx as usize)
    } else {
        TabHit::Tab(idx as usize)
    }
}

fn compute_tab_width(avail_w: u32, count: usize, scale: f64) -> u32 {
    if count == 0 || avail_w == 0 {
        return 0;
    }
    let max_w = (MAX_TAB_WIDTH_PX * scale).round() as u32;
    (avail_w / count as u32).min(max_w).max(1)
}

fn close_zone_width(scale: f64) -> u32 {
    (24.0 * scale).round().max(12.0) as u32
}

/// Cached OharaPDF logo resized cleanly with Lanczos3 to the exact target pixel size.
fn cached_logo_rgba(dst_sz: u32) -> Option<(u32, Vec<u8>)> {
    static CACHE: Mutex<Option<(u32, Vec<u8>)>> = Mutex::new(None);
    let mut guard = CACHE.lock().ok()?;
    if let Some((sz, ref data)) = *guard {
        if sz == dst_sz {
            return Some((sz, data.clone()));
        }
    }
    let bytes = include_bytes!("../oharapdf_icon.png");
    let img = image::load_from_memory(bytes).ok()?;
    let small = img
        .resize_exact(dst_sz, dst_sz, image::imageops::FilterType::Lanczos3)
        .into_rgba8();
    let raw = small.into_raw();
    *guard = Some((dst_sz, raw.clone()));
    Some((dst_sz, raw))
}

fn draw_logo(buf: &mut [u32], buf_w: u32, bar_h: u32, slot_w: u32, scale: f64) {
    let dst_sz = (18.0 * scale)
        .round()
        .min(slot_w.saturating_sub(4) as f64)
        .min(bar_h.saturating_sub(4) as f64)
        .max(10.0) as u32;
    let Some((src_sz, rgba)) = cached_logo_rgba(dst_sz) else {
        return;
    };
    let ox = slot_w.saturating_sub(src_sz) / 2;
    let oy = bar_h.saturating_sub(src_sz) / 2;
    for dy in 0..src_sz {
        let py = oy + dy;
        if py >= bar_h {
            break;
        }
        for dx in 0..src_sz {
            let px = ox + dx;
            if px >= buf_w {
                break;
            }
            let si = (dy as usize * src_sz as usize + dx as usize) * 4;
            let sr = rgba[si] as u32;
            let sg = rgba[si + 1] as u32;
            let sb = rgba[si + 2] as u32;
            let sa = rgba[si + 3] as u32;
            if sa == 0 {
                continue;
            }
            let di = py as usize * buf_w as usize + px as usize;
            if di >= buf.len() {
                continue;
            }
            if sa == 255 {
                buf[di] = (sr << 16) | (sg << 8) | sb;
            } else {
                let dst = buf[di];
                let dr = (dst >> 16) & 0xFF;
                let dg = (dst >> 8) & 0xFF;
                let db = dst & 0xFF;
                let inv = 255 - sa;
                let r = (sr * sa + dr * inv) / 255;
                let g = (sg * sa + dg * inv) / 255;
                let b = (sb * sa + db * inv) / 255;
                buf[di] = (r << 16) | (g << 8) | b;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_tab_contents(
    buf: &mut [u32],
    buf_w: u32,
    bar_h: u32,
    tx: u32,
    tab_w: u32,
    scale: f64,
    tab: &Tab,
    is_active: bool,
    close_hovered: bool,
    tr: Option<&mut TextRenderer>,
) {
    let font_px = (FONT_SIZE_PX * scale) as f32;
    let pad = (8.0 * scale).round() as u32;
    let close_w = close_zone_width(scale).min(tab_w / 2);
    let mut text_x = tx + pad;
    let mut text_w = tab_w.saturating_sub(pad + close_w);
    let fg = if is_light_ui() {
        if is_active { 0x001F_2329 } else { 0x005A_606A }
    } else if is_active {
        TEXT_ACTIVE
    } else {
        TEXT_INACTIVE
    };

    if tab.annots.is_dirty() && text_w > pad * 2 {
        let dot_r = (2.6 * scale as f32).max(2.0);
        let dot_d = (dot_r * 2.0).ceil() as u32;
        let dot_cx = text_x as f32 + dot_r;
        let dot_cy = bar_h as f32 * 0.5;
        icons::draw_aa_disc(buf, buf_w, bar_h, dot_cx, dot_cy, dot_r, fg);
        let shift = dot_d + (5.0 * scale).round().max(3.0) as u32;
        text_x += shift;
        text_w = text_w.saturating_sub(shift);
    }

    if let Some(tr) = tr {
        tr.draw_text_in_rect(
            buf,
            buf_w,
            bar_h,
            text_x as i32,
            0,
            text_w,
            bar_h,
            &tab.title,
            font_px,
            fg,
            false,
            true,
        );
    }

    let close_zone_x = tx + tab_w.saturating_sub(close_w);
    let close_sz = (18.0 * scale).round().min(close_w as f64).min(bar_h.saturating_sub(4) as f64).max(10.0) as u32;
    let close_rect = RectPx {
        x: close_zone_x + close_w.saturating_sub(close_sz) / 2,
        y: bar_h.saturating_sub(close_sz) / 2,
        w: close_sz,
        h: close_sz,
    };
    if close_hovered {
        icons::fill_aa_rounded_rect(buf, buf_w, bar_h, close_rect, (4.0 * scale) as f32, CLOSE_HOVER_BG);
    }
    let close_col = if close_hovered { TEXT_ACTIVE } else { TEXT_CLOSE };
    icons::draw_aa_close_x(buf, buf_w, bar_h, close_rect, scale, close_col);
}

fn fill_rect(buf: &mut [u32], buf_w: u32, x: u32, y: u32, w: u32, h: u32, color: u32) {
    let x1 = (x + w).min(buf_w);
    for row in y..(y + h) {
        let start = row as usize * buf_w as usize + x as usize;
        let end = row as usize * buf_w as usize + x1 as usize;
        if start < end && end <= buf.len() {
            buf[start..end].fill(color);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::annot::TabAnnotations;
    use std::path::PathBuf;

    fn dummy_tab(dirty: bool) -> Tab {
        let mut annots = TabAnnotations::default();
        if dirty {
            let id = annots.begin_new_note(0, (10.0, 10.0), 20.0, crate::annot::Color::rgb(255, 235, 59), String::new());
            annots.set_note_fields_live(id, "dirty", crate::annot::Color::rgb(255, 235, 59), 20.0);
            annots.finish_note_edit(id, true, String::new(), crate::annot::Color::rgb(255, 235, 59), 20.0, crate::annot::AnnotState::New);
        }
        Tab {
            id: 1,
            path: PathBuf::from("a.pdf"),
            title: "a.pdf".to_string(),
            page: 0,
            zoom_percent: 100,
            scroll_x: 0,
            scroll_y: 0,
            continuous: true,
            book_view: false,
            cover_alone: true,
            rotation: 0,
            page_sizes: vec![(612.0, 792.0)],
            document: None,
            find: None,
            selection: None,
            annots,
            selected_annot: None,
            bookmarks: Vec::new(),
            has_outline: false,
            has_file_favourite: false,
            supports_text: true,
            supports_annotations: true,
            text_settings: None,
            sidebar_open: false,
            is_epub: false,
            restored_lastpos: false,
            last_flow_pos: None,
            failed_reason: None,
            recovery_saved_seq: 0,
            recovery_checked: false,
        }
    }

    #[test]
    fn renders_hover_highlights_aa_close_and_aa_dirty_dot() {
        let tabs = vec![dummy_tab(false), dummy_tab(true)];
        let w = 640u32;
        let h = bar_height(1.0);
        let mut buf = vec![0u32; (w * h) as usize];
        draw(&mut buf, w, h, 1.0, &tabs, 0, TabHover { tab: Some(1), close: Some(1), ctrl: Some(TabHit::CloseWin) }, None);

        let (x0, _x1) = tabs_bounds(w, 1.0);
        // Tab 0 is active, tab 1 has hover background.
        assert_eq!(buf[2 * w as usize + (x0 + 10) as usize], TAB_ACTIVE_BG);
        assert_eq!(buf[2 * w as usize + (x0 + 210) as usize], TAB_HOVER_BG);
        // Window close button hover is red.
        assert_eq!(buf[2 * w as usize + (w - 10) as usize], WIN_CLOSE_HOVER_BG);
        // Dirty dot on tab 1 rendered in TEXT_INACTIVE.
        assert!(buf.iter().any(|&p| p == TEXT_INACTIVE));
        // Close X on hovered tab 1 rendered in TEXT_ACTIVE.
        assert!(buf.iter().any(|&p| p == TEXT_ACTIVE));
        assert!(buf.iter().any(|&p| p == CLOSE_HOVER_BG));
    }

    #[test]
    fn hit_test_merged_bar_regions() {
        let w = 800u32;
        assert_eq!(hit_test(10.0, 10.0, w, 1.0, 2), TabHit::Drag);
        assert_eq!(hit_test(40.0, 10.0, w, 1.0, 2), TabHit::Menu);
        assert_eq!(hit_test(70.0, 10.0, w, 1.0, 2), TabHit::Tab(0));
        assert_eq!(hit_test(600.0, 10.0, w, 1.0, 2), TabHit::Drag);
        assert_eq!(hit_test(680.0, 10.0, w, 1.0, 2), TabHit::Minimize);
        assert_eq!(hit_test(730.0, 10.0, w, 1.0, 2), TabHit::Maximize);
        assert_eq!(hit_test(780.0, 10.0, w, 1.0, 2), TabHit::CloseWin);
    }
}
