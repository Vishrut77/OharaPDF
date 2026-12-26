use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::{null, null_mut};
use std::slice;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use windows_sys::Win32::Foundation::{COLORREF, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    BITMAP, CreateCompatibleDC, DeleteDC, GetCurrentObject, GetObjectW, HDC, OBJ_BITMAP,
};
use windows_sys::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
};

use crate::document::{Bitmap, TextBox, TextChar};

const S_OK: i32 = 0;
const S_FALSE: i32 = 1;
const RPC_E_CHANGED_MODE: i32 = 0x8001_0106u32 as i32;
const E_NOINTERFACE: i32 = 0x8000_4002u32 as i32;
const DWRITE_WORD_WRAPPING_WRAP: u32 = 0;
const DWRITE_WORD_WRAPPING_NO_WRAP: u32 = 1;
const DWRITE_WORD_WRAPPING_EMERGENCY_BREAK: u32 = 2;

pub const PT_TO_DIP: f32 = 96.0 / 72.0;
pub const DIP_TO_PT: f32 = 72.0 / 96.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum TextHAlign {
    #[default]
    Left,
    Center,
    Right,
    Justify,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextRunStyle {
    pub font_family: &'static str,
    pub size_pt: f32,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub color: u32,
    pub bg_color: Option<u32>,
    pub y_offset_pt: f32,
}

impl TextRunStyle {
    pub const fn body(size_pt: f32) -> Self {
        Self {
            font_family: "Segoe UI",
            size_pt,
            bold: false,
            italic: false,
            underline: false,
            strike: false,
            color: 0x001E_1E1E,
            bg_color: None,
            y_offset_pt: 0.0,
        }
    }

    pub const fn monospace(size_pt: f32) -> Self {
        Self {
            font_family: "Consolas",
            size_pt,
            bold: false,
            italic: false,
            underline: false,
            strike: false,
            color: 0x001E_1E1E,
            bg_color: None,
            y_offset_pt: 0.0,
        }
    }
}

static SERIF_FONT_CHOICE: OnceLock<&'static str> = OnceLock::new();

/// Pick the best installed reading serif font (`Cambria` -> `Georgia` -> `Segoe UI`).
pub fn pick_serif_font() -> &'static str {
    *SERIF_FONT_CHOICE.get_or_init(|| {
        catch_unwind(AssertUnwindSafe(|| {
            let Ok(factory) = shared_factory() else { return "Segoe UI" };
            let Some(coll) = get_system_font_collection(factory) else { return "Segoe UI" };
            for fam in ["Cambria", "Georgia"] {
                if font_family_exists(&coll, fam) {
                    return fam;
                }
            }
            "Segoe UI"
        }))
        .unwrap_or("Segoe UI")
    })
}

#[derive(Clone, Debug)]
pub struct StyledTextRun<'a> {
    pub text: &'a str,
    pub style: TextRunStyle,
}

#[derive(Clone, Copy, Debug)]
pub struct LaidOutLine {
    pub byte_start: usize,
    pub byte_end: usize,
    pub char_start: usize,
    pub width_pt: f32,
    pub height_pt: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct MonospaceMetrics {
    pub char_w_pt: f32,
    pub line_h_pt: f32,
}

#[derive(Clone, Debug)]
pub enum DrawDeco {
    FillRect { x_pt: f32, y_pt: f32, w_pt: f32, h_pt: f32, color: u32 },
    StrokeRect { x_pt: f32, y_pt: f32, w_pt: f32, h_pt: f32, border_pt: f32, color: u32 },
    Checkbox { x_pt: f32, y_pt: f32, size_pt: f32, checked: bool, color: u32 },
    Picture { path: std::path::PathBuf, x_pt: f32, y_pt: f32, w_pt: f32, h_pt: f32 },
    ZipPicture { entry: String, x_pt: f32, y_pt: f32, w_pt: f32, h_pt: f32 },
}

#[derive(Clone)]
pub struct DrawBlock<'a> {
    pub x_pt: f32,
    pub y_pt: f32,
    pub max_w_pt: f32,
    pub wrap: bool,
    pub wrap_chars: bool,
    pub align: TextHAlign,
    pub line_spacing: f32,
    pub runs: Vec<StyledTextRun<'a>>,
    pub bg_rect: Option<(f32, f32, f32, f32, u32)>,
}

impl<'a> DrawBlock<'a> {
    pub fn plain(
        x_pt: f32,
        y_pt: f32,
        max_w_pt: f32,
        wrap: bool,
        line_spacing: f32,
        runs: Vec<StyledTextRun<'a>>,
    ) -> Self {
        Self {
            x_pt,
            y_pt,
            max_w_pt,
            wrap,
            wrap_chars: false,
            align: TextHAlign::Left,
            line_spacing,
            runs,
            bg_rect: None,
        }
    }
}

/// Convert typographical points (1/72 in) to DirectWrite DIPs (1/96 in).
pub fn pt_to_dip(pt: f32) -> f32 {
    pt * PT_TO_DIP
}

/// Convert DirectWrite DIPs (1/96 in) to typographical points (1/72 in).
pub fn dip_to_pt(dip: f32) -> f32 {
    dip * DIP_TO_PT
}

#[derive(Clone, Debug)]
pub struct Utf16Span {
    pub run_idx: usize,
    pub u16_start: u32,
    pub u16_len: u32,
    pub style: TextRunStyle,
}

#[derive(Clone, Debug)]
pub struct Utf16Paragraph {
    pub u16_units: Vec<u16>,
    pub spans: Vec<Utf16Span>,
    pub u16_to_byte: Vec<usize>,
    pub total_bytes: usize,
}

/// Build combined UTF-16 code units, span ranges, and UTF-16 -> UTF-8 byte map.
pub fn build_utf16_paragraph(runs: &[StyledTextRun<'_>]) -> Utf16Paragraph {
    let total_bytes: usize = runs.iter().map(|r| r.text.len()).sum();
    let mut u16_units = Vec::with_capacity(total_bytes);
    let mut u16_to_byte = Vec::with_capacity(total_bytes + 1);
    let mut spans = Vec::with_capacity(runs.len());
    let mut byte_off = 0usize;

    for (run_idx, run) in runs.iter().enumerate() {
        let u16_start = u16_units.len() as u32;
        for (rel_b, ch) in run.text.char_indices() {
            let mut buf = [0u16; 2];
            let enc = ch.encode_utf16(&mut buf);
            for &u in enc.iter() {
                u16_units.push(u);
                u16_to_byte.push(byte_off + rel_b);
            }
        }
        byte_off += run.text.len();
        let u16_len = u16_units.len() as u32 - u16_start;
        if u16_len > 0 {
            spans.push(Utf16Span { run_idx, u16_start, u16_len, style: run.style });
        }
    }
    u16_to_byte.push(total_bytes);
    Utf16Paragraph { u16_units, spans, u16_to_byte, total_bytes }
}

/// Distribute one DirectWrite hit-test cluster width evenly across its Unicode characters.
pub fn distribute_cluster_boxes(
    chars: &str,
    line_idx: usize,
    x_pt: f32,
    y_pt: f32,
    w_pt: f32,
    h_pt: f32,
    out: &mut Vec<TextChar>,
) {
    let count = chars.chars().count();
    if count == 0 {
        return;
    }
    let step = (w_pt.max(0.0)) / count as f32;
    for (i, ch) in chars.chars().enumerate() {
        out.push(TextChar {
            ch,
            line: line_idx,
            box_pts: TextBox {
                x: x_pt + step * i as f32,
                y: y_pt,
                width: step,
                height: h_pt,
            },
        });
    }
}

// ---------------------------------------------------------------------------
// Thread-local COM lifetime and DirectWrite COM wrappers
// ---------------------------------------------------------------------------
struct ComThreadGuard {
    should_uninit: bool,
}

impl ComThreadGuard {
    fn init() -> Self {
        // Initialize COM STA for DirectWrite on the calling thread.
        let hr = unsafe { CoInitializeEx(null(), (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32) };
        Self { should_uninit: hr == S_OK || hr == S_FALSE || hr != RPC_E_CHANGED_MODE && hr >= 0 }
    }
}

impl Drop for ComThreadGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            // Balance thread-local CoInitializeEx when this thread exits.
            unsafe { CoUninitialize() };
        }
    }
}

thread_local! {
    static COM_INIT: ComThreadGuard = ComThreadGuard::init();
}

fn ensure_com_on_thread() {
    COM_INIT.with(|_| {});
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

const IID_IUNKNOWN: Guid = Guid { data1: 0x0000_0000, data2: 0x0000, data3: 0x0000, data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46] };
const IID_IDWRITE_PIXEL_SNAPPING: Guid = Guid { data1: 0xeaf3_a2da, data2: 0xecf4, data3: 0x4d24, data4: [0xb6, 0x44, 0xb3, 0x4f, 0x68, 0x42, 0x02, 0x4b] };
const IID_IDWRITE_TEXT_RENDERER: Guid = Guid { data1: 0xef8a_8135, data2: 0x5cc6, data3: 0x45fe, data4: [0x88, 0x25, 0xc5, 0xa0, 0x72, 0x4e, 0xb8, 0x19] };
const IID_IDWRITE_FACTORY2: Guid = Guid { data1: 0x0439_fc60, data2: 0xca44, data3: 0x4994, data4: [0x8d, 0xee, 0x3a, 0x9a, 0xf7, 0xb7, 0x32, 0xec] };

