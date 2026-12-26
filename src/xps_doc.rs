use std::cmp::Ordering;
use std::io::Cursor;
use std::path::Path;
use std::sync::Mutex;

use image::ImageReader;

use crate::document::{Bitmap, Document, PageText};
use crate::image_doc::detect_image_format;
use crate::zip_read::ZipArchive;

/// Check whether `path` has an `.xps` or `.oxps` extension.
pub fn is_xps_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("xps") || e.eq_ignore_ascii_case("oxps"))
}

struct XpsPageMeta {
    entry: String,
    width_px: f32,
    height_px: f32,
}

/// Pure-Rust XPS/OXPS document renderer (zero new crates, cross-platform).
/// Supports `<FixedPage>`, solid `<Path>` rectangles/polygons, `<ImageBrush>` images,
/// and `<Glyphs>` text extraction.
pub struct XpsDocument {
    archive: ZipArchive,
    pages: Vec<XpsPageMeta>,
    cache: Mutex<Option<(usize, u32, u32, Vec<u8>)>>,
}

impl XpsDocument {
    pub fn open(path: &Path) -> Result<Self, String> {
        let archive = ZipArchive::open(path)?;
        let mut entries: Vec<String> = archive
            .entry_names()
            .into_iter()
            .filter(|name| name.to_ascii_lowercase().ends_with(".fpage"))
            .collect();
        entries.sort_by(|a, b| natural_cmp(a, b));
        if entries.is_empty() {
            return Err("XPS archive contains no page entries (.fpage).".to_string());
        }
        let mut pages = Vec::with_capacity(entries.len());
        for entry in entries {
            let (width_px, height_px) = archive
                .read_entry(&entry)
                .ok()
                .and_then(|b| parse_page_size(&decode_xml_bytes(&b)))
                .unwrap_or((816.0, 1056.0));
            pages.push(XpsPageMeta {
                entry,
                width_px: width_px.max(1.0),
                height_px: height_px.max(1.0),
            });
        }
        Ok(Self {
            archive,
            pages,
            cache: Mutex::new(None),
        })
    }

    fn rasterize_page(&self, page: usize) -> Result<(u32, u32, Vec<u8>), String> {
        if let Ok(guard) = self.cache.lock() {
            if let Some((p, w, h, ref rgb)) = *guard {
                if p == page {
                    return Ok((w, h, rgb.clone()));
                }
            }
        }
        let meta = self.pages.get(page).ok_or_else(|| "Page out of range.".to_string())?;
        let w = meta.width_px.round().clamp(1.0, 4096.0) as u32;
        let h = meta.height_px.round().clamp(1.0, 4096.0) as u32;
        let mut rgb = vec![255u8; (w as usize) * (h as usize) * 3];

        if let Ok(bytes) = self.archive.read_entry(&meta.entry) {
            let xml = decode_xml_bytes(&bytes);
            self.draw_paths(&xml, &mut rgb, w, h);
            draw_glyphs(&xml, &mut rgb, w, h);
        }

        if let Ok(mut guard) = self.cache.lock() {
            *guard = Some((page, w, h, rgb.clone()));
        }
        Ok((w, h, rgb))
    }

    fn draw_paths(&self, xml: &str, rgb: &mut [u8], w: u32, h: u32) {
        let (sx, sy, tx, ty) = parse_canvas_transform(xml);
        let mut rest = xml;
        while let Some(pos) = rest.find("<Path") {
            let after = &rest[pos + 5..];
            // Ensure it's `<Path ` or `<Path>` and not `<PathFigure` etc.
            if let Some(first) = after.chars().next() {
                if !first.is_whitespace() && first != '>' && first != '/' {
                    rest = after;
                    continue;
                }
            }
            let Some(gt) = after.find('>') else { break };
            let self_closing = gt > 0 && after.as_bytes()[gt - 1] == b'/';
            let attrs = &after[..gt];
            let body = if self_closing {
                rest = &after[gt + 1..];
                ""
            } else if let Some(close) = after[gt + 1..].find("</Path>") {
                let b = &after[gt + 1..gt + 1 + close];
                rest = &after[gt + 1 + close + 7..];
                b
            } else {
                rest = &after[gt + 1..];
                ""
            };

            let data = extract_attr(attrs, "Data").unwrap_or("");
            let Some((x0, y0, x1, y1)) = parse_path_bbox(data) else { continue };
            let (x0, y0, x1, y1) = (x0 * sx + tx, y0 * sy + ty, x1 * sx + tx, y1 * sy + ty);

            if let Some(fill) = extract_attr(attrs, "Fill").and_then(parse_xps_color) {
                fill_rect_blend(rgb, w, h, x0, y0, x1, y1, fill);
            } else if let Some(img_src) = extract_image_brush_source(body) {
                self.draw_embedded_image(img_src, rgb, w, h, x0, y0, x1, y1);
            }
        }
    }

