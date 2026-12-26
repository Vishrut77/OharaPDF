use std::fs::{self, File, OpenOptions};
use std::io::{Cursor, Read};
use std::os::windows::fs::OpenOptionsExt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::{Arc, Mutex};

use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, RgbImage};
use memmap2::Mmap;

use crate::document::{Bitmap, Document, SearchDocFactory, rotated_size};
use crate::hayro_backend::MMAP_THRESHOLD_BYTES;
use crate::safe_alloc::{check_file_len, checked_bitmap_len, clamp_region_dims, try_bytes_zeroed};

pub const MAX_IMAGE_PIXELS: u64 = 200_000_000;
pub const MAX_IMAGE_SIDE: u32 = 32_768;
pub const PX_TO_POINTS: f32 = 0.75; // 72 / 96 points per pixel (100% zoom = 1:1 px at 96 dpi).

#[derive(Clone)]
struct MipLevel {
    level: u32,
    w: u32,
    h: u32,
    rgb: Arc<Vec<u8>>,
}

/// Picture document decoded into packed 8-bit RGB (alpha pre-composited onto white).
pub struct ImageDocument {
    width: u32,
    height: u32,
    mips: Mutex<Vec<MipLevel>>,
}

enum ImgBacking {
    Owned(Vec<u8>),
    Mapped(Mmap),
}

impl AsRef<[u8]> for ImgBacking {
    fn as_ref(&self) -> &[u8] {
        match self {
            Self::Owned(v) => v.as_slice(),
            Self::Mapped(m) => &m[..],
        }
    }
}

impl ImageDocument {
    /// Open and decode a picture from `path`, catching any decoder panics.
    pub fn open(path: &Path) -> Result<Self, String> {
        let meta = fs::metadata(path).map_err(|e| format!("Could not read '{}': {e}", path.display()))?;
        let len = check_file_len(meta.len(), "Picture file")?;
        let backing = if len < MMAP_THRESHOLD_BYTES {
            let mut file = File::open(path).map_err(|e| format!("Could not open '{}': {e}", path.display()))?;
            let mut bytes = crate::safe_alloc::try_vec_with_capacity(len as usize, "picture file")?;
            file.read_to_end(&mut bytes).map_err(|e| format!("Could not read '{}': {e}", path.display()))?;
            ImgBacking::Owned(bytes)
        } else {
            // FILE_SHARE_READ (1) only so external writes/truncations cannot fault the mapping.
            let file = OpenOptions::new()
                .read(true)
                .share_mode(1)
                .open(path)
                .map_err(|e| format!("Could not open '{}': {e}", path.display()))?;
            // SAFETY: File is opened read-only without write/delete sharing while mapped.
            let mmap = unsafe { Mmap::map(&file) }.map_err(|e| format!("Could not map '{}': {e}", path.display()))?;
            ImgBacking::Mapped(mmap)
        };
        let fmt = detect_image_format(backing.as_ref(), Some(path))
            .ok_or_else(|| "Unsupported picture format.".to_string())?;
        decode_picture_backing(backing, fmt)
    }
}

/// Read only image dimensions and EXIF orientation from `path` without decoding pixels.
pub fn picture_dimensions(path: &Path) -> Result<(u32, u32), String> {
    let mut file = File::open(path).map_err(|e| format!("Could not open '{}': {e}", path.display()))?;
    let mut head = vec![0u8; 65_536];
    let n = file.read(&mut head).map_err(|e| format!("Could not read '{}': {e}", path.display()))?;
    head.truncate(n);
    let fmt = detect_image_format(&head, Some(path)).ok_or_else(|| "Unsupported picture format.".to_string())?;
    let exif_tag = if fmt == ImageFormat::Jpeg { parse_jpeg_exif_tag(&head) } else { None };
    drop(head);

    let file = File::open(path).map_err(|e| format!("Could not open '{}': {e}", path.display()))?;
    dimensions_from_read(std::io::BufReader::new(file), fmt, exif_tag)
}

/// Read only image dimensions and EXIF orientation from in-memory image bytes (for EPUB entries).
pub fn picture_dimensions_bytes(bytes: &[u8], name_hint: Option<&str>) -> Result<(u32, u32), String> {
    let hint_path = name_hint.map(Path::new);
    let fmt = detect_image_format(bytes, hint_path).ok_or_else(|| "Unsupported picture format.".to_string())?;
    let exif_tag = if fmt == ImageFormat::Jpeg { parse_jpeg_exif_tag(bytes) } else { None };
    dimensions_from_read(Cursor::new(bytes), fmt, exif_tag)
}

