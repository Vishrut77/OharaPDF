use std::ffi::c_void;
use std::ptr::{copy_nonoverlapping, null_mut};

use windows_sys::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use winit::event::KeyEvent;
use winit::keyboard::{Key, NamedKey};

use crate::text::TextRenderer;
use crate::toolbar::RectPx;

const CF_UNICODETEXT: u32 = 13;
const FONT_SIZE_PX: f32 = 13.0;

const BOX_BG: u32 = 0x001C1C1C;
const BOX_BORDER: u32 = 0x004A4A4A;
const BOX_FOCUS_BORDER: u32 = 0x006A9EFF;
const BOX_SELECT_BG: u32 = 0x002B579A;
const TEXT_COLOR: u32 = 0x00E0E0E0;
const CARET_COLOR: u32 = 0x00FFFFFF;

/// Result of handling one keyboard event in `TextInput`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextEditResult {
    pub text_changed: bool,
    pub redraw: bool,
}

/// Reusable single-line Unicode text input widget with Win32 clipboard support.
#[derive(Clone, Default)]
pub struct TextInput {
    pub text: String,
    pub caret: usize,
    pub selected_all: bool,
    pub focused: bool,
    scroll_px: u32,
}

impl TextInput {
    pub fn focus_select_all(&mut self) {
        self.focused = true;
        self.caret = self.text.len();
        self.selected_all = !self.text.is_empty();
    }

    pub fn blur(&mut self) {
        self.focused = false;
        self.selected_all = false;
    }

    /// Replace text programmatically, clamping caret to the end and resetting selection/scroll.
    pub fn set_text(&mut self, text: &str) {
        self.text = text.to_string();
        self.caret = self.text.len();
        self.selected_all = false;
        self.scroll_px = 0;
    }

    /// Handle one key press event; returns whether text changed and whether redraw is needed.
    pub fn handle_key(&mut self, event: &KeyEvent, ctrl: bool) -> TextEditResult {
        if !self.focused {
            return TextEditResult { text_changed: false, redraw: false };
        }
        if ctrl {
            return self.handle_ctrl(event);
        }
        match &event.logical_key {
            Key::Named(NamedKey::Backspace) => self.backspace(),
            Key::Named(NamedKey::Delete) => self.delete_forward(),
            Key::Named(NamedKey::ArrowLeft) => self.move_left(),
            Key::Named(NamedKey::ArrowRight) => self.move_right(),
            Key::Named(NamedKey::Home) => self.move_edge(false),
            Key::Named(NamedKey::End) => self.move_edge(true),
            _ => self.insert_event_text(event),
        }
    }

    /// Place the caret at the character boundary closest to click position `cx`.
    pub fn click(
        &mut self,
        cx: f64,
        rect: RectPx,
        scale: f64,
        mut text_renderer: Option<&mut TextRenderer>,
    ) {
        self.focused = true;
        self.selected_all = false;
        let pad = (6.0 * scale).round() as i32;
        let click_x = cx as i32 - (rect.x as i32 + pad) + self.scroll_px as i32;
        if click_x <= 0 || self.text.is_empty() {
            self.caret = 0;
            return;
        }
        let px = FONT_SIZE_PX * scale as f32;
        self.caret = nearest_char_boundary(&self.text, click_x, px, text_renderer.as_deref_mut());
    }

