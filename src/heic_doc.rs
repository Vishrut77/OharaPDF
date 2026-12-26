use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::Path;
use std::ptr;

use crate::document::{Bitmap, Document, PageText};

/// Check whether `path` has a `.heic` or `.heif` extension.
pub fn is_heic_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("heic") || e.eq_ignore_ascii_case("heif"))
}

/// Check whether `head` contains an ISOBMFF `ftyp` box for HEIC/HEIF.
pub fn has_heic_header(head: &[u8]) -> bool {
    if head.len() < 12 || &head[4..8] != b"ftyp" {
        return false;
    }
    matches!(
        &head[8..12],
        b"heic" | b"heix" | b"hevc" | b"hevx" | b"heim" | b"heis" | b"hevm" | b"hevs" | b"mif1" | b"msf1"
    )
}

#[repr(C)]
struct HeifError {
    code: c_int,
    subcode: c_int,
    message: *const c_char,
}

const HEIF_COLORSPACE_RGB: c_int = 1;
const HEIF_CHROMA_INTERLEAVED_RGB: c_int = 10;
const HEIF_CHANNEL_INTERLEAVED: c_int = 10;

unsafe extern "C" {
    fn heif_context_alloc() -> *mut c_void;
    fn heif_context_free(ctx: *mut c_void);
    fn heif_context_read_from_file(ctx: *mut c_void, filename: *const c_char, options: *const c_void) -> HeifError;
    fn heif_context_get_primary_image_handle(ctx: *mut c_void, out: *mut *mut c_void) -> HeifError;
    fn heif_image_handle_release(handle: *mut c_void);
    fn heif_decode_image(
        handle: *mut c_void,
        out_img: *mut *mut c_void,
        colorspace: c_int,
        chroma: c_int,
        options: *const c_void,
    ) -> HeifError;
    fn heif_image_release(img: *mut c_void);
    fn heif_image_get_primary_width(img: *mut c_void) -> c_int;
    fn heif_image_get_primary_height(img: *mut c_void) -> c_int;
    fn heif_image_get_plane_readonly(img: *mut c_void, channel: c_int, out_stride: *mut c_int) -> *const u8;
}

fn check_heif_err(err: HeifError, ctx: &str) -> Result<(), String> {
    if err.code == 0 {
        return Ok(());
    }
    let msg = if err.message.is_null() {
        "unknown libheif error".to_string()
    } else {
        unsafe { CStr::from_ptr(err.message) }.to_string_lossy().into_owned()
    };
    Err(format!("{ctx}: {msg}"))
}

/// Single-page HEIC/HEIF document decoded via `libheif` (vcpkg).
pub struct HeicDocument {
    width: u32,
    height: u32,
    rgb: Vec<u8>,
}

impl HeicDocument {
    pub fn open(path: &Path) -> Result<Self, String> {
        let lossy = path.to_string_lossy();
        let clean = lossy.strip_prefix(r"\\?\").unwrap_or(&lossy);
        let c_path = CString::new(clean.as_bytes())
            .map_err(|_| "Invalid HEIC path.".to_string())?;
        unsafe {
            let ctx = heif_context_alloc();
            if ctx.is_null() {
                return Err("Failed to allocate libheif context.".to_string());
            }
            let read_res = check_heif_err(heif_context_read_from_file(ctx, c_path.as_ptr(), ptr::null()), "HEIC read failed");
            if let Err(e) = read_res {
                heif_context_free(ctx);
                return Err(e);
            }

            let mut handle: *mut c_void = ptr::null_mut();
            let h_res = check_heif_err(heif_context_get_primary_image_handle(ctx, &mut handle), "HEIC handle failed");
            if let Err(e) = h_res {
                heif_context_free(ctx);
                return Err(e);
            }

            let mut img: *mut c_void = ptr::null_mut();
            let d_res = check_heif_err(
                heif_decode_image(handle, &mut img, HEIF_COLORSPACE_RGB, HEIF_CHROMA_INTERLEAVED_RGB, ptr::null()),
                "HEIC decode failed",
            );
            heif_image_handle_release(handle);
            heif_context_free(ctx);
            if let Err(e) = d_res {
                return Err(e);
            }

            let w = heif_image_get_primary_width(img).max(0) as u32;
            let h = heif_image_get_primary_height(img).max(0) as u32;
            let mut stride: c_int = 0;
            let plane = heif_image_get_plane_readonly(img, HEIF_CHANNEL_INTERLEAVED, &mut stride);
            if w == 0 || h == 0 || plane.is_null() || stride < (w as c_int) * 3 {
                heif_image_release(img);
                return Err("HEIC decoded image plane is empty.".to_string());
            }

            let mut rgb = vec![0u8; (w as usize) * (h as usize) * 3];
            let row_bytes = (w as usize) * 3;
            for y in 0..h as usize {
                let src = plane.add(y * stride as usize);
                let dst = &mut rgb[y * row_bytes..(y + 1) * row_bytes];
                ptr::copy_nonoverlapping(src, dst.as_mut_ptr(), row_bytes);
            }
            heif_image_release(img);
            Ok(Self { width: w, height: h, rgb })
        }
    }
}

impl Document for HeicDocument {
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
                    270 => ((full_h.saturating_sub(1).saturating_sub(fy)) * sw / full_w.max(1), fx * sh / full_w.max(1)),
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