fn dimensions_from_read<R: std::io::BufRead + std::io::Seek>(
    read: R,
    fmt: ImageFormat,
    exif_tag: Option<u8>,
) -> Result<(u32, u32), String> {
    let mut reader = ImageReader::new(read);
    reader.set_format(fmt);
    let mut decoder = reader.into_decoder().map_err(|e| format!("Invalid picture: {e}"))?;
    let (w, h) = decoder.dimensions();
    validate_image_dimensions(w, h)?;
    let orient = exif_tag
        .and_then(map_exif_orientation)
        .or_else(|| decoder.orientation().ok())
        .unwrap_or(Orientation::NoTransforms);
    let (fw, fh) = if swaps_axes(orient) { (h, w) } else { (w, h) };
    validate_image_dimensions(fw, fh)?;
    Ok((fw, fh))
}

fn swaps_axes(orient: Orientation) -> bool {
    matches!(
        orient,
        Orientation::Rotate90 | Orientation::Rotate270 | Orientation::Rotate90FlipH | Orientation::Rotate270FlipH
    )
}

/// Decode `path` temporarily, scale directly to `(dst_w_px, dst_h_px)` RGBA8, and free the source immediately.
pub fn render_picture_fitted(path: &Path, dst_w_px: u32, dst_h_px: u32) -> Result<Bitmap, String> {
    render_fitted_doc(&ImageDocument::open(path)?, dst_w_px, dst_h_px)
}

/// Decode `bytes` temporarily, scale directly to `(dst_w_px, dst_h_px)` RGBA8, and free the source immediately.
pub fn render_picture_bytes_fitted(
    bytes: Vec<u8>,
    name_hint: Option<&str>,
    dst_w_px: u32,
    dst_h_px: u32,
) -> Result<Bitmap, String> {
    let fmt = detect_image_format(&bytes, name_hint.map(Path::new))
        .ok_or_else(|| "Unsupported picture format.".to_string())?;
    let doc = decode_picture_bytes(bytes, fmt)?;
    render_fitted_doc(&doc, dst_w_px, dst_h_px)
}

fn render_fitted_doc(doc: &ImageDocument, dst_w_px: u32, dst_h_px: u32) -> Result<Bitmap, String> {
    let (w_pt, _) = doc.page_size(0, 0);
    let zoom = (dst_w_px.max(1) as f32 / w_pt.max(0.1)).max(0.01);
    doc.render_region(0, zoom, 0, 0, 0, dst_w_px.max(1), dst_h_px.max(1), &[])
}

fn decode_picture_bytes(bytes: Vec<u8>, fmt: ImageFormat) -> Result<ImageDocument, String> {
    decode_picture_backing(ImgBacking::Owned(bytes), fmt)
}

fn decode_picture_backing(backing: ImgBacking, fmt: ImageFormat) -> Result<ImageDocument, String> {
    let exif_tag = if fmt == ImageFormat::Jpeg { parse_jpeg_exif_tag(backing.as_ref()) } else { None };
    let res = catch_unwind(AssertUnwindSafe(move || -> Result<(u32, u32, Vec<u8>), String> {
        let mut reader = ImageReader::new(Cursor::new(backing));
        reader.set_format(fmt);
        let mut decoder = reader.into_decoder().map_err(|e| format!("Invalid picture: {e}"))?;
        let (w, h) = decoder.dimensions();
        validate_image_dimensions(w, h)?;
        let _ = checked_bitmap_len(w, h, 4, "decoded picture")?;
        let orient = exif_tag
            .and_then(map_exif_orientation)
            .or_else(|| decoder.orientation().ok())
            .unwrap_or(Orientation::NoTransforms);
        let mut dyn_img = DynamicImage::from_decoder(decoder).map_err(|e| format!("Could not decode picture: {e}"))?;
        let rgb_img = dyn_to_rgb8_white(&mut dyn_img);
        drop(dyn_img);
        let mut upright = DynamicImage::ImageRgb8(rgb_img);
        upright.apply_orientation(orient);
        let final_rgb = upright.into_rgb8();
        let (fw, fh) = (final_rgb.width(), final_rgb.height());
        validate_image_dimensions(fw, fh)?;
        Ok((fw, fh, final_rgb.into_raw()))
    }));
    let (width, height, raw) = match res {
        Ok(inner) => inner?,
        Err(_) => return Err("Picture decoder crashed on malformed file.".to_string()),
    };
    let lvl0 = MipLevel { level: 0, w: width, h: height, rgb: Arc::new(raw) };
    Ok(ImageDocument { width, height, mips: Mutex::new(vec![lvl0]) })
}

fn dyn_to_rgb8_white(img: &mut DynamicImage) -> RgbImage {
    match img {
        DynamicImage::ImageRgb8(rgb) => std::mem::take(rgb),
        DynamicImage::ImageRgba8(rgba) => {
            let (w, h) = (rgba.width(), rgba.height());
            let raw = composite_rgba_on_white(rgba.as_raw(), w, h);
            RgbImage::from_raw(w, h, raw).unwrap_or_default()
        }
        _ => {
            if img.color().has_alpha() {
                let rgba = img.to_rgba8();
                let (w, h) = (rgba.width(), rgba.height());
                let raw = composite_rgba_on_white(rgba.as_raw(), w, h);
                RgbImage::from_raw(w, h, raw).unwrap_or_default()
            } else {
                img.to_rgb8()
            }
        }
    }
}