    /// Draw the box, optional full-text selection highlight, clipped text, and solid caret.
    pub fn draw(
        &mut self,
        buf: &mut [u32],
        win_w: u32,
        win_h: u32,
        scale: f64,
        r: RectPx,
        mut text: Option<&mut TextRenderer>,
    ) {
        let border = if self.focused { BOX_FOCUS_BORDER } else { BOX_BORDER };
        fill_rect(buf, win_w, win_h, r.x, r.y, r.w, r.h, border);
        if r.w > 2 && r.h > 2 {
            fill_rect(buf, win_w, win_h, r.x + 1, r.y + 1, r.w - 2, r.h - 2, BOX_BG);
        }

        let Some(tr) = text.as_deref_mut() else { return };
        let pad = (6.0 * scale).round() as u32;
        if r.w <= pad * 2 + 2 || r.h <= 4 {
            return;
        }
        let inner_x = r.x + pad;
        let inner_w = r.w - pad * 2;
        let px = FONT_SIZE_PX * scale as f32;

        let caret_prefix = &self.text[..self.caret.min(self.text.len())];
        let (caret_off_w, _) = tr.measure_text(caret_prefix, px);
        self.adjust_scroll(caret_off_w, inner_w);

        let (full_w, _) = tr.measure_text(&self.text, px);
        if self.focused && self.selected_all && full_w > 0 {
            let sel_w = full_w.saturating_sub(self.scroll_px).min(inner_w);
            fill_rect(buf, win_w, win_h, inner_x, r.y + 3, sel_w, r.h - 6, BOX_SELECT_BG);
        }

        let draw_x = inner_x as i32 - self.scroll_px as i32;
        let draw_w = inner_w + self.scroll_px;
        let _ = draw_w;
        if !self.text.is_empty() {
            draw_clipped_text(tr, buf, win_w, win_h, inner_x, r.y + 1, inner_w, r.h - 2, draw_x, &self.text, px);
        }

        if self.focused {
            let rel_caret = caret_off_w.saturating_sub(self.scroll_px).min(inner_w);
            let caret_w = (1.5 * scale).round().max(1.0) as u32;
            fill_rect(buf, win_w, win_h, inner_x + rel_caret, r.y + 4, caret_w, r.h - 8, CARET_COLOR);
        }
    }

    fn adjust_scroll(&mut self, caret_x: u32, inner_w: u32) {
        if caret_x < self.scroll_px {
            self.scroll_px = caret_x;
        } else if caret_x > self.scroll_px + inner_w {
            self.scroll_px = caret_x - inner_w;
        }
    }

    fn handle_ctrl(&mut self, event: &KeyEvent) -> TextEditResult {
        if is_ascii_char(&event.logical_key, 'a') {
            self.selected_all = !self.text.is_empty();
            self.caret = self.text.len();
            return TextEditResult { text_changed: false, redraw: true };
        }
        if is_ascii_char(&event.logical_key, 'c') {
            if !self.text.is_empty() {
                clipboard_set_text(&self.text);
            }
            return TextEditResult { text_changed: false, redraw: false };
        }
        if is_ascii_char(&event.logical_key, 'v') {
            if let Some(pasted) = clipboard_get_text() {
                return self.insert_str(&pasted);
            }
        }
        TextEditResult { text_changed: false, redraw: false }
    }

    fn backspace(&mut self) -> TextEditResult {
        if self.selected_all {
            return self.clear_selection();
        }
        if self.caret == 0 {
            return TextEditResult { text_changed: false, redraw: false };
        }
        let prev = prev_boundary(&self.text, self.caret);
        self.text.drain(prev..self.caret);
        self.caret = prev;
        TextEditResult { text_changed: true, redraw: true }
    }

    fn delete_forward(&mut self) -> TextEditResult {
        if self.selected_all {
            return self.clear_selection();
        }
        if self.caret >= self.text.len() {
            return TextEditResult { text_changed: false, redraw: false };
        }
        let next = next_boundary(&self.text, self.caret);
        self.text.drain(self.caret..next);
        TextEditResult { text_changed: true, redraw: true }
    }

    fn move_left(&mut self) -> TextEditResult {
        if self.selected_all {
            self.selected_all = false;
            self.caret = 0;
            return TextEditResult { text_changed: false, redraw: true };
        }
        if self.caret == 0 {
            return TextEditResult { text_changed: false, redraw: false };
        }
        self.caret = prev_boundary(&self.text, self.caret);
        TextEditResult { text_changed: false, redraw: true }
    }

    fn move_right(&mut self) -> TextEditResult {
        if self.selected_all {
            self.selected_all = false;
            self.caret = self.text.len();
            return TextEditResult { text_changed: false, redraw: true };
        }
        if self.caret >= self.text.len() {
            return TextEditResult { text_changed: false, redraw: false };
        }
        self.caret = next_boundary(&self.text, self.caret);
        TextEditResult { text_changed: false, redraw: true }
    }

    fn move_edge(&mut self, to_end: bool) -> TextEditResult {
        let target = if to_end { self.text.len() } else { 0 };
        let changed = self.selected_all || self.caret != target;
        self.selected_all = false;
        self.caret = target;
        TextEditResult { text_changed: false, redraw: changed }
    }

