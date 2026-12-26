use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use windows_sys::Win32::Foundation::{
    ERROR_CANCELLED, GlobalFree, GetLastError, HGLOBAL, HWND, S_OK,
};
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, DEVMODEW, DIB_RGB_COLORS, DM_COLLATE, DM_COPIES,
    DMCOLLATE_FALSE, DMCOLLATE_TRUE, DeleteDC, GetDeviceCaps, HALFTONE, HDC, HORZRES, LOGPIXELSX,
    LOGPIXELSY, ResetDCW, SRCCOPY, SetStretchBltMode, StretchDIBits, VERTRES,
};
use windows_sys::Win32::Storage::Xps::{AbortDoc, DOCINFOW, EndDoc, EndPage, StartDocW, StartPage};
use windows_sys::Win32::System::Memory::{GlobalLock, GlobalUnlock};
use windows_sys::Win32::UI::Controls::Dialogs::{
    PD_ALLPAGES, PD_COLLATE, PD_CURRENTPAGE, PD_NOSELECTION, PD_PAGENUMS, PD_RESULT_PRINT,
    PD_RETURNDC, PRINTDLGEXW, PRINTPAGERANGE, PrintDlgExW, START_PAGE_GENERAL,
};
use winit::event_loop::EventLoopProxy;
use winit::window::Window;

use crate::annot::Annotation;
use crate::document::{self, Document, SearchDocFactory};
use crate::{AppEvent, draw_annotation, menu};