/// Detect whether `path` starts with picture magic bytes or has a known picture extension.
pub fn is_picture_path(path: &Path) -> bool {
    let mut head = [0u8; 16];
    let n = File::open(path).and_then(|mut f| f.read(&mut head)).unwrap_or(0);
    detect_image_format(&head[..n], Some(path)).is_some()
}

/// Detect supported picture formats from header bytes, falling back to extension when non-PDF.
pub fn detect_image_format(head: &[u8], path: Option<&Path>) -> Option<ImageFormat> {
    if head.starts_with(b"%PDF-") {
        return None;
    }
    if head.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        return Some(ImageFormat::Png);
    }
    if head.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some(ImageFormat::Jpeg);
    }
    if head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a") {
        return Some(ImageFormat::Gif);
    }
    if head.starts_with(b"BM") {
        return Some(ImageFormat::Bmp);
    }
    if head.len() >= 12 && &head[0..4] == b"RIFF" && &head[8..12] == b"WEBP" {
        return Some(ImageFormat::WebP);
    }
    if head.starts_with(b"II*\0") || head.starts_with(b"MM\0*") {
        return Some(ImageFormat::Tiff);
    }
    if head.starts_with(&[0x00, 0x00, 0x01, 0x00]) {
        return Some(ImageFormat::Ico);
    }
    let ext = path?.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "png" => Some(ImageFormat::Png),
        "jpg" | "jpeg" | "jfif" => Some(ImageFormat::Jpeg),
        "gif" => Some(ImageFormat::Gif),
        "bmp" => Some(ImageFormat::Bmp),
        "webp" => Some(ImageFormat::WebP),
        "tif" | "tiff" => Some(ImageFormat::Tiff),
        "ico" => Some(ImageFormat::Ico),
        _ => None,
    }
}

/// Refuse empty, over-wide (> 32768 px), or huge (> 200 MP) pictures before decoding.
pub fn validate_image_dimensions(w: u32, h: u32) -> Result<(), String> {
    if w == 0 || h == 0 {
        return Err("Picture has zero dimensions.".to_string());
    }
    if w > MAX_IMAGE_SIDE || h > MAX_IMAGE_SIDE {
        return Err(format!("Picture is too large ({w}x{h}; max {MAX_IMAGE_SIDE} px per side)."));
    }
    if (w as u64).saturating_mul(h as u64) > MAX_IMAGE_PIXELS {
        return Err(format!("Picture exceeds 200 megapixels ({w}x{h})."));
    }
    Ok(())
}

/// Convert pixel dimensions to viewer points at 96 dpi (`px * 0.75`).
pub fn size_to_points(w: u32, h: u32) -> (f32, f32) {
    (w as f32 * PX_TO_POINTS, h as f32 * PX_TO_POINTS)
}

/// Map EXIF Orientation tag value `1..=8` to `image::metadata::Orientation`.
pub fn map_exif_orientation(tag: u8) -> Option<Orientation> {
    Orientation::from_exif(tag)
}

/// Parse JPEG APP1 EXIF Orientation tag (`0x0112`), supporting both Motorola (`MM`) and Intel (`II`) order.
pub fn parse_jpeg_exif_tag(bytes: &[u8]) -> Option<u8> {
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return None;
    }
    let mut i = 2usize;
    while i + 4 <= bytes.len() {
        if bytes[i] != 0xFF {
            break;
        }
        let marker = bytes[i + 1];
        if marker == 0xDA || marker == 0xD9 {
            break;
        }
        if matches!(marker, 0x00 | 0x01 | 0xD0..=0xD8) {
            i += 2;
            continue;
        }
        let seg_len = u16::from_be_bytes([bytes[i + 2], bytes[i + 3]]) as usize;
        if seg_len < 2 || i + 2 + seg_len > bytes.len() {
            break;
        }
        if marker == 0xE1 {
            let payload = &bytes[i + 4..i + 2 + seg_len];
            if let Some(tiff) = payload.strip_prefix(b"Exif\0\0") {
                return read_tiff_orientation_tag(tiff);
            }
        }
        i += 2 + seg_len;
    }
    None
}