#[repr(C)]
#[derive(Clone, Copy)]
struct DWriteMatrix {
    m11: f32,
    m12: f32,
    m21: f32,
    m22: f32,
    dx: f32,
    dy: f32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct DWriteTextRange {
    start: u32,
    length: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct DWriteLineMetrics {
    length: u32,
    trailing_whitespace_length: u32,
    newline_length: u32,
    height: f32,
    baseline: f32,
    is_trimmed: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct DWriteHitTestMetrics {
    text_position: u32,
    length: u32,
    left: f32,
    top: f32,
    width: f32,
    height: f32,
    bidi_level: u32,
    is_text: i32,
    is_trimmed: i32,
}

#[repr(C)]
struct DWriteGlyphRun {
    font_face: *mut c_void,
    font_em_size: f32,
    glyph_count: u32,
    glyph_indices: *const u16,
    glyph_advances: *const f32,
    glyph_offsets: *const c_void,
    is_sideways: i32,
    bidi_level: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct DWriteColorF {
    r: f32,
    g: f32,
    b: f32,
    a: f32,
}

#[repr(C)]
struct DWriteColorGlyphRun {
    glyph_run: DWriteGlyphRun,
    glyph_run_description: *const c_void,
    baseline_origin_x: f32,
    baseline_origin_y: f32,
    run_color: DWriteColorF,
    palette_index: u16,
}

#[repr(C)]
struct DWriteLineRectMetrics {
    width: f32,
    thickness: f32,
    offset: f32,
}

#[link(name = "dwrite")]
unsafe extern "system" {
    fn DWriteCreateFactory(factory_type: u32, iid: *const Guid, factory: *mut *mut c_void) -> i32;
}

fn hr_err(step: &str, hr: i32) -> String {
    format!("DirectWrite {step} failed (0x{:08X}).", hr as u32)
}

fn to_wstr(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn rgb_to_colorref(rgb: u32) -> COLORREF {
    let r = (rgb >> 16) & 0xFF;
    let g = (rgb >> 8) & 0xFF;
    let b = rgb & 0xFF;
    (b << 16) | (g << 8) | r
}

struct ComPtr(*mut c_void);

impl ComPtr {
    unsafe fn vtbl(&self) -> *const *const usize {
        // Dereference valid COM object vtable pointer.
        unsafe { *(self.0 as *const *const *const usize) }
    }
}

impl Drop for ComPtr {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // Release non-null COM reference on drop.
            unsafe {
                let rel: extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(*self.vtbl().add(2));
                rel(self.0);
            }
        }
    }
}

struct SendFactory(ComPtr);
// IDWriteFactory2 created with DWRITE_FACTORY_TYPE_SHARED is thread-safe per DirectWrite docs.
unsafe impl Send for SendFactory {}
// IDWriteFactory2 methods are safe to invoke concurrently across threads.
unsafe impl Sync for SendFactory {}

static SHARED_FACTORY: OnceLock<Result<SendFactory, String>> = OnceLock::new();
static MONO_METRICS_CACHE: OnceLock<Mutex<Vec<(u32, MonospaceMetrics)>>> = OnceLock::new();

fn shared_factory() -> Result<*mut c_void, String> {
    ensure_com_on_thread();
    let res = SHARED_FACTORY.get_or_init(|| {
        let mut ptr = null_mut();
        // Create shared DirectWrite factory2 once per process.
        let hr = unsafe { DWriteCreateFactory(0, &IID_IDWRITE_FACTORY2, &mut ptr) };
        if hr < 0 || ptr.is_null() {
            return Err(hr_err("DWriteCreateFactory", hr));
        }
        Ok(SendFactory(ComPtr(ptr)))
    });
    match res {
        Ok(f) => Ok(f.0.0),
        Err(e) => Err(e.clone()),
    }
}

fn create_rendering_params(factory: *mut c_void) -> Result<ComPtr, String> {
    let mut out = null_mut();
    // Call IDWriteFactory::CreateRenderingParams (slot 10).
    let hr = unsafe {
        let f: extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
            std::mem::transmute(*(*(factory as *const *const *const usize)).add(10));
        f(factory, &mut out)
    };
    if hr < 0 || out.is_null() {
        return Err(hr_err("CreateRenderingParams", hr));
    }
    Ok(ComPtr(out))
}

fn get_gdi_interop(factory: *mut c_void) -> Result<ComPtr, String> {
    let mut out = null_mut();
    // Call IDWriteFactory::GetGdiInterop (slot 17).
    let hr = unsafe {
        let f: extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
            std::mem::transmute(*(*(factory as *const *const *const usize)).add(17));
        f(factory, &mut out)
    };
    if hr < 0 || out.is_null() {
        return Err(hr_err("GetGdiInterop", hr));
    }
    Ok(ComPtr(out))
}

fn create_text_format(factory: *mut c_void, style: &TextRunStyle) -> Result<ComPtr, String> {
    let fam = to_wstr(style.font_family);
    let loc = to_wstr("en-US");
    let weight = if style.bold { 700u32 } else { 400u32 };
    let fstyle = if style.italic { 2u32 } else { 0u32 };
    let mut out = null_mut();
    // Call IDWriteFactory::CreateTextFormat (slot 15).
    let hr = unsafe {
        let f: extern "system" fn(*mut c_void, *const u16, *mut c_void, u32, u32, u32, f32, *const u16, *mut *mut c_void) -> i32 =
            std::mem::transmute(*(*(factory as *const *const *const usize)).add(15));
        f(factory, fam.as_ptr(), null_mut(), weight, fstyle, 5, pt_to_dip(style.size_pt), loc.as_ptr(), &mut out)
    };
    if hr < 0 || out.is_null() {
        return Err(hr_err("CreateTextFormat", hr));
    }
    Ok(ComPtr(out))
}

fn get_system_font_collection(factory: *mut c_void) -> Option<ComPtr> {
    let mut ptr = null_mut();
    // Call IDWriteFactory::GetSystemFontCollection (slot 3).
    let hr = unsafe {
        let f: extern "system" fn(*mut c_void, *mut *mut c_void, i32) -> i32 =
            std::mem::transmute(*(*(factory as *const *const *const usize)).add(3));
        f(factory, &mut ptr, 0)
    };
    (hr >= 0 && !ptr.is_null()).then_some(ComPtr(ptr))
}

fn font_family_exists(coll: &ComPtr, name: &str) -> bool {
    let w = to_wstr(name);
    let (mut idx, mut exists) = (0u32, 0i32);
    // Call IDWriteFontCollection::FindFamilyName (slot 5).
    let hr = unsafe {
        let f: extern "system" fn(*mut c_void, *const u16, *mut u32, *mut i32) -> i32 =
            std::mem::transmute(*coll.vtbl().add(5));
        f(coll.0, w.as_ptr(), &mut idx, &mut exists)
    };
    hr >= 0 && exists != 0
}

fn format_set_alignment(fmt: &ComPtr, align: TextHAlign) -> Result<(), String> {
    let mode = match align {
        TextHAlign::Left => 0u32,
        TextHAlign::Right => 1u32,
        TextHAlign::Center => 2u32,
        TextHAlign::Justify => 3u32,
    };
    // Call IDWriteTextFormat::SetTextAlignment (slot 3).
    let hr = unsafe {
        let f: extern "system" fn(*mut c_void, u32) -> i32 = std::mem::transmute(*fmt.vtbl().add(3));
        f(fmt.0, mode)
    };
    if hr < 0 { return Err(hr_err("SetTextAlignment", hr)); }
    Ok(())
}

fn format_set_wrapping(fmt: &ComPtr, wrap: bool, wrap_chars: bool) -> Result<(), String> {
    let mode = if !wrap {
        DWRITE_WORD_WRAPPING_NO_WRAP
    } else if wrap_chars {
        DWRITE_WORD_WRAPPING_EMERGENCY_BREAK
    } else {
        DWRITE_WORD_WRAPPING_WRAP
    };
    // Call IDWriteTextFormat::SetWordWrapping (slot 5).
    let hr = unsafe {
        let f: extern "system" fn(*mut c_void, u32) -> i32 = std::mem::transmute(*fmt.vtbl().add(5));
        f(fmt.0, mode)
    };
    if hr < 0 && wrap_chars {
        // Fallback to standard WRAP on older DirectWrite runtimes that lack EMERGENCY_BREAK.
        let hr2 = unsafe {
            let f: extern "system" fn(*mut c_void, u32) -> i32 = std::mem::transmute(*fmt.vtbl().add(5));
            f(fmt.0, DWRITE_WORD_WRAPPING_WRAP)
        };
        if hr2 < 0 { return Err(hr_err("SetWordWrapping", hr2)); }
        return Ok(());
    }
    if hr < 0 { return Err(hr_err("SetWordWrapping", hr)); }
    Ok(())
}

fn format_set_line_spacing(fmt: &ComPtr, line_spacing: f32, size_pt: f32) -> Result<(), String> {
    if line_spacing <= 0.0 {
        return Ok(());
    }
    let dip = pt_to_dip(size_pt) * line_spacing;
    // Call IDWriteTextFormat::SetLineSpacing (slot 10: uniform method=1).
    let hr = unsafe {
        let f: extern "system" fn(*mut c_void, u32, f32, f32) -> i32 = std::mem::transmute(*fmt.vtbl().add(10));
        f(fmt.0, 1, dip, dip * 0.78)
    };
    if hr < 0 { return Err(hr_err("SetLineSpacing", hr)); }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn create_text_layout(
    factory: *mut c_void,
    para: &Utf16Paragraph,
    base_style: &TextRunStyle,
    max_w_pt: f32,
    wrap: bool,
    wrap_chars: bool,
    align: TextHAlign,
    line_spacing: f32,
    apply_color_effects: bool,
) -> Result<(ComPtr, Vec<ColorEffectHolder>), String> {
    let fmt = create_text_format(factory, base_style)?;
    format_set_alignment(&fmt, align)?;
    format_set_wrapping(&fmt, wrap, wrap_chars)?;
    format_set_line_spacing(&fmt, line_spacing, base_style.size_pt)?;
    let mut ptr = null_mut();
    let max_w_dip = if wrap || align != TextHAlign::Left { pt_to_dip(max_w_pt).max(1.0) } else { 1_000_000.0 };
    // Call IDWriteFactory::CreateTextLayout (slot 18).
    let hr = unsafe {
        let f: extern "system" fn(*mut c_void, *const u16, u32, *mut c_void, f32, f32, *mut *mut c_void) -> i32 =
            std::mem::transmute(*(*(factory as *const *const *const usize)).add(18));
        f(factory, para.u16_units.as_ptr(), para.u16_units.len() as u32, fmt.0, max_w_dip, 100_000.0, &mut ptr)
    };
    if hr < 0 || ptr.is_null() {
        return Err(hr_err("CreateTextLayout", hr));
    }
    let layout = ComPtr(ptr);
    let effects = apply_span_styles(&layout, para, base_style, apply_color_effects)?;
    Ok((layout, effects))
}

fn apply_span_styles(
    layout: &ComPtr,
    para: &Utf16Paragraph,
    base: &TextRunStyle,
    apply_color_effects: bool,
) -> Result<Vec<ColorEffectHolder>, String> {
    let mut holders = Vec::new();
    for sp in &para.spans {
        let r = DWriteTextRange { start: sp.u16_start, length: sp.u16_len };
        if sp.style.font_family != base.font_family {
            let w = to_wstr(sp.style.font_family);
            layout_set_family(layout, &w, r)?;
        }
        if (sp.style.size_pt - base.size_pt).abs() > 0.01 {
            layout_set_size(layout, pt_to_dip(sp.style.size_pt), r)?;
        }
        if sp.style.bold != base.bold {
            layout_set_weight(layout, if sp.style.bold { 700 } else { 400 }, r)?;
        }
        if sp.style.italic != base.italic {
            layout_set_style(layout, if sp.style.italic { 2 } else { 0 }, r)?;
        }
        if sp.style.underline {
            layout_set_underline(layout, 1, r)?;
        }
        if sp.style.strike {
            layout_set_strike(layout, 1, r)?;
        }
        if (apply_color_effects && sp.style.color != base.color) || sp.style.y_offset_pt.abs() > 0.01 {
            let eff = ColorEffectHolder::new(rgb_to_colorref(sp.style.color), pt_to_dip(sp.style.y_offset_pt));
            layout_set_effect(layout, eff.as_iunknown(), r)?;
            holders.push(eff);
        }
    }
    Ok(holders)
}

fn layout_set_family(layout: &ComPtr, w: &[u16], r: DWriteTextRange) -> Result<(), String> {
    // Call IDWriteTextLayout::SetFontFamilyName (slot 31).
    let hr = unsafe {
        let f: extern "system" fn(*mut c_void, *const u16, DWriteTextRange) -> i32 = std::mem::transmute(*layout.vtbl().add(31));
        f(layout.0, w.as_ptr(), r)
    };
    if hr < 0 { return Err(hr_err("SetFontFamilyName", hr)); }
    Ok(())
}

fn layout_set_weight(layout: &ComPtr, weight: u32, r: DWriteTextRange) -> Result<(), String> {
    // Call IDWriteTextLayout::SetFontWeight (slot 32).
    let hr = unsafe {
        let f: extern "system" fn(*mut c_void, u32, DWriteTextRange) -> i32 = std::mem::transmute(*layout.vtbl().add(32));
        f(layout.0, weight, r)
    };
    if hr < 0 { return Err(hr_err("SetFontWeight", hr)); }
    Ok(())
}

fn layout_set_style(layout: &ComPtr, style: u32, r: DWriteTextRange) -> Result<(), String> {
    // Call IDWriteTextLayout::SetFontStyle (slot 33).
    let hr = unsafe {
        let f: extern "system" fn(*mut c_void, u32, DWriteTextRange) -> i32 = std::mem::transmute(*layout.vtbl().add(33));
        f(layout.0, style, r)
    };
    if hr < 0 { return Err(hr_err("SetFontStyle", hr)); }
    Ok(())
}

fn layout_set_size(layout: &ComPtr, dip: f32, r: DWriteTextRange) -> Result<(), String> {
    // Call IDWriteTextLayout::SetFontSize (slot 35).
    let hr = unsafe {
        let f: extern "system" fn(*mut c_void, f32, DWriteTextRange) -> i32 = std::mem::transmute(*layout.vtbl().add(35));
        f(layout.0, dip, r)
    };
    if hr < 0 { return Err(hr_err("SetFontSize", hr)); }
    Ok(())
}

fn layout_set_underline(layout: &ComPtr, on: i32, r: DWriteTextRange) -> Result<(), String> {
    // Call IDWriteTextLayout::SetUnderline (slot 36).
    let hr = unsafe {
        let f: extern "system" fn(*mut c_void, i32, DWriteTextRange) -> i32 = std::mem::transmute(*layout.vtbl().add(36));
        f(layout.0, on, r)
    };
    if hr < 0 { return Err(hr_err("SetUnderline", hr)); }
    Ok(())
}

fn layout_set_strike(layout: &ComPtr, on: i32, r: DWriteTextRange) -> Result<(), String> {
    // Call IDWriteTextLayout::SetStrikethrough (slot 37).
    let hr = unsafe {
        let f: extern "system" fn(*mut c_void, i32, DWriteTextRange) -> i32 = std::mem::transmute(*layout.vtbl().add(37));
        f(layout.0, on, r)
    };
    if hr < 0 { return Err(hr_err("SetStrikethrough", hr)); }
    Ok(())
}

fn layout_set_effect(layout: &ComPtr, eff: *mut c_void, r: DWriteTextRange) -> Result<(), String> {
    // Call IDWriteTextLayout::SetDrawingEffect (slot 38).
    let hr = unsafe {
        let f: extern "system" fn(*mut c_void, *mut c_void, DWriteTextRange) -> i32 = std::mem::transmute(*layout.vtbl().add(38));
        f(layout.0, eff, r)
    };
    if hr < 0 { return Err(hr_err("SetDrawingEffect", hr)); }
    Ok(())
}

fn layout_line_metrics(layout: &ComPtr) -> Result<Vec<DWriteLineMetrics>, String> {
    let mut count = 0u32;
    // Query line count from IDWriteTextLayout::GetLineMetrics (slot 59).
    let hr0 = unsafe {
        let f: extern "system" fn(*mut c_void, *mut DWriteLineMetrics, u32, *mut u32) -> i32 =
            std::mem::transmute(*layout.vtbl().add(59));
        f(layout.0, null_mut(), 0, &mut count)
    };
    if count == 0 && hr0 < 0 {
        return Err(hr_err("GetLineMetrics(count)", hr0));
    }
    let mut lines = vec![DWriteLineMetrics::default(); count as usize];
    // Read line metrics array from IDWriteTextLayout::GetLineMetrics (slot 59).
    let hr = unsafe {
        let f: extern "system" fn(*mut c_void, *mut DWriteLineMetrics, u32, *mut u32) -> i32 =
            std::mem::transmute(*layout.vtbl().add(59));
        f(layout.0, lines.as_mut_ptr(), count, &mut count)
    };
    if hr < 0 {
        return Err(hr_err("GetLineMetrics", hr));
    }
    Ok(lines)
}

fn layout_hit_test_range(layout: &ComPtr, start: u32, len: u32) -> Result<Vec<DWriteHitTestMetrics>, String> {
    if len == 0 {
        return Ok(Vec::new());
    }
    let mut count = 0u32;
    // Query hit-test box count from IDWriteTextLayout::HitTestTextRange (slot 66).
    let _ = unsafe {
        let f: extern "system" fn(*mut c_void, u32, u32, f32, f32, *mut DWriteHitTestMetrics, u32, *mut u32) -> i32 =
            std::mem::transmute(*layout.vtbl().add(66));
        f(layout.0, start, len, 0.0, 0.0, null_mut(), 0, &mut count)
    };
    if count == 0 {
        return Ok(Vec::new());
    }
    let mut boxes = vec![DWriteHitTestMetrics::default(); count as usize];
    // Read hit-test boxes from IDWriteTextLayout::HitTestTextRange (slot 66).
    let hr = unsafe {
        let f: extern "system" fn(*mut c_void, u32, u32, f32, f32, *mut DWriteHitTestMetrics, u32, *mut u32) -> i32 =
            std::mem::transmute(*layout.vtbl().add(66));
        f(layout.0, start, len, 0.0, 0.0, boxes.as_mut_ptr(), count, &mut count)
    };
    if hr < 0 {
        return Err(hr_err("HitTestTextRange", hr));
    }
    Ok(boxes)
}

fn layout_hit_test_pos(layout: &ComPtr, pos: u32) -> Result<DWriteHitTestMetrics, String> {
    let (mut px, mut py, mut hm) = (0.0f32, 0.0f32, DWriteHitTestMetrics::default());
    // Call IDWriteTextLayout::HitTestTextPosition (slot 65).
    let hr = unsafe {
        let f: extern "system" fn(*mut c_void, u32, i32, *mut f32, *mut f32, *mut DWriteHitTestMetrics) -> i32 =
            std::mem::transmute(*layout.vtbl().add(65));
        f(layout.0, pos, 0, &mut px, &mut py, &mut hm)
    };
    if hr < 0 {
        return Err(hr_err("HitTestTextPosition", hr));
    }
    Ok(hm)
}

// ---------------------------------------------------------------------------
// Ref-counted ColorEffect COM object (for colored runs) & IDWriteTextRenderer
// ---------------------------------------------------------------------------
#[repr(C)]
struct ColorEffectInner {
    vtbl: *const [usize; 3],
    refs: AtomicU32,
    colorref: COLORREF,
    y_offset_dip: f32,
}

#[repr(C)]
struct ColorEffectVtbl {
    qi: unsafe extern "system" fn(*mut ColorEffectInner, *const Guid, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut ColorEffectInner) -> u32,
    release: unsafe extern "system" fn(*mut ColorEffectInner) -> u32,
}

static COLOR_EFFECT_VTBL: ColorEffectVtbl = ColorEffectVtbl {
    qi: ce_qi,
    add_ref: ce_add_ref,
    release: ce_release,
};

unsafe extern "system" fn ce_qi(this: *mut ColorEffectInner, riid: *const Guid, out: *mut *mut c_void) -> i32 {
    if out.is_null() || riid.is_null() {
        return E_NOINTERFACE;
    }
    // Check IUnknown IID and return self on match.
    let id = unsafe { &*riid };
    if guid_eq(id, &IID_IUNKNOWN) {
        // Increment COM refcount and return self pointer for IUnknown QueryInterface.
        unsafe {
            ce_add_ref(this);
            *out = this as *mut c_void;
        }
        return S_OK;
    }
    // Clear out parameter on unsupported IID.
    unsafe { *out = null_mut() };
    E_NOINTERFACE
}

unsafe extern "system" fn ce_add_ref(this: *mut ColorEffectInner) -> u32 {
    // Atomically increment ColorEffect COM refcount.
    unsafe { (*this).refs.fetch_add(1, Ordering::Relaxed) + 1 }
}

unsafe extern "system" fn ce_release(this: *mut ColorEffectInner) -> u32 {
    // Decrement refcount and free boxed ColorEffectInner when zero.
    let prev = unsafe { (*this).refs.fetch_sub(1, Ordering::Release) };
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        // Reclaim heap allocation once COM and holder references drop.
        drop(unsafe { Box::from_raw(this) });
        0
    } else {
        prev - 1
    }
}

struct ColorEffectHolder(*mut ColorEffectInner);

impl ColorEffectHolder {
    fn new(colorref: COLORREF, y_offset_dip: f32) -> Self {
        let boxed = Box::new(ColorEffectInner {
            vtbl: (&COLOR_EFFECT_VTBL as *const ColorEffectVtbl).cast(),
            refs: AtomicU32::new(1),
            colorref,
            y_offset_dip,
        });
        Self(Box::into_raw(boxed))
    }

    fn as_iunknown(&self) -> *mut c_void {
        self.0.cast()
    }
}

impl Drop for ColorEffectHolder {
    fn drop(&mut self) {
        // Release Rust holder reference on ColorEffectInner.
        unsafe {
            ce_release(self.0);
        }
    }
}

#[repr(C)]
struct TextRendererVtbl {
    query_interface: unsafe extern "system" fn(*mut BitmapTextRenderer, *const Guid, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut BitmapTextRenderer) -> u32,
    release: unsafe extern "system" fn(*mut BitmapTextRenderer) -> u32,
    is_pixel_snapping_disabled: unsafe extern "system" fn(*mut BitmapTextRenderer, *mut c_void, *mut i32) -> i32,
    get_current_transform: unsafe extern "system" fn(*mut BitmapTextRenderer, *mut c_void, *mut DWriteMatrix) -> i32,
    get_pixels_per_dip: unsafe extern "system" fn(*mut BitmapTextRenderer, *mut c_void, *mut f32) -> i32,
    draw_glyph_run: unsafe extern "system" fn(*mut BitmapTextRenderer, *mut c_void, f32, f32, u32, *const DWriteGlyphRun, *const c_void, *mut c_void) -> i32,
    draw_underline: unsafe extern "system" fn(*mut BitmapTextRenderer, *mut c_void, f32, f32, *const DWriteLineRectMetrics, *mut c_void) -> i32,
    draw_strikethrough: unsafe extern "system" fn(*mut BitmapTextRenderer, *mut c_void, f32, f32, *const DWriteLineRectMetrics, *mut c_void) -> i32,
    draw_inline_object: unsafe extern "system" fn(*mut BitmapTextRenderer, *mut c_void, f32, f32, *mut c_void, i32, i32, *mut c_void) -> i32,
}

#[repr(C)]
struct BitmapTextRenderer {
    vtbl: *const TextRendererVtbl,
    target: *mut c_void,
    factory2: *mut c_void,
    params: *mut c_void,
    pixels_per_dip: f32,
    text_color: COLORREF,
    dib_bits: *mut u32,
    dib_w: u32,
    dib_h: u32,
}

static RENDERER_VTBL: TextRendererVtbl = TextRendererVtbl {
    query_interface: tr_query_interface,
    add_ref: tr_add_ref,
    release: tr_release,
    is_pixel_snapping_disabled: tr_is_pixel_snapping_disabled,
    get_current_transform: tr_get_current_transform,
    get_pixels_per_dip: tr_get_pixels_per_dip,
    draw_glyph_run: tr_draw_glyph_run,
    draw_underline: tr_draw_underline,
    draw_strikethrough: tr_draw_strikethrough,
    draw_inline_object: tr_draw_inline_object,
};

fn guid_eq(a: &Guid, b: &Guid) -> bool {
    a.data1 == b.data1 && a.data2 == b.data2 && a.data3 == b.data3 && a.data4 == b.data4
}

unsafe extern "system" fn tr_query_interface(this: *mut BitmapTextRenderer, riid: *const Guid, out: *mut *mut c_void) -> i32 {
    if out.is_null() || riid.is_null() {
        return E_NOINTERFACE;
    }
    // Check IID against supported COM interfaces.
    let id = unsafe { &*riid };
    if guid_eq(id, &IID_IUNKNOWN) || guid_eq(id, &IID_IDWRITE_PIXEL_SNAPPING) || guid_eq(id, &IID_IDWRITE_TEXT_RENDERER) {
        // Assign self pointer to COM out parameter.
        unsafe { *out = this as *mut c_void };
        return S_OK;
    }
    // Clear out parameter on mismatch.
    unsafe { *out = null_mut() };
    E_NOINTERFACE
}

unsafe extern "system" fn tr_add_ref(_this: *mut BitmapTextRenderer) -> u32 { 1 }
unsafe extern "system" fn tr_release(_this: *mut BitmapTextRenderer) -> u32 { 1 }

unsafe extern "system" fn tr_is_pixel_snapping_disabled(_this: *mut BitmapTextRenderer, _ctx: *mut c_void, disabled: *mut i32) -> i32 {
    if !disabled.is_null() {
        // Keep pixel snapping enabled for crisp glyph baselines.
        unsafe { *disabled = 0 };
    }
    S_OK
}

unsafe extern "system" fn tr_get_current_transform(_this: *mut BitmapTextRenderer, _ctx: *mut c_void, mat: *mut DWriteMatrix) -> i32 {
    if !mat.is_null() {
        // Return identity world transform since scaling happens via pixelsPerDip.
        unsafe { *mat = DWriteMatrix { m11: 1.0, m12: 0.0, m21: 0.0, m22: 1.0, dx: 0.0, dy: 0.0 } };
    }
    S_OK
}

unsafe extern "system" fn tr_get_pixels_per_dip(this: *mut BitmapTextRenderer, _ctx: *mut c_void, ppd: *mut f32) -> i32 {
    if !ppd.is_null() && !this.is_null() {
        // Report pixels_per_dip from owning BitmapTextRenderer.
        unsafe { *ppd = (*this).pixels_per_dip };
    }
    S_OK
}

fn effect_color_and_offset(eff: *mut c_void, default_col: COLORREF) -> (COLORREF, f32) {
    if eff.is_null() {
        return (default_col, 0.0);
    }
    // Read stored COLORREF and vertical offset from our ColorEffectInner COM object.
    let inner = unsafe { &*(eff as *const ColorEffectInner) };
    (inner.colorref, inner.y_offset_dip)
}

fn effect_color(eff: *mut c_void, default_col: COLORREF) -> COLORREF {
    effect_color_and_offset(eff, default_col).0
}

unsafe extern "system" fn tr_draw_glyph_run(
    this: *mut BitmapTextRenderer,
    _ctx: *mut c_void,
    bx: f32,
    by: f32,
    mode: u32,
    run: *const DWriteGlyphRun,
    desc: *const c_void,
    eff: *mut c_void,
) -> i32 {
    if this.is_null() || run.is_null() {
        return E_NOINTERFACE;
    }
    let res = catch_unwind(AssertUnwindSafe(|| {
        // Dereference active stack-pinned BitmapTextRenderer for Draw call.
        let r = unsafe { &*this };
        let (base_col, dy) = effect_color_and_offset(eff, r.text_color);
        let mut enum_ptr = null_mut();
        // Decompose COLR emoji glyph runs into color layers via IDWriteFactory2 (slot 28).
        let hr_c = unsafe {
            let f: extern "system" fn(*mut c_void, f32, f32, *const DWriteGlyphRun, *const c_void, u32, *const DWriteMatrix, u32, *mut *mut c_void) -> i32 =
                std::mem::transmute(*(*(r.factory2 as *const *const *const usize)).add(28));
            f(r.factory2, bx, by + dy, run, desc, mode, null(), 0, &mut enum_ptr)
        };
        if hr_c == S_OK && !enum_ptr.is_null() {
            draw_color_layers(r, ComPtr(enum_ptr), mode, base_col);
            return S_OK;
        }
        target_draw_glyph_run(r.target, bx, by + dy, mode, run, r.params, base_col)
    }));
    res.unwrap_or(E_NOINTERFACE)
}

fn draw_color_layers(r: &BitmapTextRenderer, enumerator: ComPtr, mode: u32, base_col: COLORREF) {
    loop {
        let mut has = 0i32;
        // Advance IDWriteColorGlyphRunEnumerator::MoveNext (slot 3).
        let hr_n = unsafe {
            let f: extern "system" fn(*mut c_void, *mut i32) -> i32 = std::mem::transmute(*enumerator.vtbl().add(3));
            f(enumerator.0, &mut has)
        };
        if hr_n != S_OK || has == 0 {
            break;
        }
        let mut cr_ptr: *const DWriteColorGlyphRun = null();
        // Fetch current color layer via GetCurrentRun (slot 4).
        let hr_g = unsafe {
            let f: extern "system" fn(*mut c_void, *mut *const DWriteColorGlyphRun) -> i32 = std::mem::transmute(*enumerator.vtbl().add(4));
            f(enumerator.0, &mut cr_ptr)
        };
        if hr_g != S_OK || cr_ptr.is_null() {
            continue;
        }
        // Read non-null color layer pointer valid until next MoveNext.
        let cr = unsafe { &*cr_ptr };
        let col = if cr.palette_index == 0xFFFF {
            base_col
        } else {
            let red = (cr.run_color.r.clamp(0.0, 1.0) * 255.0).round() as u32;
            let grn = (cr.run_color.g.clamp(0.0, 1.0) * 255.0).round() as u32;
            let blu = (cr.run_color.b.clamp(0.0, 1.0) * 255.0).round() as u32;
            (blu << 16) | (grn << 8) | red
        };
        target_draw_glyph_run(r.target, cr.baseline_origin_x, cr.baseline_origin_y, mode, &cr.glyph_run, r.params, col);
    }
}

unsafe extern "system" fn tr_draw_underline(
    this: *mut BitmapTextRenderer,
    _ctx: *mut c_void,
    bx: f32,
    by: f32,
    u: *const DWriteLineRectMetrics,
    eff: *mut c_void,
) -> i32 {
    draw_line_decoration(this, bx, by, u, eff)
}

unsafe extern "system" fn tr_draw_strikethrough(
    this: *mut BitmapTextRenderer,
    _ctx: *mut c_void,
    bx: f32,
    by: f32,
    s: *const DWriteLineRectMetrics,
    eff: *mut c_void,
) -> i32 {
    draw_line_decoration(this, bx, by, s, eff)
}

fn draw_line_decoration(
    this: *mut BitmapTextRenderer,
    bx: f32,
    by: f32,
    m: *const DWriteLineRectMetrics,
    eff: *mut c_void,
) -> i32 {
    if this.is_null() || m.is_null() {
        return S_OK;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // Read active stack-pinned renderer and metrics pointers.
        let (r, lm) = unsafe { (&*this, &*m) };
        let col_ref = effect_color(eff, r.text_color);
        let rgb = ((col_ref & 0xFF) << 16) | (col_ref & 0x00FF_FF00) | ((col_ref >> 16) & 0xFF);
        let ppd = r.pixels_per_dip;
        let x0 = (bx * ppd).floor() as i32;
        let x1 = ((bx + lm.width) * ppd).ceil() as i32;
        let y0 = ((by + lm.offset) * ppd).floor() as i32;
        let h = (lm.thickness * ppd).round().max(1.0) as i32;
        paint_dib_rect(r.dib_bits, r.dib_w, r.dib_h, x0, y0, (x1 - x0).max(0), h, rgb);
    }));
    S_OK
}

unsafe extern "system" fn tr_draw_inline_object(_this: *mut BitmapTextRenderer, _ctx: *mut c_void, _x: f32, _y: f32, _obj: *mut c_void, _side: i32, _rtl: i32, _eff: *mut c_void) -> i32 {
    S_OK
}

fn target_draw_glyph_run(
    target: *mut c_void,
    bx: f32,
    by: f32,
    mode: u32,
    run: *const DWriteGlyphRun,
    params: *mut c_void,
    col: COLORREF,
) -> i32 {
    // Call IDWriteBitmapRenderTarget::DrawGlyphRun (slot 3).
    unsafe {
        let f: extern "system" fn(*mut c_void, f32, f32, u32, *const DWriteGlyphRun, *mut c_void, COLORREF, *mut RECT) -> i32 =
            std::mem::transmute(*(*(target as *const *const *const usize)).add(3));
        f(target, bx, by, mode, run, params, col, null_mut())
    }
}

fn paint_dib_rect(dib_bits: *mut u32, dib_w: u32, dib_h: u32, x: i32, y: i32, w: i32, h: i32, xrgb: u32) {
    if dib_bits.is_null() || w <= 0 || h <= 0 {
        return;
    }
    let x0 = x.max(0) as u32;
    let y0 = y.max(0) as u32;
    let x1 = (x + w).min(dib_w as i32).max(0) as u32;
    let y1 = (y + h).min(dib_h as i32).max(0) as u32;
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    // Write xRGB pixels inside the bounds of the top-down DIB owned by IDWriteBitmapRenderTarget.
    let buf = unsafe { slice::from_raw_parts_mut(dib_bits, (dib_w * dib_h) as usize) };
    for row in y0..y1 {
        let s = row as usize * dib_w as usize + x0 as usize;
        let e = row as usize * dib_w as usize + x1 as usize;
        buf[s..e].fill(xrgb);
    }
}

struct ScopedCompatDc(HDC);

impl Drop for ScopedCompatDc {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // Release temporary GDI memory DC created for BitmapRenderTarget.
            unsafe { DeleteDC(self.0) };
        }
    }
}