    fn draw_embedded_image(
        &self,
        src: &str,
        rgb: &mut [u8],
        w: u32,
        h: u32,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
    ) {
        let entry = src.trim_start_matches('/');
        let Ok(bytes) = self.archive.read_entry(entry) else { return };
        let Some(fmt) = detect_image_format(&bytes, Some(Path::new(entry))) else { return };
        let mut reader = ImageReader::new(Cursor::new(&bytes));
        reader.set_format(fmt);
        let Ok(img) = reader.decode() else { return };
        let img_rgb = img.to_rgb8();
        let (sw, sh) = img_rgb.dimensions();
        if sw == 0 || sh == 0 {
            return;
        }
        let raw = img_rgb.into_raw();

        let dx0 = (x0.floor().max(0.0) as u32).min(w);
        let dy0 = (y0.floor().max(0.0) as u32).min(h);
        let dx1 = (x1.ceil().max(0.0) as u32).min(w);
        let dy1 = (y1.ceil().max(0.0) as u32).min(h);
        let dw = dx1.saturating_sub(dx0).max(1);
        let dh = dy1.saturating_sub(dy0).max(1);

        for py in dy0..dy1 {
            let sy = ((py - dy0) * sh / dh).min(sh - 1);
            for px in dx0..dx1 {
                let sx = ((px - dx0) * sw / dw).min(sw - 1);
                let si = (sy as usize * sw as usize + sx as usize) * 3;
                let di = (py as usize * w as usize + px as usize) * 3;
                rgb[di..di + 3].copy_from_slice(&raw[si..si + 3]);
            }
        }
    }
}

impl Document for XpsDocument {
    fn page_count(&self) -> usize {
        self.pages.len()
    }

    fn page_size(&self, page: usize, rotation: u16) -> (f32, f32) {
        let (w, h) = self
            .pages
            .get(page)
            .map(|p| (p.width_px * 0.75, p.height_px * 0.75))
            .unwrap_or((612.0, 792.0));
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
        let (sw, sh, src) = self.rasterize_page(page)?;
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
                    270 => ((full_h.saturating_sub(1).saturating_sub(fy)) * sw / full_w.max(1), fx * sh / full_w.max(1)),
                    _ => (fx * sw / full_w.max(1), fy * sh / full_h.max(1)),
                };
                let sx = sx.min(sw - 1);
                let sy = sy.min(sh - 1);
                let si = (sy as usize * sw as usize + sx as usize) * 3;
                let di = (dy as usize * rw as usize + dx as usize) * 4;
                out[di..di + 3].copy_from_slice(&src[si..si + 3]);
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

/// Decode XPS XML bytes handling UTF-16LE/BE BOMs and UTF-8.
fn decode_xml_bytes(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xFF, 0xFE]) {
        let units: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&units)
    } else if bytes.starts_with(&[0xFE, 0xFF]) {
        let units: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    }
}

/// Extract the first `<Canvas.RenderTransform><MatrixTransform Matrix="a,b,c,d,e,f"/>` scale/translate.
fn parse_canvas_transform(xml: &str) -> (f32, f32, f32, f32) {
    if let Some(pos) = xml.find("<MatrixTransform") {
        if let Some(gt) = xml[pos..].find('>') {
            if let Some(m) = extract_attr(&xml[pos..pos + gt], "Matrix") {
                let vals: Vec<f32> = m
                    .split(',')
                    .filter_map(|s| s.trim().parse::<f32>().ok())
                    .collect();
                if vals.len() >= 6 && vals[0] > 0.0 && vals[3] > 0.0 {
                    return (vals[0], vals[3], vals[4], vals[5]);
                }
            }
        }
    }
    (1.0, 1.0, 0.0, 0.0)
}

