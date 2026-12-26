//! Checked allocation helpers and hard resource bounds against malformed files.

pub const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024 * 1024; // 2 GiB
pub const MAX_PAGE_COUNT: usize = 200_000;
pub const MIN_PAGE_PT: f32 = 1.0;
pub const MAX_PAGE_PT: f32 = 14_400.0;
pub const MAX_REGION_PIXELS: u64 = 64_000_000; // 64 MP
pub const MAX_RECURSION_DEPTH: usize = 200;

/// Reject files above `MAX_FILE_BYTES` (2 GiB) before allocating or mapping.
pub fn check_file_len(len: u64, label: &str) -> Result<u64, String> {
    if len > MAX_FILE_BYTES {
        return Err(format!("{label} is too large (limit is 2 GB)."));
    }
    Ok(len)
}

/// Reject documents with zero pages or more than `MAX_PAGE_COUNT` (200,000) pages.
pub fn check_page_count(count: usize) -> Result<usize, String> {
    if count == 0 {
        return Err("Document has no pages.".to_string());
    }
    if count > MAX_PAGE_COUNT {
        return Err(format!("Document has {count} pages (limit is {MAX_PAGE_COUNT})."));
    }
    Ok(count)
}

/// Clamp a page size in points into `[MIN_PAGE_PT, MAX_PAGE_PT]`, replacing NaN/Inf with A4.
pub fn clamp_page_size_pt(w: f32, h: f32) -> (f32, f32) {
    let cw = if w.is_finite() { w.clamp(MIN_PAGE_PT, MAX_PAGE_PT) } else { 595.0 };
    let ch = if h.is_finite() { h.clamp(MIN_PAGE_PT, MAX_PAGE_PT) } else { 842.0 };
    (cw, ch)
}

/// Reduce `(w, h)` proportionally when `w * h` exceeds `MAX_REGION_PIXELS` (64 MP).
pub fn clamp_region_dims(w: u32, h: u32) -> (u32, u32) {
    let w = w.max(1);
    let h = h.max(1);
    let px = (w as u64).saturating_mul(h as u64);
    if px <= MAX_REGION_PIXELS {
        return (w, h);
    }
    let scale = (MAX_REGION_PIXELS as f64 / px as f64).sqrt();
    let rw = ((w as f64 * scale).floor() as u32).max(1);
    let rh = ((h as f64 * scale).floor() as u32).max(1);
    (rw, rh)
}

/// Compute `w * h * bytes_per_pixel` with overflow checking.
pub fn checked_bitmap_len(w: u32, h: u32, bpp: usize, label: &str) -> Result<usize, String> {
    (w as usize)
        .checked_mul(h as usize)
        .and_then(|n| n.checked_mul(bpp))
        .ok_or_else(|| format!("Out of memory allocating {label} ({w}x{h})."))
}

/// Allocate an empty `Vec<T>` reserving `cap` without aborting on OOM.
pub fn try_vec_with_capacity<T>(cap: usize, label: &str) -> Result<Vec<T>, String> {
    let mut v = Vec::new();
    v.try_reserve_exact(cap)
        .map_err(|_| format!("Out of memory allocating {label} ({cap} items)."))?;
    Ok(v)
}

/// Allocate a zero-filled `Vec<u8>` of `len` bytes without aborting on OOM.
pub fn try_bytes_zeroed(len: usize, label: &str) -> Result<Vec<u8>, String> {
    let mut v = Vec::new();
    v.try_reserve_exact(len)
        .map_err(|_| format!("Out of memory allocating {label} ({len} bytes)."))?;
    v.resize(len, 0);
    Ok(v)
}

/// Allocate a zero-filled `Vec<u32>` of `len` elements without aborting on OOM.
pub fn try_u32_zeroed(len: usize, label: &str) -> Result<Vec<u32>, String> {
    let mut v = Vec::new();
    v.try_reserve_exact(len)
        .map_err(|_| format!("Out of memory allocating {label} ({len} pixels)."))?;
    v.resize(len, 0);
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_limits_and_region_clamping() {
        assert!(check_file_len(MAX_FILE_BYTES, "file").is_ok());
        assert!(check_file_len(MAX_FILE_BYTES + 1, "file").is_err());
        assert!(check_page_count(0).is_err());
        assert!(check_page_count(MAX_PAGE_COUNT).is_ok());
        assert!(check_page_count(MAX_PAGE_COUNT + 1).is_err());
        assert_eq!(clamp_page_size_pt(0.0, 20_000.0), (1.0, 14_400.0));
        assert_eq!(clamp_page_size_pt(f32::NAN, f32::INFINITY), (595.0, 842.0));
        let (rw, rh) = clamp_region_dims(16_000, 16_000);
        assert!((rw as u64) * (rh as u64) <= MAX_REGION_PIXELS);
        assert!(rw >= 1 && rh >= 1);
        assert_eq!(clamp_region_dims(1920, 1080), (1920, 1080));
        assert!(checked_bitmap_len(u32::MAX, u32::MAX, 4, "bmp").is_err());
        assert_eq!(try_bytes_zeroed(16, "test").unwrap().len(), 16);
    }
}
