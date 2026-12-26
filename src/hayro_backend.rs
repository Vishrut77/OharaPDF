use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::Arc;

use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_interpret::util::TransformExt;
use hayro::hayro_syntax::object::{Array, Dict, MaybeRef, Name, Number, Object, ObjectIdentifier, Rect, String as PdfString};
use hayro::hayro_syntax::page::{Page, Rotation};
use hayro::hayro_syntax::{LoadPdfError, Pdf};
use hayro::kurbo::Affine;
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::vello_cpu::peniko::ImageAlphaType;
use hayro::vello_cpu::{Pixmap, RasterizerSettings, RenderContext, Resources, TargetInit};
use hayro::{RenderCache, RenderSettings, render_into};
use memmap2::Mmap;
use windows_sys::Win32::System::Memory::{GetProcessHeap, HeapCompact};

use crate::annot::{AnnotKind, AnnotState, Annotation};
use crate::annot_pdf::{self, PagePdfMeta};
use crate::annot_read::{self, LoadedAnnot};
use crate::document::{Bitmap, Document, PageText, SearchDocFactory, rotated_size, rotation_coeffs};
use crate::pdfwrite;
use crate::text_extract::extract_page_text;

/// Memory-map every non-empty PDF (FILE_SHARE_READ) so the raw file bytes do not consume private RAM.
pub(crate) const MMAP_THRESHOLD_BYTES: u64 = 1;
const PDF_RESET_INTERVAL: usize = 2;

pub enum PdfBacking {
    Bytes(Vec<u8>),
    Mapped(Mmap),
}

impl AsRef<[u8]> for PdfBacking {
    fn as_ref(&self) -> &[u8] {
        match self {
            Self::Bytes(bytes) => bytes.as_slice(),
            Self::Mapped(mmap) => mmap.as_ref(),
        }
    }
}

/// PDF document backed by the pure-Rust hayro rasterizer.
pub struct HayroDocument {
    data: Arc<PdfBacking>,
    pdf: RefCell<Pdf>,
    renders_since_reset: Cell<usize>,
}

impl HayroDocument {
    #[allow(clippy::too_many_arguments)]
    pub fn render_region_cancellable(
        &self,
        page: usize,
        zoom: f32,
        rotation: u16,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
        skip_annotations: &[(u32, i32)],
        cancel: Option<Arc<std::sync::atomic::AtomicBool>>,
    ) -> Result<Bitmap, String> {
        if width == 0 || height == 0 {
            return Err("Region size must be non-zero.".to_string());
        }
        let (mut rw, mut rh) = crate::safe_alloc::clamp_region_dims(width, height);
        let max_side = u16::MAX as u32;
        if rw > max_side || rh > max_side {
            let s = (max_side as f64 / rw.max(rh) as f64).min(1.0);
            rw = ((rw as f64 * s).floor() as u32).max(1);
            rh = ((rh as f64 * s).floor() as u32).max(1);
        }
        let _ = crate::safe_alloc::checked_bitmap_len(rw, rh, 4, "PDF region bitmap")?;
        let downscale_x = rw as f64 / width as f64;
        let downscale_y = rh as f64 / height as f64;

        // Rebuild Pdf periodically so hayro_syntax does not retain all decoded streams forever.
        self.maybe_reset_pdf();

        let pdf = self.pdf.borrow();
        let pdf_page = pdf
            .pages()
            .get(page)
            .ok_or_else(|| format!("Page {} out of range.", page + 1))?;

        let result = catch_unwind(AssertUnwindSafe(|| {
            let cache = RenderCache::new();
            let mut interpreter_settings = InterpreterSettings::default();
            interpreter_settings.skip_annotations = skip_annotations
                .iter()
                .map(|&(num, g)| ObjectIdentifier::new(num, g))
                .collect();
            interpreter_settings.cancel = cancel.clone();
            let render_settings = RenderSettings::default();
            let mut ctx = RenderContext::new(rw as u16, rh as u16);

            let (base_w, base_h) = pdf_page.render_dimensions();
            let rot = Affine::new(rotation_coeffs(base_w as f64, base_h as f64, rotation));
            let base_tx = Affine::translate((-(x as f64), -(y as f64)))
                * Affine::scale(zoom as f64)
                * rot
                * pdf_page.initial_transform(true).to_kurbo();
            let transform = if rw != width || rh != height {
                Affine::scale_non_uniform(downscale_x, downscale_y) * base_tx
            } else {
                base_tx
            };

            render_into(pdf_page, &cache, &interpreter_settings, &render_settings, &mut ctx, transform);
            if cancel.as_ref().is_some_and(|c| c.load(std::sync::atomic::Ordering::Relaxed)) {
                return None;
            }
            ctx.flush();

            let mut pixmap = Pixmap::new(ctx.width(), ctx.height());
            ctx.render_with(
                &mut pixmap,
                &mut Resources::default(),
                RasterizerSettings {
                    target_init: TargetInit::Clear(WHITE),
                    ..Default::default()
                },
            );
            drop(ctx);
            Some(pixmap)
        }));

        let pixmap = result.map_err(panic_message)?.ok_or_else(|| "Cancelled".to_string())?;
        let out_w = u32::from(pixmap.width());
        let out_h = u32::from(pixmap.height());
        let pixels = pixmap.take_rgba8(ImageAlphaType::AlphaPremultiplied);
        Ok(Bitmap { width: out_w, height: out_h, pixels })
    }

    pub fn open(path: &Path) -> Result<Self, String> {
        let backing = load_backing(path)?;
        Self::from_data(Arc::new(backing))
    }

    pub fn from_data(data: Arc<PdfBacking>) -> Result<Self, String> {
        let pdf = Pdf::new(Arc::clone(&data)).map_err(|e| match e {
            LoadPdfError::Decryption(_) => {
                "This PDF is password protected. Password protected PDFs are not supported yet.".to_string()
            }
            LoadPdfError::Invalid => "File is not a valid PDF.".to_string(),
        })?;
        crate::safe_alloc::check_page_count(pdf.pages().len())?;
        Ok(Self {
            data,
            pdf: RefCell::new(pdf),
            renders_since_reset: Cell::new(0),
        })
    }
}