fn create_bitmap_target(interop: &ComPtr, w: u32, h: u32, ppd: f32) -> Result<(ScopedCompatDc, ComPtr, *mut u32), String> {
    // Create temporary screen-compatible DC for DirectWrite GDI interop.
    let dc = ScopedCompatDc(unsafe { CreateCompatibleDC(null_mut()) });
    let mut ptr = null_mut();
    // Call IDWriteGdiInterop::CreateBitmapRenderTarget (slot 7).
    let hr = unsafe {
        let f: extern "system" fn(*mut c_void, HDC, u32, u32, *mut *mut c_void) -> i32 =
            std::mem::transmute(*interop.vtbl().add(7));
        f(interop.0, dc.0, w, h, &mut ptr)
    };
    if hr < 0 || ptr.is_null() {
        return Err(hr_err("CreateBitmapRenderTarget", hr));
    }
    let target = ComPtr(ptr);
    // Call IDWriteBitmapRenderTarget::SetPixelsPerDip (slot 6).
    let hr_p = unsafe {
        let f: extern "system" fn(*mut c_void, f32) -> i32 = std::mem::transmute(*target.vtbl().add(6));
        f(target.0, ppd)
    };
    if hr_p < 0 {
        return Err(hr_err("SetPixelsPerDip", hr_p));
    }
    // Retrieve underlying memory DC from IDWriteBitmapRenderTarget::GetMemoryDC (slot 4).
    let target_dc = unsafe {
        let f: extern "system" fn(*mut c_void) -> HDC = std::mem::transmute(*target.vtbl().add(4));
        f(target.0)
    };
    let mut bmp: BITMAP = unsafe { zeroed() };
    // Inspect the 32-bit top-down DIB pointer backing the render target.
    let sz = unsafe {
        let hbm = GetCurrentObject(target_dc, OBJ_BITMAP as u32);
        GetObjectW(hbm, size_of::<BITMAP>() as i32, (&mut bmp as *mut BITMAP).cast())
    };
    if sz <= 0 || bmp.bmBits.is_null() || bmp.bmWidth as u32 != w || bmp.bmHeight as u32 != h {
        return Err("DirectWrite DIB size mismatch.".to_string());
    }
    Ok((dc, target, bmp.bmBits.cast()))
}