    fn clear_selection(&mut self) -> TextEditResult {
        let changed = !self.text.is_empty();
        self.text.clear();
        self.caret = 0;
        self.selected_all = false;
        self.scroll_px = 0;
        TextEditResult { text_changed: changed, redraw: true }
    }

    fn insert_event_text(&mut self, event: &KeyEvent) -> TextEditResult {
        let Some(raw) = event.text.as_ref() else {
            return TextEditResult { text_changed: false, redraw: false };
        };
        let clean: String = raw.chars().filter(|c| !c.is_control()).collect();
        self.insert_str(&clean)
    }

    pub fn insert_str(&mut self, raw: &str) -> TextEditResult {
        let clean: String = raw.chars().map(|c| if c == '\r' || c == '\n' { ' ' } else { c }).filter(|c| !c.is_control()).collect();
        if clean.is_empty() {
            return TextEditResult { text_changed: false, redraw: false };
        }
        if self.selected_all {
            self.text.clear();
            self.caret = 0;
            self.selected_all = false;
        }
        let pos = self.caret.min(self.text.len());
        self.text.insert_str(pos, &clean);
        self.caret = pos + clean.len();
        TextEditResult { text_changed: true, redraw: true }
    }
}

fn draw_clipped_text(
    tr: &mut TextRenderer,
    buf: &mut [u32],
    win_w: u32,
    win_h: u32,
    clip_x: u32,
    clip_y: u32,
    clip_w: u32,
    clip_h: u32,
    draw_x: i32,
    text: &str,
    px: f32,
) {
    if draw_x >= clip_x as i32 {
        tr.draw_text_in_rect(buf, win_w, win_h, clip_x as i32, clip_y as i32, clip_w, clip_h, text, px, TEXT_COLOR, false, false);
        return;
    }
    let skip = (clip_x as i32 - draw_x) as u32;
    let mut start = 0;
    for (idx, _) in text.char_indices() {
        let (w, _) = tr.measure_text(&text[..idx], px);
        if w >= skip {
            break;
        }
        start = idx;
    }
    tr.draw_text_in_rect(buf, win_w, win_h, clip_x as i32, clip_y as i32, clip_w, clip_h, &text[start..], px, TEXT_COLOR, false, false);
}

fn nearest_char_boundary(text: &str, target_x: i32, px: f32, tr: Option<&mut TextRenderer>) -> usize {
    let Some(tr) = tr else { return text.len() };
    let mut best = 0;
    let mut best_dist = target_x.abs();
    for (idx, ch) in text.char_indices() {
        let end = idx + ch.len_utf8();
        let (w, _) = tr.measure_text(&text[..end], px);
        let dist = (w as i32 - target_x).abs();
        if dist <= best_dist {
            best_dist = dist;
            best = end;
        }
    }
    best
}

fn prev_boundary(s: &str, idx: usize) -> usize {
    s[..idx].char_indices().next_back().map_or(0, |(i, _)| i)
}

fn next_boundary(s: &str, idx: usize) -> usize {
    s[idx..].chars().next().map_or(s.len(), |c| idx + c.len_utf8())
}

pub(crate) fn is_ascii_char(key: &Key, target: char) -> bool {
    matches!(key, Key::Character(s) if {
        let mut it = s.chars();
        it.next().is_some_and(|c| c.eq_ignore_ascii_case(&target)) && it.next().is_none()
    })
}

pub(crate) fn clipboard_get_text() -> Option<String> {
    // Open the Windows clipboard to read CF_UNICODETEXT.
    if unsafe { OpenClipboard(null_mut()) } == 0 {
        return None;
    }
    let result = read_clipboard_unicode();
    // Release clipboard ownership immediately.
    unsafe { CloseClipboard() };
    result
}

fn read_clipboard_unicode() -> Option<String> {
    // Retrieve the clipboard handle for UTF-16 text.
    let handle: HANDLE = unsafe { GetClipboardData(CF_UNICODETEXT) };
    if handle.is_null() {
        return None;
    }
    // Lock global memory pointer while copying UTF-16 code units.
    let ptr = unsafe { GlobalLock(handle as HGLOBAL) } as *const u16;
    if ptr.is_null() {
        return None;
    }
    let mut len = 0usize;
    // Scan up to the null terminator (capped to avoid malformed memory overrun).
    while len < 65536 && unsafe { *ptr.add(len) } != 0 {
        len += 1;
    }
    // SAFETY: `ptr` points to at least `len` valid `u16` elements while locked.
    let slice = unsafe { std::slice::from_raw_parts(ptr, len) };
    let text = String::from_utf16_lossy(slice);
    // Unlock global memory handle before returning.
    unsafe { GlobalUnlock(handle as HGLOBAL) };
    Some(text)
}

