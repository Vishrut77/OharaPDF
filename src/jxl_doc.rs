use std::path::Path;

use jxl_oxide::JxlImage;

use crate::document::{Bitmap, Document, PageText};

/// Check whether `path` has a `.jxl` extension.
pub fn is_jxl_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("jxl"))
}

/// Check whether `head` starts with a JPEG XL codestream or container signature.
pub fn has_jxl_header(head: &[u8]) -> bool {
    // Raw codestream: FF 0A
    if head.len() >= 2 && head[0] == 0xFF && head[1] == 0x0A {
        return true;
    }
    // ISOBMFF container: 00 00 00 0C 'J' 'X' 'L' ' ' 0D 0A 87 0A
    const SIG: [u8; 12] = [0x00, 0x00, 0x00, 0x0C, b'J', b'X', b'L', b' ', 0x0D, 0x0A, 0x87, 0x0A];
    head.len() >= SIG.len() && head[..SIG.len()] == SIG
}

/// Single-page JPEG XL (`.jxl`) document decoded via pure-Rust `jxl-oxide`.
pub struct JxlDocument {
    width: u32,
    height: u32,
    rgb: Vec<u8>,
}

impl JxlDocument {
    pub fn open(path: &Path) -> Result<Self, String> {
        let image = JxlImage::builder()
            .open(path)
            .map_err(|e| format!("Failed to open JPEG XL '{}': {e}", path.display()))?;
        let render = image
            .render_frame(0)
            .map_err(|e| format!("Failed to decode JPEG XL frame: {e}"))?;
        let fb = render.image_all_channels();
        let w = fb.width() as u32;
        let h = fb.height() as u32;
        let channels = fb.channels();
        if w == 0 || h == 0 || channels == 0 {
            return Err("JPEG XL image is empty.".to_string());
        }
        let buf = fb.buf();
        let mut rgb = vec![255u8; (w as usize) * (h as usize) * 3];
        for i in 0..(w as usize * h as usize) {
            let base = i * channels;
            let (r, g, b) = if channels >= 3 {
                (buf[base], buf[base + 1], buf[base + 2])
            } else {
                (buf[base], buf[base], buf[base])
            };
            let alpha = if channels >= 4 { buf[base + 3].clamp(0.0, 1.0) } else { 1.0 };
            let r = (r.clamp(0.0, 1.0) * alpha + (1.0 - alpha)) * 255.0;
            let g = (g.clamp(0.0, 1.0) * alpha + (1.0 - alpha)) * 255.0;
            let b = (b.clamp(0.0, 1.0) * alpha + (1.0 - alpha)) * 255.0;
            let di = i * 3;
            rgb[di] = r.round().clamp(0.0, 255.0) as u8;
            rgb[di + 1] = g.round().clamp(0.0, 255.0) as u8;
            rgb[di + 2] = b.round().clamp(0.0, 255.0) as u8;
        }
        Ok(Self { width: w, height: h, rgb })
    }
}

impl Document for JxlDocument {
    fn page_count(&self) -> usize {
        1
    }

    fn page_size(&self, _page: usize, rotation: u16) -> (f32, f32) {
        let (w, h) = (self.width as f32 * 0.75, self.height as f32 * 0.75);
        if matches!(rotation % 360, 90 | 270) { (h, w) } else { (w, h) }
    }

    fn page_text(&self, _page: usize) -> Result<PageText, String> {
        Ok(PageText { chars: Vec::new() })
    }

    fn render_page(&self, page: usize, zoom: f32, rotation: u16) -> Result<Bitmap, String> {
        let (pw, ph) = self.page_size(page, rotation);
        let w = ((pw * zoom).round().max(1.0)) as u32;
        let h = ((ph * zoom).round().max(1.0)) as u32;
        self.render_region(page, zoom, rotation, 0, 0, w, h, &[])
    }

    fn render_region(
        &self,
        page: usize,
        zoom: f32,
        rotation: u16,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
        _skip_annotations: &[(u32, i32)],
    ) -> Result<Bitmap, String> {
        let sw = self.width;
        let sh = self.height;
        let (pw, ph) = self.page_size(page, rotation);
        let full_w = ((pw * zoom).round().max(1.0)) as u32;
        let full_h = ((ph * zoom).round().max(1.0)) as u32;
        let rx = x.min(full_w);
        let ry = y.min(full_h);
        let rw = width.min(full_w.saturating_sub(rx)).max(1);
        let rh = height.min(full_h.saturating_sub(ry)).max(1);
        let mut out = vec![255u8; (rw as usize) * (rh as usize) * 4];

        for dy in 0..rh {
            let fy = ry + dy;
            for dx in 0..rw {
                let fx = rx + dx;
                let (sx, sy) = match rotation % 360 {
                    90 => (fy * sw / full_h.max(1), (full_w.saturating_sub(1).saturating_sub(fx)) * sh / full_w.max(1)),
                    180 => ((full_w.saturating_sub(1).saturating_sub(fx)) * sw / full_w.max(1), (full_h.saturating_sub(1).saturating_sub(fy)) * sh / full_h.max(1)),
                    270 => ((full_h.saturating_sub(1).saturating_sub(fy)) * sw / full_h.max(1), fx * sh / full_w.max(1)),
                    _ => (fx * sw / full_w.max(1), fy * sh / full_h.max(1)),
                };
                let sx = sx.min(sw - 1);
                let sy = sy.min(sh - 1);
                let si = (sy as usize * sw as usize + sx as usize) * 3;
                let di = (dy as usize * rw as usize + dx as usize) * 4;
                out[di..di + 3].copy_from_slice(&self.rgb[si..si + 3]);
                out[di + 3] = 255;
            }
        }
        Ok(Bitmap { width: rw, height: rh, pixels: out })
    }

    fn supports_text(&self) -> bool {
        false
    }

    fn supports_annotations(&self) -> bool {
        false
    }
}