// ---------------------------------------------------------------------------
// Public panic-safe API
// ---------------------------------------------------------------------------

/// Return `(char_width_pt, line_height_pt, baseline_pt)` for monospace `Consolas` at `size_pt`.
pub fn measure_monospace_metrics(size_pt: f32) -> Result<MonospaceMetrics, String> {
    let key = (size_pt * 100.0).round() as u32;
    let cache = MONO_METRICS_CACHE.get_or_init(|| Mutex::new(Vec::new()));
    if let Ok(guard) = cache.lock() {
        if let Some((_, m)) = guard.iter().find(|(k, _)| *k == key) {
            return Ok(*m);
        }
    }
    let m = catch_unwind(AssertUnwindSafe(|| -> Result<MonospaceMetrics, String> {
        let factory = shared_factory()?;
        let style = TextRunStyle::monospace(size_pt);
        let para = build_utf16_paragraph(&[StyledTextRun { text: "MMMMMMMMMM", style }]);
        let (layout, _eff) =
            create_text_layout(factory, &para, &style, 10_000.0, false, false, TextHAlign::Left, 1.45, false)?;
        let lines = layout_line_metrics(&layout)?;
        let boxes = layout_hit_test_range(&layout, 0, 10)?;
        let w_dip: f32 = boxes.iter().map(|b| b.width).sum::<f32>() / 10.0;
        let line = lines.first().copied().unwrap_or_default();
        Ok(MonospaceMetrics {
            char_w_pt: dip_to_pt(w_dip).max(size_pt * 0.45),
            line_h_pt: dip_to_pt(line.height).max(size_pt * 1.2),
        })
    }))
    .unwrap_or_else(|_| Err("Unexpected panic measuring font metrics.".to_string()))?;

    if let Ok(mut guard) = cache.lock() {
        guard.push((key, m));
    }
    Ok(m)
}