fn drive_root_for_path(path: &Path) -> Option<String> {
    let s = path.to_string_lossy();
    let trimmed = s.strip_prefix(r"\\?\").unwrap_or(&s);
    if trimmed.starts_with(r"\\") || trimmed.starts_with("UNC\\") || trimmed.starts_with("unc\\") {
        return None;
    }
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        let drive = (bytes[0] as char).to_ascii_uppercase();
        return Some(format!(r"{drive}:\"));
    }
    // Relative paths use the current working directory's drive.
    std::env::current_dir().ok().and_then(|cwd| {
        if cwd != path { drive_root_for_path(&cwd) } else { None }
    })
}

/// Only memory-map files on fixed local drives (SSD/HDD). Removable USB and network drives
/// are read into RAM so unplugging them can never trigger an uncatchable STATUS_IN_PAGE_ERROR.
fn is_fixed_drive(path: &Path) -> bool {
    const DRIVE_FIXED: u32 = 3;
    let Some(root) = drive_root_for_path(path) else {
        return false;
    };
    let wide: Vec<u16> = root.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: wide is a valid NUL-terminated UTF-16 drive root string.
    let kind = unsafe { windows_sys::Win32::Storage::FileSystem::GetDriveTypeW(wide.as_ptr()) };
    kind == DRIVE_FIXED
}

fn load_backing(path: &Path) -> Result<PdfBacking, String> {
    let meta = fs::metadata(path).map_err(|e| format!("Could not read '{}': {e}", path.display()))?;
    let len = crate::safe_alloc::check_file_len(meta.len(), "PDF file")?;
    if len >= MMAP_THRESHOLD_BYTES && is_fixed_drive(path) {
        // FILE_SHARE_READ (1) only: prevent external truncation/overwrites while mapped.
        let file = OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(path)
            .map_err(|e| format!("Could not open '{}': {e}", path.display()))?;
        // SAFETY: File is opened read-only without write/delete sharing while mapped.
        let mmap = unsafe { Mmap::map(&file) }
            .map_err(|e| format!("Could not map '{}': {e}", path.display()))?;
        return Ok(PdfBacking::Mapped(mmap));
    }
    let mut file = File::open(path).map_err(|e| format!("Could not open '{}': {e}", path.display()))?;
    let mut bytes = crate::safe_alloc::try_vec_with_capacity(len as usize, "PDF file")?;
    file.read_to_end(&mut bytes)
        .map_err(|e| format!("Could not read '{}': {e}", path.display()))?;
    Ok(PdfBacking::Bytes(bytes))
}

impl Document for HayroDocument {
    fn page_count(&self) -> usize {
        self.pdf.borrow().pages().len()
    }

    fn page_size(&self, page: usize, rotation: u16) -> (f32, f32) {
        let (w, h) = self
            .pdf
            .borrow()
            .pages()
            .get(page)
            .map(|p| p.render_dimensions())
            .unwrap_or((595.0, 842.0));
        let (cw, ch) = crate::safe_alloc::clamp_page_size_pt(w, h);
        rotated_size(cw, ch, rotation)
    }

    fn page_text(&self, page: usize) -> Result<PageText, String> {
        self.maybe_reset_pdf();
        let pdf = self.pdf.borrow();
        let pdf_page = pdf
            .pages()
            .get(page)
            .ok_or_else(|| format!("Page {} out of range.", page + 1))?;
        catch_unwind(AssertUnwindSafe(|| extract_page_text(pdf_page))).map_err(panic_message)
    }

    fn page_markups(&self, page: usize) -> Vec<LoadedAnnot> {
        let pdf = self.pdf.borrow();
        let Some(pdf_page) = pdf.pages().get(page) else { return Vec::new() };
        read_page_markups(pdf_page, page)
    }

    fn outline_children(&self, parent_first: Option<(u32, i32)>, depth: u16) -> Vec<crate::outline::OutlineItem> {
        crate::outline::load_outline_level(&self.pdf.borrow(), parent_first, depth)
    }

    fn outline_heading_for_page(&self, page: usize) -> Option<String> {
        crate::outline::find_deepest_title_for_page(&self.pdf.borrow(), page)
    }

    fn has_outline(&self) -> bool {
        crate::outline::pdf_has_outline(&self.pdf.borrow())
    }

    fn clone_search_doc(&self) -> Option<SearchDocFactory> {
        let data = Arc::clone(&self.data);
        Some(Box::new(move || Ok(Box::new(Self::from_data(data)?))))
    }

    fn clone_pdf_backing(&self) -> Option<Arc<PdfBacking>> {
        Some(Arc::clone(&self.data))
    }

    fn pdf_data(&self) -> Option<hayro::hayro_syntax::PdfData> {
        Some(Arc::clone(&self.data).into())
    }

    #[cfg(feature = "memstats")]
    fn memstats_renders_since_reset(&self) -> usize {
        self.renders_since_reset.get()
    }

    fn render_page(&self, page: usize, zoom: f32, rotation: u16) -> Result<Bitmap, String> {
        let (base_w, base_h) = self.page_size(page, rotation);
        let width = ((base_w * zoom) as u32).max(1);
        let height = ((base_h * zoom) as u32).max(1);
        self.render_region(page, zoom, rotation, 0, 0, width, height, &[])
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
        skip_annotations: &[(u32, i32)],
    ) -> Result<Bitmap, String> {
        self.render_region_cancellable(page, zoom, rotation, x, y, width, height, skip_annotations, None)
    }

    fn save_incremental_to_temp(&self, annots: &[Annotation], tmp_path: &Path) -> Result<Vec<usize>, String> {
        let orig = self.data.as_ref().as_ref();
        let pdf = self.pdf.borrow();
        write_incremental_file(&pdf, orig, annots, &[], tmp_path)
    }

    fn page_form_fields(&self, page: usize) -> Vec<crate::acroform::FormField> {
        let pdf = self.pdf.borrow();
        let Some(p) = pdf.pages().get(page) else {
            return Vec::new();
        };
        read_page_form_fields(&pdf, p, page)
    }

    fn save_with_forms(
        &self,
        annots: &[Annotation],
        forms: &[crate::acroform::FormField],
        tmp_path: &Path,
    ) -> Result<Vec<usize>, String> {
        let orig = self.data.as_ref().as_ref();
        let pdf = self.pdf.borrow();
        write_incremental_file(&pdf, orig, annots, forms, tmp_path)
    }
}

/// Open `path` with hayro, confirm page count matches, and render every annotated page.
pub fn verify_saved_pdf(path: &Path, expected_pages: usize, annotated_pages: &[usize]) -> Result<(), String> {
    let doc = HayroDocument::open(path)?;
    if doc.page_count() != expected_pages {
        return Err(format!("Saved PDF page count mismatch ({} vs {expected_pages}).", doc.page_count()));
    }
    for &p in annotated_pages {
        doc.render_page(p, 1.0, 0)?;
    }
    Ok(())
}

fn write_incremental_file(
    pdf: &Pdf,
    orig: &[u8],
    annots: &[Annotation],
    forms: &[crate::acroform::FormField],
    tmp_path: &Path,
) -> Result<Vec<usize>, String> {
    let trailer = pdfwrite::parse_trailer_info(orig)?;
    let mut by_page: BTreeMap<usize, Vec<&Annotation>> = BTreeMap::new();
    for a in annots {
        if a.state != AnnotState::Unchanged && !a.is_empty() {
            by_page.entry(a.page).or_default().push(a);
        }
    }
    let max_annot_ref = annots
        .iter()
        .filter_map(|a| a.pdf_ref.map(|(n, _)| n))
        .max()
        .unwrap_or(0);
    let mut next_id = trailer.size.max(pdf.len() as u32 + 1).max(max_page_ref_id(pdf) + 1).max(max_annot_ref + 1);
    let date = annot_pdf::current_pdf_date();
    let mut updates = Vec::new();
    let mut saved_pages = Vec::with_capacity(by_page.len());

    for (page_idx, page_annots) in by_page {
        build_page_updates(pdf, page_idx, &page_annots, &date, &mut next_id, &mut updates)?;
        saved_pages.push(page_idx);
    }
    build_form_updates(pdf, forms, &mut updates, &mut saved_pages)?;

    let file = File::create(tmp_path).map_err(|e| format!("Cannot create temporary file: {e}"))?;
    let mut writer = BufWriter::new(file);
    if updates.is_empty() {
        writer.write_all(orig).map_err(|e| format!("Failed writing PDF data: {e}"))?;
    } else {
        pdfwrite::write_incremental_pdf(orig, &trailer, &updates, next_id, &mut writer)?;
    }
    writer.flush().map_err(|e| format!("Flush failed: {e}"))?;
    let file = writer.into_inner().map_err(|e| format!("Write flush failed: {e}"))?;
    file.sync_all().map_err(|e| format!("Disk sync failed: {e}"))?;
    Ok(saved_pages)
}

fn build_page_updates(
    pdf: &Pdf,
    page_idx: usize,
    page_annots: &[&Annotation],
    date: &str,
    next_id: &mut u32,
    updates: &mut Vec<(u32, u16, Vec<u8>)>,
) -> Result<(), String> {
    let page = pdf.pages().get(page_idx).ok_or_else(|| format!("Page {} out of range.", page_idx + 1))?;
    let page_dict = page.raw();
    let page_id = page_dict.obj_id().ok_or_else(|| "Page dictionary is not an indirect object.".to_string())?;
    let page_ref = (page_id.obj_number, page_id.gen_number as u16);
    let meta = page_pdf_meta(page);
    let mut add_refs = Vec::new();
    let mut remove_refs = Vec::new();

    for &annot in page_annots {
        match annot.state {
            AnnotState::New => {
                let ap_id = *next_id;
                let annot_id = *next_id + 1;
                *next_id += 2;
                let (ap_bytes, annot_bytes) = annot_pdf::build_annot_objects(annot, meta, page_ref, ap_id, date);
                updates.push((ap_id, 0, ap_bytes));
                updates.push((annot_id, 0, annot_bytes));
                add_refs.push((annot_id, 0));
            }
            AnnotState::Modified => {
                let Some((num, g)) = annot.pdf_ref else { continue };
                let orig_dict = pdf
                    .xref()
                    .get::<Dict<'_>>(ObjectIdentifier::new(num, g as i32))
                    .ok_or("Modified annotation object is missing.")?;
                let orig_rect = orig_dict.get::<Rect>(b"Rect").map(|r| (r.x0, r.y0, r.x1, r.y1));
                let ap_id = *next_id;
                *next_id += 1;
                if annot.kind == AnnotKind::Note || annot.kind == AnnotKind::TextBox {
                    let (ap_bytes, rect_val, contents_val, c_val, ap_val, m_val) =
                        annot_pdf::build_modified_note_parts(annot, meta, ap_id, date);
                    let patched = pdfwrite::patch_dict_entries(
                        orig_dict.data(),
                        &[(b"Rect", &rect_val), (b"Contents", &contents_val), (b"C", &c_val), (b"AP", &ap_val), (b"M", &m_val)],
                    )?;
                    updates.push((ap_id, 0, ap_bytes));
                    updates.push((num, g, patched));
                } else {
                    let (ap_bytes, c_val, ap_val, m_val) =
                        annot_pdf::build_modified_annot_parts(annot, meta, orig_rect, ap_id, date);
                    let patched = pdfwrite::patch_dict_entries(
                        orig_dict.data(),
                        &[(b"C", &c_val), (b"AP", &ap_val), (b"M", &m_val)],
                    )?;
                    updates.push((ap_id, 0, ap_bytes));
                    updates.push((num, g, patched));
                }
            }
            AnnotState::Deleted => {
                if let Some(r) = annot.pdf_ref {
                    remove_refs.push(r);
                }
            }
            AnnotState::Unchanged => {}
        }
    }

    if !remove_refs.is_empty() || !add_refs.is_empty() {
        match page_dict.get_raw::<Array<'_>>(b"Annots") {
            Some(MaybeRef::Ref(arr_ref)) => {
                let arr = pdf.xref().get::<Array<'_>>(arr_ref.into()).ok_or("Missing /Annots array object.")?;
                let patched = pdfwrite::patch_annots_array_ops(arr.data(), &remove_refs, &add_refs)?;
                updates.push((arr_ref.obj_number, arr_ref.gen_number as u16, patched));
            }
            Some(MaybeRef::NotRef(_)) | None => {
                let patched = pdfwrite::patch_page_dict_ops(page_dict.data(), &remove_refs, &add_refs)?;
                updates.push((page_id.obj_number, page_id.gen_number as u16, patched));
            }
        }
    }
    Ok(())
}

fn read_page_form_fields(pdf: &Pdf, page: &Page<'_>, page_idx: usize) -> Vec<crate::acroform::FormField> {
    use crate::acroform::{FormField, FormFieldKind, FF_READ_ONLY, classify_field};
    let Some(annot_arr) = page.raw().get::<Array<'_>>(b"Annots") else {
        return Vec::new();
    };
    let meta = page_pdf_meta(page);
    let mut out = Vec::new();
    for annot in annot_arr.iter::<Dict<'_>>() {
        if annot.get::<Name<'_>>(b"Subtype").as_ref().map(|n| n.as_ref()) != Some(b"Widget") {
            continue;
        }
        let Some(wid) = annot.obj_id() else { continue };
        let Some(rect) = annot.get::<Rect>(b"Rect").map(|r| [r.x0, r.y0, r.x1, r.y1]) else { continue };
        let parent_ref = match annot.get_raw::<Dict<'_>>(b"Parent") {
            Some(MaybeRef::Ref(r)) => Some((r.obj_number, r.gen_number as u16)),
            _ => None,
        };
        let parent_dict = parent_ref.and_then(|(n, g)| pdf.xref().get::<Dict<'_>>(ObjectIdentifier::new(n, g as i32)));
        let ft = annot
            .get::<Name<'_>>(b"FT")
            .or_else(|| parent_dict.as_ref().and_then(|d| d.get::<Name<'_>>(b"FT")));
        let Some(ft_name) = ft else { continue };
        let ff = annot
            .get::<u32>(b"Ff")
            .or_else(|| parent_dict.as_ref().and_then(|d| d.get::<u32>(b"Ff")))
            .unwrap_or(0);
        let Some(kind) = classify_field(ft_name.as_ref(), ff) else { continue };
        let name = annot
            .get::<PdfString<'_>>(b"T")
            .or_else(|| parent_dict.as_ref().and_then(|d| d.get::<PdfString<'_>>(b"T")))
            .map(|s| annot_read::decode_pdf_text_bytes(s.as_bytes()))
            .unwrap_or_default();
        let on_state = find_widget_on_state(&annot).unwrap_or_else(|| "Yes".to_string());
        let (value, checked) = match kind {
            FormFieldKind::Text { .. } => {
                let v = annot
                    .get::<PdfString<'_>>(b"V")
                    .or_else(|| parent_dict.as_ref().and_then(|d| d.get::<PdfString<'_>>(b"V")))
                    .map(|s| annot_read::decode_pdf_text_bytes(s.as_bytes()))
                    .unwrap_or_default();
                (v, false)
            }
            FormFieldKind::Checkbox | FormFieldKind::Radio => {
                let st = annot
                    .get::<Name<'_>>(b"AS")
                    .or_else(|| annot.get::<Name<'_>>(b"V"))
                    .or_else(|| parent_dict.as_ref().and_then(|d| d.get::<Name<'_>>(b"V")));
                let is_on = st.is_some_and(|n| n.as_ref() != b"Off" && !n.as_ref().is_empty());
                (String::new(), is_on)
            }
        };
        let (font_size, _) = annot
            .get::<PdfString<'_>>(b"DA")
            .or_else(|| parent_dict.as_ref().and_then(|d| d.get::<PdfString<'_>>(b"DA")))
            .map(|s| annot_read::parse_da_string(&annot_read::decode_pdf_text_bytes(s.as_bytes())))
            .unwrap_or((11.0, crate::annot::Color::rgb(0, 0, 0)));
        let (pos, bsz) = annot_read::freetext_rect_to_page(meta, rect);
        out.push(FormField {
            id: 0,
            widget_ref: (wid.obj_number, wid.gen_number as u16),
            parent_ref,
            page: page_idx,
            rect: crate::document::TextBox { x: pos.0, y: pos.1, width: bsz.0, height: bsz.1 },
            kind,
            name,
            on_state,
            value,
            checked,
            read_only: (ff & FF_READ_ONLY) != 0,
            font_size,
            modified: false,
        });
    }
    out
}

fn find_widget_on_state(annot: &Dict<'_>) -> Option<String> {
    let ap = annot.get::<Dict<'_>>(b"AP")?;
    let n_dict = ap.get::<Dict<'_>>(b"N")?;
    for key in n_dict.keys() {
        if key.as_ref() != b"Off" {
            return Some(String::from_utf8_lossy(key.as_ref()).to_string());
        }
    }
    None
}

fn build_form_updates(
    pdf: &Pdf,
    forms: &[crate::acroform::FormField],
    updates: &mut Vec<(u32, u16, Vec<u8>)>,
    saved_pages: &mut Vec<usize>,
) -> Result<(), String> {
    let mut any_modified = false;
    let mut updated_parents: std::collections::HashSet<(u32, u16)> = std::collections::HashSet::new();
    for f in forms {
        if !f.modified {
            continue;
        }
        any_modified = true;
        if !saved_pages.contains(&f.page) {
            saved_pages.push(f.page);
        }
        let v_val = f.pdf_v_value();
        let as_val = f.pdf_as_value();
        let (wn, wg) = f.widget_ref;
        let orig_w = pdf
            .xref()
            .get::<Dict<'_>>(ObjectIdentifier::new(wn, wg as i32))
            .ok_or("Form widget object is missing.")?;
        if let Some((pn, pg)) = f.parent_ref {
            let patched_w = match f.kind {
                crate::acroform::FormFieldKind::Text { .. } => {
                    pdfwrite::patch_dict_entries(orig_w.data(), &[(b"V", &v_val)])?
                }
                crate::acroform::FormFieldKind::Checkbox | crate::acroform::FormFieldKind::Radio => {
                    pdfwrite::patch_dict_entries(orig_w.data(), &[(b"AS", &as_val)])?
                }
            };
            updates.push((wn, wg, patched_w));
            let update_parent = match f.kind {
                crate::acroform::FormFieldKind::Radio => f.checked,
                _ => true,
            };
            if update_parent && updated_parents.insert((pn, pg)) {
                if let Some(orig_p) = pdf.xref().get::<Dict<'_>>(ObjectIdentifier::new(pn, pg as i32)) {
                    let patched_p = pdfwrite::patch_dict_entries(orig_p.data(), &[(b"V", &v_val)])?;
                    updates.push((pn, pg, patched_p));
                }
            }
        } else {
            let patched = match f.kind {
                crate::acroform::FormFieldKind::Text { .. } => {
                    pdfwrite::patch_dict_entries(orig_w.data(), &[(b"V", &v_val)])?
                }
                crate::acroform::FormFieldKind::Checkbox | crate::acroform::FormFieldKind::Radio => {
                    pdfwrite::patch_dict_entries(orig_w.data(), &[(b"V", &v_val), (b"AS", &as_val)])?
                }
            };
            updates.push((wn, wg, patched));
        }
    }
    if any_modified {
        let cat_ref = pdf.xref().root_id();
        if let Some(cat) = pdf.xref().get::<Dict<'_>>(cat_ref) {
            if let Some(MaybeRef::Ref(af_ref)) = cat.get_raw::<Dict<'_>>(b"AcroForm") {
                if let Some(af_dict) = pdf.xref().get::<Dict<'_>>(af_ref.into()) {
                    let patched = pdfwrite::patch_dict_entries(af_dict.data(), &[(b"NeedAppearances", b"true")])?;
                    updates.push((af_ref.obj_number, af_ref.gen_number as u16, patched));
                }
            }
        }
    }
    Ok(())
}

fn read_page_markups(page: &Page<'_>, page_idx: usize) -> Vec<LoadedAnnot> {
    let Some(annot_arr) = page.raw().get::<Array<'_>>(b"Annots") else {
        return Vec::new();
    };
    let meta = page_pdf_meta(page);
    let mut out = Vec::new();
    for annot in annot_arr.iter::<Dict<'_>>() {
        let flags = annot.get::<u32>(b"F").unwrap_or(0);
        if annot_read::is_hidden_flag(flags) || annot.get_raw::<Object<'_>>(b"IRT").is_some() {
            continue;
        }
        let Some(sub) = annot.get::<Name<'_>>(b"Subtype") else { continue };
        let Some(kind) = annot_read::parse_markup_subtype(sub.as_ref()) else { continue };
        let comps: Vec<f32> = annot
            .get::<Array<'_>>(b"C")
            .map(|arr| arr.iter::<Number>().map(|n| n.as_f32()).collect())
            .unwrap_or_default();
        let color = annot_read::parse_annot_color(&comps, kind);
        let pdf_ref = annot.obj_id().map(|id| (id.obj_number, id.gen_number as u16));
        let bs_w = annot.get::<Dict<'_>>(b"BS").and_then(|d| d.get::<f32>(b"W"));
        let border: Vec<f32> = annot
            .get::<Array<'_>>(b"Border")
            .map(|arr| arr.iter::<Number>().map(|n| n.as_f32()).collect())
            .unwrap_or_default();
        let thickness = annot_read::parse_ink_thickness(bs_w, &border);
        if kind == AnnotKind::Note {
            let Some(rect) = annot.get::<Rect>(b"Rect").map(|r| [r.x0, r.y0, r.x1, r.y1]) else {
                continue;
            };
            let Some(note_pos) = annot_read::note_pos_from_rect(meta, rect) else { continue };
            let note_size = annot_read::note_size_from_rect(rect);
            let note_text = annot
                .get::<PdfString<'_>>(b"Contents")
                .map(|s| annot_read::decode_pdf_text_bytes(s.as_bytes()))
                .unwrap_or_default();
            let note_date = annot
                .get::<PdfString<'_>>(b"M")
                .map(|s| annot_read::decode_pdf_text_bytes(s.as_bytes()))
                .unwrap_or_default();
            out.push(LoadedAnnot {
                pdf_ref,
                page: page_idx,
                kind,
                quads: Vec::new(),
                strokes: Vec::new(),
                thickness: 1.0,
                color,
                is_highlighter: false,
                note_pos,
                note_size,
                note_text,
                note_date,
                box_size: crate::annot::DEFAULT_TEXTBOX_SIZE_PT,
                text_color: crate::annot::DEFAULT_TEXTBOX_TEXT,
                no_fill: false,
                no_border: false,
                font_size: crate::annot::DEFAULT_TEXTBOX_FONT_PT,
            });
            continue;
        }
        if kind == AnnotKind::TextBox {
            let Some(contents_str) = annot.get::<PdfString<'_>>(b"Contents") else {
                continue; // Leave FreeText without /Contents for hayro to draw.
            };
            let Some(rect) = annot.get::<Rect>(b"Rect").map(|r| [r.x0, r.y0, r.x1, r.y1]) else {
                continue;
            };
            let (note_pos, box_size) = annot_read::freetext_rect_to_page(meta, rect);
            let note_text = annot_read::decode_pdf_text_bytes(contents_str.as_bytes());
            let note_date = annot
                .get::<PdfString<'_>>(b"M")
                .map(|s| annot_read::decode_pdf_text_bytes(s.as_bytes()))
                .unwrap_or_default();
            let ic_arr: Option<Vec<f32>> = annot
                .get::<Array<'_>>(b"IC")
                .map(|arr| arr.iter::<Number>().map(|n| n.as_f32()).collect());
            let no_fill = ic_arr.as_ref().is_some_and(|v| v.is_empty());
            let fill_color = ic_arr
                .as_deref()
                .filter(|v| !v.is_empty())
                .map(|v| annot_read::parse_annot_color(v, kind))
                .unwrap_or(color);
            let has_c = annot.get::<Array<'_>>(b"C").is_some();
            let no_border = has_c && comps.is_empty();
            let (font_size, text_color) = annot
                .get::<PdfString<'_>>(b"DA")
                .map(|s| annot_read::parse_da_string(&annot_read::decode_pdf_text_bytes(s.as_bytes())))
                .unwrap_or((crate::annot::DEFAULT_TEXTBOX_FONT_PT, crate::annot::DEFAULT_TEXTBOX_TEXT));
            out.push(LoadedAnnot {
                pdf_ref,
                page: page_idx,
                kind,
                quads: Vec::new(),
                strokes: Vec::new(),
                thickness: 1.0,
                color: fill_color,
                is_highlighter: false,
                note_pos,
                note_size: crate::annot::DEFAULT_NOTE_SIZE_PT,
                note_text,
                note_date,
                box_size,
                text_color,
                no_fill,
                no_border,
                font_size,
            });
            continue;
        }
        if kind == AnnotKind::Ink {
            let raw_paths: Vec<Vec<f64>> = annot
                .get::<Array<'_>>(b"InkList")
                .map(|arr| {
                    arr.iter::<Array<'_>>()
                        .map(|sub| sub.iter::<Number>().map(|n| n.as_f64()).collect())
                        .collect()
                })
                .unwrap_or_default();
            let strokes = annot_read::parse_ink_strokes(meta, &raw_paths);
            if !strokes.is_empty() {
                let is_highlighter = annot_read::parse_ink_highlighter(annot.get::<f32>(b"CA"));
                out.push(LoadedAnnot {
                    pdf_ref,
                    page: page_idx,
                    kind,
                    quads: Vec::new(),
                    strokes,
                    thickness,
                    color,
                    is_highlighter,
                    note_pos: (0.0, 0.0),
                    note_size: crate::annot::DEFAULT_NOTE_SIZE_PT,
                    note_text: String::new(),
                    note_date: String::new(),
                    box_size: crate::annot::DEFAULT_TEXTBOX_SIZE_PT,
                    text_color: crate::annot::DEFAULT_TEXTBOX_TEXT,
                    no_fill: false,
                    no_border: false,
                    font_size: crate::annot::DEFAULT_TEXTBOX_FONT_PT,
                });
            }
            continue;
        }
        if kind == AnnotKind::TextBox {
            let Some(contents_str) = annot.get::<PdfString<'_>>(b"Contents") else {
                continue; // Leave FreeText without /Contents for hayro to draw.
            };
            let Some(rect) = annot.get::<Rect>(b"Rect").map(|r| [r.x0, r.y0, r.x1, r.y1]) else {
                continue;
            };
            let (note_pos, box_size) = annot_read::freetext_rect_to_page(meta, rect);
            let note_text = annot_read::decode_pdf_text_bytes(contents_str.as_bytes());
            let note_date = annot
                .get::<PdfString<'_>>(b"M")
                .map(|s| annot_read::decode_pdf_text_bytes(s.as_bytes()))
                .unwrap_or_default();
            let ic_arr: Option<Vec<f32>> = annot
                .get::<Array<'_>>(b"IC")
                .map(|arr| arr.iter::<Number>().map(|n| n.as_f32()).collect());
            let no_fill = ic_arr.as_ref().is_some_and(|v| v.is_empty());
            let fill_color = ic_arr
                .as_deref()
                .filter(|v| !v.is_empty())
                .map(|v| annot_read::parse_annot_color(v, kind))
                .unwrap_or(color);
            let has_c = annot.get::<Array<'_>>(b"C").is_some();
            let no_border = has_c && comps.is_empty();
            let (font_size, text_color) = annot
                .get::<PdfString<'_>>(b"DA")
                .map(|s| annot_read::parse_da_string(&annot_read::decode_pdf_text_bytes(s.as_bytes())))
                .unwrap_or((crate::annot::DEFAULT_TEXTBOX_FONT_PT, crate::annot::DEFAULT_TEXTBOX_TEXT));
            out.push(LoadedAnnot {
                pdf_ref,
                page: page_idx,
                kind,
                quads: Vec::new(),
                strokes: Vec::new(),
                thickness: 1.0,
                color: fill_color,
                is_highlighter: false,
                note_pos,
                note_size: crate::annot::DEFAULT_NOTE_SIZE_PT,
                note_text,
                note_date,
                box_size,
                text_color,
                no_fill,
                no_border,
                font_size,
            });
            continue;
        }
        let quad_coords: Vec<f64> = annot
            .get::<Array<'_>>(b"QuadPoints")
            .map(|arr| arr.iter::<Number>().map(|n| n.as_f64()).collect())
            .unwrap_or_default();
        let rect = annot.get::<Rect>(b"Rect").map(|r| [r.x0, r.y0, r.x1, r.y1]);
        let boxes = annot_read::quads_or_rect_to_boxes(meta, &quad_coords, rect);
        if !boxes.is_empty() {
            out.push(LoadedAnnot {
                pdf_ref,
                page: page_idx,
                kind,
                quads: boxes,
                strokes: Vec::new(),
                thickness,
                color,
                is_highlighter: false,
                note_pos: (0.0, 0.0),
                note_size: crate::annot::DEFAULT_NOTE_SIZE_PT,
                note_text: String::new(),
                note_date: String::new(),
                box_size: crate::annot::DEFAULT_TEXTBOX_SIZE_PT,
                text_color: crate::annot::DEFAULT_TEXTBOX_TEXT,
                no_fill: false,
                no_border: false,
                font_size: crate::annot::DEFAULT_TEXTBOX_FONT_PT,
            });
        }
    }
    out
}

fn max_page_ref_id(pdf: &Pdf) -> u32 {
    let mut max_id = 0u32;
    for p in pdf.pages().iter() {
        if let Some(id) = p.raw().obj_id() {
            max_id = max_id.max(id.obj_number);
        }
        if let Some(MaybeRef::Ref(r)) = p.raw().get_raw::<Array<'_>>(b"Annots") {
            max_id = max_id.max(r.obj_number);
        }
    }
    max_id
}

