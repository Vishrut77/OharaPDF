use std::time::Instant;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ, SRCCOPY,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, DefWindowProcW, SetClassLongPtrW, SetWindowLongPtrW, GCLP_HBRBACKGROUND,
    GWLP_WNDPROC, WM_ERASEBKGND, WNDPROC,
};

/// Reuse the back buffer if it is at least as big as requested and at most 2x the area.
pub fn should_reuse_backbuffer(cur_w: u32, cur_h: u32, req_w: u32, req_h: u32) -> bool {
    if cur_w < req_w || cur_h < req_h || req_w == 0 || req_h == 0 {
        return false;
    }
    let cur_area = cur_w as u64 * cur_h as u64;
    let req_area = req_w as u64 * req_h as u64;
    cur_area <= req_area.saturating_mul(2)
}

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameKind {
    Complete,
    Torn,
    Blank,
}

/// Classify a captured frame by its per-band hashes against previous/next complete frames.
#[allow(dead_code)]
pub fn classify_frame(
    bands: &[u64],
    prev_complete: Option<&[u64]>,
    next_complete: Option<&[u64]>,
    blank_hashes: &[u64],
) -> FrameKind {
    if bands.is_empty() {
        return FrameKind::Blank;
    }
    if bands.iter().all(|b| blank_hashes.contains(b)) {
        return FrameKind::Blank;
    }
    if let Some(prev) = prev_complete {
        if bands == prev {
            return FrameKind::Complete;
        }
    }
    if let Some(next) = next_complete {
        if bands == next {
            return FrameKind::Complete;
        }
    }
    if prev_complete.is_some() || next_complete.is_some() {
        return FrameKind::Torn;
    }
    FrameKind::Complete
}

pub struct BackBuffer {
    hdc: HDC,
    hbmp: HBITMAP,
    old_obj: HGDIOBJ,
    bits: *mut u32,
    pub w: u32,
    pub h: u32,
    pub last_paint: Instant,
}

impl BackBuffer {
    pub fn new(w: u32, h: u32) -> Option<Self> {
        let w = w.max(1);
        let h = h.max(1);
        // SAFETY: CreateCompatibleDC(0) creates a memory DC compatible with the screen.
        let hdc = unsafe { CreateCompatibleDC(std::ptr::null_mut()) };
        if hdc.is_null() {
            return None;
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(h as i32), // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                biSizeImage: 0,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            },
            bmiColors: [Default::default()],
        };
        let mut raw_bits: *mut std::ffi::c_void = std::ptr::null_mut();
        // SAFETY: CreateDIBSection allocates a 32-bpp DIB section owned by this struct.
        let hbmp = unsafe {
            CreateDIBSection(hdc, &bmi, DIB_RGB_COLORS, &mut raw_bits, std::ptr::null_mut(), 0)
        };
        if hbmp.is_null() || raw_bits.is_null() {
            // SAFETY: hdc is valid and must be freed on failure.
            unsafe { DeleteDC(hdc) };
            return None;
        }
        // SAFETY: SelectObject selects hbmp into hdc and returns the previous bitmap.
        let old_obj = unsafe { SelectObject(hdc, hbmp as HGDIOBJ) };
        Some(Self {
            hdc,
            hbmp,
            old_obj,
            bits: raw_bits as *mut u32,
            w,
            h,
            last_paint: Instant::now(),
        })
    }

    pub fn write_band(&mut self, y: u32, band_w: u32, band_h: u32, pixels: &[u32]) {
        let copy_w = band_w.min(self.w) as usize;
        let max_rows = band_h.min(self.h.saturating_sub(y)) as usize;
        for row in 0..max_rows {
            let src_off = row * band_w as usize;
            if src_off + copy_w > pixels.len() {
                break;
            }
            let dst_off = (y as usize + row) * self.w as usize;
            // SAFETY: dst_off + copy_w <= self.w * self.h, and bits is valid for self.w * self.h u32s.
            unsafe {
                std::ptr::copy_nonoverlapping(
                    pixels.as_ptr().add(src_off),
                    self.bits.add(dst_off),
                    copy_w,
                );
            }
        }
    }

    pub fn present(&self, hwnd_dc: HDC, w: u32, h: u32) {
        let cw = w.min(self.w) as i32;
        let ch = h.min(self.h) as i32;
        if cw > 0 && ch > 0 {
            // SAFETY: Both DCs are valid and dimensions are clamped to the DIB size.
            unsafe {
                BitBlt(hwnd_dc, 0, 0, cw, ch, self.hdc, 0, 0, SRCCOPY);
            }
        }
    }
}

impl Drop for BackBuffer {
    fn drop(&mut self) {
        // SAFETY: Restore original GDI object and free DIB section + memory DC.
        unsafe {
            if !self.old_obj.is_null() {
                SelectObject(self.hdc, self.old_obj);
            }
            if !self.hbmp.is_null() {
                DeleteObject(self.hbmp as HGDIOBJ);
            }
            if !self.hdc.is_null() {
                DeleteDC(self.hdc);
            }
        }
    }
}

static mut ORIG_WNDPROC: WNDPROC = None;

unsafe extern "system" fn no_erase_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_ERASEBKGND {
        return 1;
    }
    // SAFETY: ORIG_WNDPROC is only written once on the UI thread during window setup.
    unsafe {
        if let Some(prev) = ORIG_WNDPROC {
            CallWindowProcW(Some(prev), hwnd, msg, wparam, lparam)
        } else {
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
    }
}

/// Remove the class background brush and intercept WM_ERASEBKGND so Windows never flashes white.
pub fn disable_window_erase_bkgnd(hwnd: HWND) {
    // SAFETY: hwnd is a valid window handle on the UI thread.
    unsafe {
        SetClassLongPtrW(hwnd, GCLP_HBRBACKGROUND, 0);
        let prev = SetWindowLongPtrW(hwnd, GWLP_WNDPROC, no_erase_wndproc as *const () as isize);
        if prev != 0 && prev != (no_erase_wndproc as *const () as isize) {
            ORIG_WNDPROC = Some(std::mem::transmute::<isize, unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT>(prev));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buffer_reuse_rule_checks_bounds_and_2x_area() {
        assert!(should_reuse_backbuffer(1920, 1009, 1920, 1009));
        assert!(should_reuse_backbuffer(1920, 1009, 1400, 900)); // 1.93M vs 1.26M <= 2x
        assert!(!should_reuse_backbuffer(1920, 1009, 800, 600)); // > 2x area
        assert!(!should_reuse_backbuffer(800, 600, 1000, 600)); // too narrow
    }

    #[test]
    fn frame_classifier_detects_complete_torn_and_blank() {
        let blank = [10u64, 10, 10];
        let prev = [1u64, 2, 3];
        let next = [4u64, 5, 6];
        let torn = [1u64, 5, 3];
        assert_eq!(classify_frame(&blank, Some(&prev), Some(&next), &[10]), FrameKind::Blank);
        assert_eq!(classify_frame(&prev, Some(&prev), Some(&next), &[10]), FrameKind::Complete);
        assert_eq!(classify_frame(&next, Some(&prev), Some(&next), &[10]), FrameKind::Complete);
        assert_eq!(classify_frame(&torn, Some(&prev), Some(&next), &[10]), FrameKind::Torn);
    }
}