/// Render XPS `<Glyphs>` text runs onto the page RGB buffer using `TextRenderer`.
fn draw_glyphs(xml: &str, rgb: &mut [u8], w: u32, h: u32) {
    let Ok(mut tr) = crate::text::TextRenderer::load() else {
        return;
    };
    let (sx, sy, tx, ty) = parse_canvas_transform(xml);
    let mut canvas = vec![0u32; (w as usize) * (h as usize)];
    for (i, dst) in canvas.iter_mut().enumerate() {
        let si = i * 3;
        *dst = ((rgb[si] as u32) << 16) | ((rgb[si + 1] as u32) << 8) | (rgb[si + 2] as u32);
    }

    let mut drew_any = false;
    let mut rest = xml;
    while let Some(pos) = rest.find("<Glyphs") {
        let after = &rest[pos + 7..];
        if let Some(first) = after.chars().next() {
            if !first.is_whitespace() && first != '>' && first != '/' {
                rest = after;
                continue;
            }
        }
        let Some(gt) = after.find('>') else { break };
        let attrs = &after[..gt];
        rest = &after[gt + 1..];

        let Some(raw_text) = extract_attr(attrs, "UnicodeString") else { continue };
        let text = unescape_xml(raw_text);
        if text.is_empty() {
            continue;
        }
        let ox = extract_attr(attrs, "OriginX").and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.0) * sx + tx;
        let oy = extract_attr(attrs, "OriginY").and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.0) * sy + ty;
        let em = (extract_attr(attrs, "FontRenderingEmSize")
            .and_then(|v| v.parse::<f32>().ok())
            .unwrap_or(14.0) * sy)
            .clamp(4.0, 200.0);
        let col = extract_attr(attrs, "Fill")
            .and_then(parse_xps_color)
            .map_or(0x0000_0000, |[r, g, b, _]| ((r as u32) << 16) | ((g as u32) << 8) | (b as u32));
        let bold = extract_attr(attrs, "StyleSimulations")
            .is_some_and(|s| s.contains("Bold"));

        let x = ox.round() as i32;
        let y = (oy - em * 0.92).round() as i32;
        let tw = (w as i32 - x).max(1) as u32;
        let th = (em * 1.4).ceil().max(8.0) as u32;
        tr.draw_text_in_rect(&mut canvas, w, h, x, y, tw, th, &text, em, col, false, bold);
        drew_any = true;
    }

    if drew_any {
        for (i, &px) in canvas.iter().enumerate() {
            let di = i * 3;
            rgb[di] = ((px >> 16) & 0xFF) as u8;
            rgb[di + 1] = ((px >> 8) & 0xFF) as u8;
            rgb[di + 2] = (px & 0xFF) as u8;
        }
    }
}

fn unescape_xml(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + 1..];
        if let Some(semi) = after.find(';') {
            let ent = &after[..semi];
            match ent {
                "amp" => out.push('&'),
                "lt" => out.push('<'),
                "gt" => out.push('>'),
                "quot" => out.push('"'),
                "apos" => out.push('\''),
                e if e.starts_with("#x") || e.starts_with("#X") => {
                    if let Ok(code) = u32::from_str_radix(&e[2..], 16) {
                        if let Some(c) = char::from_u32(code) {
                            out.push(c);
                        }
                    }
                }
                e if e.starts_with('#') => {
                    if let Ok(code) = e[1..].parse::<u32>() {
                        if let Some(c) = char::from_u32(code) {
                            out.push(c);
                        }
                    }
                }
                _ => {
                    out.push('&');
                    out.push_str(ent);
                    out.push(';');
                }
            }
            rest = &after[semi + 1..];
        } else {
            out.push('&');
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

fn parse_page_size(xml: &str) -> Option<(f32, f32)> {
    let pos = xml.find("<FixedPage")?;
    let end = xml[pos..].find('>')?;
    let attrs = &xml[pos..pos + end];
    let w = extract_attr(attrs, "Width")?.parse::<f32>().ok()?;
    let h = extract_attr(attrs, "Height")?.parse::<f32>().ok()?;
    Some((w, h))
}

fn extract_image_brush_source(body: &str) -> Option<&str> {
    let pos = body.find("<ImageBrush")?;
    let end = body[pos..].find('>')?;
    extract_attr(&body[pos..pos + end], "ImageSource")
}

fn extract_attr<'a>(attrs: &'a str, name: &str) -> Option<&'a str> {
    let needle = format!("{name}=\"");
    let start = attrs.find(&needle)? + needle.len();
    let end = attrs[start..].find('"')?;
    Some(&attrs[start..start + end])
}