/// Lay out styled runs at `max_w_pt`, returning wrapped lines and immediately dropping the COM layout.
pub fn layout_styled_lines(
    runs: &[StyledTextRun<'_>],
    max_w_pt: f32,
    wrap: bool,
    line_spacing: f32,
) -> Result<Vec<LaidOutLine>, String> {
    measure_styled_block(runs, max_w_pt, wrap, false, TextHAlign::Left, line_spacing)
}

/// Lay out styled runs with explicit wrapping/alignment options.
pub fn measure_styled_block(
    runs: &[StyledTextRun<'_>],
    max_w_pt: f32,
    wrap: bool,
    wrap_chars: bool,
    align: TextHAlign,
    line_spacing: f32,
) -> Result<Vec<LaidOutLine>, String> {
    catch_unwind(AssertUnwindSafe(|| {
        let factory = shared_factory()?;
        let base = runs.first().map_or(TextRunStyle::body(11.0), |r| r.style);
        let para = build_utf16_paragraph(runs);
        if para.u16_units.is_empty() {
            let line_h = base.size_pt * if line_spacing > 0.0 { line_spacing } else { 1.45 };
            return Ok(vec![LaidOutLine {
                byte_start: 0,
                byte_end: 0,
                char_start: 0,
                width_pt: 0.0,
                height_pt: line_h,
            }]);
        }
        let (layout, _eff) =
            create_text_layout(factory, &para, &base, max_w_pt, wrap, wrap_chars, align, line_spacing, false)?;
        let metrics = layout_line_metrics(&layout)?;
        let mut out = Vec::with_capacity(metrics.len());
        let mut u16_pos = 0usize;
        let mut char_pos = 0usize;

        for m in metrics {
            let u16_end = (u16_pos + m.length as usize).min(para.u16_units.len());
            let b_start = para.u16_to_byte[u16_pos];
            let content_u16_end = (u16_pos + m.length.saturating_sub(m.trailing_whitespace_length) as usize)
                .min(para.u16_units.len());
            let b_end_full = para.u16_to_byte[u16_end];
            let content_len = para.u16_to_byte[content_u16_end] - b_start;
            let total_chars = count_chars_in_runs_slice(runs, b_start, b_end_full);
            let boxes = layout_hit_test_range(&layout, u16_pos as u32, m.length)?;
            let w_dip: f32 = boxes.iter().map(|b| b.width).sum();
            out.push(LaidOutLine {
                byte_start: b_start,
                byte_end: b_start + content_len,
                char_start: char_pos,
                width_pt: dip_to_pt(w_dip),
                height_pt: dip_to_pt(m.height),
            });
            u16_pos = u16_end;
            char_pos += total_chars;
        }
        Ok(out)
    }))
    .unwrap_or_else(|_| Err("Unexpected panic in DirectWrite layout.".to_string()))
}

fn count_chars_in_runs_slice(runs: &[StyledTextRun<'_>], byte_start: usize, byte_end: usize) -> usize {
    let mut off = 0usize;
    let mut count = 0usize;
    for r in runs {
        let r_end = off + r.text.len();
        if byte_end > off && byte_start < r_end {
            let s = byte_start.saturating_sub(off);
            let e = (byte_end - off).min(r.text.len());
            if s < e {
                count += r.text[s..e].chars().count();
            }
        }
        off = r_end;
    }
    count
}

/// Extract per-character boxes in points for one laid-out block at `(x_pt, y_pt)`.
pub fn extract_block_char_boxes(
    block: &DrawBlock<'_>,
    start_line_idx: usize,
    out: &mut Vec<TextChar>,
) -> Result<usize, String> {
    catch_unwind(AssertUnwindSafe(|| {
        let factory = shared_factory()?;
        let base = block.runs.first().map_or(TextRunStyle::body(11.0), |r| r.style);
        let para = build_utf16_paragraph(&block.runs);
        if para.u16_units.is_empty() {
            return Ok(1);
        }
        let (layout, _eff) = create_text_layout(
            factory,
            &para,
            &base,
            block.max_w_pt,
            block.wrap,
            block.wrap_chars,
            block.align,
            block.line_spacing,
            false,
        )?;
        let lines = layout_line_metrics(&layout)?;
        let mut flat = String::with_capacity(para.total_bytes);
        for r in &block.runs {
            flat.push_str(r.text);
        }

        let mut u16_cursor = 0u32;
        for (rel_line, lm) in lines.iter().enumerate() {
            let line_end_u16 = (u16_cursor + lm.length).min(para.u16_units.len() as u32);
            let mut pos = u16_cursor;
            while pos < line_end_u16 {
                let hm = layout_hit_test_pos(&layout, pos)?;
                let cl_start = hm.text_position.max(pos) as usize;
                let cl_end = (hm.text_position + hm.length.max(1)).min(line_end_u16) as usize;
                let b0 = para.u16_to_byte[cl_start];
                let b1 = para.u16_to_byte[cl_end];
                distribute_cluster_boxes(
                    &flat[b0..b1],
                    start_line_idx + rel_line,
                    block.x_pt + dip_to_pt(hm.left),
                    block.y_pt + dip_to_pt(hm.top),
                    dip_to_pt(hm.width),
                    dip_to_pt(hm.height),
                    out,
                );
                pos = cl_end as u32;
            }
            u16_cursor = line_end_u16;
        }
        Ok(lines.len().max(1))
    }))
    .unwrap_or_else(|_| Err("Unexpected panic extracting DirectWrite character boxes.".to_string()))
}

/// Return page-space hit rectangles for the requested `run_indices` inside `block`.
pub fn extract_run_boxes_in_block(
    block: &DrawBlock<'_>,
    run_indices: &[usize],
) -> Result<Vec<(usize, Vec<TextBox>)>, String> {
    if run_indices.is_empty() {
        return Ok(Vec::new());
    }
    catch_unwind(AssertUnwindSafe(|| {
        let factory = shared_factory()?;
        let base = block.runs.first().map_or(TextRunStyle::body(11.0), |r| r.style);
        let para = build_utf16_paragraph(&block.runs);
        if para.u16_units.is_empty() {
            return Ok(Vec::new());
        }
        let (layout, _eff) = create_text_layout(
            factory,
            &para,
            &base,
            block.max_w_pt,
            block.wrap,
            block.wrap_chars,
            block.align,
            block.line_spacing,
            false,
        )?;
        let mut out = Vec::new();
        for sp in &para.spans {
            if !run_indices.contains(&sp.run_idx) {
                continue;
            }
            let hms = layout_hit_test_range(&layout, sp.u16_start, sp.u16_len)?;
            let boxes = hms
                .into_iter()
                .map(|m| TextBox {
                    x: block.x_pt + dip_to_pt(m.left),
                    y: block.y_pt + dip_to_pt(m.top),
                    width: dip_to_pt(m.width),
                    height: dip_to_pt(m.height),
                })
                .collect();
            out.push((sp.run_idx, boxes));
        }
        Ok(out)
    }))
    .unwrap_or_else(|_| Err("Unexpected panic extracting DirectWrite run boxes.".to_string()))
}

/// Render `blocks` into a white RGBA8 `Bitmap` for pixel region `(reg_x_px, reg_y_px, w_px, h_px)` at `px_per_pt`.
pub fn render_blocks_region(
    blocks: &[DrawBlock<'_>],
    px_per_pt: f32,
    reg_x_px: u32,
    reg_y_px: u32,
    w_px: u32,
    h_px: u32,
) -> Result<Bitmap, String> {
    render_scene_region(&[], blocks, px_per_pt, reg_x_px, reg_y_px, w_px, h_px)
}

/// Render decorations (`decos`) followed by text `blocks` into an RGBA8 `Bitmap` for `(reg_x_px, reg_y_px, w_px, h_px)`.
pub fn render_scene_region(
    decos: &[DrawDeco],
    blocks: &[DrawBlock<'_>],
    px_per_pt: f32,
    reg_x_px: u32,
    reg_y_px: u32,
    w_px: u32,
    h_px: u32,
) -> Result<Bitmap, String> {
    render_scene_region_with(decos, blocks, px_per_pt, reg_x_px, reg_y_px, w_px, h_px, &|_| None)
}

/// Render scene region resolving `DrawDeco::ZipPicture` entries on demand from `zip_loader`.
#[allow(clippy::too_many_arguments)]
pub fn render_scene_region_with(
    decos: &[DrawDeco],
    blocks: &[DrawBlock<'_>],
    px_per_pt: f32,
    reg_x_px: u32,
    reg_y_px: u32,
    w_px: u32,
    h_px: u32,
    zip_loader: &dyn Fn(&str) -> Option<Vec<u8>>,
) -> Result<Bitmap, String> {
    if w_px == 0 || h_px == 0 {
        return Err("Region dimensions must be non-zero.".to_string());
    }
    let (rw, rh) = crate::safe_alloc::clamp_region_dims(w_px, h_px);
    let _ = crate::safe_alloc::checked_bitmap_len(rw, rh, 4, "DirectWrite bitmap")?;
    let adj_scale = rw as f32 / w_px as f32;
    let eff_px_per_pt = px_per_pt * adj_scale;
    catch_unwind(AssertUnwindSafe(|| {
        let factory = shared_factory()?;
        let params = create_rendering_params(factory)?;
        let interop = get_gdi_interop(factory)?;
        let ppd = (eff_px_per_pt * DIP_TO_PT).max(0.01);
        let (_dc, target, dib_bits) = create_bitmap_target(&interop, rw, rh, ppd)?;

        // Clear target DIB to opaque white background before drawing.
        unsafe {
            slice::from_raw_parts_mut(dib_bits, (rw as usize) * (rh as usize)).fill(0x00FF_FFFF);
        }

        let reg_x_dip = (reg_x_px as f32 * adj_scale) / ppd;
        let reg_y_dip = (reg_y_px as f32 * adj_scale) / ppd;
        for deco in decos {
            draw_one_deco(ppd, reg_x_dip, reg_y_dip, dib_bits, rw, rh, deco, zip_loader);
        }
        for blk in blocks {
            draw_one_block(factory, target.0, params.0, ppd, reg_x_dip, reg_y_dip, dib_bits, rw, rh, blk)?;
        }
        dib_to_rgba_bitmap(dib_bits, rw, rh)
    }))
    .unwrap_or_else(|_| Err("Unexpected panic in DirectWrite render.".to_string()))
}

#[allow(clippy::too_many_arguments)]
fn draw_one_deco(
    ppd: f32,
    reg_x_dip: f32,
    reg_y_dip: f32,
    dib_bits: *mut u32,
    w_px: u32,
    h_px: u32,
    deco: &DrawDeco,
    zip_loader: &dyn Fn(&str) -> Option<Vec<u8>>,
) {
    let to_px = |x: f32, y: f32, w: f32, h: f32| -> (i32, i32, i32, i32) {
        let px0 = ((pt_to_dip(x) - reg_x_dip) * ppd).floor() as i32;
        let py0 = ((pt_to_dip(y) - reg_y_dip) * ppd).floor() as i32;
        let pw = ((pt_to_dip(w) * ppd).round() as i32).max(1);
        let ph = ((pt_to_dip(h) * ppd).round() as i32).max(1);
        (px0, py0, pw, ph)
    };
    match deco {
        DrawDeco::FillRect { x_pt, y_pt, w_pt, h_pt, color } => {
            let (px, py, pw, ph) = to_px(*x_pt, *y_pt, *w_pt, *h_pt);
            paint_dib_rect(dib_bits, w_px, h_px, px, py, pw, ph, *color);
        }
        DrawDeco::StrokeRect { x_pt, y_pt, w_pt, h_pt, border_pt, color } => {
            let (px, py, pw, ph) = to_px(*x_pt, *y_pt, *w_pt, *h_pt);
            let t = ((pt_to_dip(*border_pt) * ppd).round() as i32).max(1);
            paint_dib_rect(dib_bits, w_px, h_px, px, py, pw, t, *color);
            paint_dib_rect(dib_bits, w_px, h_px, px, py + ph - t, pw, t, *color);
            paint_dib_rect(dib_bits, w_px, h_px, px, py, t, ph, *color);
            paint_dib_rect(dib_bits, w_px, h_px, px + pw - t, py, t, ph, *color);
        }
        DrawDeco::Checkbox { x_pt, y_pt, size_pt, checked, color } => {
            let (px, py, pw, ph) = to_px(*x_pt, *y_pt, *size_pt, *size_pt);
            let t = (pw / 8).max(1);
            let fill = if *checked { 0x0009_69DA } else { 0x00FF_FFFF };
            let border = if *checked { 0x0009_69DA } else { *color };
            paint_dib_rect(dib_bits, w_px, h_px, px, py, pw, ph, fill);
            paint_dib_rect(dib_bits, w_px, h_px, px, py, pw, t, border);
            paint_dib_rect(dib_bits, w_px, h_px, px, py + ph - t, pw, t, border);
            paint_dib_rect(dib_bits, w_px, h_px, px, py, t, ph, border);
            paint_dib_rect(dib_bits, w_px, h_px, px + pw - t, py, t, ph, border);
            if *checked && pw >= 6 && ph >= 6 {
                draw_check_glyph(dib_bits, w_px, h_px, px, py, pw, ph, 0x00FF_FFFF);
            }
        }
        DrawDeco::Picture { path, x_pt, y_pt, w_pt, h_pt } => {
            let (px0, py0, pw, ph) = to_px(*x_pt, *y_pt, *w_pt, *h_pt);
            if px0 + pw <= 0 || py0 + ph <= 0 || px0 >= w_px as i32 || py0 >= h_px as i32 {
                return;
            }
            if let Ok(bmp) = crate::image_doc::render_picture_fitted(path, pw as u32, ph as u32) {
                blit_rgba_to_dib(dib_bits, w_px, h_px, px0, py0, &bmp);
            }
        }
        DrawDeco::ZipPicture { entry, x_pt, y_pt, w_pt, h_pt } => {
            let (px0, py0, pw, ph) = to_px(*x_pt, *y_pt, *w_pt, *h_pt);
            if px0 + pw <= 0 || py0 + ph <= 0 || px0 >= w_px as i32 || py0 >= h_px as i32 {
                return;
            }
            if let Some(bytes) = zip_loader(entry) {
                if let Ok(bmp) = crate::image_doc::render_picture_bytes_fitted(bytes, Some(entry), pw as u32, ph as u32) {
                    blit_rgba_to_dib(dib_bits, w_px, h_px, px0, py0, &bmp);
                }
            }
        }
    }
}

fn draw_check_glyph(dib_bits: *mut u32, dib_w: u32, dib_h: u32, px: i32, py: i32, pw: i32, ph: i32, col: u32) {
    let thick = (pw / 7).max(1);
    let x1 = px + pw * 24 / 100;
    let y1 = py + ph * 52 / 100;
    let x2 = px + pw * 43 / 100;
    let y2 = py + ph * 72 / 100;
    let x3 = px + pw * 78 / 100;
    let y3 = py + ph * 30 / 100;
    draw_dib_segment(dib_bits, dib_w, dib_h, x1, y1, x2, y2, thick, col);
    draw_dib_segment(dib_bits, dib_w, dib_h, x2, y2, x3, y3, thick, col);
}

#[allow(clippy::too_many_arguments)]
fn draw_dib_segment(dib_bits: *mut u32, dw: u32, dh: u32, x0: i32, y0: i32, x1: i32, y1: i32, thick: i32, col: u32) {
    let steps = (x1 - x0).abs().max((y1 - y0).abs()).max(1);
    for s in 0..=steps {
        let t = s as f32 / steps as f32;
        let x = (x0 as f32 + (x1 - x0) as f32 * t).round() as i32;
        let y = (y0 as f32 + (y1 - y0) as f32 * t).round() as i32;
        paint_dib_rect(dib_bits, dw, dh, x, y, thick, thick, col);
    }
}

fn blit_rgba_to_dib(dib_bits: *mut u32, dib_w: u32, dib_h: u32, dst_x: i32, dst_y: i32, bmp: &Bitmap) {
    if dib_bits.is_null() {
        return;
    }
    let sx0 = (-dst_x).max(0) as u32;
    let sy0 = (-dst_y).max(0) as u32;
    let ex = (dib_w as i32 - dst_x).clamp(0, bmp.width as i32) as u32;
    let ey = (dib_h as i32 - dst_y).clamp(0, bmp.height as i32) as u32;
    if sx0 >= ex || sy0 >= ey {
        return;
    }
    // Blit decoded RGBA8 image pixels into the clipped region of the DIB bitmap.
    let buf = unsafe { slice::from_raw_parts_mut(dib_bits, (dib_w * dib_h) as usize) };
    for sy in sy0..ey {
        let dy = (dst_y + sy as i32) as u32;
        for sx in sx0..ex {
            let dx = (dst_x + sx as i32) as u32;
            let off = (sy as usize * bmp.width as usize + sx as usize) * 4;
            let r = bmp.pixels[off] as u32;
            let g = bmp.pixels[off + 1] as u32;
            let b = bmp.pixels[off + 2] as u32;
            buf[dy as usize * dib_w as usize + dx as usize] = (r << 16) | (g << 8) | b;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_one_block(
    factory: *mut c_void,
    target: *mut c_void,
    params: *mut c_void,
    ppd: f32,
    reg_x_dip: f32,
    reg_y_dip: f32,
    dib_bits: *mut u32,
    w_px: u32,
    h_px: u32,
    blk: &DrawBlock<'_>,
) -> Result<(), String> {
    if let Some((bx, by, bw, bh, bg_col)) = blk.bg_rect {
        let px0 = ((pt_to_dip(bx) - reg_x_dip) * ppd).floor() as i32;
        let py0 = ((pt_to_dip(by) - reg_y_dip) * ppd).floor() as i32;
        let pw = (pt_to_dip(bw) * ppd).ceil() as i32;
        let ph = (pt_to_dip(bh) * ppd).ceil() as i32;
        paint_dib_rect(dib_bits, w_px, h_px, px0, py0, pw, ph, bg_col);
    }
    if blk.runs.is_empty() || blk.runs.iter().all(|r| r.text.is_empty()) {
        return Ok(());
    }
    let base = blk.runs[0].style;
    let para = build_utf16_paragraph(&blk.runs);
    let (layout, _eff) = create_text_layout(
        factory,
        &para,
        &base,
        blk.max_w_pt,
        blk.wrap,
        blk.wrap_chars,
        blk.align,
        blk.line_spacing,
        true,
    )?;
    let ox = pt_to_dip(blk.x_pt) - reg_x_dip;
    let oy = pt_to_dip(blk.y_pt) - reg_y_dip;
    for sp in &para.spans {
        if let Some(bg) = sp.style.bg_color {
            if let Ok(boxes) = layout_hit_test_range(&layout, sp.u16_start, sp.u16_len) {
                let pad_x = (ppd * 1.5).round() as i32;
                for b in boxes {
                    let px0 = ((ox + b.left) * ppd).floor() as i32 - pad_x;
                    let py0 = ((oy + b.top) * ppd).floor() as i32;
                    let pw = (b.width * ppd).ceil() as i32 + pad_x * 2;
                    let ph = (b.height * ppd).ceil() as i32;
                    paint_dib_rect(dib_bits, w_px, h_px, px0, py0, pw, ph, bg);
                }
            }
        }
    }
    let mut renderer = BitmapTextRenderer {
        vtbl: &RENDERER_VTBL,
        target,
        factory2: factory,
        params,
        pixels_per_dip: ppd,
        text_color: rgb_to_colorref(base.color),
        dib_bits,
        dib_w: w_px,
        dib_h: h_px,
    };
    let ox = pt_to_dip(blk.x_pt) - reg_x_dip;
    let oy = pt_to_dip(blk.y_pt) - reg_y_dip;
    // Call IDWriteTextLayout::Draw (slot 58) into our stack-pinned renderer.
    let hr = unsafe {
        let f: extern "system" fn(*mut c_void, *mut c_void, *mut c_void, f32, f32) -> i32 =
            std::mem::transmute(*layout.vtbl().add(58));
        f(layout.0, null_mut(), (&mut renderer as *mut BitmapTextRenderer).cast(), ox, oy)
    };
    if hr < 0 {
        return Err(hr_err("TextLayout::Draw", hr));
    }
    Ok(())
}

fn dib_to_rgba_bitmap(dib_bits: *const u32, w_px: u32, h_px: u32) -> Result<Bitmap, String> {
    let px_count = (w_px as usize)
        .checked_mul(h_px as usize)
        .ok_or_else(|| "DirectWrite bitmap overflow.".to_string())?;
    let byte_len = crate::safe_alloc::checked_bitmap_len(w_px, h_px, 4, "DirectWrite RGBA bitmap")?;
    // Convert top-down xRGB DIB pixels into packed RGBA8 Bitmap bytes.
    let src = unsafe { slice::from_raw_parts(dib_bits, px_count) };
    let mut pixels = crate::safe_alloc::try_vec_with_capacity(byte_len, "DirectWrite RGBA bitmap")?;
    for &px in src {
        pixels.push(((px >> 16) & 0xFF) as u8);
        pixels.push(((px >> 8) & 0xFF) as u8);
        pixels.push((px & 0xFF) as u8);
        pixels.push(255);
    }
    Ok(Bitmap { width: w_px, height: h_px, pixels })
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageFormat, save_buffer_with_format};
    use std::fs;
    use std::path::Path;

    #[test]
    fn unit_conversions_and_utf16_run_splitting_work() {
        assert!((pt_to_dip(72.0) - 96.0).abs() < 1e-4);
        assert!((dip_to_pt(96.0) - 72.0).abs() < 1e-4);
        let b = TextRunStyle::body(11.0);
        let bold = TextRunStyle { bold: true, ..b };
        let runs = [
            StyledTextRun { text: "A", style: b },
            StyledTextRun { text: "🚀", style: bold },
            StyledTextRun { text: "हि", style: b },
        ];
        let p = build_utf16_paragraph(&runs);
        assert_eq!(p.spans.len(), 3);
        assert_eq!((p.spans[0].u16_start, p.spans[0].u16_len), (0, 1));
        assert_eq!((p.spans[1].u16_start, p.spans[1].u16_len), (1, 2)); // surrogate pair
        assert_eq!((p.spans[2].u16_start, p.spans[2].u16_len), (3, 2));
        assert_eq!(p.u16_to_byte, vec![0, 1, 1, 5, 8, 11]);
    }

    #[test]
    fn renders_mixed_paragraph_at_50_100_400_to_png() {
        let base = TextRunStyle::body(12.0);
        let bold = TextRunStyle { bold: true, ..base };
        let italic = TextRunStyle { italic: true, ..base };
        let runs = vec![
            StyledTextRun { text: "Reading flowing text with ", style: base },
            StyledTextRun { text: "Bold", style: bold },
            StyledTextRun { text: " and ", style: base },
            StyledTextRun { text: "Italic", style: italic },
            StyledTextRun {
                text: " styles: हिन्दी में क्षत्रिय, विद्यालय, क्रि, त्र, द्य, र्की, किं; \
ગુજરાતીમાં જ્ઞાન, કૃષ્ણ, પ્રેમ, વિદ્યા, સ્વતંત્ર, કિંમત; \
mixed 2026 numbers and emoji 📄🔍😊🚀.",
                style: base,
            },
        ];
        let blk = DrawBlock::plain(15.0, 15.0, 460.0, true, 1.45, runs);
        let out_dir = Path::new("examples/out");
        fs::create_dir_all(out_dir).unwrap();
        for pct in [50u32, 100, 400] {
            let zoom = (pct as f32 / 100.0) * PT_TO_DIP;
            let pw = (490.0 * zoom).ceil() as u32;
            let ph = (100.0 * zoom).ceil() as u32;
            let bmp = render_blocks_region(std::slice::from_ref(&blk), zoom, 0, 0, pw, ph).unwrap();
            let path = out_dir.join(format!("dwrite_mod_test_{pct}.png"));
            save_buffer_with_format(&path, &bmp.pixels, bmp.width, bmp.height, image::ColorType::Rgba8, ImageFormat::Png).unwrap();
        }
        // Also verify character box extraction returns valid non-empty Hindi & Gujarati chars.
        let mut chars = Vec::new();
        let line_count = extract_block_char_boxes(&blk, 0, &mut chars).unwrap();
        assert!(line_count >= 2);
        let full: String = chars.iter().map(|c| c.ch).collect();
        assert!(full.contains("क्षत्रिय"));
        assert!(full.contains("કૃષ્ણ"));
        assert!(full.contains("🚀"));
    }
}