fn page_pdf_meta(page: &Page<'_>) -> PagePdfMeta {
    let cb = page.intersected_crop_box();
    let rotate_deg = match page.rotation() {
        Rotation::None => 0,
        Rotation::Horizontal => 90,
        Rotation::Flipped => 180,
        Rotation::FlippedHorizontal => 270,
    };
    PagePdfMeta { crop_box: (cb.x0, cb.y0, cb.x1, cb.y1), rotate_deg }
}

impl HayroDocument {
    fn maybe_reset_pdf(&self) {
        let count = self.renders_since_reset.get() + 1;
        if count >= PDF_RESET_INTERVAL {
            if let Ok(fresh) = Pdf::new(Arc::clone(&self.data)) {
                *self.pdf.borrow_mut() = fresh;
                self.renders_since_reset.set(0);
                // SAFETY: Return freed transient hayro/render heap blocks to the OS on reset.
                unsafe {
                    HeapCompact(GetProcessHeap(), 0);
                }
            }
        } else {
            self.renders_since_reset.set(count);
        }
    }
}

#[cfg(test)]
mod note_tests {
    use super::*;
    use crate::annot::{Color, DEFAULT_NOTE_COLOR, TabAnnotations};

    fn minimal_note_test_pdf() -> Vec<u8> {
        let objs = [
            "1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n",
            "2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n",
            "3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Annots [4 0 R 5 0 R 6 0 R] >> endobj\n",
            "4 0 obj << /Type /Annot /Subtype /Text /Rect [10 770 30 790] /Contents (Visible) /F 28 >> endobj\n",
            "5 0 obj << /Type /Annot /Subtype /Text /Rect [40 770 60 790] /Contents (Reply skipped) /IRT 4 0 R /F 28 >> endobj\n",
            "6 0 obj << /Type /Annot /Subtype /Text /Rect [70 770 90 790] /Contents (Hidden skipped) /F 30 >> endobj\n",
        ];
        let mut out = Vec::from(&b"%PDF-1.4\n"[..]);
        let mut offs = Vec::new();
        for o in &objs {
            offs.push(out.len());
            out.extend_from_slice(o.as_bytes());
        }
        let xref = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
        for off in offs {
            out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(format!("trailer << /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
        out
    }

    #[test]
    fn incremental_save_load_skips_replies_and_hidden_and_roundtrips_notes() {
        let dir = std::env::temp_dir().join("pdf_spike_note_tests");
        let _ = fs::create_dir_all(&dir);
        let src_path = dir.join(format!("note_rt_src_{}.pdf", std::process::id()));
        let tmp1 = dir.join(format!("note_rt_1_{}.pdf", std::process::id()));
        let tmp2 = dir.join(format!("note_rt_2_{}.pdf", std::process::id()));
        assert!(fs::write(&src_path, minimal_note_test_pdf()).is_ok());

        let doc = HayroDocument::open(&src_path);
        assert!(doc.is_ok());
        let Ok(doc) = doc else { return };
        let mut store = TabAnnotations::default();
        store.insert_loaded_for_page(0, doc.page_markups(0));
        // Only obj 4 ("Visible") is loaded; obj 5 (/IRT reply) and obj 6 (Hidden) are skipped.
        assert_eq!(store.items().len(), 1);
        assert_eq!(store.items()[0].note_text, "Visible");
        assert_eq!(store.skip_refs_for_page(0), vec![(4, 0)]);

        // Add a Unicode sticky note and save incrementally.
        let note_id = store.begin_new_note(0, (120.0, 240.0), 40.0, DEFAULT_NOTE_COLOR, "D:20261206120000Z".to_string());
        let blue = Color::rgb(59, 130, 246);
        let text = "Hello (world)\\test\nनमस्ते નમસ્તે";
        store.set_note_fields_live(note_id, text, blue, 40.0);
        store.finish_note_edit(note_id, true, String::new(), DEFAULT_NOTE_COLOR, 40.0, AnnotState::New);
        assert!(doc.save_incremental_to_temp(store.items(), &tmp1).is_ok());

        let doc2 = HayroDocument::open(&tmp1);
        assert!(doc2.is_ok());
        let Ok(doc2) = doc2 else { return };
        let mut store2 = TabAnnotations::default();
        store2.insert_loaded_for_page(0, doc2.page_markups(0));
        assert_eq!(store2.items().len(), 2);
        let loaded_unicode = &store2.items()[1];
        assert_eq!(loaded_unicode.note_text, text);
        assert_eq!(loaded_unicode.color, blue);
        assert!((loaded_unicode.note_size - 40.0).abs() < 0.05);
        assert!((loaded_unicode.note_pos.0 - 120.0).abs() < 0.05);
        assert!((loaded_unicode.note_pos.1 - 240.0).abs() < 0.05);

        // Edit saved note's position, text, color, and size, save incrementally again, and verify reload.
        let lid = loaded_unicode.id;
        assert!(store2.move_note_live(lid, (200.0, 300.0)));
        assert!(store2.commit_note_move(lid, (120.0, 240.0), true));
        store2.set_note_fields_live(lid, "Updated text", DEFAULT_NOTE_COLOR, 14.0);
        store2.finish_note_edit(lid, false, text.to_string(), blue, 40.0, AnnotState::Modified);
        assert!(doc2.save_incremental_to_temp(store2.items(), &tmp2).is_ok());

        let doc3 = HayroDocument::open(&tmp2);
        assert!(doc3.is_ok());
        let Ok(doc3) = doc3 else { return };
        let loaded3 = doc3.page_markups(0);
        assert_eq!(loaded3.len(), 2);
        assert_eq!(loaded3[1].note_text, "Updated text");
        assert_eq!(loaded3[1].color, DEFAULT_NOTE_COLOR);
        assert!((loaded3[1].note_size - 14.0).abs() < 0.05);
        assert!((loaded3[1].note_pos.0 - 200.0).abs() < 0.05);
        assert!((loaded3[1].note_pos.1 - 300.0).abs() < 0.05);

        let _ = fs::remove_file(&src_path);
        let _ = fs::remove_file(&tmp1);
        let _ = fs::remove_file(&tmp2);
    }
}

#[cfg(all(test, feature = "memstats"))]
mod memstats_tests {
    use super::*;
    use crate::annot::TabAnnotations;
    use crate::layout::{Layout, PageBox};

    #[repr(C)]
    #[derive(Default)]
    struct ProcessMemoryCountersEx {
        cb: u32,
        page_fault_count: u32,
        peak_working_set_size: usize,
        working_set_size: usize,
        quota_peak_paged_pool_usage: usize,
        quota_paged_pool_usage: usize,
        quota_peak_non_paged_pool_usage: usize,
        quota_non_paged_pool_usage: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
        private_usage: usize,
    }

    unsafe extern "system" {
        fn GetCurrentProcess() -> isize;
        fn K32GetProcessMemoryInfo(process: isize, counters: *mut ProcessMemoryCountersEx, cb: u32) -> i32;
    }

    fn priv_mb() -> f64 {
        let mut pmc = ProcessMemoryCountersEx { cb: std::mem::size_of::<ProcessMemoryCountersEx>() as u32, ..Default::default() };
        unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, pmc.cb) };
        pmc.private_usage as f64 / (1024.0 * 1024.0)
    }

    #[test]
    fn diagnose_book_view_scroll_memory() {
        let path = Path::new("Main Final Report.pdf");
        if !path.exists() { return; }
        let doc = HayroDocument::open(path).unwrap();
        let count = doc.page_count();
        let sizes: Vec<(f32, f32)> = (0..count).map(|i| doc.page_size(i, 0)).collect();
        let scale = 96.0 / 72.0;
        let lay = Layout::build(&sizes, 0, scale, 8, true, true, true, 0);
        let win_h = 947u32;
        let max_scroll = lay.max_scroll_y(win_h);

        println!("Initial priv={:.2} MB", priv_mb());
        let _ = doc.render_region(0, scale, 0, 0, 0, 816, 947, &[]);
        println!("After cover p0 priv={:.2} MB", priv_mb());

        let mut regions: Vec<(usize, Vec<u8>)> = Vec::new();
        let mut annots = TabAnnotations::default();
        let mut scroll_y = 0i64;
        let mut max_priv = priv_mb();
        let mut step = 0usize;
        loop {
            let need0 = scroll_y;
            let need1 = (scroll_y + win_h as i64).min(lay.total_height);
            let vis: Vec<PageBox> = lay.visible_pages(need0, need1).to_vec();
            regions.retain(|(pi, _)| vis.iter().any(|p| p.page_index == *pi));
            for p in vis {
                if annots.needs_page_load(p.page_index) {
                    annots.insert_loaded_for_page(p.page_index, doc.page_markups(p.page_index));
                }
                if !regions.iter().any(|(pi, _)| *pi == p.page_index) {
                    let y0 = (need0.max(p.top) - p.top) as u32;
                    let y1 = (need1.min(p.top + p.height as i64).saturating_sub(p.top)) as u32;
                    if y1 > y0 {
                        let skip = annots.skip_refs_for_page(p.page_index);
                        let bmp = doc.render_region(p.page_index, scale, 0, 0, y0, p.width, y1 - y0, &skip).unwrap();
                        regions.push((p.page_index, bmp.pixels));
                    }
                }
            }
            let cur = priv_mb();
            if cur > max_priv { max_priv = cur; }
            if step >= 54 || doc.renders_since_reset.get() == 11 {
                let reg_mb: f64 = regions.iter().map(|(_, b)| b.len() as f64).sum::<f64>() / (1024.0 * 1024.0);
                println!("step={step} scroll_y={scroll_y} priv={cur:.2} MB max_priv={max_priv:.2} MB regions={} ({reg_mb:.2} MB) reset_ctr={}", regions.len(), doc.renders_since_reset.get());
            }
            step += 1;
            if scroll_y >= max_scroll { break; }
            scroll_y = (scroll_y + 1064).min(max_scroll);
        }
        let reg_mb: f64 = regions.iter().map(|(_, b)| b.len() as f64).sum::<f64>() / (1024.0 * 1024.0);
        println!(
            "After 120p BookView scroll: priv={:.2} MB, regions={} ({:.2} MB), annots={}, renders_since_reset={}",
            priv_mb(), regions.len(), reg_mb, annots.items().len(), doc.renders_since_reset.get()
        );
        // Now force reset Pdf!
        if let Ok(fresh) = Pdf::new(Arc::clone(&doc.data)) {
            *doc.pdf.borrow_mut() = fresh;
            doc.renders_since_reset.set(0);
        }
        println!("After forced Pdf reset: priv={:.2} MB", priv_mb());
        regions.clear();
        regions.shrink_to_fit();
        println!("After clearing regions: priv={:.2} MB", priv_mb());
    }
}

#[cfg(test)]
mod mmap_tests {
    use super::*;
    use crate::annot::{DEFAULT_NOTE_COLOR, TabAnnotations};
    use crate::pdf_extract;
    use crate::search;
    use std::sync::atomic::AtomicBool;

