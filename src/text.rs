use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::null_mut;
use std::slice;

use windows_sys::Win32::Foundation::{RECT, SIZE};
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CLIP_DEFAULT_PRECIS,
    CreateCompatibleDC, CreateDIBSection, CreateFontW, DEFAULT_CHARSET, DEFAULT_PITCH,
    DIB_RGB_COLORS, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER,
    DeleteDC, DeleteObject, DrawTextW, FF_DONTCARE, FW_BOLD, FW_NORMAL, GetTextExtentPoint32W,
    HBITMAP, HDC, HFONT, HGDIOBJ, OUT_DEFAULT_PRECIS, SelectObject, SetBkMode, SetTextColor,
    TRANSPARENT,
};

const MAX_FONT_CACHE: usize = 8;
const MAX_CACHED_DIB_PIXELS: u64 = 512 * 128;
const MAX_WIDE_BUF_CAP: usize = 4096;
const SEGOE_UI_WIDE: &[u16] = &[
    b'S' as u16,
    b'e' as u16,
    b'g' as u16,
    b'o' as u16,
    b'e' as u16,
    b' ' as u16,
    b'U' as u16,
    b'I' as u16,
    0,
];

/// Draws UI text using a reusable Windows GDI memory DC, DIB section, and Segoe UI font.
pub struct TextRenderer {
    hdc: HDC,
    hbm: HBITMAP,
    dib_bits: *mut u32,
    dib_w: u32,
    dib_h: u32,
    fonts: Vec<(i32, bool, HFONT)>,
    active_font: HFONT,
    font_px: i32,
    font_bold: bool,
    old_hbm: HGDIOBJ,
    old_font: HGDIOBJ,
    wide_buf: Vec<u16>,
}

impl TextRenderer {
    /// Create a reusable GDI memory DC for drawing text.
    pub fn load() -> Result<Self, String> {
        let hdc = unsafe { CreateCompatibleDC(null_mut()) };
        if hdc.is_null() {
            return Err("CreateCompatibleDC failed.".to_string());
        }
        unsafe {
            SetBkMode(hdc, TRANSPARENT as i32);
            SetTextColor(hdc, 0x00FF_FFFF);
        }
        Ok(Self {
            hdc,
            hbm: null_mut(),
            dib_bits: null_mut(),
            dib_w: 0,
            dib_h: 0,
            fonts: Vec::with_capacity(MAX_FONT_CACHE),
            active_font: null_mut(),
            font_px: 0,
            font_bold: false,
            old_hbm: null_mut(),
            old_font: null_mut(),
            wide_buf: Vec::new(),
        })
    }

    fn encode_wide(&mut self, text: &str) {
        if self.wide_buf.capacity() > MAX_WIDE_BUF_CAP && text.len().saturating_mul(2) < MAX_WIDE_BUF_CAP {
            self.wide_buf = Vec::new();
        }
        self.wide_buf.clear();
        self.wide_buf.extend(text.encode_utf16());
    }

    /// Measure the width and height in pixels of a single-line string at `px`.
    pub fn measure_text(&mut self, text: &str, px: f32) -> (u32, u32) {
        if text.is_empty() || !self.ensure_font(px, false) {
            return (0, 0);
        }
        self.encode_wide(text);
        let mut size = SIZE { cx: 0, cy: 0 };
        unsafe {
            GetTextExtentPoint32W(self.hdc, self.wide_buf.as_ptr(), self.wide_buf.len() as i32, &mut size);
        }
        (size.cx.max(0) as u32, size.cy.max(0) as u32)
    }

    /// Draw text inside `(x, y, w, h)` and alpha-blend it into `buf` (`0x00RRGGBB`).
    #[allow(clippy::too_many_arguments)]
    pub fn draw_text_in_rect(
        &mut self,
        buf: &mut [u32],
        buf_w: u32,
        buf_h: u32,
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        text: &str,
        px: f32,
        color: u32,
        center: bool,
        ellipsis: bool,
    ) {
        self.draw_styled_in_rect(buf, buf_w, buf_h, x, y, w, h, text, px, color, center, ellipsis, false);
    }