pub fn clipboard_set_text(text: &str) {
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    wide.push(0);
    let bytes = wide.len() * std::mem::size_of::<u16>();
    // Allocate moveable Win32 global memory for clipboard transfer.
    let hmem = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes) };
    if hmem.is_null() {
        return;
    }
    // Lock global memory so UTF-16 bytes can be copied into it.
    let ptr = unsafe { GlobalLock(hmem) } as *mut u16;
    if ptr.is_null() {
        // Free allocation on lock failure.
        unsafe { GlobalFree(hmem) };
        return;
    }
    // SAFETY: `ptr` has capacity for `wide.len()` `u16` values.
    unsafe { copy_nonoverlapping(wide.as_ptr(), ptr, wide.len()) };
    // Unlock global memory before handing ownership to Windows.
    unsafe { GlobalUnlock(hmem) };

    // Open clipboard, replace content, and set CF_UNICODETEXT.
    if unsafe { OpenClipboard(null_mut()) } == 0 {
        // Free unowned memory on open failure.
        unsafe { GlobalFree(hmem) };
        return;
    }
    // Clear existing clipboard formats and transfer `hmem` ownership.
    unsafe { EmptyClipboard() };
    // Set clipboard text; free `hmem` only if Windows rejected it.
    if unsafe { SetClipboardData(CF_UNICODETEXT, hmem as HANDLE) }.is_null() {
        // Free global memory because SetClipboardData failed to take ownership.
        unsafe { GlobalFree(hmem) };
    }
    // Close clipboard immediately.
    unsafe { CloseClipboard() };
}

fn fill_rect(buf: &mut [u32], win_w: u32, win_h: u32, x: u32, y: u32, w: u32, h: u32, color: u32) {
    let x1 = (x + w).min(win_w);
    let y1 = (y + h).min(win_h);
    for row in y..y1 {
        let start = row as usize * win_w as usize + x as usize;
        let end = row as usize * win_w as usize + x1 as usize;
        if start < end && end <= buf.len() {
            let _: &[u32] = &buf[start..end];
            buf[start..end].fill(color);
        }
    }
}

// Keep c_void import alive cleanly on all configurations.
const _: usize = std::mem::size_of::<*const c_void>();

#[cfg(test)]
mod tests {
    use super::TextInput;

    #[test]
    fn supports_unicode_editing_navigation_and_select_all_replace() {
        let mut inp = TextInput::default();
        inp.focus_select_all();
        assert!(inp.insert_str("aहिé").text_changed);
        assert_eq!(inp.text, "aहिé");

        assert!(inp.move_left().redraw);
        assert!(inp.backspace().text_changed);
        assert_eq!(inp.text, "aहé");

        assert!(inp.move_edge(false).redraw);
        assert!(inp.delete_forward().text_changed);
        assert_eq!(inp.text, "हé");

        inp.focus_select_all();
        assert!(inp.selected_all);
        assert!(inp.insert_str("new").text_changed);
        assert_eq!(inp.text, "new");
        assert!(!inp.selected_all);
    }

    #[test]
    fn set_text_resets_caret_selection_and_avoids_slice_panics() {
        let mut inp = TextInput::default();
        inp.focus_select_all();
        assert!(inp.insert_str("123456.789x_हिन्दी").text_changed);
        inp.scroll_px = 42;
        assert!(inp.caret > 5);

        inp.set_text("1.00x");
        assert_eq!(inp.text, "1.00x");
        assert_eq!(inp.caret, 5);
        assert!(!inp.selected_all);
        assert_eq!(inp.scroll_px, 0);

        assert!(!inp.move_left().text_changed);
        assert!(inp.backspace().text_changed);
        assert_eq!(inp.text, "1.0x");
        assert!(inp.delete_forward().text_changed);
        assert_eq!(inp.text, "1.0");

        inp.set_text("");
        assert_eq!(inp.caret, 0);
        assert!(!inp.backspace().text_changed);
        assert!(!inp.delete_forward().text_changed);
        assert!(!inp.move_left().text_changed);
    }
}