    fn build_searchable_pdf(padding_bytes: usize, label: &str) -> Vec<u8> {
        let mut pdf = Vec::with_capacity(padding_bytes + 1024);
        pdf.extend_from_slice(b"%PDF-1.4\n");
        if padding_bytes > 0 {
            pdf.extend_from_slice(b"%");
            pdf.resize(pdf.len() + padding_bytes, b' ');
            pdf.push(b'\n');
        }
        let stream = format!("BT /F1 12 Tf 72 720 Td ({label}) Tj ET");
        let objs = [
            "1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n".to_string(),
            "2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n".to_string(),
            "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>\nendobj\n".to_string(),
            "4 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\nendobj\n".to_string(),
            format!("5 0 obj\n<< /Length {} >>\nstream\n{stream}\nendstream\nendobj\n", stream.len()),
        ];
        let mut offsets = Vec::with_capacity(objs.len());
        for obj in &objs {
            offsets.push(pdf.len());
            pdf.extend_from_slice(obj.as_bytes());
        }
        let xref_pos = pdf.len();
        pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
        for off in &offsets {
            pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
        }
        pdf.extend_from_slice(
            format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n", objs.len() + 1).as_bytes(),
        );
        pdf
    }

    fn verify_all_ops(doc: &HayroDocument, tag: &str, out_dir: &Path, expected_word: &str) {
        // Print / search factory + Find
        let factory = doc.clone_search_doc().expect("clone_search_doc");
        let cloned = factory().expect("cloned doc open");
        let bmp = cloned.render_region(0, 1.0, 0, 0, 0, 100, 100, &[]).expect("print render_region");
        assert_eq!((bmp.width, bmp.height), (100, 100));
        let pt = cloned.page_text(0).expect("page_text");
        assert!(!search::find_matches(&pt, expected_word, false).is_empty());

        // Extract pages
        let ex_path = out_dir.join(format!("mmap_{tag}_extract.pdf"));
        let cancel = AtomicBool::new(false);
        let data = doc.pdf_data().expect("pdf_data");
        let stats = pdf_extract::extract_and_verify(data, &[0], true, &ex_path, &ex_path, &cancel, &mut |_, _| {})
            .expect("extract_and_verify");
        assert_eq!(stats.page_count, 1);
        let _ = fs::remove_file(&ex_path);

        // Save / Save as incremental copy
        let mut store = TabAnnotations::default();
        let nid = store.begin_new_note(0, (100.0, 100.0), 20.0, DEFAULT_NOTE_COLOR, "D:20261207120000Z".to_string());
        store.set_note_fields_live(nid, "Saved note", DEFAULT_NOTE_COLOR, 20.0);
        store.finish_note_edit(nid, true, String::new(), DEFAULT_NOTE_COLOR, 20.0, AnnotState::New);

        let save_tmp = out_dir.join(format!("mmap_{tag}_save.pdf"));
        let save_as_tmp = out_dir.join(format!("mmap_{tag}_save_as.pdf"));
        let pages = doc.save_incremental_to_temp(store.items(), &save_tmp).expect("save");
        verify_saved_pdf(&save_tmp, 1, &pages).expect("verify save");
        let pages_as = doc.save_incremental_to_temp(store.items(), &save_as_tmp).expect("save as");
        verify_saved_pdf(&save_as_tmp, 1, &pages_as).expect("verify save as");
        let _ = fs::remove_file(&save_tmp);
        let _ = fs::remove_file(&save_as_tmp);
    }