    /// Draw bold text inside `(x, y, w, h)` centered/clipped cleanly.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_bold_in_rect(
        &mut self,
        buf: &mut [u32],
        buf_w: u32,
        buf_h: u32,
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        text: &str,
        px: f32,
        color: u32,
    ) {
        self.draw_styled_in_rect(buf, buf_w, buf_h, x, y, w, h, text, px, color, true, false, true);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_bold_left_in_rect(
        &mut self,
        buf: &mut [u32],
        buf_w: u32,
        buf_h: u32,
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        text: &str,
        px: f32,
        color: u32,
    ) {
        self.draw_styled_in_rect(buf, buf_w, buf_h, x, y, w, h, text, px, color, false, false, true);
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_styled_in_rect(
        &mut self,
        buf: &mut [u32],
        buf_w: u32,
        buf_h: u32,
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        text: &str,
        px: f32,
        color: u32,
        center: bool,
        ellipsis: bool,
        bold: bool,
    ) {
        let x0 = x.max(0) as u32;
        let y0 = y.max(0) as u32;
        let x1 = (x + w as i32).min(buf_w as i32).max(0) as u32;
        let y1 = (y + h as i32).min(buf_h as i32).max(0) as u32;
        let cw = x1.saturating_sub(x0);
        let ch = y1.saturating_sub(y0);
        if cw == 0 || ch == 0 || text.is_empty() {
            return;
        }
        if !self.ensure_dib(cw, ch) || !self.ensure_font(px, bold) {
            return;
        }

        self.encode_wide(text);
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: cw as i32,
            bottom: ch as i32,
        };
        let mut flags = DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX;
        flags |= if center { DT_CENTER } else { DT_LEFT };
        if ellipsis {
            flags |= DT_END_ELLIPSIS;
        }

        self.clear_dib_region(cw, ch);
        unsafe {
            DrawTextW(self.hdc, self.wide_buf.as_ptr(), self.wide_buf.len() as i32, &mut rect, flags);
        }
        self.blend_to_buffer(buf, buf_w, x0, y0, cw, ch, color);
    }

    fn ensure_dib(&mut self, w: u32, h: u32) -> bool {
        let req_pixels = (w as u64).saturating_mul(h as u64);
        let cur_pixels = (self.dib_w as u64).saturating_mul(self.dib_h as u64);
        if !self.hbm.is_null() && w <= self.dib_w && h <= self.dib_h {
            if cur_pixels <= MAX_CACHED_DIB_PIXELS || req_pixels > MAX_CACHED_DIB_PIXELS {
                return true;
            }
        }
        let (new_w, new_h) = if req_pixels > MAX_CACHED_DIB_PIXELS || cur_pixels > MAX_CACHED_DIB_PIXELS {
            (w, h)
        } else {
            (self.dib_w.max(w), self.dib_h.max(h))
        };

        let mut bmi: BITMAPINFO = unsafe { zeroed() };
        bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = new_w as i32;
        bmi.bmiHeader.biHeight = -(new_h as i32); // Top-down so row 0 is at the top.
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB;

        let mut bits: *mut c_void = null_mut();
        let new_hbm = unsafe {
            CreateDIBSection(self.hdc, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0)
        };
        if new_hbm.is_null() || bits.is_null() {
            return false;
        }

        let prev = unsafe { SelectObject(self.hdc, new_hbm) };
        if self.old_hbm.is_null() {
            self.old_hbm = prev;
        }
        if !self.hbm.is_null() {
            unsafe { DeleteObject(self.hbm) };
        }
        self.hbm = new_hbm;
        self.dib_bits = bits as *mut u32;
        self.dib_w = new_w;
        self.dib_h = new_h;
        true
    }

    fn ensure_font(&mut self, px: f32, bold: bool) -> bool {
        let target_px = px.round().max(1.0) as i32;
        if !self.active_font.is_null() && self.font_px == target_px && self.font_bold == bold {
            return true;
        }
        if let Some(pos) = self.fonts.iter().position(|&(p, b, _)| p == target_px && b == bold) {
            let entry = self.fonts.remove(pos);
            let hfont = entry.2;
            let prev = unsafe { SelectObject(self.hdc, hfont) };
            if self.old_font.is_null() {
                self.old_font = prev;
            }
            self.active_font = hfont;
            self.font_px = target_px;
            self.font_bold = bold;
            self.fonts.push(entry);
            return true;
        }
        let weight = if bold { FW_BOLD } else { FW_NORMAL } as i32;
        let new_font = unsafe {
            CreateFontW(
                -target_px,
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                OUT_DEFAULT_PRECIS as u32,
                CLIP_DEFAULT_PRECIS as u32,
                5u32, // CLEARTYPE_QUALITY for full 256-level smooth glyph contours
                (DEFAULT_PITCH | FF_DONTCARE) as u32,
                SEGOE_UI_WIDE.as_ptr(),
            )
        };
        if new_font.is_null() {
            return false;
        }

        let prev = unsafe { SelectObject(self.hdc, new_font) };
        if self.old_font.is_null() {
            self.old_font = prev;
        }
        self.active_font = new_font;
        self.font_px = target_px;
        self.font_bold = bold;
        if self.fonts.len() >= MAX_FONT_CACHE {
            let (_, _, evicted) = self.fonts.remove(0);
            if !evicted.is_null() {
                unsafe { DeleteObject(evicted) };
            }
        }
        self.fonts.push((target_px, bold, new_font));
        true
    }

    fn clear_dib_region(&mut self, w: u32, h: u32) {
        let dib = unsafe { slice::from_raw_parts_mut(self.dib_bits, (self.dib_w * self.dib_h) as usize) };
        for row in 0..h as usize {
            let start = row * self.dib_w as usize;
            dib[start..start + w as usize].fill(0);
        }
    }

    fn blend_to_buffer(
        &self,
        buf: &mut [u32],
        buf_w: u32,
        dst_x: u32,
        dst_y: u32,
        w: u32,
        h: u32,
        color: u32,
    ) {
        let dib = unsafe { slice::from_raw_parts(self.dib_bits, (self.dib_w * self.dib_h) as usize) };
        for row in 0..h as usize {
            let src_start = row * self.dib_w as usize;
            let dst_start = (dst_y as usize + row) * buf_w as usize + dst_x as usize;
            let src_row = &dib[src_start..src_start + w as usize];
            let dst_row = &mut buf[dst_start..dst_start + w as usize];
            for (dst_px, &src_px) in dst_row.iter_mut().zip(src_row) {
                if src_px == 0 {
                    continue;
                }
                let sr = (src_px >> 16) & 0xFF;
                let sg = (src_px >> 8) & 0xFF;
                let sb = src_px & 0xFF;
                let alpha = ((sr + sg + sb + 1) / 3) as u8;
                if alpha > 0 {
                    *dst_px = blend(*dst_px, color, alpha);
                }
            }
        }
    }
}