/// Parse `#RRGGBB` or `#AARRGGBB` into `[r, g, b, a]`.
fn parse_xps_color(s: &str) -> Option<[u8; 4]> {
    let hex = s.trim().strip_prefix('#')?;
    match hex.len() {
        6 => {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            Some([r, g, b, 255])
        }
        8 => {
            let a = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let r = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let g = u8::from_str_radix(&hex[4..6], 16).ok()?;
            let b = u8::from_str_radix(&hex[6..8], 16).ok()?;
            Some([r, g, b, a])
        }
        _ => None,
    }
}

/// Compute axis-aligned bounding box of an XPS path `Data` string (`M/L/H/V/Z`).
fn parse_path_bbox(data: &str) -> Option<(f32, f32, f32, f32)> {
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    let mut tokens = data
        .replace(',', " ")
        .split_whitespace()
        .map(|s| s.to_string())
        .collect::<Vec<_>>();
    // Simple pair scanner for coordinates after M/L commands.
    let mut i = 0;
    let mut nums = Vec::new();
    while i < tokens.len() {
        let t = tokens[i].trim_start_matches(|c: char| c.is_ascii_alphabetic());
        if let Ok(v) = t.parse::<f32>() {
            nums.push(v);
        }
        i += 1;
    }
    let mut j = 0;
    while j + 1 < nums.len() {
        let x = nums[j];
        let y = nums[j + 1];
        min_x = min_x.min(x);
        max_x = max_x.max(x);
        min_y = min_y.min(y);
        max_y = max_y.max(y);
        j += 2;
    }
    tokens.clear();
    if min_x.is_finite() && max_x > min_x && max_y > min_y {
        Some((min_x, min_y, max_x, max_y))
    } else {
        None
    }
}

fn fill_rect_blend(rgb: &mut [u8], w: u32, h: u32, x0: f32, y0: f32, x1: f32, y1: f32, c: [u8; 4]) {
    let px0 = (x0.floor().max(0.0) as u32).min(w);
    let py0 = (y0.floor().max(0.0) as u32).min(h);
    let px1 = (x1.ceil().max(0.0) as u32).min(w);
    let py1 = (y1.ceil().max(0.0) as u32).min(h);
    let a = c[3] as u32;
    let inv = 255 - a;
    for py in py0..py1 {
        for px in px0..px1 {
            let di = (py as usize * w as usize + px as usize) * 3;
            if a == 255 {
                rgb[di] = c[0];
                rgb[di + 1] = c[1];
                rgb[di + 2] = c[2];
            } else {
                rgb[di] = ((c[0] as u32 * a + rgb[di] as u32 * inv) / 255) as u8;
                rgb[di + 1] = ((c[1] as u32 * a + rgb[di + 1] as u32 * inv) / 255) as u8;
                rgb[di + 2] = ((c[2] as u32 * a + rgb[di + 2] as u32 * inv) / 255) as u8;
            }
        }
    }
}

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
        match ac.to_ascii_lowercase().cmp(&bc.to_ascii_lowercase()) {
            Ordering::Equal => {
                ai.next();
                bi.next();
            }
            other => return other,
        }
    }
    ai.count().cmp(&bi.count())
}
