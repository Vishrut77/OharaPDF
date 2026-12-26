use std::cmp::Ordering;
use std::path::Path;
use std::sync::Mutex;

use image::ImageReader;
use std::io::Cursor;

use crate::document::{Bitmap, Document, PageText};
use crate::image_doc::{detect_image_format, picture_dimensions_bytes};
use crate::zip_read::ZipArchive;

/// Check whether `path` has a `.cbz` extension.
pub fn is_cbz_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("cbz"))
}

/// Comic Book ZIP (`.cbz`) document backed by `ZipArchive`.
/// Pages are decoded lazily on demand and only the last decoded page is cached.
pub struct CbzDocument {
    archive: ZipArchive,
    entries: Vec<String>,
    sizes_pt: Vec<(f32, f32)>,
    cache: Mutex<Option<(usize, u32, u32, Vec<u8>)>>,
}

impl CbzDocument {
    pub fn open(path: &Path) -> Result<Self, String> {
        let archive = ZipArchive::open(path)?;
        let mut entries: Vec<String> = archive
            .entry_names()
            .into_iter()
            .filter(|name| is_image_entry(name))
            .collect();
        entries.sort_by(|a, b| natural_cmp(a, b));
        if entries.is_empty() {
            return Err("CBZ archive contains no supported images.".to_string());
        }
        let mut sizes_pt = Vec::with_capacity(entries.len());
        for name in &entries {
            let dim = archive
                .read_entry(name)
                .ok()
                .and_then(|bytes| picture_dimensions_bytes(&bytes, Some(name)).ok())
                .unwrap_or((800, 1100));
            // 96 px/in -> 72 pt/in.
            sizes_pt.push((dim.0 as f32 * 0.75, dim.1 as f32 * 0.75));
        }
        Ok(Self {
            archive,
            entries,
            sizes_pt,
            cache: Mutex::new(None),
        })
    }

    fn decode_page(&self, page: usize) -> Result<(u32, u32, Vec<u8>), String> {
        if let Ok(guard) = self.cache.lock() {
            if let Some((p, w, h, ref rgb)) = *guard {
                if p == page {
                    return Ok((w, h, rgb.clone()));
                }
            }
        }
        let name = self.entries.get(page).ok_or_else(|| "Page out of range.".to_string())?;
        let bytes = self.archive.read_entry(name)?;
        let fmt = detect_image_format(&bytes, Some(Path::new(name)))
            .ok_or_else(|| format!("Unsupported image in CBZ: {name}"))?;
        let mut reader = ImageReader::new(Cursor::new(&bytes));
        reader.set_format(fmt);
        let img = reader.decode().map_err(|e| format!("Failed to decode '{name}': {e}"))?;
        let rgb_img = img.to_rgb8();
        let (w, h) = rgb_img.dimensions();
        let raw = rgb_img.into_raw();
        if let Ok(mut guard) = self.cache.lock() {
            *guard = Some((page, w, h, raw.clone()));
        }
        Ok((w, h, raw))
    }
}

impl Document for CbzDocument {
    fn page_count(&self) -> usize {
        self.entries.len()
    }

    fn page_size(&self, page: usize, rotation: u16) -> (f32, f32) {
        let (w, h) = self.sizes_pt.get(page).copied().unwrap_or((612.0, 792.0));
        if matches!(rotation % 360, 90 | 270) {
            (h, w)
        } else {
            (w, h)
        }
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
        let (sw, sh, src) = self.decode_page(page)?;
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
                    90 => {
                        let ox = fy * sw / full_h.max(1);
                        let oy = (full_w.saturating_sub(1).saturating_sub(fx)) * sh / full_w.max(1);
                        (ox.min(sw - 1), oy.min(sh - 1))
                    }
                    180 => {
                        let ox = (full_w.saturating_sub(1).saturating_sub(fx)) * sw / full_w.max(1);
                        let oy = (full_h.saturating_sub(1).saturating_sub(fy)) * sh / full_h.max(1);
                        (ox.min(sw - 1), oy.min(sh - 1))
                    }
                    270 => {
                        let ox = (full_h.saturating_sub(1).saturating_sub(fy)) * sw / full_h.max(1);
                        let oy = fx * sh / full_w.max(1);
                        (ox.min(sw - 1), oy.min(sh - 1))
                    }
                    _ => {
                        let ox = fx * sw / full_w.max(1);
                        let oy = fy * sh / full_h.max(1);
                        (ox.min(sw - 1), oy.min(sh - 1))
                    }
                };
                let si = (sy as usize * sw as usize + sx as usize) * 3;
                let di = (dy as usize * rw as usize + dx as usize) * 4;
                out[di..di + 3].copy_from_slice(&src[si..si + 3]);
                out[di + 3] = 255;
            }
        }
        Ok(Bitmap {
            width: rw,
            height: rh,
            pixels: out,
        })
    }

    fn supports_text(&self) -> bool {
        false
    }

    fn supports_annotations(&self) -> bool {
        false
    }
}

fn is_image_entry(name: &str) -> bool {
    if name.ends_with('/') || name.contains("__MACOSX/") {
        return false;
    }
    let ext = Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    matches!(
        ext.as_deref(),
        Some("png" | "jpg" | "jpeg" | "jfif" | "gif" | "bmp" | "webp" | "tif" | "tiff")
    )
}

/// Natural sort so `page2.jpg` comes before `page10.jpg`.
fn natural_cmp(a: &str, b: &str) -> Ordering {
    let mut ai = a.bytes().peekable();
    let mut bi = b.bytes().peekable();
    while let (Some(&ac), Some(&bc)) = (ai.peek(), bi.peek()) {
        if ac.is_ascii_digit() && bc.is_ascii_digit() {
            let mut an: u64 = 0;
            while let Some(&d) = ai.peek() {
                if !d.is_ascii_digit() {
                    break;
                }
                an = an.saturating_mul(10).saturating_add((d - b'0') as u64);
                ai.next();
            }
            let mut bn: u64 = 0;
            while let Some(&d) = bi.peek() {
                if !d.is_ascii_digit() {
                    break;
                }
                bn = bn.saturating_mul(10).saturating_add((d - b'0') as u64);
                bi.next();
            }
            match an.cmp(&bn) {
                Ordering::Equal => continue,
                other => return other,
            }
        }
        let al = ac.to_ascii_lowercase();
        let bl = bc.to_ascii_lowercase();
        match al.cmp(&bl) {
            Ordering::Equal => {
                ai.next();
                bi.next();
            }
            other => return other,
        }
    }
    ai.count().cmp(&bi.count())
}