impl Drop for TextRenderer {
    fn drop(&mut self) {
        unsafe {
            if !self.old_font.is_null() {
                SelectObject(self.hdc, self.old_font);
            }
            if !self.old_hbm.is_null() {
                SelectObject(self.hdc, self.old_hbm);
            }
            for (_, _, hfont) in self.fonts.drain(..) {
                if !hfont.is_null() {
                    DeleteObject(hfont);
                }
            }
            if !self.hbm.is_null() {
                DeleteObject(self.hbm);
            }
            if !self.hdc.is_null() {
                DeleteDC(self.hdc);
            }
        }
    }
}

fn blend(bg: u32, fg: u32, alpha: u8) -> u32 {
    if alpha == 255 {
        return fg;
    }
    // Gamma-softened alpha removes thick/noisy fringes on both light and dark themes.
    let fg_l = ((fg >> 16) & 0xFF) + ((fg >> 8) & 0xFF) + (fg & 0xFF);
    let bg_l = ((bg >> 16) & 0xFF) + ((bg >> 8) & 0xFF) + (bg & 0xFF);
    let a = if fg_l < bg_l {
        // Dark text on light bg: thin out soft AA edges for crisp, slender glyphs.
        ((alpha as u32 * alpha as u32) + 127) / 255
    } else {
        alpha as u32
    };
    let inv = 255 - a;
    let r = (((fg >> 16) & 0xFF) * a + ((bg >> 16) & 0xFF) * inv) / 255;
    let g = (((fg >> 8) & 0xFF) * a + ((bg >> 8) & 0xFF) * inv) / 255;
    let b = ((fg & 0xFF) * a + (bg & 0xFF) * inv) / 255;
    (r << 16) | (g << 8) | b
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Threading::{GR_GDIOBJECTS, GetCurrentProcess, GetGuiResources};

    #[test]
    fn font_cache_bounded_dib_shrinks_and_no_gdi_leaks() {
        let _ = TextRenderer::load(); // warm up GDI
        let gdi0 = unsafe { GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS) };
        {
            let mut tr = TextRenderer::load().unwrap();
            for sz in 10..26 {
                let (w, h) = tr.measure_text("Settings & Shortcuts", sz as f32);
                assert!(w > 0 && h > 0);
                assert!(tr.fonts.len() <= MAX_FONT_CACHE);
            }
            let mut big_buf = vec![0u32; 1024 * 200];
            tr.draw_text_in_rect(&mut big_buf, 1024, 200, 0, 0, 1024, 200, "Large temporary rect", 14.0, 0x00FF_FFFF, false, false);
            assert!(tr.dib_w == 1024 && tr.dib_h == 200);

            let mut small_buf = vec![0u32; 200 * 32];
            tr.draw_bold_in_rect(&mut small_buf, 200, 32, 0, 0, 200, 32, "Small", 14.0, 0x00FF_FFFF);
            assert_eq!((tr.dib_w, tr.dib_h), (200, 32));
        }
        let gdi1 = unsafe { GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS) };
        assert_eq!(gdi1, gdi0, "GDI objects leaked by TextRenderer: {gdi0} -> {gdi1}");
    }
}
