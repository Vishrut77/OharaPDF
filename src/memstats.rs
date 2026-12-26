use std::alloc::{GlobalAlloc, Layout, System};
use std::fs::OpenOptions;
use std::io::Write;
use std::mem::size_of;
use std::sync::atomic::{AtomicUsize, Ordering};

use windows_sys::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX2};
use windows_sys::Win32::System::Threading::{GR_GDIOBJECTS, GetCurrentProcess, GetGuiResources};

static LIVE_HEAP: AtomicUsize = AtomicUsize::new(0);
static PEAK_HEAP: AtomicUsize = AtomicUsize::new(0);

/// Counting global allocator used when built with `--features memstats`.
pub struct CountingAlloc;

impl CountingAlloc {
    fn record_add(delta: usize) {
        let now = LIVE_HEAP.fetch_add(delta, Ordering::Relaxed) + delta;
        PEAK_HEAP.fetch_max(now, Ordering::Relaxed);
    }

    fn record_sub(delta: usize) {
        let _ = LIVE_HEAP.try_update(Ordering::Relaxed, Ordering::Relaxed, |cur| {
            Some(cur.saturating_sub(delta))
        });
    }
}

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            Self::record_add(layout.size());
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) };
        Self::record_sub(layout.size());
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc_zeroed(layout) };
        if !ptr.is_null() {
            Self::record_add(layout.size());
        }
        ptr
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let new_ptr = unsafe { System.realloc(ptr, layout, new_size) };
        if !new_ptr.is_null() {
            if new_size >= layout.size() {
                Self::record_add(new_size - layout.size());
            } else {
                Self::record_sub(layout.size() - new_size);
            }
        }
        new_ptr
    }
}

/// Snapshot of process heap, private working set, and GDI handles.
pub struct MemSnapshot {
    pub live_heap: usize,
    pub peak_heap: usize,
    pub private_ws: usize,
    pub working_set: usize,
    pub gdi_objects: u32,
}

/// Read current heap, private working set (`PROCESS_MEMORY_COUNTERS_EX2`), and GDI object count.
pub fn sample() -> MemSnapshot {
    let mut pmc2 = PROCESS_MEMORY_COUNTERS_EX2 {
        cb: size_of::<PROCESS_MEMORY_COUNTERS_EX2>() as u32,
        ..Default::default()
    };
    let proc = unsafe { GetCurrentProcess() };
    let ok = unsafe {
        GetProcessMemoryInfo(proc, (&mut pmc2 as *mut PROCESS_MEMORY_COUNTERS_EX2).cast::<PROCESS_MEMORY_COUNTERS>(), pmc2.cb)
    };
    let (private_ws, working_set) = if ok != 0 {
        (pmc2.PrivateWorkingSetSize, pmc2.WorkingSetSize)
    } else {
        (0, 0)
    };
    let gdi_objects = unsafe { GetGuiResources(proc, GR_GDIOBJECTS) };
    MemSnapshot {
        live_heap: LIVE_HEAP.load(Ordering::Relaxed),
        peak_heap: PEAK_HEAP.load(Ordering::Relaxed),
        private_ws,
        working_set,
        gdi_objects,
    }
}

/// Format bytes as MB with 2 decimals.
pub fn fmt_mb(bytes: usize) -> String {
    format!("{:.2} MB", bytes as f64 / (1024.0 * 1024.0))
}

/// Append a snapshot + optional breakdown string to `memstats.txt`.
pub fn append_memstats_file(tag: &str, details: &str) {
    let s = sample();
    let line = format!(
        "[{tag}] live_heap={} ({}) peak_heap={} ({}) private_ws={} ({}) ws={} ({}) gdi={} | {details}\n",
        fmt_mb(s.live_heap),
        s.live_heap,
        fmt_mb(s.peak_heap),
        s.peak_heap,
        fmt_mb(s.private_ws),
        s.private_ws,
        fmt_mb(s.working_set),
        s.working_set,
        s.gdi_objects,
    );
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open("memstats.txt") {
        let _ = f.write_all(line.as_bytes());
    }
    eprint!("{line}");
}

/// Create temporary 12MP JPEG, 12MP PNG, and 3MP WEBP (alpha) files for GUI memory benchmarking.
pub fn create_bench_images(dir: &std::path::Path) -> Vec<(&'static str, std::path::PathBuf)> {
    use image::{ImageBuffer, Rgb, Rgba};
    let mut out = Vec::new();

    let jpg_path = dir.join("ms_bench_12mp.jpg");
    let png_path = dir.join("ms_bench_12mp.png");
    let webp_path = dir.join("ms_bench_3mp.webp");

    let img_rgb: ImageBuffer<Rgb<u8>, Vec<u8>> = ImageBuffer::from_fn(4000, 3000, |x, y| {
        Rgb([((x * 3 + y) & 255) as u8, ((x + y * 5) & 255) as u8, ((x ^ y) & 255) as u8])
    });
    if img_rgb.save(&jpg_path).is_ok() {
        out.push(("pic_jpg_12mp", jpg_path));
    }
    if img_rgb.save(&png_path).is_ok() {
        out.push(("pic_png_12mp", png_path));
    }
    let img_rgba: ImageBuffer<Rgba<u8>, Vec<u8>> = ImageBuffer::from_fn(2000, 1500, |x, y| {
        Rgba([((x * 3) & 255) as u8, ((y * 5) & 255) as u8, 180, if (x + y) % 3 == 0 { 128 } else { 255 }])
    });
    if img_rgba.save(&webp_path).is_ok() {
        out.push(("pic_webp_3mp", webp_path));
    }
    out
}