pub const MAX_PRINT_DPI: u32 = 300;
pub const BAND_HEIGHT_ROWS: u32 = 256;
const MAX_U32_BAND_BYTES: u32 = 3 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageRange {
    pub from: usize,
    pub to: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PrintSelection {
    All,
    CurrentPage,
    Ranges(Vec<PageRange>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PrinterCaps {
    pub dpi_x: u32,
    pub dpi_y: u32,
    pub printable_w: u32,
    pub printable_h: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PrintPageLayout {
    pub rotation: u16,
    pub render_dpi: u32,
    pub render_scale: f32,
    pub render_w: u32,
    pub render_h: u32,
    pub dest_x: i32,
    pub dest_y: i32,
    pub dest_w: i32,
    pub dest_h: i32,
    pub fit_scale: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BandSlice {
    pub y0: u32,
    pub rows: u32,
    pub dst_y: i32,
    pub dst_h: i32,
}

pub enum PrintEvent {
    Progress { job_id: u64, page: usize, total: usize },
    Finished { job_id: u64, error: Option<String> },
}

pub struct ActivePrintJob {
    pub job_id: u64,
    pub cancel: Arc<AtomicBool>,
    pub page: usize,
    pub total: usize,
}

pub struct PrintDialogJob {
    pub hdc: SendHdc,
    pub caps: PrinterCaps,
    pub selection: PrintSelection,
    pub copies: u32,
    pub collate: bool,
}

pub struct SendHdc(isize);

impl SendHdc {
    pub fn raw(&self) -> HDC {
        self.0 as HDC
    }
}

impl Drop for SendHdc {
    fn drop(&mut self) {
        if self.0 != 0 {
            // SAFETY: SendHdc exclusively owns the HDC returned by PrintDlgExW.
            unsafe {
                DeleteDC(self.0 as HDC);
            }
            self.0 = 0;
        }
    }
}

pub struct PrintSnapshot {
    pub job_id: u64,
    pub doc_title: String,
    pub doc_factory: SearchDocFactory,
    pub current_page: usize,
    pub view_rotation: u16,
    pub page_sizes: Vec<(f32, f32)>,
    pub annots_by_page: BTreeMap<usize, Vec<Annotation>>,
    pub skip_by_page: BTreeMap<usize, Vec<(u32, i32)>>,
}

/// Expand page selection, copies, and collation into a 0-based page sequence to print.
pub fn expand_pages(
    sel: &PrintSelection,
    current_page: usize,
    total_pages: usize,
    copies: u32,
    collate: bool,
) -> Vec<usize> {
    if total_pages == 0 {
        return Vec::new();
    }
    let mut base = Vec::new();
    match sel {
        PrintSelection::All => base.extend(0..total_pages),
        PrintSelection::CurrentPage => {
            if current_page < total_pages {
                base.push(current_page);
            }
        }
        PrintSelection::Ranges(ranges) => {
            for r in ranges {
                let lo = r.from.clamp(1, total_pages);
                let hi = r.to.clamp(1, total_pages);
                for p in lo.min(hi)..=lo.max(hi) {
                    base.push(p - 1);
                }
            }
        }
    }
    let copies = copies.max(1) as usize;
    if copies == 1 || base.is_empty() {
        return base;
    }
    let mut out = Vec::with_capacity(base.len() * copies);
    if collate {
        for _ in 0..copies {
            out.extend_from_slice(&base);
        }
    } else {
        for p in base {
            out.extend(std::iter::repeat_n(p, copies));
        }
    }
    out
}

/// Compute scaled, centered, optionally auto-rotated print layout capped at 100% and 300 dpi.
pub fn compute_print_layout(
    pt_w: f32,
    pt_h: f32,
    view_rotation: u16,
    caps: PrinterCaps,
) -> Option<PrintPageLayout> {
    if pt_w <= 0.0 || pt_h <= 0.0 || caps.dpi_x == 0 || caps.dpi_y == 0
        || caps.printable_w == 0 || caps.printable_h == 0
    {
        return None;
    }
    let (vw_pt, vh_pt) = document::rotated_size(pt_w, pt_h, view_rotation);
    let paper_pt_w = caps.printable_w as f64 * 72.0 / caps.dpi_x as f64;
    let paper_pt_h = caps.printable_h as f64 * 72.0 / caps.dpi_y as f64;

    let fit_norm = (paper_pt_w / vw_pt as f64).min(paper_pt_h / vh_pt as f64).min(1.0);
    let fit_rot = (paper_pt_w / vh_pt as f64).min(paper_pt_h / vw_pt as f64).min(1.0);
    let rotate_extra = fit_rot > fit_norm + 1e-4;

    let (rotation, content_w, content_h, fit_scale) = if rotate_extra {
        ((view_rotation + 90) % 360, vh_pt, vw_pt, fit_rot)
    } else {
        (view_rotation % 360, vw_pt, vh_pt, fit_norm)
    };

    let dest_w = ((content_w as f64 * fit_scale / 72.0) * caps.dpi_x as f64)
        .round()
        .clamp(1.0, caps.printable_w as f64) as i32;
    let dest_h = ((content_h as f64 * fit_scale / 72.0) * caps.dpi_y as f64)
        .round()
        .clamp(1.0, caps.printable_h as f64) as i32;
    let dest_x = (caps.printable_w as i32 - dest_w) / 2;
    let dest_y = (caps.printable_h as i32 - dest_h) / 2;

    let render_dpi = caps.dpi_x.max(caps.dpi_y).clamp(1, MAX_PRINT_DPI);
    let render_scale = (fit_scale * (render_dpi as f64 / 72.0)) as f32;
    let render_w = ((content_w * render_scale).round() as u32).max(1);
    let render_h = ((content_h * render_scale).round() as u32).max(1);

    Some(PrintPageLayout {
        rotation,
        render_dpi,
        render_scale,
        render_w,
        render_h,
        dest_x,
        dest_y,
        dest_w,
        dest_h,
        fit_scale,
    })
}

/// Choose horizontal band height keeping RGBA + BGRX band buffers within ~6 MB.
pub fn choose_band_rows(render_w: u32) -> u32 {
    let row_bytes = render_w.max(1).saturating_mul(4);
    (MAX_U32_BAND_BYTES / row_bytes).clamp(16, BAND_HEIGHT_ROWS)
}

/// Partition `render_h` and `[dest_y .. dest_y + dest_h)` into contiguous bands.
pub fn split_bands(render_h: u32, band_rows: u32, dest_y: i32, dest_h: i32) -> Vec<BandSlice> {
    if render_h == 0 || band_rows == 0 || dest_h <= 0 {
        return Vec::new();
    }
    let mut bands = Vec::new();
    let mut y0 = 0u32;
    while y0 < render_h {
        let rows = band_rows.min(render_h - y0);
        let dst_y0 = dest_y + ((y0 as i64 * dest_h as i64) / render_h as i64) as i32;
        let dst_y1 = dest_y + (((y0 + rows) as i64 * dest_h as i64) / render_h as i64) as i32;
        bands.push(BandSlice { y0, rows, dst_y: dst_y0, dst_h: (dst_y1 - dst_y0).max(1) });
        y0 += rows;
    }
    bands
}

/// Show native Windows `PrintDlgExW` dialog and return the chosen printer DC and job options.
pub fn show_print_dialog(window: &Window, total_pages: usize) -> Result<Option<PrintDialogJob>, String> {
    let Some(hwnd) = menu::hwnd_from_window(window) else {
        return Err("Missing owner window handle.".to_string());
    };
    let mut ranges = [PRINTPAGERANGE { nFromPage: 1, nToPage: total_pages.max(1) as u32 }; 16];
    let mut pd = init_print_dlg(hwnd, total_pages, &mut ranges);

    // SAFETY: `pd` points to valid initialized Win32 PRINTDLGEXW and range array on the stack.
    let hr = unsafe { PrintDlgExW(&mut pd) };
    if hr != S_OK {
        cleanup_print_dlg(&pd);
        return Err(format!("Print dialog failed (HRESULT 0x{:08X}).", hr as u32));
    }
    if pd.dwResultAction != PD_RESULT_PRINT || pd.hDC.is_null() {
        cleanup_print_dlg(&pd);
        return Ok(None);
    }

    let hdc = SendHdc(pd.hDC as isize);
    let selection = extract_selection(&pd, &ranges, total_pages);
    let (copies, collate) = resolve_copies_and_reset_dc(&pd, hdc.raw());
    free_dev_handles(pd.hDevMode, pd.hDevNames);
    let caps = query_printer_caps(hdc.raw())?;
    Ok(Some(PrintDialogJob { hdc, caps, selection, copies, collate }))
}

fn init_print_dlg(
    hwnd: HWND,
    total_pages: usize,
    ranges: &mut [PRINTPAGERANGE; 16],
) -> PRINTDLGEXW {
    PRINTDLGEXW {
        lStructSize: std::mem::size_of::<PRINTDLGEXW>() as u32,
        hwndOwner: hwnd,
        // Omit PD_USEDEVMODECOPIESANDCOLLATE so app handles Copies/Collate uniformly on all drivers (even 1-copy virtual PDF drivers).
        Flags: PD_ALLPAGES | PD_RETURNDC | PD_NOSELECTION,
        nPageRanges: 1,
        nMaxPageRanges: ranges.len() as u32,
        lpPageRanges: ranges.as_mut_ptr(),
        nMinPage: 1,
        nMaxPage: total_pages.max(1) as u32,
        nCopies: 1,
        nStartPage: START_PAGE_GENERAL,
        ..PRINTDLGEXW::default()
    }
}

fn cleanup_print_dlg(pd: &PRINTDLGEXW) {
    if !pd.hDC.is_null() {
        // SAFETY: Delete unconsumed printer DC before returning.
        unsafe { DeleteDC(pd.hDC) };
    }
    free_dev_handles(pd.hDevMode, pd.hDevNames);
}

fn free_dev_handles(dev_mode: HGLOBAL, dev_names: HGLOBAL) {
    // SAFETY: Handles came from PrintDlgExW and are freed once done inspecting them.
    unsafe {
        if !dev_mode.is_null() {
            GlobalFree(dev_mode);
        }
        if !dev_names.is_null() {
            GlobalFree(dev_names);
        }
    }
}

fn extract_selection(
    pd: &PRINTDLGEXW,
    ranges: &[PRINTPAGERANGE; 16],
    total_pages: usize,
) -> PrintSelection {
    if (pd.Flags & PD_CURRENTPAGE) != 0 {
        PrintSelection::CurrentPage
    } else if (pd.Flags & PD_PAGENUMS) != 0 {
        let count = (pd.nPageRanges as usize).min(ranges.len());
        let parsed = ranges[..count]
            .iter()
            .map(|r| PageRange {
                from: (r.nFromPage as usize).clamp(1, total_pages.max(1)),
                to: (r.nToPage as usize).clamp(1, total_pages.max(1)),
            })
            .collect();
        PrintSelection::Ranges(parsed)
    } else {
        PrintSelection::All
    }
}

fn resolve_copies_and_reset_dc(pd: &PRINTDLGEXW, hdc: HDC) -> (u32, bool) {
    let mut copies = pd.nCopies.max(1);
    let mut collate = (pd.Flags & PD_COLLATE) != 0;
    if !pd.hDevMode.is_null() {
        // SAFETY: Valid HGLOBAL returned by PrintDlgExW holds a mutable DEVMODEW struct.
        let dm = unsafe { GlobalLock(pd.hDevMode) as *mut DEVMODEW };
        if !dm.is_null() {
            // SAFETY: Pointer is non-null and locked via GlobalLock.
            unsafe {
                let mode = &mut *dm;
                let dm_copies = if (mode.dmFields & DM_COPIES) != 0 {
                    mode.Anonymous1.Anonymous1.dmCopies.max(1) as u32
                } else {
                    1
                };
                if copies == 1 && dm_copies > 1 {
                    copies = dm_copies;
                }
                if (mode.dmFields & DM_COLLATE) != 0 && mode.dmCollate == DMCOLLATE_TRUE {
                    collate = true;
                }
                // Unconditionally reset DEVMODE copies/collate on hDC whenever multiple copies or
                // collation were requested so Vista+ PrintDlgExW never duplicates pages in GDI
                // on top of expand_pages.
                if copies > 1 || dm_copies > 1 || collate || mode.dmCollate == DMCOLLATE_TRUE {
                    mode.dmFields |= DM_COPIES | DM_COLLATE;
                    mode.Anonymous1.Anonymous1.dmCopies = 1;
                    mode.dmCollate = DMCOLLATE_FALSE;
                    if ResetDCW(hdc, dm).is_null() && dm_copies > 1 {
                        copies = 1;
                    }
                }
                GlobalUnlock(pd.hDevMode);
            }
        }
    }
    (copies, collate)
}

fn query_printer_caps(hdc: HDC) -> Result<PrinterCaps, String> {
    // SAFETY: Caller verified `hdc` is a valid printer DC.
    let (dpi_x, dpi_y, printable_w, printable_h) = unsafe {
        (
            GetDeviceCaps(hdc, LOGPIXELSX as i32),
            GetDeviceCaps(hdc, LOGPIXELSY as i32),
            GetDeviceCaps(hdc, HORZRES as i32),
            GetDeviceCaps(hdc, VERTRES as i32),
        )
    };
    if dpi_x <= 0 || dpi_y <= 0 || printable_w <= 0 || printable_h <= 0 {
        return Err("Printer reported invalid page dimensions or resolution.".to_string());
    }
    Ok(PrinterCaps {
        dpi_x: dpi_x as u32,
        dpi_y: dpi_y as u32,
        printable_w: printable_w as u32,
        printable_h: printable_h as u32,
    })
}

/// Spawn background thread to render and spool the selected pages to `job.hdc`.
pub fn spawn_print_job(
    snapshot: PrintSnapshot,
    job: PrintDialogJob,
    cancel: Arc<AtomicBool>,
    proxy: EventLoopProxy<AppEvent>,
) {
    let pages = expand_pages(
        &job.selection,
        snapshot.current_page,
        snapshot.page_sizes.len(),
        job.copies,
        job.collate,
    );
    let job_id = snapshot.job_id;
    let _ = std::thread::Builder::new().name("pdf-print".into()).spawn(move || {
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            run_print_job(snapshot, &job, &pages, &cancel, &proxy)
        }));
        let error = match res {
            Ok(Ok(())) => None,
            Ok(Err(err)) => Some(err),
            Err(payload) => Some(crate::hayro_backend::panic_message(payload)),
        };
        drop(job);
        let _ = proxy.send_event(AppEvent::Print(PrintEvent::Finished { job_id, error }));
    });
}

fn run_print_job(
    mut snapshot: PrintSnapshot,
    job: &PrintDialogJob,
    pages: &[usize],
    cancel: &Arc<AtomicBool>,
    proxy: &EventLoopProxy<AppEvent>,
) -> Result<(), String> {
    if pages.is_empty() {
        return Err("No valid pages selected to print.".to_string());
    }
    let doc_factory = std::mem::replace(
        &mut snapshot.doc_factory,
        Box::new(|| Err("Missing print document factory.".to_string())),
    );
    let doc = doc_factory()?;
    let hdc = job.hdc.raw();
    // SAFETY: Enable smooth halftone stretching on printer DC.
    unsafe { SetStretchBltMode(hdc, HALFTONE as i32) };

    let doc_name: Vec<u16> = OsStr::new(&snapshot.doc_title)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let doc_info = DOCINFOW {
        cbSize: std::mem::size_of::<DOCINFOW>() as i32,
        lpszDocName: doc_name.as_ptr(),
        ..DOCINFOW::default()
    };
    // SAFETY: `doc_name` stays alive across StartDocW call; hdc is uniquely owned on this thread.
    if unsafe { StartDocW(hdc, &doc_info) } <= 0 {
        let err = unsafe { GetLastError() };
        if err == ERROR_CANCELLED {
            return Ok(());
        }
        return Err("Failed to start print job on printer.".to_string());
    }

    let total = pages.len();
    for (idx, &page_index) in pages.iter().enumerate() {
        if cancel.load(Ordering::Acquire) {
            // SAFETY: Abort an active print job when user pressed Esc.
            unsafe { AbortDoc(hdc) };
            return Ok(());
        }
        let _ = proxy.send_event(AppEvent::Print(PrintEvent::Progress {
            job_id: snapshot.job_id,
            page: idx + 1,
            total,
        }));
        match print_single_page(doc.as_ref(), &snapshot, job, page_index, cancel) {
            Ok(true) => {}
            Ok(false) => {
                // SAFETY: Cancel requested mid-page; abort spooler job cleanly.
                unsafe { AbortDoc(hdc) };
                return Ok(());
            }
            Err(err) => {
                // SAFETY: Cleanly abort spooler job on render/GDI error.
                unsafe { AbortDoc(hdc) };
                return Err(err);
            }
        }
    }

    // SAFETY: Finish spooling all pages normally.
    if unsafe { EndDoc(hdc) } <= 0 {
        return Err("Failed to finalize print job.".to_string());
    }
    Ok(())
}

fn print_single_page(
    doc: &dyn Document,
    snapshot: &PrintSnapshot,
    job: &PrintDialogJob,
    page_index: usize,
    cancel: &Arc<AtomicBool>,
) -> Result<bool, String> {
    let Some(&(pt_w, pt_h)) = snapshot.page_sizes.get(page_index) else {
        return Err(format!("Page {} out of range.", page_index + 1));
    };
    let Some(layout) = compute_print_layout(pt_w, pt_h, snapshot.view_rotation, job.caps) else {
        return Err(format!("Invalid dimensions on page {}.", page_index + 1));
    };
    let hdc = job.hdc.raw();
    // SAFETY: hdc is uniquely owned by this thread inside an active StartDocW.
    if unsafe { StartPage(hdc) } <= 0 {
        return Err(format!("Printer failed to start page {}.", page_index + 1));
    }

    let band_rows = choose_band_rows(layout.render_w);
    let bands = split_bands(layout.render_h, band_rows, layout.dest_y, layout.dest_h);
    let skip = snapshot.skip_by_page.get(&page_index).map_or(&[][..], Vec::as_slice);
    let annots = snapshot.annots_by_page.get(&page_index).map_or(&[][..], Vec::as_slice);

    for band in bands {
        if cancel.load(Ordering::Acquire) {
            return Ok(false);
        }
        render_and_send_band(doc, hdc, page_index, pt_w, pt_h, &layout, band, skip, annots)?;
    }

    // SAFETY: Page bands finished; end current printed page.
    if unsafe { EndPage(hdc) } <= 0 {
        return Err(format!("Printer failed to finish page {}.", page_index + 1));
    }
    Ok(true)
}

#[allow(clippy::too_many_arguments)]
fn render_and_send_band(
    doc: &dyn Document,
    hdc: HDC,
    page_index: usize,
    pt_w: f32,
    pt_h: f32,
    layout: &PrintPageLayout,
    band: BandSlice,
    skip: &[(u32, i32)],
    annots: &[Annotation],
) -> Result<(), String> {
    let bmp = doc.render_region(
        page_index,
        layout.render_scale,
        layout.rotation,
        0,
        band.y0,
        layout.render_w,
        band.rows,
        skip,
    )?;
    if bmp.width != layout.render_w || bmp.height != band.rows {
        return Err("Rendered print band size mismatch.".to_string());
    }

    let px_count = (layout.render_w as usize)
        .checked_mul(band.rows as usize)
        .ok_or_else(|| "Print band dimensions overflow.".to_string())?;
    let mut band_buf = crate::safe_alloc::try_u32_zeroed(px_count, "print band")?;
    band_buf.fill(0x00FF_FFFF);
    for (d, px) in band_buf.iter_mut().zip(bmp.pixels.chunks_exact(4)) {
        *d = ((px[0] as u32) << 16) | ((px[1] as u32) << 8) | (px[2] as u32);
    }
    drop(bmp);

    let note_ui_scale = (layout.render_scale as f64 * 20.0 / crate::annot::NOTE_ICON_PX).max(0.5);
    for annot in annots {
        draw_annotation(
            &mut band_buf,
            layout.render_w,
            band.rows,
            0,
            -(band.y0 as i32),
            pt_w,
            pt_h,
            layout.rotation,
            layout.render_scale,
            note_ui_scale,
            0,
            annot,
            false,
        );
    }

    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: layout.render_w as i32,
            biHeight: -(band.rows as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..BITMAPINFOHEADER::default()
        },
        ..BITMAPINFO::default()
    };
    // SAFETY: `band_buf` is valid for `render_w * band.rows` 32-bit BGRX pixels matching top-down `bmi`.
    let copied = unsafe {
        StretchDIBits(
            hdc,
            layout.dest_x,
            band.dst_y,
            layout.dest_w,
            band.dst_h,
            0,
            0,
            layout.render_w as i32,
            band.rows as i32,
            band_buf.as_ptr().cast(),
            &bmi,
            DIB_RGB_COLORS,
            SRCCOPY,
        )
    };
    if copied <= 0 {
        return Err("Failed to send band bitmap to printer.".to_string());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caps(dpi: u32, w_in: f64, h_in: f64) -> PrinterCaps {
        PrinterCaps {
            dpi_x: dpi,
            dpi_y: dpi,
            printable_w: (w_in * dpi as f64).round() as u32,
            printable_h: (h_in * dpi as f64).round() as u32,
        }
    }

    #[test]
    fn expands_all_current_and_ranges_with_copies_and_collation() {
        assert_eq!(expand_pages(&PrintSelection::All, 0, 3, 1, false), vec![0, 1, 2]);
        assert_eq!(expand_pages(&PrintSelection::CurrentPage, 1, 3, 1, false), vec![1]);
        let r = PrintSelection::Ranges(vec![PageRange { from: 2, to: 3 }, PageRange { from: 99, to: 99 }]);
        assert_eq!(expand_pages(&r, 0, 4, 1, false), vec![1, 2, 3]);
        assert_eq!(expand_pages(&PrintSelection::All, 0, 2, 2, true), vec![0, 1, 0, 1]);
        assert_eq!(expand_pages(&PrintSelection::All, 0, 2, 2, false), vec![0, 0, 1, 1]);
    }

    #[test]
    fn shrinks_large_page_centers_and_never_exceeds_100_percent() {
        let letter_printable = caps(300, 8.0, 10.5);
        let big = compute_print_layout(612.0, 792.0, 0, letter_printable).unwrap();
        assert_eq!(big.rotation, 0);
        assert!(big.fit_scale < 1.0);
        assert_eq!(big.render_dpi, 300);
        assert_eq!(big.dest_x, (letter_printable.printable_w as i32 - big.dest_w) / 2);

        let small_card = compute_print_layout(288.0, 432.0, 0, letter_printable).unwrap();
        assert!((small_card.fit_scale - 1.0).abs() < 1e-6);
        assert_eq!(small_card.dest_w, 1200);
        assert_eq!(small_card.dest_h, 1800);
        assert_eq!(small_card.dest_x, (2400 - 1200) / 2);
        assert_eq!(small_card.dest_y, (3150 - 1800) / 2);
    }

    #[test]
    fn auto_rotates_landscape_page_on_portrait_paper_and_clamps_high_dpi() {
        let hi_dpi_portrait = caps(1200, 8.0, 10.5);
        let lay = compute_print_layout(792.0, 612.0, 0, hi_dpi_portrait).unwrap();
        assert_eq!(lay.rotation, 90);
        assert_eq!(lay.render_dpi, MAX_PRINT_DPI);
        assert!(lay.fit_scale > 0.9);

        let lo_dpi = caps(150, 8.0, 10.5);
        let lay_lo = compute_print_layout(612.0, 792.0, 180, lo_dpi).unwrap();
        assert_eq!(lay_lo.rotation, 180);
        assert_eq!(lay_lo.render_dpi, 150);
    }

    #[test]
    fn band_splitting_covers_full_render_and_dest_height() {
        let bands = split_bands(3000, choose_band_rows(2400), 100, 6000);
        assert_eq!(bands[0].y0, 0);
        assert_eq!(bands[0].rows, BAND_HEIGHT_ROWS);
        assert_eq!(bands[0].dst_y, 100);
        let covered_src: u32 = bands.iter().map(|b| b.rows).sum();
        assert_eq!(covered_src, 3000);
        let last = bands.last().unwrap();
        assert_eq!(last.dst_y + last.dst_h, 6100);
    }
}