fn read_tiff_orientation_tag(tiff: &[u8]) -> Option<u8> {
    if tiff.len() < 8 {
        return None;
    }
    let le = match &tiff[0..2] {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let r16 = |off: usize| -> Option<u16> {
        let s = tiff.get(off..off + 2)?;
        Some(if le { u16::from_le_bytes([s[0], s[1]]) } else { u16::from_be_bytes([s[0], s[1]]) })
    };
    let r32 = |off: usize| -> Option<u32> {
        let s = tiff.get(off..off + 4)?;
        Some(if le {
            u32::from_le_bytes([s[0], s[1], s[2], s[3]])
        } else {
            u32::from_be_bytes([s[0], s[1], s[2], s[3]])
        })
    };
    if r16(2)? != 42 {
        return None;
    }
    let ifd_off = r32(4)? as usize;
    let count = r16(ifd_off)? as usize;
    for idx in 0..count {
        let entry = ifd_off + 2 + idx * 12;
        if r16(entry)? == 0x0112 && r16(entry + 2)? == 3 && r32(entry + 4)? == 1 {
            let val = r16(entry + 8)?;
            return (1..=8).contains(&val).then_some(val as u8);
        }
    }
    None
}

/// Composite RGBA8 pixels over opaque white into packed RGB8 (`3 * w * h`).
pub fn composite_rgba_on_white(rgba: &[u8], w: u32, h: u32) -> Vec<u8> {
    let px_count = (w as usize).saturating_mul(h as usize);
    let mut rgb = Vec::with_capacity(px_count * 3);
    for px in rgba.chunks_exact(4).take(px_count) {
        let a = px[3] as u32;
        let inv = 255 - a;
        rgb.push(((px[0] as u32 * a + 255 * inv + 127) / 255) as u8);
        rgb.push(((px[1] as u32 * a + 255 * inv + 127) / 255) as u8);
        rgb.push(((px[2] as u32 * a + 255 * inv + 127) / 255) as u8);
    }
    rgb
}

/// Build a half-size (2x2 box average) RGB8 mip level.
pub fn build_half_mip(src: &[u8], sw: u32, sh: u32) -> (u32, u32, Vec<u8>) {
    let dw = (sw / 2).max(1);
    let dh = (sh / 2).max(1);
    let mut out = vec![0u8; (dw as usize) * (dh as usize) * 3];
    for dy in 0..dh {
        let sy0 = (dy * 2).min(sh - 1) as usize;
        let sy1 = (dy * 2 + 1).min(sh - 1) as usize;
        for dx in 0..dw {
            let sx0 = (dx * 2).min(sw - 1) as usize;
            let sx1 = (dx * 2 + 1).min(sw - 1) as usize;
            let p00 = (sy0 * sw as usize + sx0) * 3;
            let p10 = (sy0 * sw as usize + sx1) * 3;
            let p01 = (sy1 * sw as usize + sx0) * 3;
            let p11 = (sy1 * sw as usize + sx1) * 3;
            let dst = (dy as usize * dw as usize + dx as usize) * 3;
            for c in 0..3 {
                let sum = src[p00 + c] as u32 + src[p10 + c] as u32 + src[p01 + c] as u32 + src[p11 + c] as u32;
                out[dst + c] = ((sum + 2) / 4) as u8;
            }
        }
    }
    (dw, dh, out)
}

/// Sample one RGB pixel with nearest-neighbor rounding.
pub fn sample_nearest(src: &[u8], sw: u32, sh: u32, sx: f32, sy: f32) -> [u8; 3] {
    let ix = (sx.floor() as i32).clamp(0, sw as i32 - 1) as usize;
    let iy = (sy.floor() as i32).clamp(0, sh as i32 - 1) as usize;
    let base = (iy * sw as usize + ix) * 3;
    [src[base], src[base + 1], src[base + 2]]
}

/// Sample one RGB pixel with bilinear interpolation around pixel centers.
pub fn sample_bilinear(src: &[u8], sw: u32, sh: u32, sx: f32, sy: f32) -> [u8; 3] {
    let fx = (sx - 0.5).clamp(0.0, sw.saturating_sub(1) as f32);
    let fy = (sy - 0.5).clamp(0.0, sh.saturating_sub(1) as f32);
    let x0 = fx.floor() as usize;
    let y0 = fy.floor() as usize;
    let x1 = (x0 + 1).min(sw as usize - 1);
    let y1 = (y0 + 1).min(sh as usize - 1);
    let tx = fx - x0 as f32;
    let ty = fy - y0 as f32;
    let w00 = (1.0 - tx) * (1.0 - ty);
    let w10 = tx * (1.0 - ty);
    let w01 = (1.0 - tx) * ty;
    let w11 = tx * ty;
    let b00 = (y0 * sw as usize + x0) * 3;
    let b10 = (y0 * sw as usize + x1) * 3;
    let b01 = (y1 * sw as usize + x0) * 3;
    let b11 = (y1 * sw as usize + x1) * 3;
    let lerp = |c: usize| -> u8 {
        let v = src[b00 + c] as f32 * w00 + src[b10 + c] as f32 * w10 + src[b01 + c] as f32 * w01 + src[b11 + c] as f32 * w11;
        v.round().clamp(0.0, 255.0) as u8
    };
    [lerp(0), lerp(1), lerp(2)]
}

/// Area-average box filter over the continuous source rectangle `[x0, x1] x [y0, y1]`.
pub fn sample_box(src: &[u8], sw: u32, sh: u32, x0: f32, y0: f32, x1: f32, y1: f32) -> [u8; 3] {
    let sx0 = x0.min(x1).clamp(0.0, sw as f32);
    let sx1 = x0.max(x1).clamp(0.0, sw as f32);
    let sy0 = y0.min(y1).clamp(0.0, sh as f32);
    let sy1 = y0.max(y1).clamp(0.0, sh as f32);
    let ix0 = (sx0.floor() as i32).clamp(0, sw as i32 - 1);
    let ix1 = (sx1.ceil() as i32 - 1).clamp(ix0, sw as i32 - 1);
    let iy0 = (sy0.floor() as i32).clamp(0, sh as i32 - 1);
    let iy1 = (sy1.ceil() as i32 - 1).clamp(iy0, sh as i32 - 1);

    let (mut sr, mut sg, mut sb, mut wsum) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    for iy in iy0..=iy1 {
        let wy = ((iy as f32 + 1.0).min(sy1) - (iy as f32).max(sy0)).max(0.001);
        for ix in ix0..=ix1 {
            let wx = ((ix as f32 + 1.0).min(sx1) - (ix as f32).max(sx0)).max(0.001);
            let w = wx * wy;
            let base = (iy as usize * sw as usize + ix as usize) * 3;
            sr += src[base] as f32 * w;
            sg += src[base + 1] as f32 * w;
            sb += src[base + 2] as f32 * w;
            wsum += w;
        }
    }
    if wsum <= 0.0 {
        return sample_nearest(src, sw, sh, (sx0 + sx1) * 0.5, (sy0 + sy1) * 0.5);
    }
    let inv = 1.0 / wsum;
    [(sr * inv).round() as u8, (sg * inv).round() as u8, (sb * inv).round() as u8]
}

fn ensure_mip_for_scale(mips: &mut Vec<MipLevel>, src_w: u32, px_scale: f32) -> usize {
    if mips.is_empty() {
        return 0;
    }
    let mut tw = mips[0].w;
    let mut th = mips[0].h;
    let mut target_level = 0u32;
    while px_scale < 0.5 && tw > 2 && th > 2 {
        let nw = (tw / 2).max(1);
        let nh = (th / 2).max(1);
        let next_scale = nw as f32 / src_w as f32;
        if next_scale < px_scale {
            break;
        }
        tw = nw;
        th = nh;
        target_level += 1;
    }
    if target_level == 0 {
        mips.truncate(1);
        return 0;
    }
    if mips.len() >= 2 && mips[1].level == target_level && mips[1].w == tw && mips[1].h == th {
        mips.truncate(2);
        return 1;
    }
    let (mut cur_level, mut cw, mut ch, mut cur_buf) = if mips.len() >= 2 && mips[1].level > 0 && mips[1].level < target_level {
        let prev = mips.pop().unwrap();
        let (nw, nh, buf) = build_half_mip(&prev.rgb, prev.w, prev.h);
        (prev.level + 1, nw, nh, buf)
    } else {
        mips.truncate(1);
        let (nw, nh, buf) = build_half_mip(&mips[0].rgb, mips[0].w, mips[0].h);
        (1, nw, nh, buf)
    };
    while cur_level < target_level {
        let (nw, nh, next_buf) = build_half_mip(&cur_buf, cw, ch);
        cw = nw;
        ch = nh;
        cur_buf = next_buf;
        cur_level += 1;
    }
    mips.push(MipLevel { level: target_level, w: cw, h: ch, rgb: Arc::new(cur_buf) });
    1
}

fn unrotate_span(fx: f32, fy: f32, dst_w0: f32, dst_h0: f32, rot: u16) -> (f32, f32, f32, f32) {
    match rot % 360 {
        90 => (fy, fy + 1.0, dst_h0 - (fx + 1.0), dst_h0 - fx),
        180 => (dst_w0 - (fx + 1.0), dst_w0 - fx, dst_h0 - (fy + 1.0), dst_h0 - fy),
        270 => (dst_w0 - (fy + 1.0), dst_w0 - fy, fx, fx + 1.0),
        _ => (fx, fx + 1.0, fy, fy + 1.0),
    }
}

#[allow(clippy::too_many_arguments)]
fn render_mip_region(
    mip: &MipLevel,
    src_w: u32,
    src_h: u32,
    zoom: f32,
    rotation: u16,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
) -> Result<Bitmap, String> {
    let px_scale = (zoom * PX_TO_POINTS).max(1e-4);
    let (w_pt, h_pt) = size_to_points(src_w, src_h);
    let dst_w0 = (w_pt * zoom).max(1.0);
    let dst_h0 = (h_pt * zoom).max(1.0);
    let scale_x = mip.w as f32 / dst_w0;
    let scale_y = mip.h as f32 / dst_h0;
    let len = checked_bitmap_len(width, height, 4, "picture region")?;
    let mut pixels = try_bytes_zeroed(len, "picture region")?;
    pixels.fill(255);
    if rotation % 360 == 0 && (px_scale - 1.0).abs() < 1e-4 && x + width <= mip.w && y + height <= mip.h {
        for ry in 0..height {
            let src_row = ((y + ry) as usize * mip.w as usize + x as usize) * 3;
            let dst_row = (ry as usize * width as usize) * 4;
            for rx in 0..width as usize {
                let s = src_row + rx * 3;
                let d = dst_row + rx * 4;
                pixels[d] = mip.rgb[s];
                pixels[d + 1] = mip.rgb[s + 1];
                pixels[d + 2] = mip.rgb[s + 2];
            }
        }
        return Ok(Bitmap { width, height, pixels });
    }

    for ry in 0..height {
        let fy = (y + ry) as f32;
        for rx in 0..width {
            let fx = (x + rx) as f32;
            let (ux0, ux1, uy0, uy1) = unrotate_span(fx, fy, dst_w0, dst_h0, rotation);
            let rgb = if px_scale > 3.0 {
                sample_nearest(&mip.rgb, mip.w, mip.h, (ux0 + ux1) * 0.5 * scale_x, (uy0 + uy1) * 0.5 * scale_y)
            } else if px_scale >= 1.0 {
                sample_bilinear(&mip.rgb, mip.w, mip.h, (ux0 + ux1) * 0.5 * scale_x, (uy0 + uy1) * 0.5 * scale_y)
            } else {
                sample_box(&mip.rgb, mip.w, mip.h, ux0 * scale_x, uy0 * scale_y, ux1 * scale_x, uy1 * scale_y)
            };
            let out = (ry as usize * width as usize + rx as usize) * 4;
            pixels[out] = rgb[0];
            pixels[out + 1] = rgb[1];
            pixels[out + 2] = rgb[2];
        }
    }
    Ok(Bitmap { width, height, pixels })
}

impl Document for ImageDocument {
    fn supports_text(&self) -> bool {
        false
    }

    fn supports_annotations(&self) -> bool {
        false
    }

    fn page_count(&self) -> usize {
        1
    }

    fn page_size(&self, _page: usize, rotation: u16) -> (f32, f32) {
        let (w, h) = size_to_points(self.width, self.height);
        rotated_size(w, h, rotation)
    }

    fn page_text(&self, _page: usize) -> Result<crate::document::PageText, String> {
        Ok(crate::document::PageText::default())
    }

    fn clone_search_doc(&self) -> Option<SearchDocFactory> {
        let lvl0 = self.mips.lock().ok()?.first()?.clone();
        let (width, height) = (self.width, self.height);
        Some(Box::new(move || {
            Ok(Box::new(ImageDocument { width, height, mips: Mutex::new(vec![lvl0]) }))
        }))
    }

    fn render_page(&self, page: usize, zoom: f32, rotation: u16) -> Result<Bitmap, String> {
        let (bw, bh) = self.page_size(page, rotation);
        let w = ((bw * zoom).round() as u32).max(1);
        let h = ((bh * zoom).round() as u32).max(1);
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
        if page != 0 {
            return Err("Picture page index out of range.".to_string());
        }
        if width == 0 || height == 0 {
            return Err("Region size must be non-zero.".to_string());
        }
        let (rw, rh) = clamp_region_dims(width, height);
        let eff_scale = rw as f32 / width as f32;
        let eff_zoom = zoom * eff_scale;
        let eff_x = ((x as f64) * eff_scale as f64).round() as u32;
        let eff_y = ((y as f64) * eff_scale as f64).round() as u32;
        let px_scale = (eff_zoom * PX_TO_POINTS).max(1e-4);
        let mut guard = self.mips.lock().map_err(|_| "Image cache lock poisoned.".to_string())?;
        let idx = if px_scale < 1.0 {
            ensure_mip_for_scale(&mut guard, self.width, px_scale)
        } else {
            guard.truncate(1);
            0
        };
        let mip = guard[idx].clone();
        drop(guard);
        render_mip_region(&mip, self.width, self.height, eff_zoom, rotation, eff_x, eff_y, rw, rh)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_formats_from_bytes_and_extension() {
        assert_eq!(detect_image_format(b"\x89PNG\r\n\x1a\nxxxx", None), Some(ImageFormat::Png));
        assert_eq!(detect_image_format(&[0xFF, 0xD8, 0xFF, 0xE0], None), Some(ImageFormat::Jpeg));
        assert_eq!(detect_image_format(b"GIF89a", None), Some(ImageFormat::Gif));
        assert_eq!(detect_image_format(b"BM\0\0", None), Some(ImageFormat::Bmp));
        assert_eq!(detect_image_format(b"RIFF\0\0\0\0WEBP", None), Some(ImageFormat::WebP));
        assert_eq!(detect_image_format(b"II*\0", None), Some(ImageFormat::Tiff));
        assert_eq!(detect_image_format(&[0, 0, 1, 0], None), Some(ImageFormat::Ico));
        assert_eq!(detect_image_format(b"%PDF-1.7", Some(Path::new("x.png"))), None);
        assert_eq!(detect_image_format(b"unknown", Some(Path::new("photo.jfif"))), Some(ImageFormat::Jpeg));
    }

    #[test]
    fn validates_dimensions_and_maps_size_to_points() {
        assert!(validate_image_dimensions(0, 100).is_err());
        assert!(validate_image_dimensions(32_769, 100).is_err());
        assert!(validate_image_dimensions(20_000, 11_000).is_err()); // 220 MP
        assert!(validate_image_dimensions(4000, 3000).is_ok());
        assert_eq!(size_to_points(400, 200), (300.0, 150.0));
    }

    #[test]
    fn parses_exif_orientation_and_maps_all_values() {
        // Minimal JPEG SOI + APP1 Exif (MM) + IFD0 (1 entry: 0x0112 = 6) + EOI
        let jpeg = [
            0xFF, 0xD8, 0xFF, 0xE1, 0x00, 0x20, b'E', b'x', b'i', b'f', 0x00, 0x00,
            b'M', b'M', 0x00, 0x2A, 0x00, 0x00, 0x00, 0x08,
            0x00, 0x01, 0x01, 0x12, 0x00, 0x03, 0x00, 0x00, 0x00, 0x01, 0x00, 0x06, 0x00, 0x00,
            0xFF, 0xD9,
        ];
        assert_eq!(parse_jpeg_exif_tag(&jpeg), Some(6));
        assert_eq!(map_exif_orientation(1), Some(Orientation::NoTransforms));
        assert_eq!(map_exif_orientation(6), Some(Orientation::Rotate90));
        assert_eq!(map_exif_orientation(8), Some(Orientation::Rotate270));
        assert_eq!(map_exif_orientation(5), Some(Orientation::Rotate90FlipH));
        assert_eq!(map_exif_orientation(9), None);
    }

    #[test]
    fn resamplers_and_white_composite_match_expected_values() {
        let src = [
            0, 0, 0, 100, 100, 100,
            200, 200, 200, 40, 40, 40,
        ];
        assert_eq!(sample_nearest(&src, 2, 2, 1.2, 0.2), [100, 100, 100]);
        assert_eq!(sample_bilinear(&src, 2, 2, 1.0, 1.0), [85, 85, 85]);
        assert_eq!(sample_box(&src, 2, 2, 0.0, 0.0, 2.0, 2.0), [85, 85, 85]);
        assert_eq!(build_half_mip(&src, 2, 2).2, vec![85, 85, 85]);
        assert_eq!(composite_rgba_on_white(&[0, 100, 200, 0, 0, 100, 200, 255], 2, 1), vec![255, 255, 255, 0, 100, 200]);
    }

    #[test]
    fn mip_cache_caps_at_lvl0_and_current_mip_and_drops_on_zoom_in() {
        let (w, h) = (400u32, 300u32);
        let raw = vec![128u8; (w * h * 3) as usize];
        let doc = ImageDocument {
            width: w,
            height: h,
            mips: Mutex::new(vec![MipLevel { level: 0, w, h, rgb: Arc::new(raw) }]),
        };

        // 25% zoom -> lvl2 (100x75), capped at [lvl0, current_mip]
        let _ = doc.render_region(0, 0.25 * 96.0 / 72.0, 0, 0, 0, 100, 75, &[]).unwrap();
        {
            let m = doc.mips.lock().unwrap();
            assert_eq!(m.len(), 2);
            assert_eq!((m[1].level, m[1].w, m[1].h), (2, 100, 75));
        }

        // 40% zoom (px_scale < 0.5) -> rebuilds lvl1 (200x150) cleanly from lvl0, still len == 2
        let _ = doc.render_region(0, 0.40 * 96.0 / 72.0, 0, 0, 0, 160, 120, &[]).unwrap();
        {
            let m = doc.mips.lock().unwrap();
            assert_eq!(m.len(), 2);
            assert_eq!((m[1].level, m[1].w, m[1].h), (1, 200, 150));
        }

        // 100% zoom (px_scale >= 1.0) -> drops current_mip, keeps only [lvl0]
        let _ = doc.render_region(0, 96.0 / 72.0, 0, 0, 0, 200, 150, &[]).unwrap();
        {
            let m = doc.mips.lock().unwrap();
            assert_eq!(m.len(), 1);
            assert_eq!((m[0].level, m[0].w, m[0].h), (0, 400, 300));
        }
    }
}

#[cfg(all(test, feature = "memstats"))]
mod picture_bench {
    use super::*;
    use crate::memstats;
    use image::{ImageBuffer, Rgb, Rgba};
    use std::time::Instant;

    #[test]
    fn measure_12mp_jpeg_png_webp_memory_and_render_times() {
        let dir = std::env::temp_dir().join(format!("pdf_spike_pic_bench_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);

        // 12 MP RGB test image (4000x3000) with smooth gradient + crisp grid
        let mut rgb = ImageBuffer::<Rgb<u8>, Vec<u8>>::new(4000, 3000);
        for (x, y, px) in rgb.enumerate_pixels_mut() {
            let v = (((x * 7 + y * 13) & 255) as u8).saturating_add(20);
            *px = Rgb([v, (x % 256) as u8, (y % 256) as u8]);
        }
        let jpg_path = dir.join("test_12mp.jpg");
        rgb.save_with_format(&jpg_path, ImageFormat::Jpeg).unwrap();

        let png_path = dir.join("test_12mp.png");
        rgb.save_with_format(&png_path, ImageFormat::Png).unwrap();

        let mut rgba = ImageBuffer::<Rgba<u8>, Vec<u8>>::new(2000, 1500);
        for (x, y, px) in rgba.enumerate_pixels_mut() {
            *px = Rgba([(x % 255) as u8, (y % 255) as u8, 120, if (x + y) % 2 == 0 { 255 } else { 128 }]);
        }
        let webp_path = dir.join("test_webp.webp");
        rgba.save_with_format(&webp_path, ImageFormat::WebP).unwrap();

        // Also GIF, BMP, TIFF, ICO + broken truncated JPEG
        let small = ImageBuffer::<Rgb<u8>, Vec<u8>>::from_pixel(64, 64, Rgb([10, 120, 220]));
        let small_rgba = ImageBuffer::<Rgba<u8>, Vec<u8>>::from_pixel(64, 64, Rgba([10, 120, 220, 255]));
        for (ext, fmt) in [("a.gif", ImageFormat::Gif), ("b.bmp", ImageFormat::Bmp), ("c.tif", ImageFormat::Tiff)] {
            let p = dir.join(ext);
            small.save_with_format(&p, fmt).unwrap();
            let doc = ImageDocument::open(&p).unwrap();
            assert_eq!(doc.page_count(), 1);
            assert!(doc.render_region(0, 1.3333334, 0, 0, 0, 32, 32, &[]).is_ok());
        }
        let ico_p = dir.join("d.ico");
        small_rgba.save_with_format(&ico_p, ImageFormat::Ico).unwrap();
        let ico_doc = ImageDocument::open(&ico_p).unwrap();
        assert_eq!(ico_doc.page_count(), 1);
        assert!(ico_doc.render_region(0, 1.3333334, 0, 0, 0, 32, 32, &[]).is_ok());
        let bad_jpg = dir.join("broken.jpg");
        fs::write(&bad_jpg, &fs::read(&jpg_path).unwrap()[..128]).unwrap();
        assert!(ImageDocument::open(&bad_jpg).is_err());

        drop(rgb);
        drop(rgba);
        drop(small);

        for (name, path) in [("12MP JPEG", &jpg_path), ("12MP PNG", &png_path), ("3MP WEBP", &webp_path)] {
            let s0 = memstats::sample();
            let t0 = Instant::now();
            let doc = ImageDocument::open(path).unwrap();
            let open_ms = t0.elapsed().as_secs_f64() * 1000.0;
            let s_open = memstats::sample();

            let t1 = Instant::now();
            let b100 = doc.render_region(0, 96.0 / 72.0, 0, 0, 0, 1920, 1009, &[]).unwrap();
            let r100_ms = t1.elapsed().as_secs_f64() * 1000.0;
            assert_eq!((b100.width, b100.height), (1920, 1009));

            let t2 = Instant::now();
            let _b25 = doc.render_region(0, 0.25 * 96.0 / 72.0, 0, 0, 0, 1000, 750, &[]).unwrap();
            let r25_ms = t2.elapsed().as_secs_f64() * 1000.0;
            let s_zoom = memstats::sample();

            let mips_bytes: usize = doc.mips.lock().unwrap().iter().map(|m| m.rgb.len()).sum();
            let lvl0_bytes = doc.mips.lock().unwrap()[0].rgb.len();
            drop(b100);
            drop(_b25);
            drop(doc);
            let s_drop = memstats::sample();

            println!(
                "PIC [{name}]: open={open_ms:.1}ms, r100={r100_ms:.2}ms, r25={r25_ms:.2}ms | lvl0={} mips_total={} (+{}) | live_heap: {} -> open={} -> zoom25={} -> drop={} | pws={}",
                memstats::fmt_mb(lvl0_bytes),
                memstats::fmt_mb(mips_bytes),
                memstats::fmt_mb(mips_bytes - lvl0_bytes),
                memstats::fmt_mb(s0.live_heap),
                memstats::fmt_mb(s_open.live_heap),
                memstats::fmt_mb(s_zoom.live_heap),
                memstats::fmt_mb(s_drop.live_heap),
                memstats::fmt_mb(s_zoom.private_ws),
            );
        }

        let _ = fs::remove_dir_all(&dir);
    }
}