    #[test]
    fn below_16mb_closes_handle_allows_external_overwrite_and_supports_all_ops() {
        let dir = std::env::temp_dir().join(format!("pdf_spike_mmap_small_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let open_path = dir.join("under16.pdf");
        let replacement_path = dir.join("replacement.pdf");

        fs::write(&open_path, build_searchable_pdf(0, "Original small text")).unwrap();
        fs::write(&replacement_path, build_searchable_pdf(512, "Replaced externally")).unwrap();

        let doc = HayroDocument::open(&open_path).expect("open under 16 MB");
        assert!(matches!(*doc.data, PdfBacking::Bytes(_)));

        // Overwrite the open file while `doc` is alive (simulates another program copying over it).
        fs::copy(&replacement_path, &open_path).expect("overwrite open <16 MB file");
        let reopened = HayroDocument::open(&open_path).expect("reopen overwritten file");
        let reopened_text = reopened.page_text(0).unwrap();
        assert!(!search::find_matches(&reopened_text, "Replaced", false).is_empty());

        // Original in-memory document still works for Find, Print, Extract, Save, Save As.
        verify_all_ops(&doc, "small", &dir, "Original");
        drop(doc);
        drop(reopened);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn acroform_save_and_reload_round_trip() {
        let dir = std::env::temp_dir().join(format!("pdf_spike_acroform_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let in_path = dir.join("form_in.pdf");
        let out_path = dir.join("form_out.pdf");

        let objs = [
            "1 0 obj\n<< /Type /Catalog /Pages 2 0 R /AcroForm 9 0 R >>\nendobj\n",
            "2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n",
            "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Annots [4 0 R 5 0 R 7 0 R 8 0 R] >>\nendobj\n",
            "4 0 obj\n<< /Type /Annot /Subtype /Widget /FT /Tx /T (FullName) /V () /DA (/Helv 11 Tf 0 g) /Rect [50 700 250 720] >>\nendobj\n",
            "5 0 obj\n<< /Type /Annot /Subtype /Widget /FT /Btn /T (Agree) /V /Off /AS /Off /Rect [50 660 66 676] /AP << /N << /Yes 10 0 R /Off 10 0 R >> >> >>\nendobj\n",
            "6 0 obj\n<< /FT /Btn /Ff 32768 /T (Choice) /V /Off /Kids [7 0 R 8 0 R] >>\nendobj\n",
            "7 0 obj\n<< /Type /Annot /Subtype /Widget /Parent 6 0 R /AS /Off /Rect [50 620 66 636] /AP << /N << /OptA 10 0 R /Off 10 0 R >> >> >>\nendobj\n",
            "8 0 obj\n<< /Type /Annot /Subtype /Widget /Parent 6 0 R /AS /Off /Rect [90 620 106 636] /AP << /N << /OptB 10 0 R /Off 10 0 R >> >> >>\nendobj\n",
            "9 0 obj\n<< /Fields [4 0 R 5 0 R 6 0 R] >>\nendobj\n",
            "10 0 obj\n<< /Type /XObject /Subtype /Form /BBox [0 0 16 16] /Length 0 >>\nstream\n\nendstream\nendobj\n",
        ];
        let mut pdf = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::with_capacity(objs.len());
        for obj in &objs {
            offsets.push(pdf.len());
            pdf.extend_from_slice(obj.as_bytes());
        }
        let xref_pos = pdf.len();
        pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
        for off in &offsets {
            pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
        }
        pdf.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n", objs.len() + 1).as_bytes());
        fs::write(&in_path, &pdf).unwrap();

        let doc = HayroDocument::open(&in_path).unwrap();
        let mut store = crate::acroform::FormStore::default();
        store.insert_loaded_for_page(0, doc.page_form_fields(0));
        assert_eq!(store.fields.len(), 4);

        let tx_id = store.fields.iter().find(|f| f.name == "FullName").unwrap().id;
        let cb_id = store.fields.iter().find(|f| f.name == "Agree").unwrap().id;
        let r2_id = store.fields.iter().find(|f| f.on_state == "OptB").unwrap().id;
        assert!(store.focus_text(tx_id));
        store.input.text = "Grace Hopper".to_string();
        assert!(store.blur_text());
        assert!(store.toggle_button(cb_id));
        assert!(store.toggle_button(r2_id));

        let pages = doc.save_with_forms(&[], &store.fields, &out_path).unwrap();
        verify_saved_pdf(&out_path, 1, &pages).unwrap();

        let doc2 = HayroDocument::open(&out_path).unwrap();
        let reloaded = doc2.page_form_fields(0);
        assert_eq!(reloaded.iter().find(|f| f.name == "FullName").unwrap().value, "Grace Hopper");
        assert!(reloaded.iter().find(|f| f.name == "Agree").unwrap().checked);
        assert!(!reloaded.iter().find(|f| f.on_state == "OptA").unwrap().checked);
        assert!(reloaded.iter().find(|f| f.on_state == "OptB").unwrap().checked);

        drop(doc);
        drop(doc2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn drive_root_extraction_handles_local_verbatim_and_unc() {
        assert_eq!(drive_root_for_path(Path::new(r"C:\docs\a.pdf")).as_deref(), Some(r"C:\"));
        assert_eq!(drive_root_for_path(Path::new(r"d:\a.pdf")).as_deref(), Some(r"D:\"));
        assert_eq!(drive_root_for_path(Path::new(r"\\?\E:\folder\a.pdf")).as_deref(), Some(r"E:\"));
        assert_eq!(drive_root_for_path(Path::new(r"\\server\share\a.pdf")), None);
        assert_eq!(drive_root_for_path(Path::new(r"\\?\UNC\server\share\a.pdf")), None);
    }

    #[test]
    fn at_or_above_16mb_memory_maps_and_supports_all_ops() {
        let dir = std::env::temp_dir().join(format!("pdf_spike_mmap_big_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let big_path = dir.join("over16.pdf");

        let bytes = build_searchable_pdf(MMAP_THRESHOLD_BYTES as usize, "Mapped large text");
        assert!(bytes.len() as u64 >= MMAP_THRESHOLD_BYTES);
        fs::write(&big_path, &bytes).unwrap();
        drop(bytes);

        let doc = HayroDocument::open(&big_path).expect("open >= 16 MB");
        assert!(matches!(*doc.data, PdfBacking::Mapped(_)));

        verify_all_ops(&doc, "big", &dir, "Mapped");
        drop(doc);
        let _ = fs::remove_dir_all(&dir);
    }
}

pub(crate) fn panic_message(payload: Box<dyn Any + Send>) -> String {
    if let Some(msg) = payload.downcast_ref::<&str>() {
        format!("Render panic: {msg}")
    } else if let Some(msg) = payload.downcast_ref::<String>() {
        format!("Render panic: {msg}")
    } else {
        "Unexpected render panic.".to_string()
    }
}
